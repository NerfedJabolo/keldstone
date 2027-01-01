//! Read-only flag inspection and opt-in process-local overrides for the panel.

use std::collections::BTreeMap;
use std::sync::Mutex;

use keldstone::http::StatusCode;
use keldstone::{Extensions, RawRequest, Response};
use keldstone_flags::{FlagError, FlagRule, FlagRules};

use crate::{MAX_MUTATION_BODY_BYTES, PanelState, error_response, json_response};

/// Panel-applied overrides that have not been replaced by a reload or another
/// store update.
#[derive(Debug, Default)]
pub(crate) struct FlagOverrides {
    entries: Mutex<BTreeMap<String, bool>>,
}

impl FlagOverrides {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, bool>> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn record(&self, name: String, enabled: bool) {
        self.lock().insert(name, enabled);
    }
}

impl PanelState {
    pub(crate) fn flags_response(&self) -> Response {
        if let Some(store) = &self.flag_store {
            let current = store.current();
            let mut overrides = self.flag_overrides.lock();
            overrides.retain(|name, enabled| {
                current
                    .get(name)
                    .is_some_and(|rule| rule.default_value() == *enabled)
            });
            let flags = current
                .iter()
                .map(|(name, rule)| {
                    serde_json::json!({
                        "name": name,
                        "kind": "rule",
                        "enabled": rule.default_value(),
                        "default": rule.default_value(),
                        "rolloutPercentage": rule.rollout_percentage(),
                        "allowCount": rule.allowed().count(),
                        "denyCount": rule.denied().count(),
                        "overridden": overrides.contains_key(name),
                    })
                })
                .collect::<Vec<_>>();
            let overrides = overrides.keys().cloned().collect::<Vec<_>>();
            return flags_snapshot("flagStore", flags, overrides, self.allow_mutations);
        }
        if let Some(flag_set) = &self.flag_set {
            let flags = flag_set
                .iter()
                .map(|(name, enabled)| {
                    serde_json::json!({
                        "name": name,
                        "kind": "boolean",
                        "enabled": enabled,
                        "default": enabled,
                        "rolloutPercentage": null,
                        "allowCount": 0,
                        "denyCount": 0,
                        "overridden": false,
                    })
                })
                .collect::<Vec<_>>();
            return flags_snapshot("flagSet", flags, Vec::new(), false);
        }
        error_response(
            StatusCode::NOT_FOUND,
            "not_configured",
            "flags view is not configured",
        )
    }

    pub(crate) fn flag_override_response(
        &self,
        request: &RawRequest,
        extensions: &Extensions,
    ) -> Response {
        if let Err(response) = self.mutation_gate(request, extensions) {
            return response;
        }
        let Some(store) = &self.flag_store else {
            return error_response(
                StatusCode::NOT_FOUND,
                "not_configured",
                "flag store is not configured",
            );
        };
        if request.body.len() > MAX_MUTATION_BODY_BYTES {
            return error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "mutation body is too large",
            );
        }
        if !is_json(request) {
            return error_response(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_media_type",
                "flag overrides require application/json",
            );
        }
        let Ok(payload) = serde_json::from_slice::<serde_json::Value>(&request.body) else {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_body",
                "request body must be a JSON object",
            );
        };
        let Some(object) = payload.as_object() else {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_body",
                "request body must be a JSON object",
            );
        };
        if object
            .keys()
            .any(|key| !matches!(key.as_str(), "name" | "enabled"))
        {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_body",
                "only name and enabled are accepted",
            );
        }
        let Some(name) = object.get("name").and_then(serde_json::Value::as_str) else {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_body",
                "name must be a string",
            );
        };
        let Some(enabled) = object.get("enabled").and_then(serde_json::Value::as_bool) else {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_body",
                "enabled must be a boolean",
            );
        };
        if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_flag_name",
                "flag name is invalid",
            );
        }

        let mut metadata = None;
        let updated = store.update(|current| {
            let Some(existing) = current.get(name) else {
                return Err(FlagError::new(
                    "flag is not present in the current rule set",
                ));
            };
            let rollout = existing.rollout_percentage();
            let allow_count = existing.allowed().count();
            let deny_count = existing.denied().count();
            metadata = Some((rollout, allow_count, deny_count));
            let replacement = rule_with_default(existing, enabled);
            let mut next = FlagRules::new();
            for (flag_name, rule) in current.iter() {
                if flag_name == name {
                    next = next.insert(flag_name.to_owned(), replacement.clone());
                } else {
                    next = next.insert(flag_name.to_owned(), rule.clone());
                }
            }
            Ok(next)
        });
        let Some((rollout, allow_count, deny_count)) = metadata else {
            return error_response(
                StatusCode::BAD_REQUEST,
                "unknown_flag",
                "flag is not present in the current rule set",
            );
        };
        if updated.is_err() {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "flag_update_failed",
                "the flag override could not be applied",
            );
        }
        self.flag_overrides.record(name.to_owned(), enabled);

        json_response(
            StatusCode::OK,
            serde_json::json!({
                "overridden": true,
                "processLocal": true,
                "temporary": true,
                "flag": {
                    "name": name,
                    "kind": "rule",
                    "enabled": enabled,
                    "default": enabled,
                    "rolloutPercentage": rollout,
                    "allowCount": allow_count,
                    "denyCount": deny_count,
                    "overridden": true,
                },
                "message": "Temporary process-local override applied; a reload or restart may restore source state.",
            })
            .to_string(),
            None,
        )
    }
}

fn flags_snapshot(
    source: &str,
    flags: Vec<serde_json::Value>,
    overrides: Vec<String>,
    mutable: bool,
) -> Response {
    json_response(
        StatusCode::OK,
        serde_json::json!({
            "enabled": true,
            "source": source,
            "processLocal": true,
            "temporaryOverrides": true,
            "mutations": {
                "enabled": mutable,
                "processLocal": true,
                "temporary": true,
            },
            "flags": flags,
            "overrides": overrides,
        })
        .to_string(),
        None,
    )
}

fn rule_with_default(rule: &FlagRule, enabled: bool) -> FlagRule {
    let mut replacement = FlagRule::new(enabled);
    for subject in rule.allowed() {
        replacement = replacement.allow(subject);
    }
    for subject in rule.denied() {
        replacement = replacement.deny(subject);
    }
    if let Some(percentage) = rule.rollout_percentage() {
        let fallback = replacement.clone();
        replacement = replacement.with_rollout(percentage).unwrap_or(fallback);
    }
    replacement
}

fn is_json(request: &RawRequest) -> bool {
    request
        .headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .eq_ignore_ascii_case("application/json")
        })
}
