//! Ordered startup/shutdown hooks and minimal explicit module composition.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use keldstone::Health;
use tokio::sync::Mutex;

/// Future returned by a lifecycle hook.
pub type LifecycleFuture<'a> = Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

/// A named startup/shutdown unit.
pub trait LifecycleHook: Send + Sync + 'static {
    /// Stable hook name used in errors.
    fn name(&self) -> &'static str;
    /// Start the resource.
    fn start(&self) -> LifecycleFuture<'_>;
    /// Stop the resource.
    fn stop(&self) -> LifecycleFuture<'_>;
    /// Whether this resource is currently ready.
    fn ready(&self) -> bool {
        true
    }
}

struct CallbackHook {
    name: &'static str,
    start: Arc<dyn Fn() -> LifecycleFuture<'static> + Send + Sync>,
    stop: Arc<dyn Fn() -> LifecycleFuture<'static> + Send + Sync>,
}

impl LifecycleHook for CallbackHook {
    fn name(&self) -> &'static str {
        self.name
    }

    fn start(&self) -> LifecycleFuture<'_> {
        (self.start)()
    }

    fn stop(&self) -> LifecycleFuture<'_> {
        (self.stop)()
    }
}

/// One hook failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleFailure {
    /// Hook name.
    pub hook: String,
    /// `start` or `stop`.
    pub phase: &'static str,
    /// Safe failure message.
    pub message: String,
}

/// One or more lifecycle failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleError {
    failures: Vec<LifecycleFailure>,
}

impl LifecycleError {
    fn new(hook: &str, phase: &'static str, message: String) -> Self {
        Self {
            failures: vec![LifecycleFailure {
                hook: hook.to_owned(),
                phase,
                message,
            }],
        }
    }

    /// Failure records, in occurrence order.
    pub fn failures(&self) -> &[LifecycleFailure] {
        &self.failures
    }
}

impl fmt::Display for LifecycleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, failure) in self.failures.iter().enumerate() {
            if index > 0 {
                formatter.write_str("; ")?;
            }
            write!(
                formatter,
                "lifecycle hook `{}` failed during {}: {}",
                failure.hook, failure.phase, failure.message
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for LifecycleError {}

/// Lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleState {
    /// Not started yet.
    Created,
    /// Startup hooks are running.
    Starting,
    /// All hooks started.
    Started,
    /// Shutdown hooks are running.
    Stopping,
    /// All hooks stopped or never started.
    Stopped,
    /// Startup failed and was rolled back.
    Failed,
}

/// Ordered lifecycle manager.
#[derive(Clone)]
pub struct Lifecycle {
    hooks: Arc<Vec<Arc<dyn LifecycleHook>>>,
    state: Arc<Mutex<LifecycleState>>,
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self::new()
    }
}

impl Lifecycle {
    /// Create an empty lifecycle in `Created`.
    pub fn new() -> Self {
        Self {
            hooks: Arc::new(Vec::new()),
            state: Arc::new(Mutex::new(LifecycleState::Created)),
        }
    }

    /// Add one hook. Hooks start in registration order and stop in reverse.
    pub fn with_hook(mut self, hook: impl LifecycleHook) -> Self {
        let mut hooks = (*self.hooks).clone();
        hooks.push(Arc::new(hook));
        self.hooks = Arc::new(hooks);
        self
    }

    /// Add a hook from an already shared reference.
    pub fn with_shared_hook(mut self, hook: Arc<dyn LifecycleHook>) -> Self {
        let mut hooks = (*self.hooks).clone();
        hooks.push(hook);
        self.hooks = Arc::new(hooks);
        self
    }

    /// Add a hook from async callback closures. `start` and `stop` are called
    /// once per lifecycle transition and must own their resources.
    pub fn with_callbacks<SF, SFut, TF, TFut>(
        mut self,
        name: &'static str,
        start: SF,
        stop: TF,
    ) -> Self
    where
        SF: Fn() -> SFut + Send + Sync + 'static,
        SFut: Future<Output = Result<(), String>> + Send + 'static,
        TF: Fn() -> TFut + Send + Sync + 'static,
        TFut: Future<Output = Result<(), String>> + Send + 'static,
    {
        let mut hooks = (*self.hooks).clone();
        hooks.push(Arc::new(CallbackHook {
            name,
            start: Arc::new(move || Box::pin(start())),
            stop: Arc::new(move || Box::pin(stop())),
        }));
        self.hooks = Arc::new(hooks);
        self
    }

