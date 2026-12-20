use super::{Budget, Context, Duration, Instant, Result, ensure, json};
use futures::{StreamExt, TryStreamExt, stream};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

const SLOTS: usize = 8;
const REPLY: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK";
const GET: &[u8] = b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";

async fn batch(clock: &Budget, server: &TcpListener, count: usize) -> Result<Vec<Instant>> {
    let addr = server.local_addr()?;
    ensure!(addr.ip().is_loopback(), "Loopback required");
    let receive = stream::iter(0..count)
        .map(|_| async {
            let (mut peer, origin) = server.accept().await?;
            ensure!(origin.ip().is_loopback(), "Unexpected peer");
            let mut request = [0u8; GET.len()];
            peer.read_exact(&mut request).await?;
            ensure!(request == GET, "Invalid local request");
            tokio::time::sleep(Duration::from_millis(500)).await;
            peer.write_all(REPLY).await?;
            Ok::<_, anyhow::Error>(())
        })
        .buffer_unordered(SLOTS)
        .try_collect::<Vec<_>>();
    let send = stream::iter(0..count)
        .map(|_| async {
            let mut client = TcpStream::connect(addr).await?;
            let permit = clock.permit().await?;
            let start = Instant::now();
            client.write_all(GET).await?;
            Budget::acknowledge(permit, Instant::now())?;
            let mut response = [0u8; REPLY.len()];
            client.read_exact(&mut response).await?;
            ensure!(response == REPLY, "Invalid local response");
            Ok::<_, anyhow::Error>(start)
        })
        .buffer_unordered(SLOTS)
        .try_collect::<Vec<_>>();
    let (_, mut times) = tokio::try_join!(receive, send)?;
    times.sort_unstable();
    ensure!(times.len() == count, "Missing loopback replies");
    Ok(times)
}

fn measure(label: &str, stamps: &[Instant], finish: Instant) -> Result<()> {
    let first = *stamps.first().context("Missing first release")?;
    let last = *stamps.last().context("Missing final release")?;
    let min_gap = stamps
        .iter()
        .zip(stamps.iter().skip(1))
        .map(|(a, b)| b.duration_since(*a))
        .min()
        .context("No intervals")?;
    let peak = stamps
        .iter()
        .enumerate()
        .map(|(n, t)| {
            stamps
                .iter()
                .skip(n)
                .take_while(|next| next.duration_since(*t) < Duration::from_secs(1))
                .count()
        })
        .max()
        .context("Missing window")?;
    let count = u32::try_from(stamps.len())?;
    let starts = f64::from(count.saturating_sub(1)) / last.duration_since(first).as_secs_f64();
    let completed = f64::from(count) / finish.duration_since(first).as_secs_f64();
    println!(
        "LOCAL_BUDGET {}",
        json!({"label":label,"replies":count,"min_gap_us":min_gap.as_micros(),"peak_rolling_second":peak,"starts_per_second":starts,"completed_per_second":completed,"seconds":finish.duration_since(first).as_secs_f64()})
    );
    ensure!(
        peak <= 10 && min_gap >= Duration::from_millis(100),
        "Exceeded shared clock"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "real-time 210-request ramp and three 100-request loopback batches"]
async fn given_eight_slots_when_three_batches_follow_warmup_then_hold_one_ten_rps_limit()
-> Result<()> {
    tokio::time::timeout(Duration::from_secs(140), async {
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let budget = Budget::new(10)?;
        let mut stamps = batch(&budget, &server, 210).await?;
        measure("warmup", &stamps, Instant::now())?;
        for name in ["one", "two", "three"] {
            let times = batch(&budget, &server, 100).await?;
            measure(name, &times, Instant::now())?;
            stamps.extend(times);
        }
        let end = Instant::now();
        measure(
            "three_batches",
            stamps.get(210..).context("No batch samples")?,
            end,
        )?;
        measure("including_warmup", &stamps, end)
    })
    .await?
}
