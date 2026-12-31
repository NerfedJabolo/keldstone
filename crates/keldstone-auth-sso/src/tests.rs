use std::sync::{Arc, Mutex};
use std::time::Duration;

use keldstone::http::StatusCode;
use keldstone::{App, Ctx, Json};
use keldstone_auth_session::{AuthConfig, AuthService, AuthStore, MemoryAuthStore, UserResponse};
use keldstone_clock::{Clock, ManualClock};
use keldstone_orgs::{MemoryOrgStore, OrgService, Organization, Role};

use crate::provider::{OidcAuthorization, OidcFuture, OidcIdentity, OidcProvider};
use crate::{
    ClientSecret, ClientSecretCipher, MemorySsoStore, NewSsoConnection, PendingSsoLogin,
    SsoConnection, SsoConnectionRecord, SsoConnectionStore, SsoError, SsoLoginResponse,
    SsoPendingStore, SsoService, UpdateSsoConnection,
};

const FAKE_CODE: &str = "fake-code-1";
const FAKE_NONCE: &str = "fake-nonce-1";
const FAKE_VERIFIER: &str = "fake-pkce-verifier-abcdefghijklmnopqrstuvwxyz0123456789";
const FAKE_SECRET: &str = "super-secret-client";

async fn sso_connection_contract(_ctx: Ctx<(), ()>) -> Json<SsoConnection> {
    unreachable!("contract tests do not serve requests")
}

#[test]
fn sso_connection_lowers_to_a_manifest_safe_schema() {
    let mut app = App::new(());
    app.get("/sso-connection")
        .input::<()>()
        .operation_id("contractSsoConnection")
        .handle(sso_connection_contract)
        .unwrap();
    app.contract_manifest_v5()
        .expect("SSO connection timestamp schemas must stay JavaScript-safe");
}

#[derive(Clone)]
struct FakeProvider {
    state: Arc<Mutex<FakeState>>,
}

#[derive(Clone)]
struct FakeState {
    nonce: String,
    verifier: String,
    code: String,
    client_secret: Option<String>,
    identity: OidcIdentity,
}

impl FakeProvider {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeState {
                nonce: FAKE_NONCE.to_owned(),
                verifier: FAKE_VERIFIER.to_owned(),
                code: FAKE_CODE.to_owned(),
                client_secret: Some(FAKE_SECRET.to_owned()),
                identity: OidcIdentity {
                    subject: "subject-1".to_owned(),
                    email: Some("bob@acme.test".to_owned()),
                    email_verified: true,
                },
            })),
        }
    }

    fn set_identity(&self, identity: OidcIdentity) {
        if let Ok(mut state) = self.state.lock() {
            state.identity = identity;
        }
    }

    fn set_expected_nonce(&self, nonce: &str) {
        if let Ok(mut state) = self.state.lock() {
            state.nonce = nonce.to_owned();
        }
    }

    fn set_expected_verifier(&self, verifier: &str) {
        if let Ok(mut state) = self.state.lock() {
            state.verifier = verifier.to_owned();
        }
    }
}

impl OidcProvider for FakeProvider {
    fn authorization_request<'a>(
        &'a self,
        connection: &'a SsoConnection,
        state: &'a str,
    ) -> OidcFuture<'a, OidcAuthorization> {
        Box::pin(async move {
            let fake = self
                .state
                .lock()
                .map_err(|_| SsoError::internal("fake provider unavailable"))?;
            Ok(OidcAuthorization {
                authorization_url: format!(
                    "https://idp.example.test/authorize?response_type=code&client_id={}&redirect_uri={}&state={state}&nonce={}&code_challenge={}&code_challenge_method=S256",
                    connection.client_id, connection.redirect_uri, fake.nonce, fake.verifier
                ),
                nonce: fake.nonce.clone(),
                pkce_verifier: fake.verifier.clone(),
            })
        })
    }

    fn exchange_code<'a>(
        &'a self,
        _connection: &'a SsoConnection,
        client_secret: Option<&'a str>,
        code: &'a str,
        pkce_verifier: &'a str,
        nonce: &'a str,
    ) -> OidcFuture<'a, OidcIdentity> {
        Box::pin(async move {
            let fake = self
                .state
                .lock()
                .map_err(|_| SsoError::internal("fake provider unavailable"))?;
            if code != fake.code
                || pkce_verifier != fake.verifier
                || nonce != fake.nonce
                || client_secret != fake.client_secret.as_deref()
            {
                return Err(SsoError::unauthorized("fake provider rejected the login"));
            }
            Ok(fake.identity.clone())
        })
    }
}

struct Fixture {
    auth: Arc<AuthService<MemoryAuthStore>>,
    auth_store: MemoryAuthStore,
    orgs: Arc<OrgService<MemoryOrgStore>>,
    sso_store: MemorySsoStore,
    cipher: ClientSecretCipher,
    provider: FakeProvider,
    clock: Arc<ManualClock>,
    service: Arc<SsoService<MemoryAuthStore, MemoryOrgStore, MemorySsoStore>>,
    organization: Organization,
}

