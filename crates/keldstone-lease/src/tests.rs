use std::sync::Arc;
use std::time::Duration;

use keldstone_clock::{Clock, ManualClock};

use crate::{
    LeaseBackend, LeaseError, LeaseManager, MAX_LEASE_NAME_BYTES, MAX_TTL, MemoryLeaseBackend,
};

fn manager_with_capacity(capacity: usize) -> (LeaseManager, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::unix_epoch());
    let backend = MemoryLeaseBackend::with_clock(clock.clone()).capacity(capacity);
    (LeaseManager::new(backend), clock)
}

fn manager() -> (LeaseManager, Arc<ManualClock>) {
    manager_with_capacity(8)
}

fn millis(value: u64) -> Duration {
    Duration::from_millis(value)
}

#[tokio::test]
async fn contention_release_and_reacquisition_rotate_the_fencing_token() {
    let (manager, _clock) = manager();
    let first = manager
        .try_acquire("orders:42", millis(1_000))
        .await
        .expect("acquire")
        .expect("lease available");
    let first_token = first.fencing_token();
    assert_eq!(first.name(), "orders:42");
    assert!(
        manager
            .try_acquire("orders:42", millis(1_000))
            .await
            .expect("contend")
            .is_none()
    );
    let other = manager
        .try_acquire("orders:43", millis(1_000))
        .await
        .expect("acquire other")
        .expect("other lease available");
    assert!(other.fencing_token() > first_token);
    assert!(other.release().await.expect("release other"));

    assert!(first.release().await.expect("release"));
    let second = manager
        .try_acquire("orders:42", millis(1_000))
        .await
        .expect("reacquire")
        .expect("released lease available");
    assert!(second.fencing_token() > first_token);
    assert!(second.release().await.expect("release"));
}

#[tokio::test]
async fn renewal_extends_expiry_without_rotating_the_token() {
    let (manager, clock) = manager();
    let mut lease = manager
        .try_acquire("billing:run", millis(1_000))
        .await
        .expect("acquire")
        .expect("lease available");
    let token = lease.fencing_token();
    clock.advance(millis(600));
    assert!(!lease.is_expired_at(clock.now()));
    assert_eq!(lease.remaining_at(clock.now()), millis(400));
    assert!(lease.renew(millis(1_000)).await.expect("renew"));
    assert_eq!(lease.fencing_token(), token);
    assert_eq!(lease.expires_at(), clock.now() + millis(1_000));
    clock.advance(millis(999));
    assert!(
        manager
            .try_acquire("billing:run", millis(1_000))
            .await
            .expect("contend")
            .is_none()
    );
    clock.advance(millis(2));
    assert!(lease.is_expired_at(clock.now()));
    assert!(
        manager
            .inspect("billing:run")
            .await
            .expect("inspect")
            .is_none()
    );
    let replacement = manager
        .try_acquire("billing:run", millis(1_000))
        .await
        .expect("reacquire")
        .expect("expired lease reacquired");
    assert!(replacement.fencing_token() > token);
    assert!(!lease.renew(millis(1_000)).await.expect("stale renew"));
    assert!(replacement.release().await.expect("release"));
}

#[tokio::test]
async fn expired_lease_rejects_stale_renew_and_release() {
    let (manager, clock) = manager();
    let lease = manager
        .try_acquire("job:7", millis(100))
        .await
        .expect("acquire")
        .expect("lease available");
    let token = lease.fencing_token();
    let mut stale = lease.clone();
    clock.advance(millis(101));
    assert!(manager.inspect("job:7").await.expect("inspect").is_none());
    assert!(!stale.renew(millis(100)).await.expect("stale renew"));
    let expired_for_release = stale.clone();
    assert!(
        !expired_for_release
            .release()
            .await
            .expect("expired release")
    );
    let replacement = manager
        .try_acquire("job:7", millis(1_000))
        .await
        .expect("reacquire")
        .expect("expired lease reacquired");
    assert!(replacement.fencing_token() > token);
    assert!(!stale.renew(millis(1_000)).await.expect("stale renew"));
    assert!(!stale.release().await.expect("stale release"));
    let status = manager
        .inspect("job:7")
        .await
        .expect("inspect")
        .expect("current holder");
    assert_eq!(status.fencing_token, replacement.fencing_token());
    assert!(replacement.release().await.expect("release"));
}

