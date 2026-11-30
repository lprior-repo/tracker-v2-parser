use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use futures::{TryStreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    acquisition::{AcquisitionPolicy, PreservedStop},
    config::Config,
    database::Database,
    model::Source,
    scope::LOWER_48,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateAccessStop {
    pub state: String,
    pub origin: String,
    pub checkpoint: i64,
    pub status: u16,
}

#[derive(sqlx::FromRow)]
struct SavedStop {
    id: i64,
    url: String,
    attempts: i32,
    cursor: Value,
    last_error: Option<String>,
    no_remote_evidence: bool,
    wire_status: Option<i32>,
}

impl SavedStop {
    fn origin(&self) -> Option<&str> {
        self.cursor.get("access_stop_url").and_then(Value::as_str)
    }

    fn state_access_stop(&self, source: Source) -> Result<Option<StateAccessStop>> {
        let Some(status) = self.wire_status.map(u16::try_from).transpose()? else {
            return Ok(None);
        };
        let Some(origin) = self.origin() else {
            return Ok(None);
        };
        let Some(label) = origin
            .strip_prefix("https://")
            .and_then(|host| host.strip_suffix(".milesplit.com"))
        else {
            return Ok(None);
        };
        let state = label.to_ascii_uppercase();
        if source != Source::MileSplit
            || label.len() != 2
            || !label.bytes().all(|byte| byte.is_ascii_lowercase())
            || !LOWER_48.contains(&state.as_str())
        {
            return Ok(None);
        }
        Ok(Some(StateAccessStop {
            state,
            origin: origin.to_owned(),
            checkpoint: self.id,
            status,
        }))
    }

    async fn requires_review(
        &self,
        database: &Database,
        config: &Config,
        source: Source,
    ) -> Result<()> {
        let scoped = matches!(config.acquisition, AcquisitionPolicy::PublicResults { .. })
            && self.no_remote_evidence
            && crate::database::local_access_stop::permits_derived(
                database.pool(),
                self.id,
                &self.url,
            )
            .await?;
        ensure!(
            scoped
                || config.acquisition.permits_evidenced_stop(&PreservedStop {
                    source,
                    address: &self.url,
                    attempts: self.attempts,
                    cursor: &self.cursor,
                    detail: self.last_error.as_deref(),
                    no_remote_evidence: self.no_remote_evidence,
                })?,
            "{} has a blocked page requiring human review: checkpoint {}, URL {}",
            source.as_str(),
            self.id,
            self.url,
        );
        Ok(())
    }
}

pub async fn check_stops(database: &Database, config: &Config) -> Result<Vec<StateAccessStop>> {
    stream::iter(
        config
            .enabled_sources()
            .into_iter()
            .map(Ok::<_, anyhow::Error>),
    )
    .try_fold(Vec::new(), |mut reports, source| async move {
        let stops = saved_stops(database, config, source).await?;
        let confirmed = stops
            .iter()
            .try_fold(BTreeMap::new(), |mut confirmed, stop| {
                if let Some(report) = stop.state_access_stop(source)? {
                    confirmed.entry(report.origin.clone()).or_insert(report);
                }
                Ok::<_, anyhow::Error>(confirmed)
            })?;
        stream::iter(stops.iter().map(Ok::<_, anyhow::Error>))
            .try_for_each(|stop| {
                let confirmed = &confirmed;
                async move {
                    if stop
                        .origin()
                        .is_some_and(|origin| confirmed.contains_key(origin))
                    {
                        return Ok(());
                    }
                    stop.requires_review(database, config, source).await
                }
            })
            .await?;
        reports.extend(
            confirmed
                .into_values()
                .filter(|stop| config.states.contains(&stop.state)),
        );
        Ok(reports)
    })
    .await
}

async fn saved_stops(
    database: &Database,
    config: &Config,
    source: Source,
) -> Result<Vec<SavedStop>> {
    let stops = sqlx::query_as::<_, SavedStop>(include_str!("access_stops.sql"))
        .bind(source.as_str())
        .bind(config.acquisition.continue_on_state_access_stop())
        .fetch_all(database.pool())
        .await
        .context("checking source access stops")?;
    ensure!(
        stops.len() <= 1000,
        "too many source stops; human review required"
    );
    Ok(stops)
}