impl Fixture {
    async fn new() -> Self {
        let clock = Arc::new(ManualClock::unix_epoch());
        let clock_handle: Arc<dyn Clock> = clock.clone();
        let auth_store = MemoryAuthStore::new();
        let auth = Arc::new(
            AuthService::new(auth_store.clone())
                .with_config(AuthConfig {
                    public_url: "http://example.test".to_owned(),
                    secure_cookies: false,
                    ..AuthConfig::default()
                })
                .with_clock(clock_handle.clone()),
        );
        let orgs =
            Arc::new(OrgService::new(MemoryOrgStore::new()).with_clock(clock_handle.clone()));
        let organization = orgs
            .create_organization("owner-1", "Acme")
            .await
            .expect("create organization");
        let sso_store = MemorySsoStore::new();
        let cipher = ClientSecretCipher::new([9_u8; 32]);
        let provider = FakeProvider::new();
        let service = Arc::new(
            SsoService::new(
                sso_store.clone(),
                Arc::clone(&auth),
                Arc::clone(&orgs),
                cipher.clone(),
            )
            .with_clock(clock_handle)
            .with_oidc_provider(provider.clone()),
        );
        Self {
            auth,
            auth_store,
            orgs,
            sso_store,
            cipher,
            provider,
            clock,
            service,
            organization,
        }
    }

    fn input(&self) -> NewSsoConnection {
        NewSsoConnection {
            organization_id: self.organization.id.clone(),
            display_name: "Acme Okta".to_owned(),
            issuer_url: "https://idp.acme.test/issuer".to_owned(),
            client_id: "client-1".to_owned(),
            client_secret: Some(ClientSecret::new(FAKE_SECRET)),
            redirect_uri: "https://app.acme.test/auth/sso/callback".to_owned(),
            scopes: vec!["email".to_owned(), "profile".to_owned()],
            allowed_email_domains: vec!["acme.test".to_owned()],
            auto_join: true,
            default_role: Role::Member,
            enabled: true,
        }
    }

    async fn connection(&self) -> SsoConnection {
        self.service
            .create_connection("owner-1", self.input())
            .await
            .expect("create connection")
    }
}

fn sample_record(id: &str, issuer_url: &str, client_id: &str) -> SsoConnectionRecord {
    SsoConnectionRecord {
        connection: SsoConnection {
            id: id.to_owned(),
            organization_id: "org-1".to_owned(),
            display_name: id.to_owned(),
            issuer_url: issuer_url.to_owned(),
            client_id: client_id.to_owned(),
            redirect_uri: "https://app.example.test/auth/sso/callback".to_owned(),
            scopes: vec!["email".to_owned()],
            allowed_email_domains: vec!["acme.test".to_owned()],
            auto_join: false,
            default_role: Role::Member,
            enabled: true,
            has_client_secret: false,
            created_at: 0,
            updated_at: 0,
        },
        client_secret: None,
    }
}

