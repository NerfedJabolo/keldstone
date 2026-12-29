//! Typed cache semantics and fenced leases with a manual clock.
//!
//! Backs `docs/recipes.md#cache-singleflight-and-leases`, the
//! `keldstone-cache` README, and the `keldstone-lease` README.

use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use keldstone_cache::{Cache, CacheConfig, SetOptions};
use keldstone_clock::{Clock, ManualClock};
use keldstone_lease::LeaseManager;

/// Run the cache and lease demo and return a summary.
pub async fn run() -> Result<String, Box<dyn Error>> {
    let cache_clock = Arc::new(ManualClock::unix_epoch());
    let cache_clock_trait: Arc<dyn Clock> = cache_clock.clone();
    let cache = Cache::<String>::memory_with(
        CacheConfig::new(Duration::from_secs(10))
            .stale_while_revalidate(Duration::from_secs(30))
            .max_inflight_loaders(4),
    )
    .with_clock(cache_clock_trait);

    cache.set("greeting", "hello".to_owned()).await?;
    if cache.get("greeting").await?.as_deref() != Some("hello") {
        return Err("cache set/get failed".into());
    }
    cache_clock.advance(Duration::from_secs(11));
    let loader_calls = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&loader_calls);
    let loaded = cache
        .get_or_load("greeting", &[], move || async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok("refreshed".to_owned())
        })
        .await?;
    if loaded != "refreshed" || loader_calls.load(Ordering::SeqCst) != 1 {
        return Err("cache loader was not called exactly once after TTL expiry".into());
    }

    cache
        .set_with(
            "user:1",
            "Ada".to_owned(),
            SetOptions::new(Duration::from_secs(60)).tag("user"),
        )
        .await?;
    cache
        .get_or_load("user:2", &["user"], || async { Ok("Grace".to_owned()) })
        .await?;
    cache.invalidate_tag("user").await?;
    if cache.get("user:1").await?.is_some() || cache.get("user:2").await?.is_some() {
        return Err("tag invalidation left tagged entries behind".into());
    }
    cache.set("user:3", "Lin".to_owned()).await?;
    cache.invalidate_prefix("user:").await?;
    if cache.get("user:3").await?.is_some() {
        return Err("prefix invalidation left a matching entry behind".into());
    }

    let lease_clock = Arc::new(ManualClock::unix_epoch());
    let lease_clock_trait: Arc<dyn Clock> = lease_clock.clone();
    let leases = LeaseManager::memory_with_clock(lease_clock_trait);
    let Some(mut first) = leases
        .try_acquire("invoice-runner", Duration::from_secs(30))
        .await?
    else {
        return Err("first lease acquisition unexpectedly failed".into());
    };
    let first_token = first.fencing_token();
    if leases
        .try_acquire("invoice-runner", Duration::from_secs(30))
        .await?
        .is_some()
    {
        return Err("lease allowed a second concurrent holder".into());
    }

    lease_clock.advance(Duration::from_secs(31));
    if leases.inspect("invoice-runner").await?.is_some() {
        return Err("expired lease was still inspectable".into());
    }
    if first.renew(Duration::from_secs(30)).await? {
        return Err("expired lease handle renewed successfully".into());
    }
    let Some(replacement) = leases
        .try_acquire("invoice-runner", Duration::from_secs(30))
        .await?
    else {
        return Err("expired lease could not be reacquired".into());
    };
    if replacement.fencing_token() <= first_token {
        return Err("reacquisition did not advance the fencing token".into());
    }
    if !replacement.release().await? {
        return Err("current lease release failed".into());
    }

    Ok("cache TTL, tag/prefix invalidation, and fenced lease expiry verified".to_owned())
}
