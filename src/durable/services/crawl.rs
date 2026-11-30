use std::time::Duration;

mod preparation;

use futures::{TryStreamExt, stream};
use restate_sdk::prelude::*;

use super::{
    AthleticCrawl, AthleticOperationsClient, AthleticPageClient, PageExecution,
    pipeline::SelectionStop,
};
use crate::durable::{
    effects,
    model::{self, BatchProgress, CrawlPhase, CrawlReport, CrawlRequest, QueueState},
    operations::{OperationRequest, OperationResult, OperationSpec},
    page,
};

#[restate_sdk::workflow(
    workflow_completion_retention = "180 days",
    idempotency_retention = "90 days",
    journal_retention = "90 days",
    invocation_retry_policy(
        initial_interval = "1s",
        factor = 2.0,
        max_interval = "5m",
        max_attempts = 10000,
        on_max_attempts = "pause"
    )
)]
impl AthleticCrawl {
    #[handler]
    async fn run(
        &self,
        ctx: WorkflowContext<'_>,
        Json(request): Json<CrawlRequest>,
    ) -> HandlerResult<Json<CrawlReport>> {
        let now = effects::now!(&ctx)?;
        request
            .validate(now.min(request.deadline_ms()))
            .terminal()?;
        if ctx.key() != request.workflow_key() {
            return Err(TerminalError::new("workflow key does not match crawl binding").into());
        }
        if now >= request.deadline_ms() {
            let report = CrawlReport {
                generation: request.generation().to_owned(),
                batch: request.batch(),
                phase: request.phase(),
                progress: BatchProgress::default(),
                export: None,
                export_error: None,
                continuation: None,
                state_access_stops: Vec::new(),
                stopped_reason: Some(
                    "durable crawl deadline reached; retained checkpoints are resumable".into(),
                ),
            };
            ctx.set("report", Json(report.clone()));
            return Ok(Json(report));
        }
        effects::record!(&ctx, "bootstrap-discovery-and-contact-queue", || {
            preparation::run(&self.runtime.database, &request)
        })?;
        let progress = if request.phase() == CrawlPhase::ContactRefresh {
            let operation = OperationRequest {
                operation_id: format!("{}-wiaa", request.workflow_key()),
                spec: wiaa_spec(&request),
            };
            ctx.service_client::<AthleticOperationsClient>()
                .execute(Json(operation))
                .idempotency_key(format!("{}-wiaa", request.workflow_key()))
                .call()
                .await?;
            BatchProgress {
                queue: QueueState::NoEligiblePage,
                ..BatchProgress::default()
            }
        } else {
            self.batch(&ctx, &request).await?
        };
        let operation = OperationRequest {
            operation_id: format!("{}-export", request.workflow_key()),
            spec: OperationSpec::Export {
                config: request.config().clone(),
            },
        };
        let export = ctx
            .service_client::<AthleticOperationsClient>()
            .execute(Json(operation))
            .idempotency_key(format!("{}-export", request.workflow_key()))
            .call()
            .await;
        self.finish_batch(&ctx, &request, progress, export).await
    }

    #[handler]
    async fn status(
        &self,
        ctx: SharedWorkflowContext<'_>,
    ) -> HandlerResult<Json<Option<CrawlReport>>> {
        Ok(Json(
            ctx.get::<Json<CrawlReport>>("report")
                .await?
                .map(|Json(value)| value),
        ))
    }

    async fn finish_batch(
        &self,
        ctx: &WorkflowContext<'_>,
        request: &CrawlRequest,
        progress: BatchProgress,
        export: Result<Json<OperationResult>, TerminalError>,
    ) -> HandlerResult<Json<CrawlReport>> {
        let skip_state_stops = request.config().acquisition.continue_on_state_access_stop();
        let (export, export_error) = match export {
            Ok(Json(export)) => (Some(export), None),
            Err(error) if skip_state_stops => (None, Some(error.to_string())),
            Err(error) => return Err(error.into()),
        };
        let now = effects::now!(ctx)?;
        let scope = request.page_scope().terminal()?;
        let state_access_stops = if skip_state_stops {
            effects::record!(ctx, "read-state-access-stops", || {
                crate::runner::durable::check_stops(&self.runtime.database, request.config())
            })?
        } else {
            Vec::new()
        };
        let stopped_states: Vec<&str> = state_access_stops
            .iter()
            .map(|stop| stop.state.as_str())
            .collect();
        let due = effects::record!(ctx, "read-durable-cooldown", || self
            .runtime
            .database
            .durable_due_outside_states(&scope.run_generation, &stopped_states))?;
        let phase = next_phase(request, &progress, due);
        let mut report = CrawlReport {
            generation: request.generation().to_owned(),
            batch: request.batch(),
            phase,
            progress,
            export,
            export_error,
            continuation: None,
            stopped_reason: None,
            state_access_stops,
        };
        if now >= request.deadline_ms() {
            report.stopped_reason =
                Some("durable crawl deadline reached; retained checkpoints are resumable".into());
        } else if request.is_last_batch() {
            report.stopped_reason = Some(model::BATCH_LIMIT_REACHED.into());
        } else if phase == CrawlPhase::Complete {
            report.stopped_reason = Some(if report.state_access_stops.is_empty() {
                "no eligible or deferred pages remain in configured scope".into()
            } else {
                "eligible work exhausted; access-stopped states remain flagged for review".into()
            });
        } else {
            let next = request.next(phase).terminal()?.upgraded_scheduler();
            let delay = if report.progress.queue == QueueState::NoEligiblePage
                && phase == request.phase()
            {
                model::delay_until(now, due.unwrap_or_else(|| now.saturating_add(30_000)))
                    .terminal()?
            } else {
                Duration::ZERO
            };
            let key = next.workflow_key();
            ctx.workflow_client::<AthleticCrawlClient>(&key)
                .run(Json(next))
                .send_after(delay)
                .await?;
            report.continuation = Some(key);
        }
        ctx.set("report", Json(report.clone()));
        Ok(Json(report))
    }

