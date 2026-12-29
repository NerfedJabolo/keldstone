//! SCIM persistence boundary and bounded in-memory store.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use crate::error::{ScimError, ScimResult};
use crate::model::{ScimGroup, ScimToken, ScimTokenRecord, ScimUser};

/// A boxed SCIM-store future.
pub type ScimStoreFuture<'a, T> = Pin<Box<dyn Future<Output = ScimResult<T>> + Send + 'a>>;

/// Default capacity for each in-memory SCIM collection.
pub const DEFAULT_MEMORY_CAPACITY: usize = 10_000;
/// Largest capacity accepted by [`MemoryScimStore::with_capacity`].
pub const MAX_MEMORY_CAPACITY: usize = 100_000;

/// Application-owned SCIM persistence.
///
/// Stores persist token secret digests, never raw tokens. They enforce unique
/// constraints for token ids and hashes, organization-scoped userName/email/
/// externalId values, organization-scoped group display names, and group member
/// pairs. Business validation and organization membership invariants live in
/// the service.
pub trait ScimStore: Send + Sync + 'static {
    /// Insert a newly issued token record.
    fn create_token<'a>(&'a self, record: ScimTokenRecord) -> ScimStoreFuture<'a, ()>;
    /// Find a token record by public id.
    fn find_token<'a>(&'a self, token_id: &'a str) -> ScimStoreFuture<'a, Option<ScimTokenRecord>>;
    /// List tokens for one organization in deterministic order.
    fn list_tokens<'a>(&'a self, organization_id: &'a str) -> ScimStoreFuture<'a, Vec<ScimToken>>;
    /// Revoke a token if it exists. Revocation is idempotent: an already
    /// revoked token keeps its original revocation time. Returns whether the
    /// token exists in the organization.
    fn revoke_token<'a>(
        &'a self,
        organization_id: &'a str,
        token_id: &'a str,
        revoked_at: u64,
    ) -> ScimStoreFuture<'a, bool>;
    /// Atomically replace an active token's secret digest.
    ///
    /// Returns the updated token metadata, or `None` when the token does not
    /// exist in the organization or is already revoked.
    fn rotate_token<'a>(
        &'a self,
        organization_id: &'a str,
        token_id: &'a str,
        secret_hash: &'a str,
        rotated_at: u64,
    ) -> ScimStoreFuture<'a, Option<ScimToken>>;

    /// Insert a user mapping.
    fn create_user<'a>(&'a self, user: ScimUser) -> ScimStoreFuture<'a, ()>;
    /// Find a user mapping in one organization by SCIM id.
    fn find_user<'a>(
        &'a self,
        organization_id: &'a str,
        user_id: &'a str,
    ) -> ScimStoreFuture<'a, Option<ScimUser>>;
    /// Find a user mapping in one organization by underlying auth user id.
    fn find_user_by_auth_id<'a>(
        &'a self,
        organization_id: &'a str,
        auth_user_id: &'a str,
    ) -> ScimStoreFuture<'a, Option<ScimUser>>;
    /// Find a user mapping in one organization by normalized email.
    fn find_user_by_email<'a>(
        &'a self,
        organization_id: &'a str,
        email: &'a str,
    ) -> ScimStoreFuture<'a, Option<ScimUser>>;
    /// Find a user mapping in one organization by userName (case-insensitive).
    fn find_user_by_user_name<'a>(
        &'a self,
        organization_id: &'a str,
        user_name: &'a str,
    ) -> ScimStoreFuture<'a, Option<ScimUser>>;
    /// Find a user mapping in one organization by externalId.
    fn find_user_by_external_id<'a>(
        &'a self,
        organization_id: &'a str,
        external_id: &'a str,
    ) -> ScimStoreFuture<'a, Option<ScimUser>>;
    /// List all user mappings in one organization in deterministic order.
    fn list_users<'a>(&'a self, organization_id: &'a str) -> ScimStoreFuture<'a, Vec<ScimUser>>;
    /// Replace an existing user mapping.
    fn update_user<'a>(&'a self, user: ScimUser) -> ScimStoreFuture<'a, ()>;
    /// Delete a user mapping. Returns whether it existed.
    fn delete_user<'a>(
        &'a self,
        organization_id: &'a str,
        user_id: &'a str,
    ) -> ScimStoreFuture<'a, bool>;

    /// Insert a group and its member ids.
    fn create_group<'a>(&'a self, group: ScimGroup) -> ScimStoreFuture<'a, ()>;
    /// Find a group in one organization by SCIM id.
    fn find_group<'a>(
        &'a self,
        organization_id: &'a str,
        group_id: &'a str,
    ) -> ScimStoreFuture<'a, Option<ScimGroup>>;
    /// List groups in one organization in deterministic order.
    fn list_groups<'a>(&'a self, organization_id: &'a str) -> ScimStoreFuture<'a, Vec<ScimGroup>>;
    /// Replace an existing group and its member set.
    fn update_group<'a>(&'a self, group: ScimGroup) -> ScimStoreFuture<'a, ()>;
    /// Delete a group. Returns whether it existed.
    fn delete_group<'a>(
        &'a self,
        organization_id: &'a str,
        group_id: &'a str,
    ) -> ScimStoreFuture<'a, bool>;
}

