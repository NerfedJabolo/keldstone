#![cfg(feature = "redis")]

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keldstone_cache::{Cache, CacheConfig, RedisCacheStore, SetOptions};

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
