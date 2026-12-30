//! Audit registry for every public router type in the workspace.
//!
//! Adding a public `*Router` struct, a schema-bearing route, a raw route, or a
//! route with no lowered contract must be reflected here (and in the checked-in
//! route inventory for schema-bearing routes). The tests fail until that review
//! happens.

use keldstone::App;

use crate::fixtures;

/// Stable id used by the combined-app fixture and its inventory/manifest entries.
pub const COMBINED_APP_ID: &str = "combined-app";

/// Registry fixtures mounted together by the combined-app fixture.
///
/// Every registry fixture must appear in either this list or
/// [`COMBINED_APP_EXCLUDED`]; the combination test rejects silent omissions.
pub const COMBINED_APP_INCLUDED: &[&str] = &[
    "auth-api-key",
    "auth-oauth",
    "auth-saml",
    "auth-saml-admin",
    "auth-session",
    "auth-sso",
    "auth-sso-admin",
    "core-items",
    "core-streaming",
    "core-websocket",
    "orgs",
    "scim",
    "scim-admin",
];

/// A registry fixture deliberately left out of the combined application.
pub struct CombinedAppExclusion {
    /// Registry fixture id.
    pub fixture: &'static str,
    /// Exact reason the fixture cannot participate in the combined app.
    pub reason: &'static str,
}

/// Fixtures that the combined app cannot mount without invalidating its purpose.
pub const COMBINED_APP_EXCLUDED: &[CombinedAppExclusion] = &[CombinedAppExclusion {
    fixture: "auth-passkey",
    reason: "All four passkey routes have recorded contract lowering errors (see PASSKEY_CONTRACT_ERROR_REASON), so mounting PasskeyRouter would make every combined manifest export v2-v6 fail. The router remains covered by the per-router fixture; the combined app is the manifest/OpenAPI/AsyncAPI/client baseline for every router that does not make manifest export fail.",
}];

/// How an older manifest version is expected to differ from the current one.
#[allow(dead_code)]
pub enum ManifestVersionGapKind {
    /// Export must fail with a message containing this fragment.
    ExportFails(&'static str),
    /// Export may succeed because the version's route filter drops the
    /// routes whose contracts failed to lower.
    OmitsContractErrors,
}

/// An explicit, reviewed gap for a manifest version older than v6.
pub struct ManifestVersionGap {
    /// Registry fixture id (or [`COMBINED_APP_ID`]).
    pub fixture: &'static str,
    /// Manifest version covered by this gap.
    pub version: u32,
    /// Expected export behavior.
    pub kind: ManifestVersionGapKind,
    /// Why the older version legitimately differs.
    pub reason: &'static str,
}

/// Reviewed per-version export gaps.
///
/// The route sweep derives the v2-v5 route sets from the catalog, so ordinary
/// "older versions omit newer route kinds" gaps need no entry here. Add an
/// entry only for unsupported constructs (for example v2 rejecting multipart
/// file fields) or for a version whose route filter silently drops recorded
/// contract-error routes. Each entry must be reviewed and carry a reason.
pub const MANIFEST_VERSION_GAPS: &[ManifestVersionGap] = &[];

/// How client generation is expected to behave for a fixture's manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientSupport {
    /// Rust and Python generation must succeed.
    Supported,
    /// Generation must fail with a clear error containing this fragment.
    Unsupported(&'static str),
    /// The manifest cannot be produced, so generation is not applicable.
    NotApplicable(&'static str),
}

/// One router (or core route group) covered by the contract sweep.
pub struct AuditEntry {
    /// Stable fixture name used by the checked-in route inventory.
    pub id: &'static str,
    /// Public router type, or `None` for core routes that are not a router type.
    pub router: Option<&'static str>,
    /// Crate that owns the router or core routes.
    pub crate_name: &'static str,
    /// Whether the fixture is expected to contain schema-bearing routes.
    pub schema_bearing: bool,
    /// Required when `schema_bearing` is false.
    pub not_schema_reason: &'static str,
    /// Builds the representative, offline application.
    pub build: fn() -> Result<App<()>, String>,
    /// Raw routes (method + path) explicitly allowlisted for this fixture.
    pub raw_routes: &'static [&'static str],
    /// Why the raw routes are intentionally outside the typed contract.
    pub raw_reason: &'static str,
    /// Typed routes that are expected to have no lowered contract.
    pub contractless_routes: &'static [&'static str],
    /// Why those typed routes have no lowered contract.
    pub contractless_reason: &'static str,
    /// Typed routes expected to report a contract lowering error.
    pub contract_error_routes: &'static [&'static str],
    /// Why the contract errors are currently accepted as known debt.
    pub contract_error_reason: &'static str,
    /// Expected client generation behavior.
    pub client: ClientSupport,
    /// Whether the app is expected to have WebSocket or streaming routes.
    pub has_async_routes: bool,
    /// Human-readable context for the coverage entry.
    pub notes: &'static str,
}

