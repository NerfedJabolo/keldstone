//! Bounded in-memory job backend used for single-process applications and tests.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::backend::{
    BackendFuture, ClaimRequest, ClaimedJob, FailRequest, JobBackend, NewJob, terminal_status,
};
use crate::error::JobError;
use crate::limits::rate_count_in_window;
use crate::util::{now_millis_with, time_from_millis};
use crate::wakeup::{WakeupHub, WakeupSubscription};
use crate::{JobFilter, JobId, JobStatus, JobSummary};
use keldstone_clock::Clock;

#[derive(Clone)]
pub(crate) struct MemoryBackend {
    state: Arc<Mutex<State>>,
    clock: Arc<dyn Clock>,
    wakeup: WakeupHub,
}

#[derive(Default)]
struct State {
    jobs: HashMap<String, StoredJob>,
    rate_windows: HashMap<String, RateWindowState>,
}

#[derive(Debug, Clone, Copy)]
struct RateWindowState {
    window_start_ms: i64,
    window_ms: i64,
    count: i64,
}

#[derive(Debug, Clone)]
struct StoredJob {
    id: String,
    name: String,
    queue: String,
    payload: String,
    trace_parent: Option<String>,
    trace_state: Option<String>,
    priority: i32,
    status: JobStatus,
    run_at_ms: i64,
    attempts: u32,
    max_attempts: u32,
    retry_backoff_ms: i64,
    timeout_ms: Option<i64>,
    unique_key: Option<String>,
    unique_until_ms: Option<i64>,
    worker_id: Option<String>,
    lease_until_ms: Option<i64>,
    last_error: Option<String>,
    created_at_ms: i64,
    finished_at_ms: Option<i64>,
    retention_ms: Option<i64>,
    retain_until_ms: Option<i64>,
}

impl MemoryBackend {
    pub(crate) fn new() -> Self {
        Self::with_clock(Arc::new(keldstone_clock::SystemClock::new()))
    }

    pub(crate) fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            state: Arc::new(Mutex::new(State::default())),
            clock,
            wakeup: WakeupHub::new(),
        }
    }

    fn now(&self) -> i64 {
        now_millis_with(self.clock.as_ref())
    }
}

