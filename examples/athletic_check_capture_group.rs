use anyhow::{Context, Result};
use std::path::PathBuf;
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    dotenvy::from_path(args.next().context("Local settings required")?)
        .map_err(|_| anyhow::anyhow!("Invalid settings"))?;
    let dir = PathBuf::from(args.next().context("Capture directory required")?);
    let report =
        track_scrapper_v2::native_ops::slate::athletic::browser::recovery::reconcile(&dir, false)
            .await?;
    println!("{report}");
    Ok(())
}