/// Bounded in-memory SCIM store for tests and single-process applications.
///
/// The store is cloneable and shared through an `Arc` internally. It caps the
/// number of tokens, users, and groups separately; reaching capacity returns a
/// conflict rather than silently evicting live records.
#[derive(Clone)]
pub struct MemoryScimStore {
    state: Arc<Mutex<State>>,
    capacity: usize,
}

impl Default for MemoryScimStore {
    fn default() -> Self {
        Self::new()
    }
}

struct State {
    tokens: HashMap<String, ScimTokenRecord>,
    users: HashMap<String, ScimUser>,
    groups: HashMap<String, ScimGroup>,
}

impl MemoryScimStore {
    /// Create an empty store with the default capacity of 10,000 records per
    /// collection.
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_MEMORY_CAPACITY)
    }

    /// Create an empty store with a bounded per-collection capacity.
    ///
    /// Values are clamped to 1-100,000.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                tokens: HashMap::new(),
                users: HashMap::new(),
                groups: HashMap::new(),
            })),
            capacity: capacity.clamp(1, MAX_MEMORY_CAPACITY),
        }
    }

    /// The effective per-collection capacity.
    pub fn capacity(&self) -> usize {
        self.capacity
    }
}

fn store_unavailable() -> ScimError {
    ScimError::internal()
}

fn capacity_reached() -> ScimError {
    ScimError::conflict("SCIM store capacity reached")
}

fn unique(detail: &'static str) -> ScimError {
    ScimError::uniqueness(detail)
}

fn same_user_name(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right)
}

fn same_optional(left: Option<&str>, right: Option<&str>) -> bool {
    left.is_some_and(|left| right == Some(left))
}

fn normalize_members(members: &mut Vec<String>) {
    members.sort();
    members.dedup();
}