#[tokio::test]
async fn memory_connection_crud_enforces_org_admin_roles() {
    let fixture = Fixture::new().await;
    let organization_id = fixture.organization.id.clone();

    let mut input = fixture.input();
    input.display_name = "  Acme Okta  ".to_owned();
    input.allowed_email_domains = vec!["ACME.test".to_owned(), "acme.test".to_owned()];
    let created = fixture
        .service
        .create_connection("owner-1", input)
        .await
        .expect("create connection");
    assert_eq!(created.display_name, "Acme Okta");
    assert_eq!(created.allowed_email_domains, vec!["acme.test"]);
    assert_eq!(created.default_role, Role::Member);
    assert!(created.has_client_secret);
    assert_eq!(created.created_at, 0);
    assert_eq!(created.updated_at, 0);

    fixture
        .orgs
        .provision_membership(&organization_id, "admin-1", Role::Admin)
        .await
        .expect("provision admin");
    fixture
        .orgs
        .provision_membership(&organization_id, "member-1", Role::Member)
        .await
        .expect("provision member");

    assert_eq!(
        fixture
            .service
            .list_connections("owner-1", &organization_id)
            .await
            .expect("owner lists"),
        vec![created.clone()]
    );
    assert_eq!(
        fixture
            .service
            .list_connections("admin-1", &organization_id)
            .await
            .expect("admin lists"),
        vec![created.clone()]
    );
    for (label, error) in [
        (
            "list",
            fixture
                .service
                .list_connections("member-1", &organization_id)
                .await
                .expect_err("member cannot list"),
        ),
        (
            "get",
            fixture
                .service
                .get_connection("member-1", &organization_id, &created.id)
                .await
                .expect_err("member cannot get"),
        ),
        (
            "create",
            fixture
                .service
                .create_connection("member-1", fixture.input())
                .await
                .expect_err("member cannot create"),
        ),
        (
            "update",
            fixture
                .service
                .update_connection(
                    "member-1",
                    &organization_id,
                    &created.id,
                    UpdateSsoConnection {
                        display_name: Some("Hacked".to_owned()),
                        ..UpdateSsoConnection::default()
                    },
                )
                .await
                .expect_err("member cannot update"),
        ),
        (
            "enable",
            fixture
                .service
                .enable_connection("member-1", &organization_id, &created.id)
                .await
                .expect_err("member cannot enable"),
        ),
        (
            "disable",
            fixture
                .service
                .disable_connection("member-1", &organization_id, &created.id)
                .await
                .expect_err("member cannot disable"),
        ),
        (
            "delete",
            fixture
                .service
                .delete_connection("member-1", &organization_id, &created.id)
                .await
                .expect_err("member cannot delete"),
        ),
    ] {
        assert_eq!(error.status(), StatusCode::FORBIDDEN, "{label}");
    }

    fixture.clock.advance(Duration::from_secs(5));
    let updated = fixture
        .service
        .update_connection(
            "admin-1",
            &organization_id,
            &created.id,
            UpdateSsoConnection {
                display_name: Some("Acme Okta 2".to_owned()),
                default_role: Some(Role::Admin),
                ..UpdateSsoConnection::default()
            },
        )
        .await
        .expect("admin updates");
    assert_eq!(updated.display_name, "Acme Okta 2");
    assert_eq!(updated.default_role, Role::Admin);
    assert_eq!(updated.created_at, 0);
    assert_eq!(updated.updated_at, 5);
    assert!(updated.has_client_secret);

    let disabled = fixture
        .service
        .disable_connection("owner-1", &organization_id, &created.id)
        .await
        .expect("disable");
    assert!(!disabled.enabled);
    let error = fixture
        .service
        .start(&created.id)
        .await
        .expect_err("disabled connection cannot start");
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
    let enabled = fixture
        .service
        .enable_connection("owner-1", &organization_id, &created.id)
        .await
        .expect("enable");
    assert!(enabled.enabled);

    let other = fixture
        .orgs
        .create_organization("owner-2", "Other")
        .await
        .expect("second organization");
    let error = fixture
        .service
        .get_connection("owner-2", &organization_id, &created.id)
        .await
        .expect_err("owner of another org cannot read");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    let error = fixture
        .service
        .get_connection("owner-2", &other.id, &created.id)
        .await
        .expect_err("wrong organization path is not found");
    assert_eq!(error.status(), StatusCode::NOT_FOUND);

    fixture
        .service
        .delete_connection("owner-1", &organization_id, &created.id)
        .await
        .expect("delete");
    assert!(
        fixture
            .service
            .list_connections("owner-1", &organization_id)
            .await
            .expect("list")
            .is_empty()
    );
    let error = fixture
        .service
        .get_connection("owner-1", &organization_id, &created.id)
        .await
        .expect_err("deleted connection");
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn field_validation_rejects_unsafe_connection_configuration() {
    let fixture = Fixture::new().await;
    let owner = "owner-1";
    let organization_id = fixture.organization.id.clone();

    let mut input = fixture.input();
    input.default_role = Role::Owner;
    let error = fixture
        .service
        .create_connection(owner, input)
        .await
        .expect_err("owner default role");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let mut input = fixture.input();
    input.allowed_email_domains.clear();
    let error = fixture
        .service
        .create_connection(owner, input)
        .await
        .expect_err("auto-join needs domains");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let mut input = fixture.input();
    input.scopes = vec!["profile".to_owned()];
    let error = fixture
        .service
        .create_connection(owner, input)
        .await
        .expect_err("email scope is required");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let mut input = fixture.input();
    input.issuer_url = "http://idp.example.test".to_owned();
    let error = fixture
        .service
        .create_connection(owner, input)
        .await
        .expect_err("non-loopback HTTP is rejected");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let mut input = fixture.input();
    input.redirect_uri = "http://app.example.test/callback".to_owned();
    let error = fixture
        .service
        .create_connection(owner, input)
        .await
        .expect_err("non-loopback redirect HTTP is rejected");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let mut input = fixture.input();
    input.issuer_url = "https://10.0.0.1/issuer".to_owned();
    let error = fixture
        .service
        .create_connection(owner, input)
        .await
        .expect_err("private issuer address is rejected");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let mut input = fixture.input();
    input.issuer_url = "https://169.254.169.254/issuer".to_owned();
    let error = fixture
        .service
        .create_connection(owner, input)
        .await
        .expect_err("link-local issuer address is rejected");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let mut input = fixture.input();
    input.allowed_email_domains = vec!["bad domain".to_owned()];
    let error = fixture
        .service
        .create_connection(owner, input)
        .await
        .expect_err("invalid domain");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let mut input = fixture.input();
    input.client_secret = Some(ClientSecret::new(""));
    let error = fixture
        .service
        .create_connection(owner, input)
        .await
        .expect_err("empty secret");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    assert!(
        fixture
            .service
            .list_connections(owner, &organization_id)
            .await
            .expect("list")
            .is_empty()
    );

    let mut input = fixture.input();
    input.issuer_url = "http://127.0.0.1:8080/issuer".to_owned();
    input.redirect_uri = "http://localhost:3000/auth/sso/callback".to_owned();
    fixture
        .service
        .create_connection(owner, input)
        .await
        .expect("loopback HTTP is allowed for development");
}

#[tokio::test]
async fn domain_discovery_reports_ambiguity_and_scopes_to_organization() {
    let fixture = Fixture::new().await;
    let organization_id = fixture.organization.id.clone();

    let mut first_input = fixture.input();
    first_input.display_name = "Okta A".to_owned();
    first_input.client_id = "client-a".to_owned();
    let first = fixture
        .service
        .create_connection("owner-1", first_input)
        .await
        .expect("first connection");

    let mut second_input = fixture.input();
    second_input.display_name = "Okta B".to_owned();
    second_input.client_id = "client-b".to_owned();
    second_input.allowed_email_domains = vec!["acme.test".to_owned(), "subsidiary.test".to_owned()];
    second_input.auto_join = false;
    let second = fixture
        .service
        .create_connection("owner-1", second_input)
        .await
        .expect("second connection");

    let error = fixture
        .service
        .discover(&organization_id, "bob@acme.test")
        .await
        .expect_err("domain collision is ambiguous");
    assert_eq!(error.status(), StatusCode::CONFLICT);
    assert_eq!(
        fixture
            .service
            .discover(&organization_id, "bob@subsidiary.test")
            .await
            .expect("unique subsidiary domain")
            .id,
        second.id
    );
    assert_eq!(
        fixture
            .service
            .discover_by_email("bob@acme.test")
            .await
            .expect_err("global collision is ambiguous")
            .status(),
        StatusCode::CONFLICT
    );

    fixture
        .service
        .disable_connection("owner-1", &organization_id, &first.id)
        .await
        .expect("disable first");
    assert_eq!(
        fixture
            .service
            .discover(&organization_id, "bob@acme.test")
            .await
            .expect("disabled connection is ignored")
            .id,
        second.id
    );
    assert_eq!(
        fixture
            .service
            .discover_by_domain(&organization_id, "ACME.test")
            .await
            .expect("domain discovery after verification")
            .id,
        second.id
    );
    assert_eq!(
        fixture
            .service
            .discover_by_email("bob@acme.test")
            .await
            .expect("only one enabled match")
            .id,
        second.id
    );

    let other = fixture
        .orgs
        .create_organization("owner-2", "Other")
        .await
        .expect("second organization");
    let mut other_input = fixture.input();
    other_input.organization_id = other.id.clone();
    other_input.display_name = "Other Okta".to_owned();
    other_input.client_id = "client-c".to_owned();
    other_input.auto_join = false;
    let third = fixture
        .service
        .create_connection("owner-2", other_input)
        .await
        .expect("third connection");
    assert_eq!(
        fixture
            .service
            .discover(&other.id, "bob@acme.test")
            .await
            .expect("org-scoped discovery")
            .id,
        third.id
    );
    assert_eq!(
        fixture
            .service
            .discover_by_email("bob@acme.test")
            .await
            .expect_err("cross-organization collision is ambiguous")
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        fixture
            .service
            .discover(&organization_id, "bob@example.org")
            .await
            .expect_err("unknown domain")
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn login_provisions_account_membership_and_preserves_existing_role() {
    let fixture = Fixture::new().await;
    let organization_id = fixture.organization.id.clone();
    let connection = fixture.connection().await;

    let start = fixture.service.start(&connection.id).await.expect("start");
    let login = fixture
        .service
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect("complete");
    assert_eq!(login.user.email, "bob@acme.test");
    assert!(login.user.email_verified);
    assert!(login.provisioned);
    assert_eq!(
        login.membership.as_ref().map(|membership| membership.role),
        Some(Role::Member)
    );
    assert_eq!(
        fixture
            .orgs
            .membership(&login.user.id, &organization_id)
            .await
            .expect("membership")
            .role,
        Role::Member
    );
    let stored = fixture
        .auth
        .store()
        .find_by_email("bob@acme.test")
        .await
        .expect("find account")
        .expect("account exists");
    assert_eq!(stored.id, login.user.id);
    assert!(stored.email_verified);

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("second start");
    let second = fixture
        .service
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect("second complete");
    assert_eq!(second.user.id, login.user.id);
    assert!(!second.provisioned);
    assert!(second.membership.is_some());

    fixture
        .orgs
        .change_role("owner-1", &organization_id, &login.user.id, Role::Admin)
        .await
        .expect("promote account");
    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("third start");
    let third = fixture
        .service
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect("third complete");
    assert_eq!(third.user.id, login.user.id);
    assert!(!third.provisioned);
    assert_eq!(
        third.membership.as_ref().map(|membership| membership.role),
        Some(Role::Admin)
    );

    let updated = fixture
        .service
        .update_connection(
            "owner-1",
            &organization_id,
            &connection.id,
            UpdateSsoConnection {
                auto_join: Some(false),
                ..UpdateSsoConnection::default()
            },
        )
        .await
        .expect("disable auto-join");
    assert!(!updated.auto_join);
    fixture.provider.set_identity(OidcIdentity {
        subject: "subject-2".to_owned(),
        email: Some("carol@acme.test".to_owned()),
        email_verified: true,
    });
    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("fourth start");
    let fourth = fixture
        .service
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect("fourth complete");
    assert_eq!(fourth.user.email, "carol@acme.test");
    assert!(!fourth.provisioned);
    assert!(fourth.membership.is_none());
    assert!(
        fixture
            .orgs
            .membership(&fourth.user.id, &organization_id)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn login_rejects_unverified_missing_and_disallowed_email() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection().await;

    fixture.provider.set_identity(OidcIdentity {
        subject: "subject-unverified".to_owned(),
        email: Some("unverified@acme.test".to_owned()),
        email_verified: false,
    });
    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start unverified");
    let error = fixture
        .service
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect_err("unverified email is rejected");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    assert!(
        fixture
            .auth
            .store()
            .find_by_email("unverified@acme.test")
            .await
            .expect("find account")
            .is_none()
    );

    fixture.provider.set_identity(OidcIdentity {
        subject: "subject-missing".to_owned(),
        email: None,
        email_verified: true,
    });
    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start missing email");
    let error = fixture
        .service
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect_err("missing email is rejected");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);

    fixture.provider.set_identity(OidcIdentity {
        subject: "subject-domain".to_owned(),
        email: Some("bob@evil.test".to_owned()),
        email_verified: true,
    });
    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start disallowed domain");
    let error = fixture
        .service
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect_err("disallowed domain is rejected");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    assert!(
        fixture
            .auth
            .store()
            .find_by_email("bob@evil.test")
            .await
            .expect("find account")
            .is_none()
    );
}

#[tokio::test]
async fn existing_account_is_not_linked_without_explicit_auto_link_configuration() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection().await;
    let registered = fixture
        .auth
        .register("bob@acme.test", "password123")
        .await
        .expect("register existing account");
    let provider_key = format!("sso:{}", connection.id);

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start without auto-link");
    let error = fixture
        .service
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect_err("unlinked account is rejected");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    assert!(
        fixture
            .auth_store
            .find_external_identity(&provider_key, "subject-1")
            .await
            .expect("find identity")
            .is_none()
    );

    let clock: Arc<dyn Clock> = fixture.clock.clone();
    let auto_auth = Arc::new(
        AuthService::new(fixture.auth_store.clone())
            .with_config(AuthConfig {
                public_url: "http://example.test".to_owned(),
                secure_cookies: false,
                auto_link_verified_email: true,
                ..AuthConfig::default()
            })
            .with_clock(clock.clone()),
    );
    let auto_service = SsoService::new(
        fixture.sso_store.clone(),
        auto_auth,
        Arc::clone(&fixture.orgs),
        fixture.cipher.clone(),
    )
    .with_clock(clock)
    .with_oidc_provider(fixture.provider.clone());
    let start = auto_service
        .start(&connection.id)
        .await
        .expect("start with auto-link");
    let login = auto_service
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect("auto-link login");
    assert_eq!(login.user.id, registered.id);
    assert_eq!(
        fixture
            .auth_store
            .find_external_identity(&provider_key, "subject-1")
            .await
            .expect("find identity")
            .as_deref(),
        Some(registered.id.as_str())
    );
    assert!(login.provisioned);
}

#[tokio::test]
async fn pending_state_enforces_expiry_replay_nonce_pkce_and_connection_binding() {
    let fixture = Fixture::new().await;
    let connection = fixture.connection().await;

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start before expiry");
    fixture.clock.advance(Duration::from_secs(601));
    let error = fixture
        .service
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect_err("expired state is rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);

    let error = fixture
        .service
        .complete(&connection.id, FAKE_CODE, "not-the-state")
        .await
        .expect_err("unknown state is rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start for nonce mismatch");
    fixture.provider.set_expected_nonce("different-nonce");
    let error = fixture
        .service
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect_err("nonce mismatch is rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
    fixture.provider.set_expected_nonce(FAKE_NONCE);

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start for PKCE mismatch");
    fixture.provider.set_expected_verifier("different-verifier");
    let error = fixture
        .service
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect_err("PKCE mismatch is rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
    fixture.provider.set_expected_verifier(FAKE_VERIFIER);

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start for connection mismatch");
    let error = fixture
        .service
        .complete("another-connection", FAKE_CODE, &start.state)
        .await
        .expect_err("connection mismatch is rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);

    assert!(
        fixture
            .auth
            .store()
            .find_by_email("bob@acme.test")
            .await
            .expect("find account")
            .is_none()
    );

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("valid start");
    let login = fixture
        .service
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect("valid complete");
    assert_eq!(login.user.email, "bob@acme.test");
    let error = fixture
        .service
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect_err("replayed state is rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn secrets_are_encrypted_redacted_and_rotatable() {
    let fixture = Fixture::new().await;
    let organization_id = fixture.organization.id.clone();
    let input = fixture.input();
    let input_debug = format!("{input:?}");
    assert!(!input_debug.contains(FAKE_SECRET));
    assert!(input_debug.contains("ClientSecret(<redacted>)"));

    let connection = fixture
        .service
        .create_connection("owner-1", input)
        .await
        .expect("create connection");
    let record = fixture
        .service
        .store()
        .find_connection(&connection.id)
        .await
        .expect("find record")
        .expect("record exists");
    let record_debug = format!("{record:?}");
    assert!(!record_debug.contains(FAKE_SECRET));
    assert!(record_debug.contains("redacted"));
    let secret = record.client_secret.as_ref().expect("encrypted secret");
    assert_ne!(secret.ciphertext, FAKE_SECRET.as_bytes());
    assert!(!format!("{secret:?}").contains(FAKE_SECRET));
    assert_eq!(
        fixture
            .cipher
            .decrypt_client_secret(&organization_id, &connection.id, secret)
            .expect("decrypt"),
        FAKE_SECRET
    );
    let public_json = serde_json::to_string(&connection).expect("serialize connection");
    assert!(!public_json.contains(FAKE_SECRET));
    assert!(!public_json.contains("\"clientSecret\""));
    assert!(public_json.contains("\"hasClientSecret\":true"));

    let start = fixture.service.start(&connection.id).await.expect("start");
    let start_debug = format!("{start:?}");
    assert!(!start_debug.contains(&start.state));
    assert!(start_debug.contains("redacted"));

    let updated = fixture
        .service
        .update_connection(
            "owner-1",
            &organization_id,
            &connection.id,
            UpdateSsoConnection {
                client_secret: Some(ClientSecret::new("rotated-secret")),
                ..UpdateSsoConnection::default()
            },
        )
        .await
        .expect("rotate secret");
    assert!(updated.has_client_secret);
    let record = fixture
        .service
        .store()
        .find_connection(&connection.id)
        .await
        .expect("find rotated record")
        .expect("record exists");
    let rotated = record.client_secret.as_ref().expect("rotated secret");
    assert_ne!(rotated.ciphertext, secret.ciphertext);
    assert_eq!(
        fixture
            .cipher
            .decrypt_client_secret(&organization_id, &connection.id, rotated)
            .expect("decrypt rotated"),
        "rotated-secret"
    );

    let error = fixture
        .service
        .update_connection(
            "owner-1",
            &organization_id,
            &connection.id,
            UpdateSsoConnection {
                client_secret: Some(ClientSecret::new("both")),
                clear_client_secret: true,
                ..UpdateSsoConnection::default()
            },
        )
        .await
        .expect_err("cannot set and clear at once");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let cleared = fixture
        .service
        .update_connection(
            "owner-1",
            &organization_id,
            &connection.id,
            UpdateSsoConnection {
                clear_client_secret: true,
                ..UpdateSsoConnection::default()
            },
        )
        .await
        .expect("clear secret");
    assert!(!cleared.has_client_secret);
    let record = fixture
        .service
        .store()
        .find_connection(&connection.id)
        .await
        .expect("find cleared record")
        .expect("record exists");
    assert!(record.client_secret.is_none());
}

#[tokio::test]
async fn memory_store_enforces_bounded_connection_and_pending_capacities() {
    let store = MemorySsoStore::with_capacity(1, 1);
    let cipher = ClientSecretCipher::new([3_u8; 32]);
    store
        .create_connection(sample_record(
            "connection-1",
            "https://idp.example.test/one",
            "client-1",
        ))
        .await
        .expect("first connection");
    let mut second = sample_record("connection-2", "https://idp.example.test/two", "client-2");
    second.client_secret = Some(
        cipher
            .encrypt_client_secret("org-1", "connection-2", "secret")
            .expect("encrypt"),
    );
    let error = store
        .create_connection(second)
        .await
        .expect_err("connection capacity is bounded");
    assert_eq!(error.status(), StatusCode::CONFLICT);

    let sealed = cipher
        .seal_pending("connection-1", "hash-1", "nonce-1", "verifier-1")
        .expect("seal pending");
    store
        .insert_pending(
            "hash-1",
            PendingSsoLogin {
                connection_id: "connection-1".to_owned(),
                organization_id: "org-1".to_owned(),
                sealed,
                created_at: 0,
                expires_at: 60,
            },
            0,
        )
        .await
        .expect("first pending");
    let sealed = cipher
        .seal_pending("connection-1", "hash-2", "nonce-2", "verifier-2")
        .expect("seal pending");
    let error = store
        .insert_pending(
            "hash-2",
            PendingSsoLogin {
                connection_id: "connection-1".to_owned(),
                organization_id: "org-1".to_owned(),
                sealed,
                created_at: 0,
                expires_at: 60,
            },
            0,
        )
        .await
        .expect_err("pending capacity is bounded");
    assert_eq!(error.status(), StatusCode::CONFLICT);

    let sealed = cipher
        .seal_pending("connection-1", "hash-3", "nonce-3", "verifier-3")
        .expect("seal pending");
    store
        .insert_pending(
            "hash-3",
            PendingSsoLogin {
                connection_id: "connection-1".to_owned(),
                organization_id: "org-1".to_owned(),
                sealed,
                created_at: 61,
                expires_at: 120,
            },
            61,
        )
        .await
        .expect("expired pending is purged before capacity check");
    assert!(
        store
            .consume_pending("hash-1", 61)
            .await
            .expect("consume expired")
            .is_none()
    );
    assert!(
        store
            .consume_pending("hash-3", 61)
            .await
            .expect("consume once")
            .is_some()
    );
    assert!(
        store
            .consume_pending("hash-3", 61)
            .await
            .expect("consume again")
            .is_none()
    );
}

#[cfg(feature = "audit")]
#[tokio::test]
async fn audit_events_cover_connection_login_and_membership_without_secrets() {
    use keldstone_audit::{AuditOutcome, MemoryAuditSink};

    let fixture = Fixture::new().await;
    let clock: Arc<dyn Clock> = fixture.clock.clone();
    let sink = MemoryAuditSink::new(64);
    let service = Arc::new(
        SsoService::new(
            fixture.sso_store.clone(),
            Arc::clone(&fixture.auth),
            Arc::clone(&fixture.orgs),
            fixture.cipher.clone(),
        )
        .with_clock(clock)
        .with_oidc_provider(fixture.provider.clone())
        .with_audit(sink.clone()),
    );

    let connection = service
        .create_connection("owner-1", fixture.input())
        .await
        .expect("create connection");
    let start = service.start(&connection.id).await.expect("start login");
    let login = service
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect("complete login");
    assert!(login.provisioned);

    fixture.provider.set_identity(OidcIdentity {
        subject: "subject-unverified".to_owned(),
        email: Some("unverified@acme.test".to_owned()),
        email_verified: false,
    });
    let start = service
        .start(&connection.id)
        .await
        .expect("start denied login");
    let error = service
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect_err("unverified email denied");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);

    let events = sink.snapshot();
    let actions = events
        .iter()
        .map(|event| event.action.as_str())
        .collect::<Vec<_>>();
    for expected in [
        "sso.connection.create",
        "sso.login.start",
        "sso.login.success",
        "sso.membership.provision",
        "sso.login.denied",
    ] {
        assert!(
            actions.contains(&expected),
            "missing {expected}: {actions:?}"
        );
    }
    assert!(
        events.iter().any(
            |event| event.action == "sso.login.denied" && event.outcome == AuditOutcome::Denied
        )
    );
    let encoded = serde_json::to_string(&events).expect("encode audit events");
    for sensitive in [
        FAKE_SECRET,
        FAKE_CODE,
        FAKE_NONCE,
        FAKE_VERIFIER,
        "bob@acme.test",
        "unverified@acme.test",
        start.state.as_str(),
    ] {
        assert!(
            !encoded.contains(sensitive),
            "audit events leaked sensitive value {sensitive}"
        );
    }
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_store_round_trips_and_shares_pending_state_between_instances() {
    use sqlx::sqlite::SqlitePoolOptions;

    let clock = Arc::new(ManualClock::unix_epoch());
    let clock_handle: Arc<dyn Clock> = clock.clone();
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("sqlite pool");
    crate::setup_sqlite(&pool).await.expect("setup sso sqlite");
    crate::setup_sqlite(&pool)
        .await
        .expect("setup is idempotent");
    let auth = Arc::new(
        AuthService::new(MemoryAuthStore::new())
            .with_config(AuthConfig {
                public_url: "http://example.test".to_owned(),
                secure_cookies: false,
                ..AuthConfig::default()
            })
            .with_clock(clock_handle.clone()),
    );
    let orgs = Arc::new(OrgService::new(MemoryOrgStore::new()).with_clock(clock_handle.clone()));
    let organization = orgs
        .create_organization("owner-1", "Acme")
        .await
        .expect("create organization");
    let cipher = ClientSecretCipher::new([42_u8; 32]);
    let provider = FakeProvider::new();
    let store = crate::SqlxSsoStore::new(pool.clone());
    let first = Arc::new(
        SsoService::new(
            store.clone(),
            Arc::clone(&auth),
            Arc::clone(&orgs),
            cipher.clone(),
        )
        .with_clock(clock_handle.clone())
        .with_oidc_provider(provider.clone()),
    );
    let second = Arc::new(
        SsoService::new(store.clone(), auth, orgs, cipher)
            .with_clock(clock_handle)
            .with_oidc_provider(provider),
    );
    let connection = first
        .create_connection(
            "owner-1",
            NewSsoConnection {
                organization_id: organization.id.clone(),
                display_name: "Acme Okta".to_owned(),
                issuer_url: "https://idp.acme.test/issuer".to_owned(),
                client_id: "client-1".to_owned(),
                client_secret: Some(ClientSecret::new(FAKE_SECRET)),
                redirect_uri: "https://app.acme.test/auth/sso/callback".to_owned(),
                scopes: vec!["email".to_owned(), "profile".to_owned()],
                allowed_email_domains: vec!["acme.test".to_owned()],
                auto_join: true,
                default_role: Role::Member,
                enabled: true,
            },
        )
        .await
        .expect("create connection");

    let record = second
        .store()
        .find_connection(&connection.id)
        .await
        .expect("find connection")
        .expect("connection exists");
    assert_eq!(record.connection, connection);
    assert!(record.client_secret.is_some());

    let updated = second
        .update_connection(
            "owner-1",
            &organization.id,
            &connection.id,
            UpdateSsoConnection {
                display_name: Some("Renamed Okta".to_owned()),
                ..UpdateSsoConnection::default()
            },
        )
        .await
        .expect("update connection");
    assert_eq!(updated.display_name, "Renamed Okta");
    assert_eq!(
        first
            .list_connections("owner-1", &organization.id)
            .await
            .expect("list")
            .len(),
        1
    );
    assert_eq!(
        second
            .discover(&organization.id, "bob@acme.test")
            .await
            .expect("discover")
            .id,
        connection.id
    );

    let duplicate = NewSsoConnection {
        organization_id: organization.id.clone(),
        display_name: "Duplicate".to_owned(),
        issuer_url: "https://idp.acme.test/issuer".to_owned(),
        client_id: "client-1".to_owned(),
        client_secret: Some(ClientSecret::new(FAKE_SECRET)),
        redirect_uri: "https://app.acme.test/auth/sso/callback".to_owned(),
        scopes: vec!["email".to_owned()],
        allowed_email_domains: vec!["acme.test".to_owned()],
        auto_join: true,
        default_role: Role::Member,
        enabled: true,
    };
    let error = first
        .create_connection("owner-1", duplicate)
        .await
        .expect_err("duplicate issuer/client is rejected");
    assert_eq!(error.status(), StatusCode::CONFLICT);

    let start = first
        .start(&connection.id)
        .await
        .expect("start on first instance");
    let login = second
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect("complete on second instance");
    assert_eq!(login.user.email, "bob@acme.test");
    assert!(login.provisioned);
    let error = second
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect_err("shared state is replay-safe");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);

    clock.advance(Duration::from_secs(601));
    let start = first.start(&connection.id).await.expect("start for expiry");
    clock.advance(Duration::from_secs(601));
    let error = second
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect_err("shared pending state expires");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
    let start = first.start(&connection.id).await.expect("fresh start");
    let login = second
        .complete(&connection.id, FAKE_CODE, &start.state)
        .await
        .expect("fresh complete");
    assert_eq!(login.user.email, "bob@acme.test");
    assert!(!login.provisioned);

    second
        .delete_connection("owner-1", &organization.id, &connection.id)
        .await
        .expect("delete connection");
    assert!(
        first
            .store()
            .find_connection(&connection.id)
            .await
            .expect("find deleted")
            .is_none()
    );
}

fn cookie_pair(response: &keldstone::testing::TestResponse) -> String {
    response
        .header("set-cookie")
        .expect("set-cookie header")
        .to_str()
        .expect("ascii cookie")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_owned()
}

#[tokio::test]
async fn routers_integrate_with_auth_session_orgs_and_admin_authorization() {
    use keldstone::App;
    use keldstone::cookies::CookieManager;
    use keldstone::sessions::{Key, MemorySessionStore, Sessions};
    use keldstone::testing::TestClient;
    use keldstone_auth_session::AuthRouter;
    use keldstone_orgs::OrgRouter;
    use serde_json::json;

    use crate::{SsoAdminRouter, SsoRouter};

    let fixture = Fixture::new().await;
    let auth_router = AuthRouter::new(Arc::clone(&fixture.auth));
    let org_router = OrgRouter::new(Arc::clone(&fixture.orgs));
    let sso_router = SsoRouter::new(Arc::clone(&fixture.service));
    let admin_router = SsoAdminRouter::new(Arc::clone(&fixture.service));
    let sessions = Sessions::new(MemorySessionStore::new(), Key::from(&[7_u8; 64]))
        .secure(false)
        .ttl(Duration::from_secs(3600));
    let mut app = App::new(())
        .layer(CookieManager::new())
        .layer(sessions)
        .layer(auth_router.layer());
    auth_router.mount(&mut app).expect("mount auth routes");
    org_router.mount(&mut app).expect("mount org routes");
    sso_router.mount(&mut app).expect("mount sso routes");
    admin_router
        .mount(&mut app)
        .expect("mount sso admin routes");
    let client = TestClient::new(app);

    let response = client
        .post("/auth/register")
        .json(&json!({
            "email": "owner@example.com",
            "password": "password123"
        }))
        .expect("register json")
        .send()
        .await
        .expect("register");
    assert_eq!(
        response.status().as_u16(),
        200,
        "register failed: {}",
        String::from_utf8_lossy(response.body())
    );
    let response = client
        .post("/auth/login")
        .json(&json!({
            "email": "owner@example.com",
            "password": "password123"
        }))
        .expect("login json")
        .send()
        .await
        .expect("login");
    assert_eq!(
        response.status().as_u16(),
        200,
        "login failed: {}",
        String::from_utf8_lossy(response.body())
    );
    let owner_cookie = cookie_pair(&response);

    let response = client
        .post("/orgs")
        .header("cookie", &owner_cookie)
        .json(&json!({"name": "Routed Acme"}))
        .expect("org json")
        .send()
        .await
        .expect("create organization");
    assert_eq!(
        response.status().as_u16(),
        200,
        "org create failed: {}",
        String::from_utf8_lossy(response.body())
    );
    let organization: Organization = response.json().expect("organization");

    let response = client
        .post(&format!(
            "/auth/sso/admin/organizations/{}/connections",
            organization.id
        ))
        .header("cookie", &owner_cookie)
        .json(&json!({
            "displayName": "Routed Okta",
            "issuerUrl": "https://idp.acme.test/issuer",
            "clientId": "client-1",
            "clientSecret": FAKE_SECRET,
            "redirectUri": "https://app.acme.test/auth/sso/callback",
            "scopes": ["email", "profile"],
            "allowedEmailDomains": ["acme.test"],
            "autoJoin": true,
            "defaultRole": "member"
        }))
        .expect("connection json")
        .send()
        .await
        .expect("create connection route");
    assert_eq!(
        response.status().as_u16(),
        200,
        "connection route failed: {}",
        String::from_utf8_lossy(response.body())
    );
    let body = response.text().expect("connection body").to_owned();
    assert!(!body.contains(FAKE_SECRET));
    let connection: SsoConnection = serde_json::from_str(&body).expect("connection response");
    assert!(connection.has_client_secret);

    let response = client
        .get(&format!("/auth/sso/{}/start", connection.id))
        .send()
        .await
        .expect("start route");
    assert_eq!(response.status().as_u16(), 302);
    let location = response
        .header("location")
        .expect("location")
        .to_str()
        .expect("ascii location")
        .to_owned();
    assert!(location.contains("code_challenge_method=S256"));
    assert!(location.contains("nonce="));
    let state = location
        .split("state=")
        .nth(1)
        .expect("state query")
        .split('&')
        .next()
        .expect("state value")
        .to_owned();

    let response = client
        .get(&format!(
            "/auth/sso/{}/callback?code={FAKE_CODE}&state={state}",
            connection.id
        ))
        .send()
        .await
        .expect("callback route");
    assert_eq!(
        response.status().as_u16(),
        200,
        "callback failed: {}",
        String::from_utf8_lossy(response.body())
    );
    let sso_cookie = cookie_pair(&response);
    let callback_body = response.text().expect("callback body").to_owned();
    assert!(!callback_body.contains(FAKE_SECRET));
    let login: SsoLoginResponse = serde_json::from_str(&callback_body).expect("login response");
    assert_eq!(login.user.email, "bob@acme.test");
    assert_eq!(login.organization_id, organization.id);
    assert!(login.provisioned);
    assert_eq!(login.role, Some(Role::Member));

    let response = client
        .get("/auth/me")
        .header("cookie", &sso_cookie)
        .send()
        .await
        .expect("me route");
    assert_eq!(response.status().as_u16(), 200);
    let me: UserResponse = response.json().expect("me response");
    assert_eq!(me.email, "bob@acme.test");

    let response = client
        .get("/orgs")
        .header("cookie", &sso_cookie)
        .send()
        .await
        .expect("orgs route");
    assert_eq!(response.status().as_u16(), 200);
    let organizations: Vec<Organization> = response.json().expect("organizations");
    assert_eq!(organizations.len(), 1);
    assert_eq!(organizations[0].id, organization.id);

    let response = client
        .get(&format!(
            "/auth/sso/admin/organizations/{}/connections",
            organization.id
        ))
        .send()
        .await
        .expect("unauthenticated admin route");
    assert_eq!(response.status().as_u16(), 401);

    let response = client
        .get(&format!(
            "/auth/sso/admin/organizations/{}/connections",
            organization.id
        ))
        .header("cookie", &sso_cookie)
        .send()
        .await
        .expect("member admin route");
    assert_eq!(response.status().as_u16(), 403);

    let response = client
        .get(&format!(
            "/auth/sso/admin/organizations/{}/connections",
            organization.id
        ))
        .header("cookie", &owner_cookie)
        .send()
        .await
        .expect("owner admin route");
    assert_eq!(response.status().as_u16(), 200);
    assert!(!String::from_utf8_lossy(response.body()).contains(FAKE_SECRET));

    let response = client
        .get(&format!(
            "/auth/sso/{}/callback?code={FAKE_CODE}&state=bad",
            connection.id
        ))
        .send()
        .await
        .expect("bad callback");
    assert_eq!(response.status().as_u16(), 401);

    let response = client
        .get(&format!(
            "/auth/sso/{}/callback?code={FAKE_CODE}&state=some-state&error=access_denied",
            connection.id
        ))
        .send()
        .await
        .expect("provider error callback");
    assert_eq!(response.status().as_u16(), 401);
    assert!(!String::from_utf8_lossy(response.body()).contains("access_denied"));
}