#[tokio::test]
async fn dropping_a_lease_does_not_release_it() {
    let (manager, clock) = manager();
    let lease = manager
        .try_acquire("cleanup", millis(1_000))
        .await
        .expect("acquire")
        .expect("lease available");
    let token = lease.fencing_token();
    let mut stale = lease.clone();
    drop(lease);
    assert!(
        manager
            .try_acquire("cleanup", millis(1_000))
            .await
            .expect("contend")
            .is_none()
    );
    clock.advance(millis(1_001));
    assert!(!stale.renew(millis(1_000)).await.expect("stale renew"));
    let replacement = manager
        .try_acquire("cleanup", millis(1_000))
        .await
        .expect("reacquire")
        .expect("expired lease reacquired");
    assert!(replacement.fencing_token() > token);
    assert!(!stale.release().await.expect("stale release"));
    assert!(replacement.release().await.expect("release"));
}

#[tokio::test]
async fn stale_holder_cannot_release_a_new_owner() {
    let (manager, _clock) = manager();
    let lease = manager
        .try_acquire("resource", millis(1_000))
        .await
        .expect("acquire")
        .expect("lease available");
    let mut stale = lease.clone();
    assert!(lease.release().await.expect("release"));
    let replacement = manager
        .try_acquire("resource", millis(1_000))
        .await
        .expect("reacquire")
        .expect("released lease available");
    assert!(replacement.fencing_token() > stale.fencing_token());
    assert!(!stale.renew(millis(1_000)).await.expect("stale renew"));
    assert!(!stale.release().await.expect("stale release"));
    let status = manager
        .inspect("resource")
        .await
        .expect("inspect")
        .expect("new owner");
    assert_eq!(status.fencing_token, replacement.fencing_token());
    assert!(replacement.release().await.expect("release"));
}

#[tokio::test]
async fn memory_backend_is_bounded_and_reclaims_expired_entries() {
    let (manager, clock) = manager_with_capacity(1);
    let lease = manager
        .try_acquire("a", millis(100))
        .await
        .expect("acquire")
        .expect("lease available");
    let token = lease.fencing_token();
    let capacity = manager
        .try_acquire("b", millis(100))
        .await
        .expect_err("capacity");
    assert_eq!(capacity, LeaseError::Capacity);
    clock.advance(millis(101));
    let other = manager
        .try_acquire("b", millis(100))
        .await
        .expect("acquire after expiry")
        .expect("expired entry reclaimed");
    assert!(other.fencing_token() > token);
    let capacity = manager
        .try_acquire("c", millis(100))
        .await
        .expect_err("capacity");
    assert_eq!(capacity, LeaseError::Capacity);
}

#[tokio::test]
async fn names_and_ttls_are_validated() {
    let (manager, _clock) = manager();
    let long_name = "a".repeat(MAX_LEASE_NAME_BYTES + 1);
    let empty_name = manager
        .try_acquire("", millis(100))
        .await
        .expect_err("empty name");
    assert_eq!(empty_name, LeaseError::InvalidName);
    let long = manager
        .try_acquire(&long_name, millis(100))
        .await
        .expect_err("long name");
    assert_eq!(long, LeaseError::InvalidName);
    let whitespace = manager
        .try_acquire("bad name", millis(100))
        .await
        .expect_err("whitespace");
    assert_eq!(whitespace, LeaseError::InvalidName);
    let braces = manager
        .try_acquire("bad{name}", millis(100))
        .await
        .expect_err("braces");
    assert_eq!(braces, LeaseError::InvalidName);
    let zero_ttl = manager
        .try_acquire("ok", Duration::ZERO)
        .await
        .expect_err("zero ttl");
    assert_eq!(zero_ttl, LeaseError::InvalidTtl);
    let sub_millisecond = manager
        .try_acquire("ok", Duration::from_micros(500))
        .await
        .expect_err("sub-millisecond ttl");
    assert_eq!(sub_millisecond, LeaseError::InvalidTtl);
    let long_ttl = manager
        .try_acquire("ok", MAX_TTL + Duration::from_millis(1))
        .await
        .expect_err("long ttl");
    assert_eq!(long_ttl, LeaseError::InvalidTtl);
    let max_ttl = manager
        .try_acquire("ok", MAX_TTL)
        .await
        .expect("maximum ttl")
        .expect("lease available");
    assert!(max_ttl.release().await.expect("release"));
}

