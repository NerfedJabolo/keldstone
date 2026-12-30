#![cfg(feature = "redis")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keldstone_cache::{
    Cache, CacheConfig, CacheError, RedisCacheStore, RedisSingleflight, RedisSingleflightConfig,
    SetOptions,
};
use tokio::sync::{Notify, Semaphore};

fn unique_prefix(label: &str) -> String {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("keldstone-test-{label}-{}-{stamp}", std::process::id())
}

async fn cache(label: &str, config: CacheConfig, max_entries: usize) -> Option<Cache<String>> {
    let Ok(url) = std::env::var("KELDSTONE_REDIS_URL") else {
        return None;
    };
    let store = RedisCacheStore::connect(&url, max_entries)
        .await
        .expect("connect to Redis")
        .prefix(unique_prefix(label));
    Some(Cache::with_store(Arc::new(store), config))
}

fn singleflight_config() -> RedisSingleflightConfig {
    RedisSingleflightConfig::new(Duration::from_millis(500))
        .wait_timeout(Duration::from_secs(5))
        .poll_interval(Duration::from_millis(10))
        .result_ttl(Duration::from_secs(5))
}

async fn singleflight(label: &str, config: RedisSingleflightConfig) -> Option<RedisSingleflight> {
    let Ok(url) = std::env::var("KELDSTONE_REDIS_URL") else {
        return None;
    };
    Some(
        RedisSingleflight::connect(&url, config)
            .await
            .expect("connect to Redis")
            .prefix(unique_prefix(label)),
    )
}

#[tokio::test]
async fn redis_cache_round_trip_and_invalidation() {
    let Some(cache) = cache("roundtrip", CacheConfig::new(Duration::from_secs(60)), 64).await
    else {
        return;
    };
    cache
        .set_tagged("user:1", "one".to_owned(), &["user"])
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
    assert_eq!(cache.get("user:1").await.unwrap(), Some("one".to_owned()));

    let loaded = cache
        .get_or_load("loaded", &["loaded"], || async { Ok("value".to_owned()) })
        .await
        .unwrap();
    assert_eq!(loaded, "value");
    assert_eq!(cache.get("loaded").await.unwrap(), Some("value".to_owned()));

    cache.invalidate_tag("user").await.unwrap();
    assert_eq!(cache.get("user:1").await.unwrap(), None);
    assert_eq!(cache.get("user:2").await.unwrap(), None);
    assert_eq!(
        cache.get("users:1").await.unwrap(),
        Some("other".to_owned())
    );

    cache.invalidate_prefix("user").await.unwrap();
    assert_eq!(cache.get("users:1").await.unwrap(), None);
    cache.invalidate_prefix("").await.unwrap();
    assert_eq!(cache.get("loaded").await.unwrap(), None);
}

#[tokio::test]
async fn redis_cache_replaces_tag_associations_on_overwrite() {
    let Some(cache) = cache("overwrite", CacheConfig::new(Duration::from_secs(60)), 64).await
    else {
        return;
    };
    cache
        .set_tagged("key", "old".to_owned(), &["old-tag"])
        .await
        .unwrap();
    cache
        .set_tagged("key", "new".to_owned(), &["new-tag"])
        .await
        .unwrap();

    cache.invalidate_tag("old-tag").await.unwrap();
    assert_eq!(cache.get("key").await.unwrap(), Some("new".to_owned()));

    cache.invalidate_tag("new-tag").await.unwrap();
    assert_eq!(cache.get("key").await.unwrap(), None);
    cache.invalidate_prefix("").await.unwrap();
}

#[tokio::test]
async fn redis_cache_enforces_the_entry_limit() {
    let Some(cache) = cache(
        "capacity",
        CacheConfig::new(Duration::from_secs(60)).max_entries(2),
        2,
    )
    .await
    else {
        return;
    };
    cache
        .set_with(
            "short",
            "one".to_owned(),
            SetOptions::new(Duration::from_secs(1)),
        )
        .await
        .unwrap();
    cache.set("long:1", "two".to_owned()).await.unwrap();
    cache.set("long:2", "three".to_owned()).await.unwrap();

    assert_eq!(cache.get("short").await.unwrap(), None);
    assert_eq!(cache.get("long:1").await.unwrap(), Some("two".to_owned()));
    assert_eq!(cache.get("long:2").await.unwrap(), Some("three".to_owned()));
    cache.invalidate_prefix("").await.unwrap();
}