impl ScimStore for MemoryScimStore {
    fn create_token<'a>(&'a self, record: ScimTokenRecord) -> ScimStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            if state.tokens.len() >= self.capacity {
                return Err(capacity_reached());
            }
            if state.tokens.contains_key(&record.token.id) {
                return Err(unique("SCIM token already exists"));
            }
            if state
                .tokens
                .values()
                .any(|existing| existing.secret_hash == record.secret_hash)
            {
                return Err(unique("SCIM token secret already exists"));
            }
            state.tokens.insert(record.token.id.clone(), record);
            Ok(())
        })
    }

    fn find_token<'a>(&'a self, token_id: &'a str) -> ScimStoreFuture<'a, Option<ScimTokenRecord>> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .map_err(|_| store_unavailable())?
                .tokens
                .get(token_id)
                .cloned())
        })
    }

    fn list_tokens<'a>(&'a self, organization_id: &'a str) -> ScimStoreFuture<'a, Vec<ScimToken>> {
        Box::pin(async move {
            let state = self.state.lock().map_err(|_| store_unavailable())?;
            let mut tokens = state
                .tokens
                .values()
                .filter(|record| record.token.organization_id == organization_id)
                .map(|record| record.token.clone())
                .collect::<Vec<_>>();
            tokens.sort_by(|left, right| {
                left.created_at
                    .cmp(&right.created_at)
                    .then_with(|| left.id.cmp(&right.id))
            });
            Ok(tokens)
        })
    }

    fn revoke_token<'a>(
        &'a self,
        organization_id: &'a str,
        token_id: &'a str,
        revoked_at: u64,
    ) -> ScimStoreFuture<'a, bool> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            let Some(record) = state.tokens.get_mut(token_id) else {
                return Ok(false);
            };
            if record.token.organization_id != organization_id {
                return Ok(false);
            }
            if record.token.revoked_at.is_none() {
                record.token.revoked_at = Some(revoked_at);
            }
            Ok(true)
        })
    }

    fn rotate_token<'a>(
        &'a self,
        organization_id: &'a str,
        token_id: &'a str,
        secret_hash: &'a str,
        rotated_at: u64,
    ) -> ScimStoreFuture<'a, Option<ScimToken>> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            if state.tokens.values().any(|existing| {
                existing.token.id != token_id && existing.secret_hash == secret_hash
            }) {
                return Err(unique("SCIM token secret already exists"));
            }
            let Some(record) = state.tokens.get_mut(token_id) else {
                return Ok(None);
            };
            if record.token.organization_id != organization_id || record.token.revoked_at.is_some()
            {
                return Ok(None);
            }
            record.secret_hash = secret_hash.to_owned();
            record.token.rotated_at = Some(rotated_at);
            Ok(Some(record.token.clone()))
        })
    }

    fn create_user<'a>(&'a self, user: ScimUser) -> ScimStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            if state.users.len() >= self.capacity {
                return Err(capacity_reached());
            }
            if state.users.contains_key(&user.id) {
                return Err(unique("SCIM user already exists"));
            }
            if state.users.values().any(|existing| {
                existing.organization_id == user.organization_id
                    && (existing.auth_user_id == user.auth_user_id
                        || existing.email.eq_ignore_ascii_case(&user.email)
                        || same_user_name(&existing.user_name, &user.user_name)
                        || same_optional(
                            existing.external_id.as_deref(),
                            user.external_id.as_deref(),
                        ))
            }) {
                return Err(unique(
                    "userName, email, externalId, or auth user already exists",
                ));
            }
            state.users.insert(user.id.clone(), user);
            Ok(())
        })
    }

    fn find_user<'a>(
        &'a self,
        organization_id: &'a str,
        user_id: &'a str,
    ) -> ScimStoreFuture<'a, Option<ScimUser>> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .map_err(|_| store_unavailable())?
                .users
                .get(user_id)
                .filter(|user| user.organization_id == organization_id)
                .cloned())
        })
    }

    fn find_user_by_auth_id<'a>(
        &'a self,
        organization_id: &'a str,
        auth_user_id: &'a str,
    ) -> ScimStoreFuture<'a, Option<ScimUser>> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .map_err(|_| store_unavailable())?
                .users
                .values()
                .find(|user| {
                    user.organization_id == organization_id && user.auth_user_id == auth_user_id
                })
                .cloned())
        })
    }

    fn find_user_by_email<'a>(
        &'a self,
        organization_id: &'a str,
        email: &'a str,
    ) -> ScimStoreFuture<'a, Option<ScimUser>> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .map_err(|_| store_unavailable())?
                .users
                .values()
                .find(|user| {
                    user.organization_id == organization_id
                        && user.email.eq_ignore_ascii_case(email)
                })
                .cloned())
        })
    }

    fn find_user_by_user_name<'a>(
        &'a self,
        organization_id: &'a str,
        user_name: &'a str,
    ) -> ScimStoreFuture<'a, Option<ScimUser>> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .map_err(|_| store_unavailable())?
                .users
                .values()
                .find(|user| {
                    user.organization_id == organization_id
                        && same_user_name(&user.user_name, user_name)
                })
                .cloned())
        })
    }

    fn find_user_by_external_id<'a>(
        &'a self,
        organization_id: &'a str,
        external_id: &'a str,
    ) -> ScimStoreFuture<'a, Option<ScimUser>> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .map_err(|_| store_unavailable())?
                .users
                .values()
                .find(|user| {
                    user.organization_id == organization_id
                        && user.external_id.as_deref() == Some(external_id)
                })
                .cloned())
        })
    }

    fn list_users<'a>(&'a self, organization_id: &'a str) -> ScimStoreFuture<'a, Vec<ScimUser>> {
        Box::pin(async move {
            let state = self.state.lock().map_err(|_| store_unavailable())?;
            let mut users = state
                .users
                .values()
                .filter(|user| user.organization_id == organization_id)
                .cloned()
                .collect::<Vec<_>>();
            users.sort_by(|left, right| {
                left.created_at
                    .cmp(&right.created_at)
                    .then_with(|| left.id.cmp(&right.id))
            });
            Ok(users)
        })
    }

    fn update_user<'a>(&'a self, user: ScimUser) -> ScimStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            let Some(existing) = state.users.get(&user.id) else {
                return Err(ScimError::not_found("SCIM user not found"));
            };
            if existing.organization_id != user.organization_id {
                return Err(ScimError::not_found("SCIM user not found"));
            }
            if state.users.values().any(|other| {
                other.id != user.id
                    && other.organization_id == user.organization_id
                    && (other.auth_user_id == user.auth_user_id
                        || other.email.eq_ignore_ascii_case(&user.email)
                        || same_user_name(&other.user_name, &user.user_name)
                        || same_optional(other.external_id.as_deref(), user.external_id.as_deref()))
            }) {
                return Err(unique(
                    "userName, email, externalId, or auth user already exists",
                ));
            }
            state.users.insert(user.id.clone(), user);
            Ok(())
        })
    }

    fn delete_user<'a>(
        &'a self,
        organization_id: &'a str,
        user_id: &'a str,
    ) -> ScimStoreFuture<'a, bool> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            let matches = state
                .users
                .get(user_id)
                .is_some_and(|user| user.organization_id == organization_id);
            if matches {
                state.users.remove(user_id);
            }
            Ok(matches)
        })
    }

    fn create_group<'a>(&'a self, mut group: ScimGroup) -> ScimStoreFuture<'a, ()> {
        Box::pin(async move {
            normalize_members(&mut group.members);
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            if state.groups.len() >= self.capacity {
                return Err(capacity_reached());
            }
            if state.groups.contains_key(&group.id) {
                return Err(unique("SCIM group already exists"));
            }
            if state.groups.values().any(|existing| {
                existing.organization_id == group.organization_id
                    && (existing
                        .display_name
                        .eq_ignore_ascii_case(&group.display_name)
                        || same_optional(
                            existing.external_id.as_deref(),
                            group.external_id.as_deref(),
                        ))
            }) {
                return Err(unique("group displayName or externalId already exists"));
            }
            state.groups.insert(group.id.clone(), group);
            Ok(())
        })
    }

    fn find_group<'a>(
        &'a self,
        organization_id: &'a str,
        group_id: &'a str,
    ) -> ScimStoreFuture<'a, Option<ScimGroup>> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .map_err(|_| store_unavailable())?
                .groups
                .get(group_id)
                .filter(|group| group.organization_id == organization_id)
                .cloned())
        })
    }

    fn list_groups<'a>(&'a self, organization_id: &'a str) -> ScimStoreFuture<'a, Vec<ScimGroup>> {
        Box::pin(async move {
            let state = self.state.lock().map_err(|_| store_unavailable())?;
            let mut groups = state
                .groups
                .values()
                .filter(|group| group.organization_id == organization_id)
                .cloned()
                .collect::<Vec<_>>();
            groups.sort_by(|left, right| {
                left.created_at
                    .cmp(&right.created_at)
                    .then_with(|| left.id.cmp(&right.id))
            });
            Ok(groups)
        })
    }

    fn update_group<'a>(&'a self, mut group: ScimGroup) -> ScimStoreFuture<'a, ()> {
        Box::pin(async move {
            normalize_members(&mut group.members);
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            let Some(existing) = state.groups.get(&group.id) else {
                return Err(ScimError::not_found("SCIM group not found"));
            };
            if existing.organization_id != group.organization_id {
                return Err(ScimError::not_found("SCIM group not found"));
            }
            if state.groups.values().any(|other| {
                other.id != group.id
                    && other.organization_id == group.organization_id
                    && (other.display_name.eq_ignore_ascii_case(&group.display_name)
                        || same_optional(
                            other.external_id.as_deref(),
                            group.external_id.as_deref(),
                        ))
            }) {
                return Err(unique("group displayName or externalId already exists"));
            }
            state.groups.insert(group.id.clone(), group);
            Ok(())
        })
    }

    fn delete_group<'a>(
        &'a self,
        organization_id: &'a str,
        group_id: &'a str,
    ) -> ScimStoreFuture<'a, bool> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            let matches = state
                .groups
                .get(group_id)
                .is_some_and(|group| group.organization_id == organization_id);
            if matches {
                state.groups.remove(group_id);
            }
            Ok(matches)
        })
    }
}