impl JobBackend for MemoryBackend {
    fn enqueue<'a>(&'a self, job: NewJob) -> BackendFuture<'a, JobId> {
        Box::pin(async move {
            let mut state = self
                .state
                .lock()
                .map_err(|_| JobError::backend("enqueue"))?;
            let now = self.now();
            if let Some(unique_key) = &job.unique_key
                && let Some(existing) = state.jobs.values().find(|stored| {
                    stored.unique_key.as_deref() == Some(unique_key.as_str())
                        && (matches!(stored.status, JobStatus::Queued | JobStatus::Running)
                            || stored.unique_until_ms.is_some_and(|until| until > now))
                })
            {
                return Ok(JobId::from(existing.id.clone()));
            }
            let id = job.id.clone();
            state.jobs.insert(
                id.clone(),
                StoredJob {
                    id: id.clone(),
                    name: job.name,
                    queue: job.queue,
                    payload: job.payload,
                    trace_parent: job.trace_parent,
                    trace_state: job.trace_state,
                    priority: job.priority,
                    status: JobStatus::Queued,
                    run_at_ms: job.run_at_ms,
                    attempts: 0,
                    max_attempts: job.max_attempts,
                    retry_backoff_ms: job.retry_backoff_ms,
                    timeout_ms: job.timeout_ms,
                    unique_key: job.unique_key,
                    unique_until_ms: job.unique_until_ms,
                    worker_id: None,
                    lease_until_ms: None,
                    last_error: None,
                    created_at_ms: job.created_at_ms,
                    finished_at_ms: None,
                    retention_ms: job.retention_ms,
                    retain_until_ms: None,
                },
            );
            drop(state);
            self.wakeup.notify();
            Ok(JobId::from(id))
        })
    }

    fn wakeup(&self) -> Option<WakeupSubscription> {
        Some(self.wakeup.subscribe())
    }

    fn claim<'a>(&'a self, request: ClaimRequest) -> BackendFuture<'a, Option<ClaimedJob>> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| JobError::backend("claim"))?;
            let now = self.now();
            let expired: Vec<String> = state
                .jobs
                .values()
                .filter(|job| {
                    job.status == JobStatus::Running
                        && job.lease_until_ms.is_some_and(|lease| lease <= now)
                })
                .map(|job| job.id.clone())
                .collect();
            for id in expired {
                if let Some(job) = state.jobs.get_mut(&id) {
                    job.worker_id = None;
                    job.lease_until_ms = None;
                    job.last_error = Some("worker lease expired".to_owned());
                    if job.attempts >= job.max_attempts {
                        job.status = JobStatus::Failed;
                        job.finished_at_ms = Some(now);
                        job.retain_until_ms = job.retention_ms.map(|retention| now + retention);
                    } else {
                        job.status = JobStatus::Queued;
                        job.run_at_ms = now;
                    }
                }
            }

            let allowed_queues: Vec<String> = request
                .queues
                .iter()
                .filter(|queue| {
                    let Some(limit) = request.limits.for_queue(queue) else {
                        return true;
                    };
                    if let Some(concurrency) = limit.concurrency {
                        let running = state
                            .jobs
                            .values()
                            .filter(|job| job.status == JobStatus::Running && job.queue == **queue)
                            .count();
                        if u64::try_from(running).unwrap_or(u64::MAX) >= u64::from(concurrency) {
                            return false;
                        }
                    }
                    if let Some(rate) = limit.rate {
                        let count = state.rate_windows.get(*queue).map_or(0, |window| {
                            rate_count_in_window(
                                window.window_start_ms,
                                window.window_ms,
                                window.count,
                                rate,
                                now,
                            )
                        });
                        if count >= i64::from(rate.max_jobs) {
                            return false;
                        }
                    }
                    true
                })
                .cloned()
                .collect();
            if allowed_queues.is_empty() {
                return Ok(None);
            }

            let candidate_id = state
                .jobs
                .values()
                .filter(|job| {
                    job.status == JobStatus::Queued
                        && job.run_at_ms <= now
                        && allowed_queues.iter().any(|queue| queue == &job.queue)
                })
                .min_by(|left, right| {
                    right
                        .priority
                        .cmp(&left.priority)
                        .then(left.run_at_ms.cmp(&right.run_at_ms))
                        .then(left.id.cmp(&right.id))
                })
                .map(|job| job.id.clone());

            let Some(id) = candidate_id else {
                return Ok(None);
            };
            let Some(job) = state.jobs.get_mut(&id) else {
                return Ok(None);
            };
            job.status = JobStatus::Running;
            job.attempts = job.attempts.saturating_add(1);
            job.worker_id = Some(request.worker_id);
            job.lease_until_ms = Some(now + request.lease_ms.max(1));
            let claimed = ClaimedJob {
                id: job.id.clone(),
                name: job.name.clone(),
                queue: job.queue.clone(),
                payload: job.payload.clone(),
                trace_parent: job.trace_parent.clone(),
                trace_state: job.trace_state.clone(),
                attempts: job.attempts,
                max_attempts: job.max_attempts,
                retry_backoff_ms: job.retry_backoff_ms,
                timeout_ms: job.timeout_ms,
            };
            if let Some(rate) = request
                .limits
                .for_queue(&claimed.queue)
                .and_then(|limit| limit.rate)
            {
                let count = state.rate_windows.get(&claimed.queue).map_or(0, |window| {
                    rate_count_in_window(
                        window.window_start_ms,
                        window.window_ms,
                        window.count,
                        rate,
                        now,
                    )
                });
                state.rate_windows.insert(
                    claimed.queue.clone(),
                    RateWindowState {
                        window_start_ms: rate.window_start(now),
                        window_ms: rate.interval_ms,
                        count: count + 1,
                    },
                );
            }
            Ok(Some(claimed))
        })
    }

    fn complete<'a>(&'a self, id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self
                .state
                .lock()
                .map_err(|_| JobError::backend("complete"))?;
            let now = self.now();
            let Some(job) = state.jobs.get_mut(id) else {
                return Err(JobError::new("job not found"));
            };
            if job.status == JobStatus::Running {
                job.status = JobStatus::Completed;
                job.finished_at_ms = Some(now);
                job.retain_until_ms = job.retention_ms.map(|retention| now + retention);
                job.worker_id = None;
                job.lease_until_ms = None;
                job.last_error = None;
            }
            Ok(())
        })
    }

    fn fail<'a>(&'a self, id: &'a str, failure: FailRequest) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| JobError::backend("fail"))?;
            let now = self.now();
            let Some(job) = state.jobs.get_mut(id) else {
                return Err(JobError::new("job not found"));
            };
            if job.status != JobStatus::Running {
                return Ok(());
            }
            job.last_error = Some(truncate_error(failure.error));
            if failure.retry && job.attempts < job.max_attempts {
                job.status = JobStatus::Queued;
                job.run_at_ms = now + failure.delay_ms.max(0);
                job.worker_id = None;
                job.lease_until_ms = None;
            } else {
                job.status = JobStatus::Failed;
                job.finished_at_ms = Some(now);
                job.retain_until_ms = job.retention_ms.map(|retention| now + retention);
                job.worker_id = None;
                job.lease_until_ms = None;
            }
            Ok(())
        })
    }

    fn heartbeat<'a>(
        &'a self,
        id: &'a str,
        worker_id: &'a str,
        lease_ms: i64,
    ) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self
                .state
                .lock()
                .map_err(|_| JobError::backend("heartbeat"))?;
            if let Some(job) = state.jobs.get_mut(id)
                && job.status == JobStatus::Running
                && job.worker_id.as_deref() == Some(worker_id)
            {
                job.lease_until_ms = Some(self.now() + lease_ms.max(1));
            }
            Ok(())
        })
    }

    fn get<'a>(&'a self, id: &'a str) -> BackendFuture<'a, Option<JobSummary>> {
        Box::pin(async move {
            let state = self.state.lock().map_err(|_| JobError::backend("get"))?;
            Ok(state.jobs.get(id).map(summary))
        })
    }

    fn list<'a>(&'a self, filter: JobFilter) -> BackendFuture<'a, Vec<JobSummary>> {
        Box::pin(async move {
            let state = self.state.lock().map_err(|_| JobError::backend("list"))?;
            let limit = filter.limit.unwrap_or(100).clamp(1, 500);
            let mut jobs: Vec<&StoredJob> = state
                .jobs
                .values()
                .filter(|job| {
                    filter
                        .queue
                        .as_ref()
                        .is_none_or(|queue| queue == &job.queue)
                        && filter.status.is_none_or(|status| status == job.status)
                })
                .collect();
            jobs.sort_by(|left, right| {
                left.created_at_ms
                    .cmp(&right.created_at_ms)
                    .then(left.id.cmp(&right.id))
            });
            Ok(jobs.into_iter().take(limit).map(summary).collect())
        })
    }

    fn retry<'a>(&'a self, id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| JobError::backend("retry"))?;
            let now = self.now();
            let Some(job) = state.jobs.get_mut(id) else {
                return Err(JobError::new("job not found"));
            };
            if !terminal_status(job.status) {
                return Err(JobError::new("only terminal jobs can be retried"));
            }
            job.status = JobStatus::Queued;
            job.attempts = 0;
            job.run_at_ms = now;
            job.worker_id = None;
            job.lease_until_ms = None;
            job.last_error = None;
            job.finished_at_ms = None;
            job.retain_until_ms = None;
            Ok(())
        })
    }

    fn cancel<'a>(&'a self, id: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| JobError::backend("cancel"))?;
            let now = self.now();
            let Some(job) = state.jobs.get_mut(id) else {
                return Err(JobError::new("job not found"));
            };
            if matches!(job.status, JobStatus::Queued | JobStatus::Running) {
                job.status = JobStatus::Cancelled;
                job.finished_at_ms = Some(now);
                job.retain_until_ms = job.retention_ms.map(|retention| now + retention);
                job.worker_id = None;
                job.lease_until_ms = None;
            }
            Ok(())
        })
    }

    fn purge<'a>(&'a self, before_ms: Option<i64>) -> BackendFuture<'a, u64> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| JobError::backend("purge"))?;
            let before = state.jobs.len();
            state.jobs.retain(|_, job| {
                if !terminal_status(job.status) {
                    return true;
                }
                match (before_ms, job.finished_at_ms) {
                    (None, _) => false,
                    (Some(_), None) => true,
                    (Some(threshold), Some(finished)) => finished >= threshold,
                }
            });
            Ok((before - state.jobs.len()) as u64)
        })
    }
}

fn summary(job: &StoredJob) -> JobSummary {
    JobSummary {
        id: JobId::from(job.id.clone()),
        name: job.name.clone(),
        queue: job.queue.clone(),
        status: job.status,
        priority: job.priority,
        attempts: job.attempts,
        max_attempts: job.max_attempts,
        created_at: time_from_millis(job.created_at_ms),
        run_at: time_from_millis(job.run_at_ms),
        finished_at: job.finished_at_ms.map(time_from_millis),
        last_error: job.last_error.clone(),
    }
}

fn truncate_error(mut error: String) -> String {
    if error.len() > 2048 {
        error.truncate(2048);
    }
    error
}
