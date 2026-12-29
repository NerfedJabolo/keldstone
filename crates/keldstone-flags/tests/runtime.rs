//! Public runtime flag behavior.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};

use keldstone_flags::{
    EvaluationContext, FlagError, FlagRule, FlagRules, FlagSet, FlagStore, rollout_bucket,
};

static TEMP_FILE_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_flag_file(label: &str) -> PathBuf {
    let id = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "keldstone-flags-{label}-{}-{id}.json",
        std::process::id()
    ))
}

#[test]
fn missing_flags_are_disabled_and_rule_defaults_apply() {
    let store = FlagStore::from_json(
        r#"{
            "default_on": {"default": true},
            "default_off": {"default": false},
            "legacy_on": true,
            "legacy_off": false
        }"#,
    )
    .expect("valid rules");
    let context = EvaluationContext::new();

    assert!(store.evaluate("default_on", &context));
    assert!(!store.evaluate("default_off", &context));
    assert!(store.evaluate("legacy_on", &context));
    assert!(!store.evaluate("legacy_off", &context));
    assert!(!store.evaluate("missing", &context));
    assert!(!store.is_enabled("missing"));
}

#[test]
fn allow_deny_precedence_and_missing_subject_use_defaults() {
    let allow_wins = FlagRule::disabled()
        .allow("alice")
        .with_rollout(0)
        .expect("valid rollout");
    let deny_wins = FlagRule::disabled()
        .allow("mallory")
        .deny("mallory")
        .with_rollout(100)
        .expect("valid rollout");
    let default_on = FlagRule::enabled().allow("alice").deny("mallory");

    let alice = EvaluationContext::new().with_subject("alice");
    let mallory = EvaluationContext::new().with_subject("mallory");
    let bob = EvaluationContext::new().with_subject("bob");
    let anonymous = EvaluationContext::new();

    assert!(allow_wins.evaluate("flag", &alice));
    assert!(!allow_wins.evaluate("flag", &bob));
    assert!(!allow_wins.evaluate("flag", &anonymous));
    assert!(!deny_wins.evaluate("flag", &mallory));

    assert!(!default_on.evaluate("flag", &mallory));
    assert!(default_on.evaluate("flag", &bob));
    assert!(default_on.evaluate("flag", &anonymous));
}

#[test]
fn rollout_hash_is_stable_and_flag_scoped() {
    assert_eq!(rollout_bucket("checkout", "user-42"), 63);
    assert_eq!(rollout_bucket("checkout", "user-43"), 27);
    assert_eq!(rollout_bucket("search", "user-42"), 68);

    for _ in 0..64 {
        assert_eq!(rollout_bucket("checkout", "user-42"), 63);
    }

    let source = r#"{"checkout": {"default": false, "rollout": 50}}"#;
    let first = FlagRules::from_json(source).expect("valid rules");
    let second = FlagRules::from_json(source).expect("valid rules");
    for index in 0..200 {
        let subject = format!("user-{index}");
        let context = EvaluationContext::new().with_subject(&subject);
        let expected = first.evaluate("checkout", &context);
        assert_eq!(second.evaluate("checkout", &context), expected);
        assert_eq!(first.evaluate("checkout", &context), expected);
    }
}

#[test]
fn percentage_rollout_boundaries_are_deterministic() {
    let flag = "checkout";
    let subject = "user-42";
    let context = EvaluationContext::new().with_subject(subject);
    let bucket = rollout_bucket(flag, subject);
    assert_eq!(bucket, 63);

    let at_boundary = FlagRule::disabled()
        .with_rollout(bucket)
        .expect("valid rollout");
    let just_above = FlagRule::disabled()
        .with_rollout(bucket + 1)
        .expect("valid rollout");
    let never = FlagRule::enabled().with_rollout(0).expect("valid rollout");
    let always = FlagRule::disabled()
        .with_rollout(100)
        .expect("valid rollout");

    assert!(!at_boundary.evaluate(flag, &context));
    assert!(just_above.evaluate(flag, &context));
    assert!(!never.evaluate(flag, &context));
    assert!(always.evaluate(flag, &context));

    for _ in 0..32 {
        assert!(!at_boundary.evaluate(flag, &context));
        assert!(just_above.evaluate(flag, &context));
    }
    assert!(FlagRule::disabled().with_rollout(101).is_err());
}