#[tokio::test]
async fn redis_singleflight_runs_one_loader_across_clients() {
    let Some(url) = std::env::var("KELDSTONE_REDIS_URL").ok() else {
        return;
    };
    let prefix = unique_prefix("singleflight-one");
    let config = singleflight_config();
    let first = RedisSingleflight::connect(&url, config.clone())
        .await
        .expect("connect")
        .prefix(prefix.clone());
    let second = RedisSingleflight::connect(&url, config)
        .await
        .expect("connect")
        .prefix(prefix);

    let calls = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let first_task = {
        let client = first.clone();
        let calls = Arc::clone(&calls);
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        tokio::spawn(async move {
            client
                .get_or_load("key", move || async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    started.notify_one();
                    let permit = release.acquire().await.expect("release permit");
                    drop(permit);
                    Ok("leader".to_owned())
                })
                .await
        })
    };
    started.notified().await;

    let second_called = Arc::new(Notify::new());
    let second_task = {
        let client = second.clone();
        let calls = Arc::clone(&calls);
        let called = Arc::clone(&second_called);
        tokio::spawn(async move {
            called.notify_one();
            client
                .get_or_load("key", move || async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok("second".to_owned())
                })
                .await
        })
    };
    second_called.notified().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "a follower must not run the loader"
    );
    release.add_permits(1);
    let first_value = first_task.await.expect("join").expect("leader fill");
    let second_value = second_task.await.expect("join").expect("follower fill");
    assert_eq!(first_value, "leader");
    assert_eq!(second_value, "leader");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn redis_singleflight_acquisition_is_exclusive() {
    let Some(url) = std::env::var("KELDSTONE_REDIS_URL").ok() else {
        return;
    };
    let prefix = unique_prefix("singleflight-exclusive");
    let config = RedisSingleflightConfig::new(Duration::from_secs(5));
    let first = RedisSingleflight::connect(&url, config.clone())
        .await
        .expect("connect")
        .prefix(prefix.clone());
    let second = RedisSingleflight::connect(&url, config)
        .await
        .expect("connect")
        .prefix(prefix);

    let (first_lease, second_lease) =
        tokio::join!(first.try_acquire("key"), second.try_acquire("key"));
    let first_lease = first_lease.expect("first acquire");
    let second_lease = second_lease.expect("second acquire");
    assert_eq!(
        usize::from(first_lease.is_some()) + usize::from(second_lease.is_some()),
        1,
        "exactly one instance must acquire leadership"
    );
    let winner = first_lease.or(second_lease).expect("one winner");
    let token = winner.fencing_token();
    assert!(winner.release().await.expect("release"));

    let next = first
        .try_acquire("key")
        .await
        .expect("reacquire")
        .expect("released leadership");
    assert!(next.fencing_token() > token);
    assert!(next.release().await.expect("release"));
}

#[tokio::test]
async fn redis_singleflight_times_out_followers_without_spinning() {
    let Some(singleflight) = singleflight(
        "singleflight-timeout",
        RedisSingleflightConfig::new(Duration::from_secs(5))
            .wait_timeout(Duration::from_millis(250))
            .poll_interval(Duration::from_millis(20))
            .result_ttl(Duration::from_secs(5)),
    )
    .await
    else {
        return;
    };
    let held = singleflight
        .try_acquire("busy")
        .await
        .expect("acquire")
        .expect("leader");
    let calls = Arc::new(AtomicUsize::new(0));
    let started = std::time::Instant::now();
    let loader_calls = Arc::clone(&calls);
    let error = singleflight
        .get_or_load("busy", move || async move {
            loader_calls.fetch_add(1, Ordering::SeqCst);
            Ok("never".to_owned())
        })
        .await
        .expect_err("follower must time out");
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(200),
        "followers gave up too early: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "follower wait was not bounded: {elapsed:?}"
    );
    assert_eq!(error.to_string(), "distributed cache fill timed out");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(held.release().await.expect("release"));
}

