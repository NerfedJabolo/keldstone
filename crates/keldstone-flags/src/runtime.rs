//! Runtime, reloadable flag storage with last-known-good semantics.

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use crate::rules::{EvaluationContext, FlagRules};
use crate::{FlagError, FlagSet};

type FlagLoader = Arc<dyn Fn() -> Result<FlagRules, FlagError> + Send + Sync>;

enum ReloadSource {
    None,
    File(PathBuf),
    Loader(FlagLoader),
}

struct Snapshot {
    rules: Arc<FlagRules>,
    last_error: Option<FlagError>,
}

struct StoreInner {
    snapshot: RwLock<Snapshot>,
    source: ReloadSource,
}

impl StoreInner {
    fn current(&self) -> Arc<FlagRules> {
        Arc::clone(
            &self
                .snapshot
                .read()
                .unwrap_or_else(|poison| poison.into_inner())
                .rules,
        )
    }

    fn last_error(&self) -> Option<FlagError> {
        self.snapshot
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .last_error
            .clone()
    }

    fn install(&self, rules: FlagRules) {
        *self
            .snapshot
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = Snapshot {
            rules: Arc::new(rules),
            last_error: None,
        };
    }

    fn update<F>(&self, update: F) -> Result<(), FlagError>
    where
        F: FnOnce(&FlagRules) -> Result<FlagRules, FlagError>,
    {
        let mut snapshot = self
            .snapshot
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        let next = update(&snapshot.rules)?;
        snapshot.rules = Arc::new(next);
        snapshot.last_error = None;
        Ok(())
    }

    fn record_error(&self, error: &FlagError) {
        self.snapshot
            .write()
            .unwrap_or_else(|poison| poison.into_inner())
            .last_error = Some(error.clone());
    }

    fn load(&self) -> Result<FlagRules, FlagError> {
        match &self.source {
            ReloadSource::None => Err(FlagError::new(
                "flag store has no reload source; use from_file/from_loader or replace_json",
            )),
            ReloadSource::File(path) => FlagRules::from_file(path),
            ReloadSource::Loader(loader) => (loader.as_ref())(),
        }
    }
}

/// A process-local runtime flag store.
///
/// The store owns an atomic snapshot of [`FlagRules`]. Clones and
/// [`FlagHandle`]s share the same state within the process. `replace` and
/// `replace_json` swap complete rule sets atomically; `reload` rereads the
/// configured file or loader. Failed or panicking reloads and invalid JSON
/// replacements leave the last-known-good rules installed and record the error.
///
/// This type deliberately provides only in-process state. It does not contact a
/// hosted flag service, poll a control plane, or synchronize flags between
/// processes or replicas.
#[derive(Clone)]
pub struct FlagStore {
    inner: Arc<StoreInner>,
}

impl FlagStore {
    /// Create an empty, non-reloadable store.
    pub fn new() -> Self {
        Self::from_rules(FlagRules::new())
    }

    /// Create a store from already validated rules.
    pub fn from_rules(rules: FlagRules) -> Self {
        Self::with_source(rules, ReloadSource::None)
    }

    /// Create a store from a static boolean [`FlagSet`].
    pub fn from_flag_set(flags: FlagSet) -> Self {
        Self::from_rules(FlagRules::from_flag_set(flags))
    }

    /// Create a store by parsing a JSON object of boolean or rule-object flags.
    pub fn from_json(source: &str) -> Result<Self, FlagError> {
        Ok(Self::from_rules(FlagRules::from_json(source)?))
    }

    /// Create a store from a JSON file and remember the file for [`reload`].
    ///
    /// [`reload`]: FlagStore::reload
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, FlagError> {
        let path = path.as_ref().to_path_buf();
        let rules = FlagRules::from_file(&path)?;
        Ok(Self::with_source(rules, ReloadSource::File(path)))
    }

    /// Create a store from environment variables once.
    ///
    /// Environment reload is not predefined; use a file- or loader-backed store
    /// when values must be refreshed at runtime.
    pub fn from_env(prefix: &str) -> Result<Self, FlagError> {
        Ok(Self::from_rules(FlagRules::from_env(prefix)?))
    }

    /// Create a store backed by a reloadable loader closure.
    ///
    /// The closure is called once for the initial rules and again on every
    /// [`reload`](FlagStore::reload). A panic in the closure is caught and
    /// converted into a `FlagError`; it never poisons the store or replaces the
    /// current rules. Loaders should be side-effect free and must not call back
    /// into the store.
    pub fn from_loader(
        loader: impl Fn() -> Result<FlagRules, FlagError> + Send + Sync + 'static,
    ) -> Result<Self, FlagError> {
        let loader: FlagLoader = Arc::new(loader);
        let rules = invoke_loader(&loader)?;
        Ok(Self::with_source(rules, ReloadSource::Loader(loader)))
    }

    fn with_source(rules: FlagRules, source: ReloadSource) -> Self {
        Self {
            inner: Arc::new(StoreInner {
                snapshot: RwLock::new(Snapshot {
                    rules: Arc::new(rules),
                    last_error: None,
                }),
                source,
            }),
        }
    }

    /// Create a cheap cloneable handle that shares this store's runtime state.
    pub fn handle(&self) -> FlagHandle {
        FlagHandle {
            store: self.clone(),
        }
    }

    /// Evaluate one flag against the current snapshot.
    pub fn evaluate(&self, name: &str, context: &EvaluationContext<'_>) -> bool {
        self.current().evaluate(name, context)
    }

    /// Evaluate one flag without a subject or tenant.
    ///
    /// Unknown flags are disabled. This never reloads or blocks on I/O.
    pub fn is_enabled(&self, name: &str) -> bool {
        self.evaluate(name, &EvaluationContext::new())
    }