#[test]
fn tenant_is_rollout_fallback_and_subject_takes_precedence() {
    let flag = "tenant_rollout";
    let subject = "user-42";
    let subject_bucket = rollout_bucket(flag, subject);
    let tenant = (0..10_000)
        .map(|index| format!("tenant-{index}"))
        .find(|tenant| rollout_bucket(flag, tenant) != subject_bucket)
        .expect("a tenant with a distinct bucket");
    let tenant_bucket = rollout_bucket(flag, &tenant);
    let percentage = subject_bucket.max(tenant_bucket);
    let rule = FlagRule::disabled()
        .with_rollout(percentage)
        .expect("valid rollout");

    let subject_only = EvaluationContext::new().with_subject(subject);
    let tenant_only = EvaluationContext::new().with_tenant(&tenant);
    let both = subject_only.with_tenant(&tenant);
    let subject_enabled = subject_bucket < percentage;
    let tenant_enabled = tenant_bucket < percentage;

    assert_ne!(subject_enabled, tenant_enabled);
    assert_eq!(rule.evaluate(flag, &subject_only), subject_enabled);
    assert_eq!(rule.evaluate(flag, &tenant_only), tenant_enabled);
    assert_eq!(rule.evaluate(flag, &both), subject_enabled);

    let tenant_not_subject = FlagRule::disabled().allow(tenant.as_str());
    assert!(!tenant_not_subject.evaluate(flag, &tenant_only));
}

#[test]
fn boolean_rule_json_is_validated() {
    let rules = FlagRules::from_json(
        r#"{
            "a": true,
            "b": {"default": false, "allow": ["alice", "bob"], "deny": ["mallory"], "rollout": 25}
        }"#,
    )
    .expect("valid rules");
    assert_eq!(rules.len(), 2);
    assert!(!rules.is_empty());
    let names: Vec<&str> = rules.iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["a", "b"]);

    let rule = rules.get("b").expect("rule b");
    assert!(!rule.default_value());
    assert_eq!(rule.rollout_percentage(), Some(25));
    assert_eq!(rule.allowed().collect::<Vec<_>>(), ["alice", "bob"]);
    assert_eq!(rule.denied().collect::<Vec<_>>(), ["mallory"]);

    for invalid in [
        "[]",
        r#"{"a": 1}"#,
        r#"{"a": {"allow": ["subject"]}}"#,
        r#"{"a": {"default": "yes"}}"#,
        r#"{"a": {"default": true, "rollout": 101}}"#,
        r#"{"a": {"default": true, "rollout": -1}}"#,
        r#"{"a": {"default": true, "rollout": 1.5}}"#,
        r#"{"a": {"default": true, "rollout": "50"}}"#,
        r#"{"a": {"default": true, "allow": "subject"}}"#,
        r#"{"a": {"default": true, "allow": [1]}}"#,
        r#"{"a": {"default": true, "extra": true}}"#,
    ] {
        assert!(FlagRules::from_json(invalid).is_err(), "accepted {invalid}");
    }
}

#[test]
fn runtime_seeds_from_static_flag_set() {
    let flags = FlagSet::new()
        .insert("checkout", true)
        .insert("search", false);
    let store = FlagStore::from_flag_set(flags);
    let context = EvaluationContext::new();

    assert!(store.evaluate("checkout", &context));
    assert!(!store.evaluate("search", &context));
    assert!(!store.evaluate("missing", &context));
}

