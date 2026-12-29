use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use keldstone_cache::{Cache, CacheConfig, CacheError, SetOptions};
use keldstone_clock::ManualClock;
use tokio::sync::{Notify, Semaphore};

fn cache_with(ttl: Duration, stale_window: Duration) -> (Cache<String>, ManualClock) {
    cache_with_config(CacheConfig::new(ttl).stale_while_revalidate(stale_window))
}

fn cache_with_config(config: CacheConfig) -> (Cache<String>, ManualClock) {
    let clock = ManualClock::unix_epoch();
    let cache = Cache::<String>::memory_with(config).with_clock(Arc::new(clock.clone()));
    (cache, clock)
}

#[tokio::test]
async fn ttl_expiry_uses_the_injected_clock() {
    let (cache, clock) = cache_with(Duration::from_secs(10), Duration::ZERO);
    cache.set("key", "value".to_owned()).await.unwrap();
    assert_eq!(cache.get("key").await.unwrap(), Some("value".to_owned()));

    clock.advance(Duration::from_millis(9_999));
    assert_eq!(cache.get("key").await.unwrap(), Some("value".to_owned()));

    clock.advance(Duration::from_millis(1));
    assert_eq!(cache.get("key").await.unwrap(), None);
}

#[tokio::test]
async fn tag_and_prefix_invalidation_remove_the_right_entries() {
    let (cache, _) = cache_with(Duration::from_secs(60), Duration::ZERO);
    cache
        .set_tagged("user:1", "one".to_owned(), &["user", "v1"])
        .await
        .unwrap();
    cache
        .set_tagged("user:2", "two".to_owned(), &["user"])
        .await
        .unwrap();
    cache
        .set_tagged("users:1", "other".to_owned(), &["other"])
        .await
        .unwrap();
    cache
        .set_tagged("vip", "vip".to_owned(), &["v1"])
        .await
        .unwrap();

    cache.invalidate_tag("user").await.unwrap();
    assert_eq!(cache.get("user:1").await.unwrap(), None);
    assert_eq!(cache.get("user:2").await.unwrap(), None);
    assert_eq!(
        cache.get("users:1").await.unwrap(),
        Some("other".to_owned())
    );
    assert_eq!(cache.get("vip").await.unwrap(), Some("vip".to_owned()));

    cache.set("user:3", "three".to_owned()).await.unwrap();
    cache.set("user:4", "four".to_owned()).await.unwrap();
    cache.invalidate_prefix("user:").await.unwrap();
    assert_eq!(cache.get("user:3").await.unwrap(), None);
    assert_eq!(cache.get("user:4").await.unwrap(), None);
    assert_eq!(
        cache.get("users:1").await.unwrap(),
        Some("other".to_owned())
    );
}