#[tokio::test]
async fn backends_validate_owner_credentials_directly() {
    let backend = MemoryLeaseBackend::new();
    let result = backend.try_acquire("name", "", millis(100)).await;
    assert_eq!(result.err(), Some(LeaseError::InvalidOwner));
}

#[tokio::test]
async fn errors_do_not_echo_lease_names() {
    let (manager, _clock) = manager();
    let error = manager
        .try_acquire("secret-lease-name", Duration::ZERO)
        .await
        .expect_err("invalid ttl");
    assert!(!error.to_string().contains("secret-lease-name"));
}

#[tokio::test]
async fn lease_debug_omits_owner_credentials() {
    let (manager, _clock) = manager();
    let lease = manager
        .try_acquire("debug", millis(100))
        .await
        .expect("acquire")
        .expect("lease available");
    let debug = format!("{lease:?}");
    assert!(debug.contains("fencing_token"));
    assert!(!debug.contains("owner"));
}

#[tokio::test]
async fn concurrent_acquisitions_have_one_winner_and_rotate_tokens() {
    let (manager, _clock) = manager();
    let mut tasks = Vec::new();
    for _ in 0..16 {
        let manager = manager.clone();
        tasks.push(tokio::spawn(async move {
            manager.try_acquire("contended", millis(1_000)).await
        }));
    }
    let mut winners = Vec::new();
    for task in tasks {
        if let Some(lease) = task.await.expect("join").expect("acquire") {
            winners.push(lease);
        }
    }
    assert_eq!(
        winners.len(),
        1,
        "exactly one concurrent acquisition may win"
    );
    let winner = winners.pop().expect("winner");
    let token = winner.fencing_token();
    assert!(winner.release().await.expect("release"));
    let next = manager
        .try_acquire("contended", millis(1_000))
        .await
        .expect("reacquire")
        .expect("lease available");
    assert!(next.fencing_token() > token);
    assert!(next.release().await.expect("release"));
}

#[tokio::test]
async fn backends_reject_wrong_owner_and_stale_fencing_token() {
    let backend = MemoryLeaseBackend::new();
    let ttl = millis(1_000);
    let active = backend
        .try_acquire("protected", "owner-a", ttl)
        .await
        .expect("acquire")
        .expect("lease available");
    let token = active.fencing_token;
    assert!(
        backend
            .renew("protected", "owner-b", token, ttl)
            .await
            .expect("renew")
            .is_none()
    );
    assert!(
        backend
            .renew("protected", "owner-a", token + 1, ttl)
            .await
            .expect("renew")
            .is_none()
    );
    assert!(
        !backend
            .release("protected", "owner-b", token)
            .await
            .expect("release")
    );
    assert!(
        !backend
            .release("protected", "owner-a", token + 1)
            .await
            .expect("release")
    );
    let current = backend
        .inspect("protected")
        .await
        .expect("inspect")
        .expect("still active");
    assert_eq!(current.fencing_token, token);
    assert!(
        backend
            .release("protected", "owner-a", token)
            .await
            .expect("release")
    );
    assert!(
        backend
            .inspect("protected")
            .await
            .expect("inspect")
            .is_none()
    );
}

#[tokio::test]
async fn current_check_tracks_expiry_and_replacement_without_extending() {
    let (manager, clock) = manager();
    let lease = manager
        .try_acquire("ticket", millis(100))
        .await
        .expect("acquire")
        .expect("lease available");
    assert!(lease.is_current().await.expect("current"));
    clock.advance(millis(50));
    assert!(lease.is_current().await.expect("still current"));
    clock.advance(millis(51));
    assert!(!lease.is_current().await.expect("expired"));
    let replacement = manager
        .try_acquire("ticket", millis(1_000))
        .await
        .expect("reacquire")
        .expect("expired lease reacquired");
    assert!(!lease.is_current().await.expect("replaced"));
    assert!(replacement.is_current().await.expect("current replacement"));
    let replacement_clone = replacement.clone();
    assert!(replacement.release().await.expect("release"));
    assert!(!replacement_clone.is_current().await.expect("released"));
}