#[tokio::test]
async fn redis_singleflight_expiry_rejects_stale_leader_and_serves_follower() {
    let Some(singleflight) = singleflight(
        "singleflight-expiry",
        RedisSingleflightConfig::new(Duration::from_millis(200))
            .wait_timeout(Duration::from_secs(5))
            .poll_interval(Duration::from_millis(10))
            .result_ttl(Duration::from_secs(5)),
    )
    .await
    else {
        return;
    };
    let stale = singleflight
        .try_acquire("key")
        .await
        .expect("acquire")
        .expect("leader");
    let stale_token = stale.fencing_token();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut replacement = singleflight
        .try_acquire("key")
        .await
        .expect("acquire")
        .expect("replacement after expiry");
    assert!(replacement.fencing_token() > stale_token);
    assert!(
        replacement
            .renew(Duration::from_secs(5))
            .await
            .expect("renew")
    );

    let calls = Arc::new(AtomicUsize::new(0));
    let follower_called = Arc::new(Notify::new());
    let follower = {
        let client = singleflight.clone();
        let calls = Arc::clone(&calls);
        let called = Arc::clone(&follower_called);
        tokio::spawn(async move {
            called.notify_one();
            client
                .get_or_load("key", move || async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok("follower-loader".to_owned())
                })
                .await
        })
    };
    follower_called.notified().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !stale
            .complete(&"stale".to_owned())
            .await
            .expect("stale commit")
    );
    assert!(
        replacement
            .complete(&"fresh".to_owned())
            .await
            .expect("replacement commit")
    );
    let value = follower.await.expect("join").expect("follower fill");
    assert_eq!(value, "fresh");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn redis_singleflight_stale_lease_cannot_renew_or_release_a_new_leader() {
    let Some(singleflight) = singleflight(
        "singleflight-stale",
        RedisSingleflightConfig::new(Duration::from_millis(150))
            .wait_timeout(Duration::from_secs(2))
            .poll_interval(Duration::from_millis(10))
            .result_ttl(Duration::from_secs(2)),
    )
    .await
    else {
        return;
    };
    let mut stale = singleflight
        .try_acquire("key")
        .await
        .expect("acquire")
        .expect("leader");
    let stale_token = stale.fencing_token();
    tokio::time::sleep(Duration::from_millis(250)).await;
    let mut replacement = singleflight
        .try_acquire("key")
        .await
        .expect("acquire")
        .expect("replacement");
    assert!(replacement.fencing_token() > stale_token);
    assert!(
        !stale
            .renew(Duration::from_secs(5))
            .await
            .expect("stale renew")
    );
    assert!(!stale.release().await.expect("stale release"));
    assert!(
        replacement
            .renew(Duration::from_secs(5))
            .await
            .expect("current renew")
    );
    assert!(replacement.release().await.expect("current release"));
}

#[tokio::test]
async fn redis_singleflight_slow_leader_keeps_its_lease_alive() {
    let Some(singleflight) = singleflight(
        "singleflight-heartbeat",
        RedisSingleflightConfig::new(Duration::from_millis(300))
            .wait_timeout(Duration::from_secs(3))
            .poll_interval(Duration::from_millis(10))
            .result_ttl(Duration::from_secs(3)),
    )
    .await
    else {
        return;
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(Notify::new());
    let first = {
        let client = singleflight.clone();
        let calls = Arc::clone(&calls);
        let started = Arc::clone(&started);
        tokio::spawn(async move {
            client
                .get_or_load("key", move || async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    started.notify_one();
                    tokio::time::sleep(Duration::from_millis(900)).await;
                    Ok("leader".to_owned())
                })
                .await
        })
    };
    started.notified().await;
    let second_called = Arc::new(Notify::new());
    let second = {
        let client = singleflight.clone();
        let calls = Arc::clone(&calls);
        let called = Arc::clone(&second_called);
        tokio::spawn(async move {
            called.notify_one();
            client
                .get_or_load("key", move || async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok("follower".to_owned())
                })
                .await
        })
    };
    second_called.notified().await;
    let first_value = first.await.expect("join").expect("leader fill");
    let second_value = second.await.expect("join").expect("follower fill");
    assert_eq!(first_value, "leader");
    assert_eq!(second_value, "leader");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn redis_singleflight_cancelled_leader_releases_leadership() {
    let Some(singleflight) = singleflight(
        "singleflight-cancel",
        RedisSingleflightConfig::new(Duration::from_secs(5))
            .wait_timeout(Duration::from_secs(1))
            .poll_interval(Duration::from_millis(10))
            .result_ttl(Duration::from_secs(2)),
    )
    .await
    else {
        return;
    };
    let started = Arc::new(Notify::new());
    let leader = {
        let client = singleflight.clone();
        let started = Arc::clone(&started);
        tokio::spawn(async move {
            client
                .get_or_load("key", move || async move {
                    started.notify_one();
                    std::future::pending::<Result<String, CacheError>>().await
                })
                .await
        })
    };
    started.notified().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    leader.abort();
    let _ = leader.await;

    let value = tokio::time::timeout(
        Duration::from_secs(3),
        singleflight.get_or_load("key", || async { Ok("recovered".to_owned()) }),
    )
    .await
    .expect("cancelled leader must release promptly")
    .expect("follower fill");
    assert_eq!(value, "recovered");
}