    /// Borrow an immutable snapshot of the current rules.
    pub fn current(&self) -> Arc<FlagRules> {
        self.inner.current()
    }

    /// The most recent reload or replacement error, cleared on success.
    pub fn last_error(&self) -> Option<FlagError> {
        self.inner.last_error()
    }

    /// Atomically install a complete rule set and clear the last error.
    ///
    /// The configured reload source, if any, is kept for later [`reload`]
    /// calls.
    ///
    /// [`reload`]: FlagStore::reload
    pub fn replace(&self, rules: FlagRules) {
        self.inner.install(rules);
    }

    /// Atomically derive and install a new rule set from the current snapshot.
    ///
    /// The callback runs while the store's write lock is held, so concurrent
    /// reloads, replacements, and other updates cannot interleave with the
    /// derivation. Returning an error leaves the current rules and last-error
    /// state unchanged. The configured reload source is kept. The callback
    /// must not call back into the store or its handles.
    pub fn update<F>(&self, update: F) -> Result<(), FlagError>
    where
        F: FnOnce(&FlagRules) -> Result<FlagRules, FlagError>,
    {
        self.inner.update(update)
    }

    /// Parse and atomically replace the rules from JSON.
    ///
    /// Invalid JSON leaves the last-known-good rules installed, records the
    /// error in [`last_error`](FlagStore::last_error), and returns it.
    pub fn replace_json(&self, source: &str) -> Result<(), FlagError> {
        let loaded = catch_unwind(AssertUnwindSafe(|| FlagRules::from_json(source)))
            .unwrap_or_else(|_| {
                Err(FlagError::new(
                    "flag replacement panicked; last-known-good flags retained",
                ))
            });
        self.apply(loaded)
    }

    /// Reload from the configured file or loader.
    ///
    /// A missing source, read/parse failure, loader failure, or loader panic
    /// leaves the last-known-good rules installed, records the error in
    /// [`last_error`](FlagStore::last_error), and returns it.
    pub fn reload(&self) -> Result<(), FlagError> {
        let loaded = catch_unwind(AssertUnwindSafe(|| self.inner.load())).unwrap_or_else(|_| {
            Err(FlagError::new(
                "flag reload panicked; last-known-good flags retained",
            ))
        });
        self.apply(loaded)
    }

    fn apply(&self, loaded: Result<FlagRules, FlagError>) -> Result<(), FlagError> {
        match loaded {
            Ok(rules) => {
                self.inner.install(rules);
                Ok(())
            }
            Err(error) => {
                self.inner.record_error(&error);
                Err(error)
            }
        }
    }
}

impl Default for FlagStore {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for FlagStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let snapshot = self
            .inner
            .snapshot
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        formatter
            .debug_struct("FlagStore")
            .field("flags", &snapshot.rules.len())
            .field("last_error", &snapshot.last_error)
            .finish()
    }
}

fn invoke_loader(loader: &FlagLoader) -> Result<FlagRules, FlagError> {
    catch_unwind(AssertUnwindSafe(|| (loader.as_ref())()))
        .unwrap_or_else(|_| Err(FlagError::new("flag loader panicked")))
}

/// A cheap, cloneable handle to a runtime [`FlagStore`].
///
/// Handles share the same state as the store that created them, so `reload` and
/// `replace` through either type are visible to every clone.
#[derive(Clone)]
pub struct FlagHandle {
    store: FlagStore,
}

impl FlagHandle {
    /// Evaluate one flag against the current snapshot.
    pub fn evaluate(&self, name: &str, context: &EvaluationContext<'_>) -> bool {
        self.store.evaluate(name, context)
    }

    /// Evaluate one flag without a subject or tenant.
    pub fn is_enabled(&self, name: &str) -> bool {
        self.store.is_enabled(name)
    }

    /// Borrow an immutable snapshot of the current rules.
    pub fn current(&self) -> Arc<FlagRules> {
        self.store.current()
    }

    /// The most recent reload or replacement error, cleared on success.
    pub fn last_error(&self) -> Option<FlagError> {
        self.store.last_error()
    }

    /// Atomically install a complete rule set and clear the last error.
    pub fn replace(&self, rules: FlagRules) {
        self.store.replace(rules);
    }

    /// Atomically derive and install a new rule set from the current snapshot.
    ///
    /// The callback must not call back into the store or its handles.
    pub fn update<F>(&self, update: F) -> Result<(), FlagError>
    where
        F: FnOnce(&FlagRules) -> Result<FlagRules, FlagError>,
    {
        self.store.update(update)
    }

    /// Parse and atomically replace the rules from JSON.
    pub fn replace_json(&self, source: &str) -> Result<(), FlagError> {
        self.store.replace_json(source)
    }

    /// Reload from the configured file or loader.
    pub fn reload(&self) -> Result<(), FlagError> {
        self.store.reload()
    }
}

impl fmt::Debug for FlagHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("FlagHandle")
            .field(&self.store)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    #[test]
    fn recovers_from_a_poisoned_snapshot_lock() {
        let store = FlagStore::from_rules(FlagRules::new().insert("checkout", true));
        let inner = Arc::clone(&store.inner);
        let poisoned = catch_unwind(AssertUnwindSafe(|| {
            let _guard = inner
                .snapshot
                .write()
                .unwrap_or_else(|poison| poison.into_inner());
            panic!("poison snapshot");
        }));
        assert!(poisoned.is_err());

        assert!(store.is_enabled("checkout"));
        store.replace(FlagRules::new().insert("checkout", false));
        assert!(!store.is_enabled("checkout"));
        store
            .replace_json(r#"{"checkout": true}"#)
            .expect("replacement after poisoning");
        assert!(store.is_enabled("checkout"));
        assert!(store.reload().is_err());
        assert!(store.last_error().is_some());
    }
}