    /// Add hooks contributed by a module.
    pub fn with_module<C>(mut self, module: &impl StackModule<C>) -> Self
    where
        C: Send + Sync + 'static,
    {
        for hook in module.hooks() {
            self = self.with_shared_hook(hook);
        }
        self
    }

    /// Current state snapshot.
    pub fn state(&self) -> LifecycleState {
        self.state
            .try_lock()
            .map(|state| *state)
            .unwrap_or(LifecycleState::Starting)
    }

    /// Start hooks in order. On failure, previously started hooks are stopped
    /// in reverse order before the lifecycle enters `Failed`.
    pub async fn start(&self) -> Result<(), LifecycleError> {
        let mut state = self.state.lock().await;
        match *state {
            LifecycleState::Started | LifecycleState::Starting => return Ok(()),
            LifecycleState::Stopping | LifecycleState::Stopped => {
                return Err(LifecycleError::new(
                    "lifecycle",
                    "start",
                    "lifecycle has already been stopped".to_owned(),
                ));
            }
            LifecycleState::Created | LifecycleState::Failed => {}
        }
        *state = LifecycleState::Starting;
        let mut started = Vec::new();
        for hook in self.hooks.iter() {
            match hook.start().await {
                Ok(()) => started.push(Arc::clone(hook)),
                Err(message) => {
                    let mut failures = vec![LifecycleFailure {
                        hook: hook.name().to_owned(),
                        phase: "start",
                        message,
                    }];
                    for hook in started.into_iter().rev() {
                        if let Err(message) = hook.stop().await {
                            failures.push(LifecycleFailure {
                                hook: hook.name().to_owned(),
                                phase: "rollback",
                                message,
                            });
                        }
                    }
                    *state = LifecycleState::Failed;
                    return Err(LifecycleError { failures });
                }
            }
        }
        *state = LifecycleState::Started;
        Ok(())
    }

    /// Stop hooks in reverse order. All hooks are attempted even if one fails.
    pub async fn stop(&self) -> Result<(), LifecycleError> {
        let mut state = self.state.lock().await;
        match *state {
            LifecycleState::Stopped | LifecycleState::Created | LifecycleState::Failed => {
                *state = LifecycleState::Stopped;
                return Ok(());
            }
            LifecycleState::Stopping => return Ok(()),
            LifecycleState::Starting | LifecycleState::Started => {}
        }
        *state = LifecycleState::Stopping;
        let mut failures = Vec::new();
        for hook in self.hooks.iter().rev() {
            if let Err(message) = hook.stop().await {
                failures.push(LifecycleFailure {
                    hook: hook.name().to_owned(),
                    phase: "stop",
                    message,
                });
            }
        }
        *state = LifecycleState::Stopped;
        if failures.is_empty() {
            Ok(())
        } else {
            Err(LifecycleError { failures })
        }
    }

    /// Readiness checks combining lifecycle state and hook readiness.
    pub fn readiness(&self) -> Health {
        let lifecycle = self.clone();
        Health::new().check("lifecycle", move || {
            lifecycle.state() == LifecycleState::Started
                && lifecycle.hooks.iter().all(|hook| hook.ready())
        })
    }
}

/// Explicit module composition: register services and contribute lifecycle hooks.
pub trait StackModule<C>: Send + Sync + 'static {
    /// Stable module name.
    fn name(&self) -> &'static str;
    /// Add services to an application context builder.
    fn configure(&self, builder: AppContextBuilder<C>) -> AppContextBuilder<C>;
    /// Lifecycle hooks owned by this module.
    fn hooks(&self) -> Vec<Arc<dyn LifecycleHook>> {
        Vec::new()
    }
}

