use std::path::Path;

use anyhow::{Context, Result, ensure};

pub mod durable;
mod replay;

use crate::{config::Config, database::Database, model::Target, sources};
use replay::replay_page;

#[derive(Default)]
pub struct Runner;

impl Runner {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    pub async fn replay(
        &self,
        config: &Config,
        database_url: &str,
        input: &Path,
        target: Target,
        evidence_root: &Path,
    ) -> Result<()> {
        let mut config = config.clone();
        config.validate()?;
        ensure!(
            evidence_root.is_absolute(),
            "offline evidence root must be absolute"
        );
        let database = Database::connect(database_url).await?;
        let result = self
            .replay_locked(&database, &config, input, target, evidence_root)
            .await;
        database.close().await;
        result
    }

    async fn replay_locked(
        &self,
        database: &Database,
        config: &Config,
        input: &Path,
        target: Target,
        evidence_root: &Path,
    ) -> Result<()> {
        let mut connection = database
            .pool()
            .acquire()
            .await
            .context("acquiring scraper lock connection")?;
        let locked: bool = sqlx::query_scalar(
            "SELECT pg_try_advisory_lock(hashtext(current_schema()), 194832741)",
        )
        .fetch_one(&mut *connection)
        .await
        .context("acquiring scraper advisory lock")?;
        ensure!(locked, "another scraper owns the acquisition session");
        let result = replay_page(database, config, input, target, evidence_root).await;
        let unlock: Result<bool> =
            sqlx::query_scalar("SELECT pg_advisory_unlock(hashtext(current_schema()), 194832741)")
                .fetch_one(&mut *connection)
                .await
                .context("releasing scraper advisory lock");
        finish_lock(result, unlock)
    }

    pub async fn export(&self, config: &Config, output: &Path, database_url: &str) -> Result<()> {
        let mut config = config.clone();
        config.validate()?;
        let database = Database::connect_for_export(database_url).await?;
        let result = export_records(&database, &config, output).await;
        database.close().await;
        result
    }

    fn discover_targets(config: &Config) -> Result<Vec<Target>> {
        let targets = config.enabled_sources().into_iter().try_fold(
            Vec::new(),
            |mut targets, source| -> Result<_> {
                let seasons = if config.athletic_seasons.is_empty() {
                    std::slice::from_ref(&config.season)
                } else {
                    config.athletic_seasons.as_slice()
                };
                for &season in seasons {
                    targets.extend(sources::seeds(source, &config.states, season)?);
                }
                Ok(targets)
            },
        )?;
        ensure!(
            !targets.is_empty(),
            "no source targets discovered from configuration"
        );
        Ok(targets)
    }
}

async fn export_records(database: &Database, config: &Config, output: &Path) -> Result<()> {
    database
        .write_export_with_review(
            output,
            &crate::export::ExportOptions {
                states: config.states.clone(),
                graduation_years: config.graduation_years.clone(),
                rows_per_file: config.export.rows_per_file,
                per_athlete_sheets: config.export.per_athlete_sheets,
            },
            config.export.layout,
            config.export.review_sheet,
        )
        .await?;
    Ok(())
}

fn finish_lock(result: Result<()>, unlock: Result<bool>) -> Result<()> {
    let cleanup = unlock.and_then(|released| {
        ensure!(
            released,
            "scraper advisory lock was not held during cleanup"
        );
        Ok(())
    });
    combine(result, cleanup)
}

fn combine(result: Result<()>, cleanup: Result<()>) -> Result<()> {
    match (result, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Err(error), Err(cleanup)) => {
            Err(error.context(format!("cleanup also failed: {cleanup:#}")))
        }
    }
}

#[cfg(test)]
mod athletic_season_tests {
    use super::*;
    #[test]
    fn given_an_inventory_scope_when_discovering_then_both_track_seasons_are_seeded_for_each_year()
    -> Result<()> {
        let cfg = Config::parse(include_str!("../config/runs/slate-athletic-2028.toml"))?;
        let seeds = Runner::discover_targets(&cfg)?;
        for year in [2025, 2026] {
            for indoor in [true, false] {
                let found = seeds
                    .iter()
                    .filter(|t| {
                        t.url.contains(&format!("seasonId={year}&"))
                            && t.url.ends_with(&format!("indoor={indoor}"))
                    })
                    .count();
                assert_eq!(found, 1);
            }
        }
        Ok(())
    }
}