const NO_REASON: &str = "";

const OAUTH_CONTRACTLESS: &[&str] = &[
    "GET /auth/oauth/{provider}/callback",
    "GET /auth/oauth/{provider}/start",
];

const SSO_CONTRACTLESS: &[&str] = &[
    "GET /auth/sso/{connection_id}/callback",
    "GET /auth/sso/{connection_id}/start",
];

const SAML_CONTRACTLESS: &[&str] = &[
    "POST /auth/saml/{connection_id}/acs",
    "GET /auth/saml/{connection_id}/metadata",
    "GET /auth/saml/{connection_id}/start",
];

const PASSKEY_CONTRACT_ERRORS: &[&str] = &[
    "POST /auth/passkeys/login/finish",
    "POST /auth/passkeys/login/start",
    "POST /auth/passkeys/register/finish",
    "POST /auth/passkeys/register/start",
];

const SCIM_RAW: &[&str] = &[
    "GET /scim/v2/Groups",
    "POST /scim/v2/Groups",
    "DELETE /scim/v2/Groups/{id}",
    "GET /scim/v2/Groups/{id}",
    "PATCH /scim/v2/Groups/{id}",
    "PUT /scim/v2/Groups/{id}",
    "GET /scim/v2/ResourceTypes",
    "GET /scim/v2/Schemas",
    "GET /scim/v2/ServiceProviderConfig",
    "GET /scim/v2/Users",
    "POST /scim/v2/Users",
    "DELETE /scim/v2/Users/{id}",
    "GET /scim/v2/Users/{id}",
    "PATCH /scim/v2/Users/{id}",
    "PUT /scim/v2/Users/{id}",
];

const SCIM_ADMIN_RAW: &[&str] = &[
    "GET /scim/admin/organizations/{organization_id}/tokens",
    "POST /scim/admin/organizations/{organization_id}/tokens",
    "DELETE /scim/admin/organizations/{organization_id}/tokens/{token_id}",
    "POST /scim/admin/organizations/{organization_id}/tokens/{token_id}/rotate",
];

const SCIM_RAW_REASON: &str = "SCIM 2.0 endpoints intentionally use raw handlers to control scim+json media types, discovery documents, PATCH semantics, and RFC 7644 error envelopes. They carry no typed client contract and are allowlisted rather than treated as contract errors.";

const SCIM_ADMIN_RAW_REASON: &str = "SCIM token administration intentionally uses raw handlers to preserve SCIM-style error and token-response control. It carries no typed client contract and is allowlisted rather than treated as a contract error.";

const SCIM_NOT_SCHEMA_REASON: &str = "The SCIM routers expose raw handlers only; no `Input`/`JsonSchema` route contract is registered. They are audited through the route catalog and explicit raw allowlist instead.";

const ROUTER_CONTRACTLESS_REASON: &str = "The handlers return an untyped `Response` (redirects, form responses, or XML/JSON depending on the branch), so keldstone cannot lower a response contract for manifest v6. The typed inputs remain visible in the route catalog and are recorded in the inventory.";

const PASSKEY_CONTRACT_ERROR_REASON: &str = "Pre-existing unsupported schemas: `serde_json::Value` request credentials and start responses lower to boolean `true` schemas, which manifest v6 rejects. The exact errors are recorded in the route inventory; client generation is blocked until those handlers use typed schemas.";