#[test]
fn invalid_replacements_and_missing_sources_keep_last_known_good() {
    let store = FlagStore::from_json(r#"{"checkout": false}"#).expect("valid rules");
    let before = store.current();
    let error = store
        .replace_json("{ not json")
        .expect_err("invalid JSON must fail");
    assert!(error.to_string().contains("invalid flag rules JSON"));
    assert!(Arc::ptr_eq(&before, &store.current()));
    assert!(!store.is_enabled("checkout"));
    assert_eq!(store.last_error(), Some(error));

    store.replace(FlagRules::from_json(r#"{"checkout": true}"#).expect("valid rules"));
    assert!(store.is_enabled("checkout"));
    assert!(store.last_error().is_none());

    let before = store.current();
    let error = store.reload().expect_err("no reload source is configured");
    assert!(error.to_string().contains("no reload source"));
    assert!(Arc::ptr_eq(&before, &store.current()));
    assert!(store.is_enabled("checkout"));
    assert!(store.last_error().is_some());
}

#[test]
fn handle_shares_state_with_store() {
    let store = FlagStore::from_json(r#"{"checkout": false}"#).expect("valid rules");
    let handle = store.handle();

    assert!(!handle.is_enabled("checkout"));
    store.replace(FlagRules::from_json(r#"{"checkout": true}"#).expect("valid rules"));
    assert!(handle.is_enabled("checkout"));
    handle
        .replace_json(r#"{"checkout": false}"#)
        .expect("valid replacement");
    assert!(!store.is_enabled("checkout"));
}

#[test]
fn file_reload_applies_valid_rules_and_keeps_last_known_good_on_failure() {
    let path = temp_flag_file("reload");
    fs::write(&path, r#"{"checkout": true}"#).expect("write initial flags");
    let store = FlagStore::from_file(&path).expect("load flags");
    assert!(store.is_enabled("checkout"));

    fs::write(&path, r#"{"checkout": false}"#).expect("write valid update");
    store.reload().expect("reload valid flags");
    assert!(!store.is_enabled("checkout"));
    assert!(store.last_error().is_none());

    let before = store.current();
    fs::write(&path, r#"{"checkout": {"default": true, "rollout": 101}}"#)
        .expect("write invalid update");
    assert!(store.reload().is_err());
    assert!(Arc::ptr_eq(&before, &store.current()));
    assert!(!store.is_enabled("checkout"));
    assert!(store.last_error().is_some());

    fs::write(&path, r#"{"checkout": true}"#).expect("write recovery update");
    store.reload().expect("reload recovery flags");
    assert!(store.is_enabled("checkout"));
    assert!(store.last_error().is_none());
    let _ = fs::remove_file(&path);
}

#[test]
fn panicking_loader_becomes_an_error_and_keeps_last_known_good() {
    let calls = Arc::new(AtomicUsize::new(0));
    let store = FlagStore::from_loader({
        let calls = Arc::clone(&calls);
        move || {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(FlagRules::new().insert("checkout", true))
            } else {
                panic!("loader exploded");
            }
        }
    })
    .expect("initial load");
    let before = store.current();
    let error = store
        .reload()
        .expect_err("a loader panic must become an error");
    assert!(error.to_string().contains("panicked"));
    assert!(Arc::ptr_eq(&before, &store.current()));
    assert!(store.is_enabled("checkout"));
    assert_eq!(store.last_error(), Some(error));

    let initial = FlagStore::from_loader(|| -> Result<FlagRules, FlagError> {
        panic!("initial loader explosion");
    });
    assert!(initial.is_err());
}

#[test]
fn concurrent_readers_and_reloads_never_observe_torn_rules() {
    let generation = Arc::new(AtomicUsize::new(0));
    let store = FlagStore::from_loader({
        let generation = Arc::clone(&generation);
        move || {
            let next = generation.fetch_add(1, Ordering::SeqCst);
            match next % 3 {
                0 => Ok(FlagRules::new().insert("alpha", true).insert("beta", false)),
                1 => Ok(FlagRules::new().insert("alpha", false).insert("beta", true)),
                _ => Err(FlagError::new("simulated reload failure")),
            }
        }
    })
    .expect("initial loader call");

    let readers = 4;
    let iterations = 1_000;
    let barrier = Arc::new(Barrier::new(readers + 1));
    let mut threads = Vec::with_capacity(readers);
    for _ in 0..readers {
        let handle = store.handle();
        let barrier = Arc::clone(&barrier);
        threads.push(std::thread::spawn(move || {
            let context = EvaluationContext::new();
            barrier.wait();
            for _ in 0..iterations {
                let rules = handle.current();
                assert_ne!(
                    rules.evaluate("alpha", &context),
                    rules.evaluate("beta", &context),
                    "a snapshot mixed two rule generations"
                );
                handle.evaluate("alpha", &context);
            }
        }));
    }
    barrier.wait();
    for _ in 0..iterations {
        let _ = store.reload();
    }
    for thread in threads {
        thread.join().expect("reader thread should not panic");
    }
}
