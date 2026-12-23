use super::{Client, Live, Task, checkpoint, connect, profile::Profile, queue, step};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sqlx::Connection;
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Mutex, MutexGuard},
    time::{Instant, sleep_until},
};

pub(super) const GAP: Duration = Duration::from_millis(500);

pub(super) struct Clock {
    next: Instant,
    releases: u64,
    minimum: Duration,
}
impl Clock {
    fn gap(&self) -> Duration {
        match self.releases {
            0..=60 => GAP,
            61..=210 => Duration::from_millis(200).max(self.minimum),
            _ => self.minimum,
        }
    }
}
pub(super) struct Budget {
    next: Mutex<Clock>,
    writer: Mutex<()>,
    stopped: AtomicBool,
}

impl Budget {
    fn new(rate: u8) -> Result<Self> {
        ensure!((2..=10).contains(&rate), "Rate must be within 2 to 10");
        let minimum = Duration::from_micros(1_000_000_u64.div_ceil(u64::from(rate)));
        Ok(Self {
            writer: Mutex::new(()),
            next: Mutex::new(Clock {
                next: Instant::now(),
                releases: 0,
                minimum,
            }),
            stopped: AtomicBool::new(false),
        })
    }
    async fn write_slot(&self) -> Result<MutexGuard<'_, ()>> {
        tokio::time::timeout(Duration::from_mins(4), self.writer.lock())
            .await
            .context("Queue writer deadline")
    }
    pub(super) fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
    }
    pub(super) fn check(&self) -> Result<()> {
        ensure!(
            !self.stopped.load(Ordering::Acquire),
            "Concurrent dispatch stopped"
        );
        Ok(())
    }
    pub(super) async fn permit(&self) -> Result<MutexGuard<'_, Clock>> {
        self.check()?;
        let next = self.next.lock().await;
        sleep_until(next.next).await;
        self.check()?;
        Ok(next)
    }
    pub(super) fn acknowledge(mut permit: MutexGuard<'_, Clock>, now: Instant) -> Result<()> {
        permit.releases = permit.releases.saturating_add(1);
        let gap = permit.gap();
        permit.next = now.checked_add(gap).context("Request clock overflow")?;
        Ok(())
    }
}

pub(super) async fn open(
    rate: Option<u8>,
    limit: Option<u8>,
    owned: Option<String>,
) -> Result<(Client, Vec<Profile>)> {
    let slots = match (rate, limit) {
        (None, None) => 1,
        (Some(2..=10), Some(n @ 2..=8)) | (Some(10), Some(n @ 9..=20)) => n,
        _ => anyhow::bail!("Specify both approved limits"),
    };
    let (mut first, mut extra) = match owned {
        Some(address) => Profile::headless(slots, address).await?,
        None => Profile::pool(slots).await?,
    };
    if slots > 1 {
        let shared = Arc::new(Budget::new(rate.context("Approved rate required")?)?);
        let floor = shared.next.lock().await.minimum.as_micros();
        first.budget = Some(shared.clone());
        for peer in &mut extra {
            peer.budget = Some(shared.clone());
        }
        eprintln!("Shared request budget | gap_us {floor} | slots {slots}");
    }
    Ok((Client::Attached(Box::new(first)), extra))
}

async fn capture(client: &mut Profile, dir: &Path, url: String, state: String) -> Result<Value> {
    let budget = client.budget.clone().context("No shared budget")?;
    let result = async {
        let db = connect().await?;
        let mut count = 0;
        let outcome = client.collect(&url, &state, &mut count).await;
        if outcome.is_err() {
            budget.stop();
        }
        let _writer = budget.write_slot().await?;
        checkpoint(db, dir, &url, &state, count, false, outcome).await
    }
    .await;
    if result.is_err() {
        budget.stop();
    }
    result
}

fn take_slot(available: &AtomicUsize) -> bool {
    available
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
        .is_ok()
}