#[tokio::test]
async fn concurrent_loads_for_one_key_are_coalesced() {
    let cache = Cache::<String>::memory_with(CacheConfig::new(Duration::from_secs(60)));
    let calls = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let cache = cache.clone();
        let calls = Arc::clone(&calls);
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        tasks.push(tokio::spawn(async move {
            cache
                .get_or_load("key", &[], move || async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    started.notify_one();
                    let permit = release.acquire().await.expect("release permit");
                    drop(permit);
                    Ok("loaded".to_owned())
                })
                .await
        }));
    }

    started.notified().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    release.add_permits(1);

    for task in tasks {
        assert_eq!(task.await.unwrap().unwrap(), "loaded");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn stale_while_revalidate_returns_stale_and_refreshes_in_background() {
    let (cache, clock) = cache_with(Duration::from_secs(10), Duration::from_secs(30));
    cache.set("key", "old".to_owned()).await.unwrap();
    clock.advance(Duration::from_secs(11));

    let calls = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let loader_calls = Arc::clone(&calls);
    let loader_started = Arc::clone(&started);
    let loader_release = Arc::clone(&release);
    let loader = move || async move {
        loader_calls.fetch_add(1, Ordering::SeqCst);
        loader_started.notify_one();
        let permit = loader_release.acquire().await.expect("release permit");
        drop(permit);
        Ok("new".to_owned())
    };

    let stale = tokio::time::timeout(
        Duration::from_secs(1),
        cache.get_or_load_swr("key", &["tag"], loader),
    )
    .await
    .expect("stale hit must not wait for the loader")
    .unwrap();
    assert_eq!(stale, "old");

    started.notified().await;
    release.add_permits(1);
    wait_for_value(&cache, "key", "new").await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn loader_failure_falls_back_to_stale_when_enabled() {
    let config = CacheConfig::new(Duration::from_secs(10))
        .stale_while_revalidate(Duration::from_secs(30))
        .serve_stale_on_error(true);
    let (cache, clock) = cache_with_config(config);
    cache.set("key", "old".to_owned()).await.unwrap();
    clock.advance(Duration::from_secs(11));

    let calls = Arc::new(AtomicUsize::new(0));
    let loader_calls = Arc::clone(&calls);
    let value = cache
        .get_or_load("key", &[], move || async move {
            loader_calls.fetch_add(1, Ordering::SeqCst);
            Err(CacheError::loader("database unavailable"))
        })
        .await
        .unwrap();
    assert_eq!(value, "old");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn loader_failure_without_stale_fallback_returns_the_error() {
    let config = CacheConfig::new(Duration::from_secs(10))
        .stale_while_revalidate(Duration::from_secs(30))
        .serve_stale_on_error(false);
    let (cache, clock) = cache_with_config(config);
    cache.set("key", "old".to_owned()).await.unwrap();
    clock.advance(Duration::from_secs(11));

    let calls = Arc::new(AtomicUsize::new(0));
    let loader_calls = Arc::clone(&calls);
    let error = cache
        .get_or_load("key", &[], move || async move {
            loader_calls.fetch_add(1, Ordering::SeqCst);
            Err(CacheError::loader("database unavailable"))
        })
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "database unavailable");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn stale_fallback_ends_with_the_stale_window() {
    let config = CacheConfig::new(Duration::from_secs(10))
        .stale_while_revalidate(Duration::from_secs(30))
        .serve_stale_on_error(true);
    let (cache, clock) = cache_with_config(config);
    cache.set("key", "old".to_owned()).await.unwrap();
    clock.advance(Duration::from_secs(41));

    let result = cache
        .get_or_load("key", &[], || async {
            Err(CacheError::loader("database unavailable"))
        })
        .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn capacity_evicts_the_least_recently_used_entry() {
    let (cache, _) = cache_with_config(CacheConfig::new(Duration::from_secs(60)).max_entries(2));
    cache.set("a", "a".to_owned()).await.unwrap();
    cache.set("b", "b".to_owned()).await.unwrap();
    assert_eq!(cache.get("a").await.unwrap(), Some("a".to_owned()));

    cache.set("c", "c".to_owned()).await.unwrap();
    assert_eq!(cache.get("a").await.unwrap(), Some("a".to_owned()));
    assert_eq!(cache.get("b").await.unwrap(), None);
    assert_eq!(cache.get("c").await.unwrap(), Some("c".to_owned()));
}

#[tokio::test]
async fn inflight_loader_limit_bounds_distinct_keys() {
    let cache = Cache::<String>::memory_with(
        CacheConfig::new(Duration::from_secs(60)).max_inflight_loaders(1),
    );
    let started = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let first = {
        let cache = cache.clone();
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        tokio::spawn(async move {
            cache
                .get_or_load("a", &[], move || async move {
                    started.notify_one();
                    let permit = release.acquire().await.expect("release permit");
                    drop(permit);
                    Ok("a".to_owned())
                })
                .await
        })
    };

    started.notified().await;
    let second = cache
        .get_or_load("b", &[], || async { Ok("b".to_owned()) })
        .await
        .unwrap_err();
    assert!(second.to_string().contains("in-flight"));

    release.add_permits(1);
    assert_eq!(first.await.unwrap().unwrap(), "a");

    let after_release = cache
        .get_or_load("b", &[], || async { Ok("b".to_owned()) })
        .await
        .unwrap();
    assert_eq!(after_release, "b");
}

#[tokio::test]
async fn expired_entry_is_loaded_again_and_replaces_tags() {
    let (cache, clock) = cache_with(Duration::from_secs(10), Duration::ZERO);
    cache
        .set_with(
            "key",
            "old".to_owned(),
            SetOptions::new(Duration::from_secs(10)).tag("old"),
        )
        .await
        .unwrap();
    clock.advance(Duration::from_secs(11));
    let value = cache
        .get_or_load("key", &[], || async { Ok("new".to_owned()) })
        .await
        .unwrap();
    assert_eq!(value, "new");
    cache.invalidate_tag("old").await.unwrap();
    assert_eq!(cache.get("key").await.unwrap(), Some("new".to_owned()));
}

async fn wait_for_value(cache: &Cache<String>, key: &str, expected: &str) {
    let updated = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if cache.get(key).await.unwrap().as_deref() == Some(expected) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    assert!(
        updated.is_ok(),
        "background refresh did not update the cache"
    );
}
