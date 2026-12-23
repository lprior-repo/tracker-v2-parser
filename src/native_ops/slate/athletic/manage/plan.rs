use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub rps: u8,
    pub in_flight: u8,
    pub batch_size: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BatchOutcome {
    Continue { saved: usize },
    QueueEmpty { saved: usize },
    Stopped { saved: usize, reason: String },
}

pub fn validate_limits(rps: u8, in_flight: u8, batch_size: Option<usize>) -> Result<Limits> {
    ensure!((2..=10).contains(&rps), "RPS must be between 2 and 10");
    ensure!(
        (2..=20).contains(&in_flight),
        "In-flight slots must be between 2 and 20"
    );
    ensure!(
        in_flight <= 8 || rps == 10,
        "Using 9..=20 in-flight slots requires --rps 10"
    );
    let chosen = match batch_size {
        Some(value) => value,
        None if in_flight >= 6 => 100,
        None => 50,
    };
    let allowed = (1..=50).contains(&chosen)
        || (chosen == 100 && in_flight >= 6)
        || (chosen == 200 && in_flight == 20);
    ensure!(
        allowed,
        "Batch size must be 1..=50, 100 (with >=6 slots), or 200 (with 20 slots)"
    );
    Ok(Limits {
        rps,
        in_flight,
        batch_size: chosen,
    })
}

pub fn next_batch_size(
    batch_size: usize,
    max_pages: Option<usize>,
    collected: usize,
) -> Option<usize> {
    match max_pages {
        None => Some(batch_size),
        Some(limit) => {
            let remaining = limit.checked_sub(collected)?;
            if remaining == 0 {
                return None;
            }
            let target = remaining.min(batch_size);
            if target <= 50 || target == batch_size {
                Some(target)
            } else if target < 100 {
                Some(50)
            } else {
                Some(100)
            }
        }
    }
}

pub fn capture_filename(url: &str) -> String {
    format!(
        "track-batch-signed-{:x}.ndjson",
        Sha256::digest(url.as_bytes())
    )
}

pub fn restate_toml(data_dir: &Path, fabric: u16, admin: u16, ingress: u16) -> Result<String> {
    let ports = [fabric, admin, ingress];
    ensure!(
        ports.iter().all(|port| *port >= 1024),
        "Restate ports must be >= 1024"
    );
    let unique: BTreeSet<u16> = ports.into_iter().collect();
    ensure!(unique.len() == 3, "Restate ports must be distinct");
    let base = serde_json::to_string(data_dir)?;
    Ok(format!(
        r#"roles = ["http-ingress", "admin", "worker", "log-server", "metadata-server"]
node-name = "athletic-local"
cluster-name = "athletic-local"
auto-provision = true
default-num-partitions = 1
default-replication = 1
base-dir = {base}
listen-mode = "tcp"
bind-ip = "127.0.0.1"
bind-port = {fabric}
advertised-address = "http://127.0.0.1:{fabric}/"
shutdown-timeout = "10s"
disable-telemetry = true
rocksdb-total-memory-size = "256 MiB"
default-journal-retention = "30d"
default-idempotency-retention = "30d"
default-workflow-completion-retention = "30d"
log-format = "json"
log-disable-ansi-codes = true
[admin]
bind-port = {admin}
advertised-address = "http://127.0.0.1:{admin}/"
[admin.query-engine]
memory-size = "256 MiB"
[ingress]
bind-port = {ingress}
advertised-address = "http://127.0.0.1:{ingress}/"
[bifrost]
record-cache-memory-size = "128 MiB"
[worker.invoker]
memory-limit = "256 MiB"
[default-retry-policy]
max-attempts = 1
on-max-attempts = "pause"
"#
    ))
}

pub fn restate_candidates(
    explicit: Option<&Path>,
    home: Option<&Path>,
    path_var: Option<&OsStr>,
) -> Vec<PathBuf> {
    if let Some(binary) = explicit {
        return vec![binary.to_path_buf()];
    }
    let path_dirs: Vec<PathBuf> =
        path_var.map_or_else(Vec::new, |raw| std::env::split_paths(raw).collect());
    let mut candidates = Vec::new();
    for name in ["restate-server-1.7.10", "restate-server"] {
        if let Some(home_dir) = home {
            candidates.push(home_dir.join("bin").join(name));
        }
        for dir in &path_dirs {
            candidates.push(dir.join(name));
        }
    }
    candidates
}