async fn chain(
    client: &mut Profile,
    dir: &Path,
    first: (String, String),
    available: &AtomicUsize,
) -> Result<Vec<Value>> {
    let budget = client.budget.clone().context("No shared budget")?;
    let mut current = Some(first);
    let mut saved = Vec::new();
    while let Some((url, state)) = current.take() {
        let receipt = capture(client, dir, url, state).await?;
        let success = receipt.get("phase").and_then(Value::as_str) == Some("saved");
        saved.push(receipt);
        if !success || budget.check().is_err() {
            break;
        }
        let Some(next) = client.next_url() else {
            break;
        };
        if !take_slot(available) {
            break;
        }
        current = async {
            let mut db = connect().await?;
            let page = {
                let _writer = budget.write_slot().await?;
                if budget.check().is_err() {
                    None
                } else {
                    queue::continuation(&mut db, &next).await?
                }
            };
            db.close().await?;
            Ok::<_, anyhow::Error>(page)
        }
        .await
        .inspect_err(|_| budget.stop())?;
    }
    Ok(saved)
}
pub(super) async fn collect(live: &Mutex<Live>, remaining: usize) -> Result<Vec<Value>> {
    let mut lock = live.try_lock().context("Collector busy")?;
    if lock.extra.is_empty() {
        drop(lock);
        return Ok(vec![step(live, Task::Next).await?]);
    }
    let result = group(&mut lock, remaining).await;
    drop(lock);
    result
}
async fn group(live: &mut Live, remaining: usize) -> Result<Vec<Value>> {
    let Live {
        client,
        extra,
        captures,
    } = live;
    let Client::Attached(first) = client else {
        anyhow::bail!("Attached Chrome required")
    };
    let mut profiles = std::iter::once(first.as_mut())
        .chain(extra.iter_mut())
        .collect::<Vec<_>>();
    let mut db = connect().await?;
    queue::verified(&mut db).await?;
    for peer in &mut profiles {
        peer.budget
            .as_ref()
            .context("Missing shared budget")?
            .check()?;
        if let Some(row) = peer.menu_step(&mut db).await? {
            db.close().await?;
            return Ok(vec![row]);
        }
    }
    let warm = profiles
        .iter()
        .filter_map(|p| p.next_url())
        .collect::<Vec<_>>();
    let mut jobs = queue::reserve(&mut db, remaining.min(profiles.len()), &warm).await?;
    db.close().await?;
    if jobs.is_empty() {
        return Ok(vec![json!({"phase":"empty"})]);
    }
    jobs.sort_by_key(|(url, _)| !warm.contains(url));
    let available = AtomicUsize::new(remaining.saturating_sub(jobs.len()));
    let mut pending = Vec::new();
    for (url, state) in jobs {
        let pos = profiles
            .iter()
            .position(|p| p.continues(&url))
            .unwrap_or_default();
        ensure!(pos < profiles.len(), "Missing browser slot");
        let peer = profiles.swap_remove(pos);
        pending.push(chain(peer, captures, (url, state), &available));
    }
    let completed = futures::future::join_all(pending)
        .await
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
    Ok(completed.into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::{StreamExt, TryStreamExt};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    #[tokio::test]
    async fn given_a_busy_checkpoint_when_other_tabs_finish_then_serialize_writes_without_locking_the_network()
    -> Result<()> {
        let budget = Budget::new(10)?;
        let one = budget.write_slot().await?;
        assert!(budget.writer.try_lock().is_err());
        assert!(budget.next.try_lock().is_ok());
        drop(one);
        let two = budget.write_slot().await?;
        assert!(budget.writer.try_lock().is_err());
        drop(two);
        Ok(())
    }
    #[test]
    fn given_twenty_reservations_when_refilling_then_preserve_the_two_hundred_page_budget() {
        let available = AtomicUsize::new(180);
        assert_eq!((0..240).filter(|_| take_slot(&available)).count(), 180);
        assert!(!take_slot(&available));
    }

    #[test]
    fn given_eight_reserved_pages_when_slots_refill_then_limit_the_group_to_twenty() {
        let available = AtomicUsize::new(12);
        assert_eq!((0..64).filter(|_| take_slot(&available)).count(), 12);
        assert_eq!(available.load(Ordering::Acquire), 0);
        assert!(!take_slot(&available));
    }

    #[tokio::test(start_paused = true)]
    async fn given_ten_approved_when_eight_tabs_share_the_clock_then_ramp_without_bursts()
    -> Result<()> {
        assert!(Budget::new(0).is_err());
        assert!(Budget::new(11).is_err());
        for rate in [2_u8, 5, 7, 10] {
            let budget = Budget::new(rate)?;
            let mut last = None;
            for n in 0..241 {
                let permit = budget.permit().await?;
                if let Some(prev) = last {
                    let limit = match n {
                        1..=60 => 2,
                        61..=210 => rate.min(5),
                        _ => rate,
                    };
                    let expected = Duration::from_micros(1_000_000_u64.div_ceil(u64::from(limit)));
                    let elapsed = Instant::now().duration_since(prev);
                    assert!(elapsed >= expected && elapsed <= expected + Duration::from_millis(2));
                }
                last = Some(Instant::now());
                Budget::acknowledge(permit, Instant::now())?;
            }
        }
        Ok(())
    }
    #[tokio::test(start_paused = true)]
    async fn given_a_slow_ack_when_waiting_then_space_from_ack_and_stop_all_peers() -> Result<()> {
        let budget = Budget::new(2)?;
        let grant = budget.permit().await?;
        tokio::time::sleep(Duration::from_secs(2)).await;
        let acknowledged = Instant::now();
        Budget::acknowledge(grant, acknowledged)?;
        let grant = budget.permit().await?;
        assert!(acknowledged.elapsed() >= Duration::from_millis(500));
        Budget::acknowledge(grant, Instant::now())?;
        let ((), results) = tokio::join!(
            async {
                tokio::time::sleep(Duration::from_millis(200)).await;
                budget.stop();
            },
            futures::future::join_all((0..20).map(|_| budget.permit()))
        );
        assert!(results.iter().all(Result::is_err));
        assert!(budget.permit().await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn given_twenty_slow_loopback_requests_when_overlapping_then_share_one_release_clock()
    -> Result<()> {
        overlap(8, Duration::from_millis(2844)).await
    }

    #[tokio::test]
    #[ignore = "extended loopback concurrency comparison"]
    async fn given_more_slots_when_latency_changes_then_preserve_one_global_clock() -> Result<()> {
        for delay in [Duration::from_millis(2844), Duration::from_millis(11500)] {
            for slots in [8, 12, 20] {
                overlap(slots, delay).await?;
            }
        }
        Ok(())
    }

    async fn overlap(slots: usize, delay: Duration) -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let budget = Budget::new(2)?;
        let server = async {
            let mut handlers = Vec::new();
            for _ in 0..20 {
                handlers.push(async {
                    let (mut stream, _) = listener.accept().await?;
                    let mut request = [0_u8; 128];
                    let n = stream.read(&mut request).await?;
                    ensure!(n > 0, "No request");
                    tokio::time::sleep(delay).await;
                    stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK",
                        )
                        .await?;
                    Ok::<_, anyhow::Error>(())
                });
            }
            futures::future::try_join_all(handlers).await
        };
        let client = futures::stream::iter(0..20)
            .map(|_| async {
                let mut stream = TcpStream::connect(addr).await?;
                let permit = budget.permit().await?;
                let start = Instant::now();
                stream
                    .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                    .await?;
                Budget::acknowledge(permit, Instant::now())?;
                let mut response = String::new();
                stream.read_to_string(&mut response).await?;
                ensure!(response.ends_with("\r\n\r\nOK"), "Bad local response");
                Ok::<_, anyhow::Error>((start, Instant::now()))
            })
            .buffer_unordered(slots)
            .try_collect::<Vec<_>>();
        let (_, mut events) = tokio::time::timeout(Duration::from_secs(45), async {
            tokio::try_join!(server, client)
        })
        .await??;
        events.sort_unstable();
        let gaps = events
            .iter()
            .zip(events.iter().skip(1))
            .map(|(a, b)| b.0.duration_since(a.0));
        let min = gaps.min().context("No gaps")?;
        let peak = events
            .iter()
            .map(|(t, _)| events.iter().filter(|(a, b)| a <= t && b > t).count())
            .max()
            .context("No events")?;
        let first = events.first().context("No start")?.0;
        let last = events.last().context("No end")?;
        let rate = 19.0 / last.0.duration_since(first).as_secs_f64();
        eprintln!(
            "Loopback HTTP | slots {slots} | delay_ms {} | count {} | peak {} | min_gap_us {} | starts_per_sec {:.4} | total_ms {}",
            delay.as_millis(),
            events.len(),
            peak,
            min.as_micros(),
            rate,
            last.1.duration_since(first).as_millis()
        );
        assert_eq!(events.len(), 20);
        assert!((2..=slots).contains(&peak));
        if delay >= Duration::from_secs(10) {
            assert_eq!(peak, slots);
        }
        assert!(min >= Duration::from_millis(500));
        assert!(rate <= 2.0);
        Ok(())
    }
}

#[cfg(test)]
mod loopback;
