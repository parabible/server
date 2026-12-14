//! Where a request's CPU work runs. Searches, passages and profiles read the
//! mapped artifacts without awaiting anything, so run on the async workers
//! they hold one for their whole length: 32 wide searches at once left
//! `/health` waiting 1.9 s. A job here runs on the blocking pool instead, and
//! only while it holds a permit:
//!
//! - every job takes one of `permits` (the cores, by default), so the work in
//!   flight never outnumbers the cores and the async workers stay free to
//!   accept, route and answer;
//! - a heavy job (a profile, a search over every edition or through the
//!   alignment, a preview card) first takes one of half as many heavy
//!   permits, so heavy work cannot crowd out the light.
//!
//! A job that waits longer than its queue wait (3/8 of the request timeout,
//! so 3 s of the default 8) for its permits is refused with 503 and
//! `Retry-After`, while there is still time for the work. The permits travel with the job, not the request:
//! when a request times out or its client goes away, the job runs on to the
//! end and keeps its permits until then, so retries cannot pile work up
//! behind work nobody is waiting for.
//!
//! The services are `async fn`s whose bodies never wait on I/O, so a job is
//! driven to completion on its blocking thread with `Handle::block_on`, and
//! its response is serialized there too: a passage in ten editions is
//! megabytes of JSON.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::http::header;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use crate::error::AppError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cost {
    Light,
    Heavy,
}

pub struct Compute {
    all: Arc<Semaphore>,
    heavy: Arc<Semaphore>,
    queue_wait: Duration,
}

impl Compute {
    /// `permits` jobs at once, at most half of them (and at least one)
    /// heavy, each refused after waiting `queue_wait` for its permits.
    pub fn new(permits: usize, queue_wait: Duration) -> Self {
        let permits = permits.max(1);
        Self {
            all: Arc::new(Semaphore::new(permits)),
            heavy: Arc::new(Semaphore::new((permits / 2).max(1))),
            queue_wait,
        }
    }

    /// Run `job` on the blocking pool once permits for `cost` are free.
    pub async fn run<T, F, Fut>(&self, cost: Cost, job: F) -> Result<T, AppError>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, AppError>>,
        T: Send + 'static,
    {
        let deadline = Instant::now() + self.queue_wait;
        let heavy = match cost {
            Cost::Heavy => Some(acquire(&self.heavy, deadline).await?),
            Cost::Light => None,
        };
        let permit = acquire(&self.all, deadline).await?;
        let runtime = tokio::runtime::Handle::current();
        // The request's span (its trace and the handler's fields) goes with it.
        let span = tracing::Span::current();
        tokio::task::spawn_blocking(move || {
            let _permits = (permit, heavy);
            let _span = span.enter();
            runtime.block_on(job())
        })
        .await
        .map_err(|err| {
            AppError::Internal(if err.is_panic() {
                "the request's work panicked".into()
            } else {
                format!("the request's work was cancelled: {err}")
            })
        })?
    }
}

async fn acquire(
    semaphore: &Arc<Semaphore>,
    deadline: Instant,
) -> Result<OwnedSemaphorePermit, AppError> {
    match tokio::time::timeout_at(deadline, Arc::clone(semaphore).acquire_owned()).await {
        Ok(Ok(permit)) => Ok(permit),
        // The semaphores are never closed.
        Ok(Err(_)) => Err(AppError::Internal("compute semaphore closed".into())),
        Err(_) => Err(AppError::Busy),
    }
}

/// `value` as a JSON response, serialized by the caller: inside a job, that
/// is on the blocking thread rather than the async worker.
pub fn json<T: Serialize>(value: &T) -> Result<Response, AppError> {
    let body = serde_json::to_vec(value)
        .map_err(|err| AppError::Internal(format!("response did not serialize: {err}")))?;
    Ok(([(header::CONTENT_TYPE, "application/json")], body).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn jobs_never_outnumber_the_permits() {
        let compute = Arc::new(Compute::new(2, Duration::from_secs(5)));
        let running = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let jobs: Vec<_> = (0..8)
            .map(|_| {
                let (compute, running, peak) = (compute.clone(), running.clone(), peak.clone());
                tokio::spawn(async move {
                    compute
                        .run(Cost::Light, move || async move {
                            let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                            peak.fetch_max(now, Ordering::SeqCst);
                            std::thread::sleep(Duration::from_millis(30));
                            running.fetch_sub(1, Ordering::SeqCst);
                            Ok(())
                        })
                        .await
                })
            })
            .collect();
        for job in jobs {
            job.await.unwrap().unwrap();
        }
        assert_eq!(peak.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn heavy_jobs_leave_room_for_light_ones() {
        let compute = Arc::new(Compute::new(4, Duration::from_secs(5)));
        // Two heavy jobs fill the heavy permits; a light one still starts at once.
        let release = Arc::new(Semaphore::new(0));
        let mut heavy = Vec::new();
        for _ in 0..2 {
            let (compute, release) = (compute.clone(), release.clone());
            heavy.push(tokio::spawn(async move {
                compute
                    .run(Cost::Heavy, move || async move {
                        release.acquire().await.unwrap().forget();
                        Ok(())
                    })
                    .await
            }));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(compute.heavy.available_permits(), 0);
        let started = std::time::Instant::now();
        compute.run(Cost::Light, || async { Ok(()) }).await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        release.add_permits(2);
        for job in heavy {
            job.await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn a_panic_is_an_internal_error_and_frees_its_permit() {
        let compute = Compute::new(1, Duration::from_secs(5));
        let result: Result<(), _> = compute.run(Cost::Light, || async { panic!("boom") }).await;
        assert!(matches!(result, Err(AppError::Internal(_))));
        assert_eq!(compute.all.available_permits(), 1);
    }
}