pub fn classify_batch(value: &Value, requested: usize) -> Result<BatchOutcome> {
    let rows = value
        .as_array()
        .context("Restate collect response must be a JSON array")?;
    ensure!(
        (1..=requested).contains(&rows.len()),
        "Unexpected batch size {} (requested up to {requested})",
        rows.len()
    );
    let mut saved = 0_usize;
    for (index, item) in rows.iter().enumerate() {
        let phase = item
            .get("phase")
            .and_then(Value::as_str)
            .map_or("unknown", |text| text);
        match phase {
            "saved" => {
                saved = saved.saturating_add(1);
            }
            "empty" if index.checked_add(1) == Some(rows.len()) => {
                return Ok(BatchOutcome::QueueEmpty { saved });
            }
            "stopped" => {
                let reason = item
                    .get("reason")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .map_or("Access or rendering stop", |text| text)
                    .to_owned();
                return Ok(BatchOutcome::Stopped { saved, reason });
            }
            other => {
                bail!("Unexpected batch item phase '{other}' at index {index}");
            }
        }
    }
    ensure!(
        rows.len() == requested,
        "Incomplete saved batch ({} of {requested})",
        rows.len()
    );
    Ok(BatchOutcome::Continue { saved })
}

pub fn default_run_id(now: DateTime<Utc>, pid: u32) -> String {
    format!("athletic-{}-{pid}", now.format("%Y%m%dT%H%M%SZ"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn given_slot_and_rps_limits_when_validating_then_enforce_approved_bounds() -> Result<()> {
        let default_eight = validate_limits(10, 8, None)?;
        assert_eq!(default_eight.batch_size, 100);
        let default_four = validate_limits(6, 4, None)?;
        assert_eq!(default_four.batch_size, 50);
        assert_eq!(validate_limits(10, 20, Some(200))?.batch_size, 200);
        assert!(validate_limits(1, 4, None).is_err());
        assert!(validate_limits(11, 4, None).is_err());
        assert!(validate_limits(8, 12, None).is_err());
        assert!(validate_limits(10, 5, Some(100)).is_err());
        assert!(validate_limits(10, 8, Some(200)).is_err());
        Ok(())
    }

    #[test]
    fn given_remaining_page_budget_when_planning_next_batch_then_clamp_to_valid_sizes() {
        assert_eq!(next_batch_size(100, None, 300), Some(100));
        assert_eq!(next_batch_size(100, Some(120), 0), Some(100));
        assert_eq!(next_batch_size(100, Some(120), 100), Some(20));
        assert_eq!(next_batch_size(100, Some(175), 100), Some(50));
        assert_eq!(next_batch_size(100, Some(175), 150), Some(25));
        assert_eq!(next_batch_size(200, Some(150), 0), Some(100));
        assert_eq!(next_batch_size(100, Some(100), 100), None);
    }

    #[test]
    fn given_batch_receipts_when_classifying_then_detect_continue_empty_and_stopped() -> Result<()>
    {
        assert_eq!(
            classify_batch(&json!([{"phase": "saved"}, {"phase": "saved"}]), 2)?,
            BatchOutcome::Continue { saved: 2 }
        );
        assert_eq!(
            classify_batch(&json!([{"phase": "saved"}, {"phase": "empty"}]), 5)?,
            BatchOutcome::QueueEmpty { saved: 1 }
        );
        assert_eq!(
            classify_batch(
                &json!([{"phase": "saved"}, {"phase": "stopped", "reason": "HTTP 403"}]),
                5
            )?,
            BatchOutcome::Stopped {
                saved: 1,
                reason: "HTTP 403".to_owned(),
            }
        );
        assert!(classify_batch(&json!([]), 5).is_err());
        assert!(classify_batch(&json!([{"phase": "saved"}]), 5).is_err());
        Ok(())
    }

    #[test]
    fn given_restate_inputs_when_building_toml_then_reject_duplicate_or_privileged_ports()
    -> Result<()> {
        let toml = restate_toml(Path::new("/tmp/restate-data"), 25153, 29097, 28097)?;
        assert!(toml.contains("bind-port = 25153"));
        assert!(toml.contains("bind-port = 29097"));
        assert!(toml.contains("bind-port = 28097"));
        assert!(restate_toml(Path::new("/tmp/d"), 80, 29097, 28097).is_err());
        assert!(restate_toml(Path::new("/tmp/d"), 25153, 25153, 28097).is_err());
        Ok(())
    }

    #[test]
    fn given_url_when_computing_capture_filename_then_match_sha256_ndjson_convention() {
        assert_eq!(
            capture_filename(
                "https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=79"
            ),
            "track-batch-signed-4c226b8c19a271446a7aa82d6e7326ca8092a8e1c09a9b3af82193806cd8b760.ndjson"
        );
    }
}
