use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use knik_ai::{AiClient, ClientSettings};
use knik_core::config::Config;
use knik_core::db::{DbResult, Schedule, executions, schedules, workflows};
use knik_core::timezone::Zone;
use serde_json::{Map, Value};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::{WorkflowError, engine, schedule_parser, workflow_service};

/// How long `stop()` waits for the poll in progress, and then for the cancelled runs to record their executions.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// Builds the client an AI node runs on; the flag asks for one with tools.
pub type AiClientFactory = Arc<dyn Fn(ClientSettings, bool) -> BoxFuture<'static, Arc<AiClient>> + Send + Sync>;

/// Runs workflows on demand and, while started, from their schedules.
pub struct Scheduler {
    ai_client_factory: AiClientFactory,
    config: Arc<Config>,
    /// One permit per scheduled run that may be in flight.
    run_slots: Arc<Semaphore>,
    polling: Mutex<Option<Polling>>,
}

/// What `start()` started.
struct Polling {
    task: JoinHandle<()>,
    signals: Signals,
}

#[derive(Clone, Default)]
struct Signals {
    /// No more polls and no more claims.
    stop: CancellationToken,
    cancel_runs: CancellationToken,
    runs: TaskTracker,
}

impl Scheduler {
    pub fn new(ai_client_factory: AiClientFactory) -> Arc<Self> {
        let config = Config::current();
        let slots = usize::try_from(config.scheduler_max_concurrent).unwrap_or(1).clamp(1, Semaphore::MAX_PERMITS);
        Arc::new(Scheduler {
            ai_client_factory,
            config,
            run_slots: Arc::new(Semaphore::new(slots)),
            polling: Mutex::default(),
        })
    }

    /// Execute a workflow now and return its node outputs. The run goes on when the caller stops waiting for it.
    pub async fn run(
        &self,
        workflow_id: &str,
        inputs: Map<String, Value>,
    ) -> Result<Map<String, Value>, WorkflowError> {
        tracing::info!("Manual execution triggered for workflow: {workflow_id}");
        let workflow = workflow_service::get(workflow_id).await?.ok_or_else(|| WorkflowError::NotFound {
            message: format!("Workflow {workflow_id} not found."),
            extra: Map::from_iter([("workflow_id".to_string(), workflow_id.into())]),
        })?;
        let factory = self.ai_client_factory.clone();
        // A task of its own, so that a caller that goes away cannot leave the execution 'running' for ever.
        let run =
            tokio::spawn(async move { engine::execute(&workflow, inputs, &factory, &CancellationToken::new()).await });
        run.await.unwrap_or_else(|e| Err(WorkflowError::Failed(e.to_string())))
    }

    /// Start polling for due schedules; does nothing while already started.
    pub fn start(self: &Arc<Self>) {
        let mut polling = self.polling.lock().unwrap_or_else(PoisonError::into_inner);
        if polling.is_some() {
            return;
        }
        tracing::info!("Starting CronScheduler background loop...");
        let signals = Signals::default();
        let task = tokio::spawn(self.clone().poll_loop(signals.clone()));
        *polling = Some(Polling { task, signals });
    }

    /// Stop polling and cancel the scheduled runs in flight, recording them as failed.
    ///
    /// Each wait is bounded, so an unreachable database cannot hold up shutdown.
    pub async fn stop(&self) {
        let polling = self.polling.lock().unwrap_or_else(PoisonError::into_inner).take();
        let Some(Polling { mut task, signals }) = polling else { return };
        tracing::info!("Stopping CronScheduler background loop...");
        signals.stop.cancel();
        // The poll in progress ends by itself: aborting it could lose an occurrence it has claimed but not started.
        if timeout(STOP_TIMEOUT, &mut task).await.is_err() {
            task.abort();
        }
        signals.cancel_runs.cancel();
        signals.runs.close();
        if timeout(STOP_TIMEOUT, signals.runs.wait()).await.is_err() {
            tracing::warn!(
                "CronScheduler: {} cancelled run(s) still not recorded after {}s",
                signals.runs.len(),
                STOP_TIMEOUT.as_secs()
            );
        }
    }

    async fn poll_loop(self: Arc<Self>, signals: Signals) {
        let interval = self.config.scheduler_check_interval.max(1) as u64;
        let heartbeat_every = (60 / interval).max(1);
        let mut recovered = false;
        let mut unavailable = false;
        for poll in 1u64.. {
            match self.poll(&mut recovered, &signals).await {
                Ok(active) => {
                    if unavailable {
                        unavailable = false;
                        tracing::info!("CronScheduler: Postgres is reachable again, resuming schedules");
                    }
                    if poll.is_multiple_of(heartbeat_every) {
                        tracing::info!("CronScheduler heartbeat: {active} active schedules polling...");
                    }
                }
                // Logged once per outage; the pool reconnects by itself when Postgres is back.
                Err(e) if e.is_outage() => {
                    if !unavailable {
                        unavailable = true;
                        tracing::warn!("CronScheduler: schedules paused, {e}");
                    }
                }
                Err(e) => tracing::error!("CronScheduler loop error: {e}"),
            }
            if timeout(Duration::from_secs(interval), signals.stop.cancelled()).await.is_ok() {
                return;
            }
        }
    }

