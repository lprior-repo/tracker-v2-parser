use anyhow::Result;

use crate::{config::Config, database::Database};

mod access_stops;

pub use access_stops::StateAccessStop;
pub(crate) use access_stops::check_stops;

pub async fn bootstrap(database: &Database, config: &Config) -> Result<()> {
    check_stops(database, config).await?;
    if !config.acquisition.profile_coverage_only() {
        database
            .enqueue(&super::Runner::discover_targets(config)?, false)
            .await?;
    }
    if config.acquisition.includes_contacts() && !config.acquisition.profile_coverage_only() {
        database
            .backfill_contacts(&config.states, &config.enabled_sources(), config.season)
            .await?;
    }
    Ok(())
}