#[tokio::test]
async fn redis_singleflight_publishes_loader_errors_to_followers() {
    let Some(singleflight) = singleflight(
        "singleflight-error",
        RedisSingleflightConfig::new(Duration::from_secs(5))
            .wait_timeout(Duration::from_secs(2))
            .poll_interval(Duration::from_millis(10))
            .result_ttl(Duration::from_secs(2)),
    )
    .await
    else {
        return;
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(Notify::new());
    let leader = {
        let client = singleflight.clone();
        let started = Arc::clone(&started);
        tokio::spawn(async move {
            client
                .get_or_load("key", move || async move {
                    started.notify_one();
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    Err::<String, CacheError>(CacheError::loader("database unavailable"))
                })
                .await
        })
    };
    started.notified().await;
    let follower_called = Arc::new(Notify::new());
    let follower = {
        let client = singleflight.clone();
        let calls = Arc::clone(&calls);
        let called = Arc::clone(&follower_called);
        tokio::spawn(async move {
            called.notify_one();
            client
                .get_or_load("key", move || async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok("unexpected".to_owned())
                })
                .await
        })
    };
    follower_called.notified().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let leader_error = leader.await.expect("join").expect_err("leader error");
    let follower_error = follower.await.expect("join").expect_err("follower error");
    assert_eq!(leader_error.to_string(), "database unavailable");
    assert_eq!(follower_error.to_string(), "database unavailable");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn redis_singleflight_does_not_block_other_keys() {
    let Some(singleflight) = singleflight(
        "singleflight-keys",
        RedisSingleflightConfig::new(Duration::from_secs(5))
            .wait_timeout(Duration::from_secs(2))
            .poll_interval(Duration::from_millis(10))
            .result_ttl(Duration::from_secs(2)),
    )
    .await
    else {
        return;
    };
    let held = singleflight
        .try_acquire("slow")
        .await
        .expect("acquire")
        .expect("leader");
    let value = tokio::time::timeout(
        Duration::from_secs(1),
        singleflight.get_or_load("fast", || async { Ok("fast".to_owned()) }),
    )
    .await
    .expect("another key must not be blocked")
    .expect("fill");
    assert_eq!(value, "fast");
    assert!(held.release().await.expect("release"));
}

#[tokio::test]
async fn redis_cache_distributed_fill_coalesces_and_writes_the_shared_cache() {
    let Some(url) = std::env::var("KELDSTONE_REDIS_URL").ok() else {
        return;
    };
    let prefix = unique_prefix("distributed-cache");
    let singleflight = RedisSingleflight::connect(
        &url,
        RedisSingleflightConfig::new(Duration::from_secs(5))
            .wait_timeout(Duration::from_secs(3))
            .poll_interval(Duration::from_millis(10))
            .result_ttl(Duration::from_secs(3)),
    )
    .await
    .expect("connect")
    .prefix(prefix.clone());
    let store_a = RedisCacheStore::connect(&url, 64)
        .await
        .expect("connect")
        .prefix(prefix.clone());
    let store_b = RedisCacheStore::connect(&url, 64)
        .await
        .expect("connect")
        .prefix(prefix);
    let cache_a =
        Cache::<String>::with_store(Arc::new(store_a), CacheConfig::new(Duration::from_secs(60)));
    let cache_b =
        Cache::<String>::with_store(Arc::new(store_b), CacheConfig::new(Duration::from_secs(60)));

    let calls = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let first = {
        let cache = cache_a.clone();
        let singleflight = singleflight.clone();
        let calls = Arc::clone(&calls);
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        tokio::spawn(async move {
            cache
                .get_or_load_distributed(&singleflight, "key", &["tag"], move || async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    started.notify_one();
                    let permit = release.acquire().await.expect("release permit");
                    drop(permit);
                    Ok("leader".to_owned())
                })
                .await
        })
    };
    started.notified().await;
    let second_called = Arc::new(Notify::new());
    let second = {
        let cache = cache_b.clone();
        let singleflight = singleflight.clone();
        let calls = Arc::clone(&calls);
        let called = Arc::clone(&second_called);
        tokio::spawn(async move {
            called.notify_one();
            cache
                .get_or_load_distributed(&singleflight, "key", &["tag"], move || async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok("follower".to_owned())
                })
                .await
        })
    };
    second_called.notified().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "only the distributed leader may run the loader"
    );
    release.add_permits(1);
    let first_value = first.await.expect("join").expect("leader fill");
    let second_value = second.await.expect("join").expect("follower fill");
    assert_eq!(first_value, "leader");
    assert_eq!(second_value, "leader");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        cache_a.get("key").await.expect("cache read"),
        Some("leader".to_owned())
    );
    assert_eq!(
        cache_b.get("key").await.expect("cache read"),
        Some("leader".to_owned())
    );

    let loader_calls = Arc::clone(&calls);
    let cached = cache_b
        .get_or_load_distributed(&singleflight, "key", &["tag"], move || async move {
            loader_calls.fetch_add(1, Ordering::SeqCst);
            Ok("unexpected".to_owned())
        })
        .await
        .expect("fresh cache hit");
    assert_eq!(cached, "leader");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn redis_cache_distributed_fill_fails_closed_without_a_redis_store() {
    let Some(singleflight) = singleflight("distributed-memory", singleflight_config()).await else {
        return;
    };
    let cache = Cache::<String>::memory_with(CacheConfig::new(Duration::from_secs(60)));
    let calls = Arc::new(AtomicUsize::new(0));
    let loader_calls = Arc::clone(&calls);
    let error = cache
        .get_or_load_distributed(&singleflight, "key", &[], move || async move {
            loader_calls.fetch_add(1, Ordering::SeqCst);
            Ok("value".to_owned())
        })
        .await
        .expect_err("a non-Redis store must fail closed");
    assert!(error.to_string().contains("Redis cache store"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn redis_cache_distributed_fill_keeps_stale_fallback() {
    let Some(url) = std::env::var("KELDSTONE_REDIS_URL").ok() else {
        return;
    };
    let prefix = unique_prefix("distributed-stale");
    let singleflight = RedisSingleflight::connect(&url, singleflight_config())
        .await
        .expect("connect")
        .prefix(prefix.clone());
    let store = RedisCacheStore::connect(&url, 64)
        .await
        .expect("connect")
        .prefix(prefix);
    let cache = Cache::<String>::with_store(
        Arc::new(store),
        CacheConfig::new(Duration::from_millis(100))
            .stale_while_revalidate(Duration::from_secs(2))
            .serve_stale_on_error(true),
    );
    cache
        .set("key", "stale".to_owned())
        .await
        .expect("set stale value");
    tokio::time::sleep(Duration::from_millis(150)).await;

    let calls = Arc::new(AtomicUsize::new(0));
    let loader_calls = Arc::clone(&calls);
    let value = cache
        .get_or_load_distributed(&singleflight, "key", &[], move || async move {
            loader_calls.fetch_add(1, Ordering::SeqCst);
            Err::<String, CacheError>(CacheError::loader("database unavailable"))
        })
        .await
        .expect("stale fallback");
    assert_eq!(value, "stale");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    cache.invalidate_prefix("").await.expect("cleanup");
}
