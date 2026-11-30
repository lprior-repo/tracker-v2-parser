use anyhow::{Context, Result};
use chrono::Utc;

use crate::{
    config::Config,
    database::Database,
    durable::{
        model::page_config_digest,
        pacing::test_support::with_database,
        page::{self, FailureClass, FailureRecord, PageOutcome, PageScope, ReservationDecision},
    },
    model::{PageContext, PageKind, Source, Target},
};

const CONFIG: &str = "states=['MN','MI']\ngraduation_years=[2028]\n\
    [sources.athleticnet]\nenabled=false\n\
    [sources.milesplit]\ntransport='http'\n\
    [acquisition]\nmode='public_results'\n";
const DENIED_ORIGIN: &str = "https://mn.milesplit.com";

fn meet(state: &str, id: u32) -> Target {
    Target::get(
        Source::MileSplit,
        PageKind::Meet,
        format!(
            "https://{}.milesplit.com/meets/{id}/results",
            state.to_ascii_lowercase()
        ),
        PageContext {
            state: Some(state.into()),
            ..PageContext::default()
        },
    )
}

#[tokio::test]
async fn recorded_state_denial_flags_checkpoint_and_continues_other_states() -> Result<()> {
    with_database(|pool| Box::pin(async move {
        let database = Database::durable_test_database(pool.clone());
        let config = Config::parse(&format!("{CONFIG}continue_on_state_access_stop=true\n"))?;
        let now = Utc::now().timestamp_millis();
        let scope = PageScope {
            inherited_retry_campaigns: Vec::new(),
            run_generation: "state-denial-proof".into(),
            config_sha256: page_config_digest(&config)?,
            deadline_ms: now + 3_600_000,
            cooldown_ms: 60_000,
        };
        let denied = meet("MN", 10);
        database.enqueue(std::slice::from_ref(&denied), false).await?;
        let request = page::select(&database, &config, &scope, now).await?.context("Minnesota meet candidate")?;
        assert_eq!(request.target.url, denied.url);
        let ReservationDecision::Reserved { reservation } = page::reserve_configured(&database, &config, &request, now).await? else {
            anyhow::bail!("Minnesota meet reservation absent");
        };
        sqlx::query("INSERT INTO durable_wire_requests (wire_id,operation_id,attempt_id,request_sha256,occurrence,source,origin,method,state,status,finished_at) VALUES (repeat('a',64),$1,$2,repeat('b',64),1,'milesplit',$3,'GET','headers',403,now())")
            .bind(request.binding.operation_id()).bind(&reservation.attempt_id).bind(DENIED_ORIGIN).execute(pool).await?;
        let outcome = database.durable_fail(&reservation, FailureRecord {
            class: FailureClass::Blocked,
            detail: "HTTP 403 access denied",
            capture: None,
            stopped_origin: Some(DENIED_ORIGIN),
            observed_at_ms: now,
        }).await?;
        assert!(matches!(outcome, PageOutcome::Blocked { .. }));
        let older_stop = meet("MN", 9);
        database.enqueue(std::slice::from_ref(&older_stop), false).await?;
        sqlx::query("UPDATE scrape_pages SET status='blocked',attempts=1,last_error='source access stopped at https://mn.milesplit.com (HTTP None); human review required',cursor=jsonb_set(cursor,'{access_stop_url}',to_jsonb($2::text)) WHERE url=$1")
            .bind(&older_stop.url).bind(DENIED_ORIGIN).execute(pool).await?;
        let skipped = meet("MN", 11);
        let eligible = meet("MI", 12);
        database.enqueue(&[skipped.clone(), eligible.clone()], false).await?;

        let selected = page::select(&database, &config, &scope, now).await?.context("Michigan meet candidate")?;
        assert_eq!(selected.target.url, eligible.url);
        let stops = crate::runner::durable::check_stops(&database, &config).await?;
        let [stop] = stops.as_slice() else { anyhow::bail!("expected one state access stop"); };
        assert_eq!((stop.state.as_str(), stop.origin.as_str(), stop.status, stop.checkpoint), ("MN", DENIED_ORIGIN, 403, request.binding.page_id()));
        let rows: Vec<(String, i32)> = sqlx::query_as("SELECT status,attempts FROM scrape_pages WHERE url=ANY($1::text[]) ORDER BY id")
            .bind([denied.url.as_str(), skipped.url.as_str()]).fetch_all(pool).await?;
        assert_eq!(rows, [("blocked".into(), 1), ("pending".into(), 0)]);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM durable_wire_requests").fetch_one(pool).await?, 1);

        let legacy = Config::parse(CONFIG)?;
        let error = crate::runner::durable::check_stops(&database, &legacy).await.expect_err("legacy policy still stops the provider");
        assert!(error.to_string().contains(&denied.url));

        let shared = Target::get(Source::MileSplit, PageKind::Meet, "https://www.milesplit.com/meets/13/results".into(), PageContext::default());
        database.enqueue(std::slice::from_ref(&shared), false).await?;
        sqlx::query("UPDATE scrape_pages SET status='blocked',attempts=1,last_error='unspecified access denied',cursor=jsonb_set(cursor,'{access_stop_url}',to_jsonb('https://www.milesplit.com'::text)) WHERE url=$1")
            .bind(&shared.url).execute(pool).await?;
        let error = crate::runner::durable::check_stops(&database, &config).await.expect_err("the shared origin remains a provider stop");
        assert!(error.to_string().contains(&shared.url));

        Ok(())
    })).await
}

#[tokio::test]
async fn deferred_page_in_a_stopped_state_does_not_schedule_a_cooldown() -> Result<()> {
    with_database(|pool| {
        Box::pin(async move {
            let database = Database::durable_test_database(pool.clone());
            let config = Config::parse(&format!("{CONFIG}continue_on_state_access_stop=true\n"))?;
            let now = Utc::now().timestamp_millis();
            let scope = PageScope {
                inherited_retry_campaigns: Vec::new(),
                run_generation: "state-denial-cooldown".into(),
                config_sha256: page_config_digest(&config)?,
                deadline_ms: now + 3_600_000,
                cooldown_ms: 60_000,
            };
            database.enqueue(&[meet("MN", 14)], false).await?;
            let request = page::select(&database, &config, &scope, now)
                .await?
                .context("Minnesota meet candidate")?;
            let ReservationDecision::Reserved { reservation } =
                page::reserve_configured(&database, &config, &request, now).await?
            else {
                anyhow::bail!("Minnesota meet reservation absent");
            };
            let PageOutcome::Deferred { retry_at_ms, .. } = database
                .durable_fail(
                    &reservation,
                    FailureRecord {
                        class: FailureClass::Transient,
                        detail: "fixture connection timed out",
                        capture: None,
                        stopped_origin: None,
                        observed_at_ms: now,
                    },
                )
                .await?
            else {
                anyhow::bail!("expected a deferred checkpoint");
            };

            let generation = &scope.run_generation;
            assert_eq!(database.durable_due(generation).await?, Some(retry_at_ms));
            assert_eq!(
                database
                    .durable_due_outside_states(generation, &["MN"])
                    .await?,
                None
            );
            assert_eq!(
                database
                    .durable_due_outside_states(generation, &["MI"])
                    .await?,
                Some(retry_at_ms)
            );
            Ok(())
        })
    })
    .await
}