    /// Start the runs that are due; returns how many schedules are enabled.
    async fn poll(&self, recovered: &mut bool, signals: &Signals) -> DbResult<usize> {
        if !*recovered {
            self.fail_abandoned_executions().await?;
            *recovered = true;
        }
        let schedules = schedules::list(true).await?;
        self.start_due(&schedules, signals).await;
        Ok(schedules.len())
    }

    /// Mark failed the executions a stopped worker left 'running'.
    ///
    /// Only old ones: the backend records its manual runs as 'running' too, and one may still be in progress.
    async fn fail_abandoned_executions(&self) -> DbResult<()> {
        let stale_after = self.config.scheduler_stale_execution_seconds;
        let error = format!("Abandoned: still running at worker startup, more than {stale_after}s after it started");
        match executions::fail_stale(stale_after, &error).await {
            Ok(0) => {}
            Ok(count) => tracing::warn!("CronScheduler: marked {count} abandoned execution(s) failed"),
            Err(e) if e.is_outage() => return Err(e),
            Err(e) => tracing::error!("CronScheduler: could not fail abandoned executions: {e}"),
        }
        Ok(())
    }

    /// Start the schedules that are due, each due occurrence once however many workers poll.
    async fn start_due(&self, schedules: &[Schedule], signals: &Signals) {
        let now = Utc::now();
        for schedule in schedules {
            let Some(due_at) = schedule.next_run_at.filter(|due_at| schedule.enabled && *due_at <= now) else {
                continue;
            };
            // Once stopping, the rest stay due for the next start.
            if signals.stop.is_cancelled() {
                break;
            }
            // What this worker has no slot for stays due too: for a worker that has one, or for a later poll.
            let Ok(slot) = self.run_slots.clone().try_acquire_owned() else {
                tracing::debug!("CronScheduler: every run slot is busy, leaving the remaining due schedules unclaimed");
                break;
            };
            if let Err(e) = self.start_run(schedule, due_at, now, slot, signals).await {
                tracing::error!("Error processing schedule {}: {e}", schedule.id);
            }
        }
    }

    /// Claim the occurrence due at `due_at` and, if this worker got it, run the workflow in the background.
    async fn start_run(
        &self,
        schedule: &Schedule,
        due_at: DateTime<Utc>,
        now: DateTime<Utc>,
        slot: OwnedSemaphorePermit,
        signals: &Signals,
    ) -> anyhow::Result<()> {
        let next_run = match schedule.recurrence_seconds {
            None | Some(0) => None,
            Some(seconds) => {
                let zone = Zone::parse(&schedule.timezone).map_err(anyhow::Error::msg)?;
                let description = schedule.schedule_description.as_deref().unwrap_or_default();
                Some(schedule_parser::next_run(description, due_at, seconds, zone, now).map_err(anyhow::Error::msg)?)
            }
        };
        if schedules::claim_due_run(schedule.id, due_at, next_run).await?.is_none() {
            tracing::debug!("Schedule ID {}: the run due at {due_at} was already claimed", schedule.id);
            return Ok(());
        }

        let (id, workflow_id) = (schedule.id, schedule.target_workflow_id.clone());
        tracing::info!("Schedule ID {id} triggered at {due_at}. Executing Target Workflow ID {workflow_id}");
        match next_run {
            Some(next_run) => tracing::info!("Schedule ID {id} next run: {next_run}"),
            None => tracing::info!("Schedule ID {id} was a one-shot schedule and is now disabled"),
        }
        let (factory, cancel) = (self.ai_client_factory.clone(), signals.cancel_runs.clone());
        signals.runs.spawn(async move {
            let _slot = slot;
            run_scheduled(&workflow_id, &factory, &cancel).await;
        });
        Ok(())
    }
}

async fn run_scheduled(workflow_id: &str, factory: &AiClientFactory, cancel: &CancellationToken) {
    let workflow = match workflows::get(workflow_id).await {
        Ok(Some(workflow)) => workflow,
        Ok(None) => return tracing::error!("Scheduled Workflow {workflow_id} not found locally."),
        Err(e) => return tracing::error!("Workflow {workflow_id} failed from Cron Trigger: {e}"),
    };
    tracing::info!("Triggering Workflow from Cron: {}", workflow.name);
    match engine::execute(&workflow, Map::new(), factory, cancel).await {
        Ok(_) => {}
        Err(_) if cancel.is_cancelled() => tracing::warn!("Scheduled run of workflow {workflow_id} cancelled"),
        Err(e) => tracing::error!("Workflow {workflow_id} failed from Cron Trigger: {e}"),
    }
}