/// Every fixture that must remain covered.
pub const REGISTRY: &[AuditEntry] = &[
    AuditEntry {
        id: "auth-api-key",
        router: Some("ApiKeyRouter"),
        crate_name: "keldstone-auth-api-key",
        schema_bearing: true,
        not_schema_reason: NO_REASON,
        build: fixtures::auth_api_key,
        raw_routes: &[],
        raw_reason: NO_REASON,
        contractless_routes: &[],
        contractless_reason: NO_REASON,
        contract_error_routes: &[],
        contract_error_reason: NO_REASON,
        client: ClientSupport::Supported,
        has_async_routes: false,
        notes: "Current-user API-key management routes.",
    },
    AuditEntry {
        id: "auth-oauth",
        router: Some("OAuthRouter"),
        crate_name: "keldstone-auth-oauth",
        schema_bearing: true,
        not_schema_reason: NO_REASON,
        build: fixtures::auth_oauth,
        raw_routes: &[],
        raw_reason: NO_REASON,
        contractless_routes: OAUTH_CONTRACTLESS,
        contractless_reason: ROUTER_CONTRACTLESS_REASON,
        contract_error_routes: &[],
        contract_error_reason: NO_REASON,
        client: ClientSupport::Supported,
        has_async_routes: false,
        notes: "Start and callback routes are typed-input but currently export no contract because the handlers return untyped responses. Manifest/client generation succeeds with zero operations.",
    },
    AuditEntry {
        id: "auth-passkey",
        router: Some("PasskeyRouter"),
        crate_name: "keldstone-auth-passkey",
        schema_bearing: true,
        not_schema_reason: NO_REASON,
        build: fixtures::auth_passkey,
        raw_routes: &[],
        raw_reason: NO_REASON,
        contractless_routes: &[],
        contractless_reason: NO_REASON,
        contract_error_routes: PASSKEY_CONTRACT_ERRORS,
        contract_error_reason: PASSKEY_CONTRACT_ERROR_REASON,
        client: ClientSupport::NotApplicable(
            "manifest v6 export fails on the recorded passkey contract errors",
        ),
        has_async_routes: false,
        notes: "Known contract gap: all four routes remain in the catalog but cannot be lowered into manifest v6, so no generated client can cover them.",
    },
    AuditEntry {
        id: "auth-saml",
        router: Some("SamlRouter"),
        crate_name: "keldstone-auth-saml",
        schema_bearing: true,
        not_schema_reason: NO_REASON,
        build: fixtures::auth_saml,
        raw_routes: &[],
        raw_reason: NO_REASON,
        contractless_routes: SAML_CONTRACTLESS,
        contractless_reason: ROUTER_CONTRACTLESS_REASON,
        contract_error_routes: &[],
        contract_error_reason: NO_REASON,
        client: ClientSupport::Supported,
        has_async_routes: false,
        notes: "Start, ACS, and SP metadata routes are typed-input but currently export no contract because the handlers return untyped responses. Manifest/client generation succeeds with zero operations.",
    },
    AuditEntry {
        id: "auth-saml-admin",
        router: Some("SamlAdminRouter"),
        crate_name: "keldstone-auth-saml",
        schema_bearing: true,
        not_schema_reason: NO_REASON,
        build: fixtures::auth_saml_admin,
        raw_routes: &[],
        raw_reason: NO_REASON,
        contractless_routes: &[],
        contractless_reason: NO_REASON,
        contract_error_routes: &[],
        contract_error_reason: NO_REASON,
        client: ClientSupport::Supported,
        has_async_routes: false,
        notes: "Connection management routes with typed JSON responses.",
    },
    AuditEntry {
        id: "auth-session",
        router: Some("AuthRouter"),
        crate_name: "keldstone-auth-session",
        schema_bearing: true,
        not_schema_reason: NO_REASON,
        build: fixtures::auth_session,
        raw_routes: &[],
        raw_reason: NO_REASON,
        contractless_routes: &[],
        contractless_reason: NO_REASON,
        contract_error_routes: &[],
        contract_error_reason: NO_REASON,
        client: ClientSupport::Supported,
        has_async_routes: false,
        notes: "Session accounts, step-up, magic-link, verification, and password routes.",
    },
    AuditEntry {
        id: "auth-sso",
        router: Some("SsoRouter"),
        crate_name: "keldstone-auth-sso",
        schema_bearing: true,
        not_schema_reason: NO_REASON,
        build: fixtures::auth_sso,
        raw_routes: &[],
        raw_reason: NO_REASON,
        contractless_routes: SSO_CONTRACTLESS,
        contractless_reason: ROUTER_CONTRACTLESS_REASON,
        contract_error_routes: &[],
        contract_error_reason: NO_REASON,
        client: ClientSupport::Supported,
        has_async_routes: false,
        notes: "OIDC start and callback routes are typed-input but currently export no contract because the handlers return untyped responses. Manifest/client generation succeeds with zero operations.",
    },
    AuditEntry {
        id: "auth-sso-admin",
        router: Some("SsoAdminRouter"),
        crate_name: "keldstone-auth-sso",
        schema_bearing: true,
        not_schema_reason: NO_REASON,
        build: fixtures::auth_sso_admin,
        raw_routes: &[],
        raw_reason: NO_REASON,
        contractless_routes: &[],
        contractless_reason: NO_REASON,
        contract_error_routes: &[],
        contract_error_reason: NO_REASON,
        client: ClientSupport::Supported,
        has_async_routes: false,
        notes: "OIDC connection management routes.",
    },
    AuditEntry {
        id: "core-items",
        router: None,
        crate_name: "keldstone",
        schema_bearing: true,
        not_schema_reason: NO_REASON,
        build: fixtures::core_items,
        raw_routes: &[],
        raw_reason: NO_REASON,
        contractless_routes: &[],
        contractless_reason: NO_REASON,
        contract_error_routes: &[],
        contract_error_reason: NO_REASON,
        client: ClientSupport::Supported,
        has_async_routes: false,
        notes: "Core typed JSON routes with declared errors.",
    },
    AuditEntry {
        id: "core-streaming",
        router: None,
        crate_name: "keldstone",
        schema_bearing: true,
        not_schema_reason: NO_REASON,
        build: fixtures::core_streaming,
        raw_routes: &[],
        raw_reason: NO_REASON,
        contractless_routes: &[],
        contractless_reason: NO_REASON,
        contract_error_routes: &[],
        contract_error_reason: NO_REASON,
        client: ClientSupport::Unsupported("response kind `sse` is not supported"),
        has_async_routes: true,
        notes: "Core SSE response route; AsyncAPI must export it and client generation must reject it clearly.",
    },
    AuditEntry {
        id: "core-websocket",
        router: None,
        crate_name: "keldstone",
        schema_bearing: true,
        not_schema_reason: NO_REASON,
        build: fixtures::core_websocket,
        raw_routes: &[],
        raw_reason: NO_REASON,
        contractless_routes: &[],
        contractless_reason: NO_REASON,
        contract_error_routes: &[],
        contract_error_reason: NO_REASON,
        client: ClientSupport::Unsupported("WebSocket operations are not supported"),
        has_async_routes: true,
        notes: "Core MessagePack WebSocket route; AsyncAPI must export codec metadata and client generation must reject it clearly.",
    },
    AuditEntry {
        id: "orgs",
        router: Some("OrgRouter"),
        crate_name: "keldstone-orgs",
        schema_bearing: true,
        not_schema_reason: NO_REASON,
        build: fixtures::orgs,
        raw_routes: &[],
        raw_reason: NO_REASON,
        contractless_routes: &[],
        contractless_reason: NO_REASON,
        contract_error_routes: &[],
        contract_error_reason: NO_REASON,
        client: ClientSupport::Supported,
        has_async_routes: false,
        notes: "Organization, membership, invitation, and lifecycle routes.",
    },
    AuditEntry {
        id: "scim",
        router: Some("ScimRouter"),
        crate_name: "keldstone-scim",
        schema_bearing: false,
        not_schema_reason: SCIM_NOT_SCHEMA_REASON,
        build: fixtures::scim,
        raw_routes: SCIM_RAW,
        raw_reason: SCIM_RAW_REASON,
        contractless_routes: &[],
        contractless_reason: NO_REASON,
        contract_error_routes: &[],
        contract_error_reason: NO_REASON,
        client: ClientSupport::Supported,
        has_async_routes: false,
        notes: "Raw-only router; manifest exports zero routes and client generation succeeds with zero operations.",
    },
    AuditEntry {
        id: "scim-admin",
        router: Some("ScimAdminRouter"),
        crate_name: "keldstone-scim",
        schema_bearing: false,
        not_schema_reason: SCIM_NOT_SCHEMA_REASON,
        build: fixtures::scim_admin,
        raw_routes: SCIM_ADMIN_RAW,
        raw_reason: SCIM_ADMIN_RAW_REASON,
        contractless_routes: &[],
        contractless_reason: NO_REASON,
        contract_error_routes: &[],
        contract_error_reason: NO_REASON,
        client: ClientSupport::Supported,
        has_async_routes: false,
        notes: "Raw-only token administration router; manifest exports zero routes and client generation succeeds with zero operations.",
    },
];

/// Public `*Router` types that are deliberately not application routers.
pub struct RouterAllowlist {
    /// Crate that owns the type.
    pub crate_name: &'static str,
    /// Public struct name.
    pub router: &'static str,
    /// Why this type is not a schema-bearing application router.
    pub reason: &'static str,
}

/// Only the generic compiled route table is allowlisted.
pub const ROUTER_ALLOWLIST: &[RouterAllowlist] = &[RouterAllowlist {
    crate_name: "keldstone-core",
    router: "Router",
    reason: "Generic compiled route table used inside keldstone and re-exported for adapters. It is not a mountable application router and registers no schema-bearing routes.",
}];