    async fn batch(
        &self,
        ctx: &WorkflowContext<'_>,
        request: &CrawlRequest,
    ) -> HandlerResult<BatchProgress> {
        if request.config().limits.concurrency > 1 {
            return if request.scheduler_version().is_some() {
                self.rolling_pipeline(ctx, request).await
            } else {
                self.pipeline(ctx, request).await
            };
        }
        let scope = request.page_scope().terminal()?;
        let (progress, _) =
            stream::iter((0..request.config().limits.max_pages).map(Ok::<_, HandlerError>))
                .try_fold(
                    (BatchProgress::default(), SelectionStop::Open),
                    |(mut progress, stopped), index| {
                        let scope = &scope;
                        async move {
                            if stopped != SelectionStop::Open {
                                return Ok((progress, stopped));
                            }
                            let now = effects::now!(ctx)?;
                            let scheduling = page::Scheduling::for_batch_turn(
                                request.config(),
                                request.batch(),
                                index,
                            )
                            .terminal()?;
                            let selected =
                                effects::record!(ctx, &format!("select-page-{index:06}"), || {
                                    page::select_step_with_extension(
                                        &self.runtime.database,
                                        request.config(),
                                        scope,
                                        now,
                                        &[],
                                        scheduling,
                                        request.deadline_extension(),
                                    )
                                })?;
                            let page = match selected {
                                page::SelectionStep::Page(page) => *page,
                                page::SelectionStep::Empty => {
                                    progress.queue = QueueState::NoEligiblePage;
                                    return Ok((progress, SelectionStop::Empty));
                                }
                                page::SelectionStep::PolicyAdvanced => {
                                    return Ok((progress, SelectionStop::Open));
                                }
                                page::SelectionStep::DeadlineReached => {
                                    return Ok((progress, SelectionStop::DeadlineReached));
                                }
                            };
                            let id = page.binding.page_id();
                            let Json(outcome) = ctx
                                .service_client::<AthleticPageClient>()
                                .handle(Json(PageExecution {
                                    request: page,
                                    config: request.config().clone(),
                                    scheduler_version: request.scheduler_version(),
                                }))
                                .idempotency_key(format!(
                                    "{}-page-{index:06}",
                                    request.workflow_key()
                                ))
                                .call()
                                .await?;
                            progress
                                .record(id, &outcome)
                                .map(|progress| (progress, SelectionStop::Open))
                                .map_err(HandlerError::from)
                        }
                    },
                )
                .await?;
        Ok(progress)
    }
}

fn next_phase(request: &CrawlRequest, progress: &BatchProgress, due: Option<i64>) -> CrawlPhase {
    if progress.queue == QueueState::Processing
        || (due.is_some()
            && !(request.phase() == CrawlPhase::SchoolChains
                && request.config().acquisition.profile_coverage_only()))
    {
        return request.phase();
    }
    match request.phase() {
        CrawlPhase::SchoolChains
            if request.config().states.iter().any(|state| state == "WI")
                && request.config().acquisition.includes_contacts() =>
        {
            CrawlPhase::ContactRefresh
        }
        CrawlPhase::SchoolChains | CrawlPhase::ContactRefresh => CrawlPhase::PublicResults,
        CrawlPhase::PublicResults | CrawlPhase::Complete => CrawlPhase::Complete,
    }
}

fn wiaa_spec(request: &CrawlRequest) -> OperationSpec {
    if request.config().run.is_some() {
        OperationSpec::WiaaDirectoryRun {
            config: request.config().clone(),
            deadline_ms: request.deadline_ms(),
            cooldown_ms: request.cooldown_ms(),
        }
    } else {
        OperationSpec::WiaaDirectory {
            config: request.config().clone(),
        }
    }
}

#[cfg(test)]
mod tests;