impl<C> AppContextBuilder<C> {
    /// Configure this builder through one explicit module.
    pub fn with_module<M>(self, module: &M) -> Self
    where
        M: StackModule<C>,
    {
        module.configure(self)
    }
}

use crate::AppContextBuilder;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    struct Record {
        name: &'static str,
        log: Arc<StdMutex<Vec<String>>>,
        fail_start: bool,
        fail_stop: bool,
    }

    impl LifecycleHook for Record {
        fn name(&self) -> &'static str {
            self.name
        }

        fn start(&self) -> LifecycleFuture<'_> {
            Box::pin(async move {
                self.log
                    .lock()
                    .unwrap()
                    .push(format!("start:{}", self.name));
                if self.fail_start {
                    Err("start failed".to_owned())
                } else {
                    Ok(())
                }
            })
        }

        fn stop(&self) -> LifecycleFuture<'_> {
            Box::pin(async move {
                self.log.lock().unwrap().push(format!("stop:{}", self.name));
                if self.fail_stop {
                    Err("stop failed".to_owned())
                } else {
                    Ok(())
                }
            })
        }
    }

    #[tokio::test]
    async fn starts_and_stops_in_order_and_aggregates_stop_errors() {
        let log = Arc::new(StdMutex::new(Vec::new()));
        let lifecycle = Lifecycle::new()
            .with_hook(Record {
                name: "first",
                log: Arc::clone(&log),
                fail_start: false,
                fail_stop: false,
            })
            .with_hook(Record {
                name: "second",
                log: Arc::clone(&log),
                fail_start: false,
                fail_stop: true,
            });
        lifecycle.start().await.unwrap();
        let error = lifecycle.stop().await.unwrap_err();
        assert_eq!(error.failures()[0].hook, "second");
        let entries = log.lock().unwrap().clone();
        assert_eq!(
            entries,
            ["start:first", "start:second", "stop:second", "stop:first"]
        );
    }

    #[tokio::test]
    async fn failed_start_rolls_back_started_hooks() {
        let log = Arc::new(StdMutex::new(Vec::new()));
        let lifecycle = Lifecycle::new()
            .with_hook(Record {
                name: "first",
                log: Arc::clone(&log),
                fail_start: false,
                fail_stop: false,
            })
            .with_hook(Record {
                name: "second",
                log: Arc::clone(&log),
                fail_start: true,
                fail_stop: false,
            });
        assert!(lifecycle.start().await.is_err());
        assert_eq!(
            *log.lock().unwrap(),
            ["start:first", "start:second", "stop:first"]
        );
        assert_eq!(lifecycle.state(), LifecycleState::Failed);
    }

    #[tokio::test]
    async fn readiness_tracks_start_and_stop() {
        let lifecycle = Lifecycle::new().with_hook(Record {
            name: "only",
            log: Arc::new(StdMutex::new(Vec::new())),
            fail_start: false,
            fail_stop: false,
        });
        let health = lifecycle.readiness();
        assert!(!health.is_ready());
        lifecycle.start().await.unwrap();
        assert!(health.is_ready());
        lifecycle.stop().await.unwrap();
        assert!(!health.is_ready());
    }

    #[tokio::test]
    async fn callback_hooks_run_their_closures() {
        let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let started_clone = Arc::clone(&started);
        let stopped_clone = Arc::clone(&stopped);
        let lifecycle = Lifecycle::new().with_callbacks(
            "callback",
            move || {
                let started = Arc::clone(&started_clone);
                Box::pin(async move {
                    started.store(true, std::sync::atomic::Ordering::SeqCst);
                    Ok(())
                })
            },
            move || {
                let stopped = Arc::clone(&stopped_clone);
                Box::pin(async move {
                    stopped.store(true, std::sync::atomic::Ordering::SeqCst);
                    Ok(())
                })
            },
        );
        lifecycle.start().await.unwrap();
        assert!(started.load(std::sync::atomic::Ordering::SeqCst));
        lifecycle.stop().await.unwrap();
        assert!(stopped.load(std::sync::atomic::Ordering::SeqCst));
    }
}
