use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use keldstone::http::StatusCode;
use keldstone::{App, Ctx, Json};
use keldstone_auth_session::{AuthConfig, AuthService, MemoryAuthStore, UserResponse};
use keldstone_clock::{Clock, ManualClock};
use keldstone_orgs::{MemoryOrgStore, OrgService, Organization, Role};
use samael::schema::Response as SamlResponse;
use samael::{
    AuthnResponseParams, CertificateParams, EntityDescriptor, EntropyError, EntropySource,
    IdentityProvider, KeySpec, PrivateKey, ResponseAttribute, ResponseSigning, SignedDuration,
    Timestamp, ToXmlDocument,
};

#[cfg(feature = "sqlite")]
use crate::store::SamlStore;
use crate::store::{MemorySamlStore, SamlConnectionStore, SamlPendingStore, SamlReplayStore};
use crate::util::pending_state_hash;
#[cfg(feature = "sqlite")]
use crate::{MAX_ASSERTION_ID_LEN, MAX_REQUEST_ID_LEN};
use crate::{
    MAX_METADATA_BYTES, MAX_PENDING_TTL, MAX_RESPONSE_XML_BYTES, MIN_PENDING_TTL,
    NewSamlConnection, PendingSamlLogin, SamlConnection, SamlConnectionRecord, SamlError,
    SamlLogin, SamlLoginResponse, SamlOrganizationDeletionGuard, SamlService, SamlStart,
    UpdateSamlConnection,
};

const BASE_UNIX: u64 = 1_700_000_000;
const OWNER_ID: &str = "owner-1";
const IDP_ENTITY_ID: &str = "https://idp.acme.test";
const IDP_SSO_URL: &str = "https://idp.acme.test/sso";
const SP_ENTITY_ID: &str = "https://app.acme.test/saml";
const EMAIL_ATTRIBUTE: &str = "email";
const DEFAULT_NAME_ID_FORMAT: &str = "urn:oasis:names:tc:SAML:1.1:nameid-format:unspecified";
const HTTP_REDIRECT_BINDING: &str = "urn:oasis:names:tc:SAML:2.0:bindings:HTTP-Redirect";
const HTTP_POST_BINDING: &str = "urn:oasis:names:tc:SAML:2.0:bindings:HTTP-POST";

async fn saml_connection_contract(_ctx: Ctx<(), ()>) -> Json<SamlConnection> {
    unreachable!("contract tests do not serve requests")
}

#[test]
fn saml_connection_lowers_to_a_manifest_safe_schema() {
    let mut app = App::new(());
    app.get("/saml-connection")
        .input::<()>()
        .operation_id("contractSamlConnection")
        .handle(saml_connection_contract)
        .unwrap();
    app.contract_manifest_v5()
        .expect("SAML connection timestamp schemas must stay JavaScript-safe");
}

fn base_timestamp() -> Timestamp {
    Timestamp::from_second(BASE_UNIX as i64).expect("base timestamp")
}

fn idp_metadata_xml(
    entity_id: &str,
    sso_url: &str,
    certificate: &str,
    binding: &str,
    valid_until: Option<Timestamp>,
) -> String {
    let valid_until = valid_until
        .map(|timestamp| format!(" validUntil=\"{timestamp}\""))
        .unwrap_or_default();
    format!(
        r#"<md:EntityDescriptor xmlns:md="urn:oasis:names:tc:SAML:2.0:metadata" entityID="{entity_id}"{valid_until}>
  <md:IDPSSODescriptor protocolSupportEnumeration="urn:oasis:names:tc:SAML:2.0:protocol">
    <md:KeyDescriptor use="signing">
      <ds:KeyInfo xmlns:ds="http://www.w3.org/2000/09/xmldsig#">
        <ds:X509Data>
          <ds:X509Certificate>{certificate}</ds:X509Certificate>
        </ds:X509Data>
      </ds:KeyInfo>
    </md:KeyDescriptor>
    <md:SingleSignOnService Binding="{binding}" Location="{sso_url}"/>
  </md:IDPSSODescriptor>
</md:EntityDescriptor>"#
    )
}

#[derive(Clone)]
struct TestIdp {
    entity_id: String,
    sso_url: String,
    provider: IdentityProvider,
    metadata_xml: String,
}

impl TestIdp {
    fn new(entity_id: &str, sso_url: &str, now: Timestamp) -> Self {
        let key = PrivateKey::generate(KeySpec::EcP256).expect("generate test key");
        let params = CertificateParams::new("idp.acme.test", 3650);
        let provider = IdentityProvider::with_self_signed_at(key, &params, now)
            .expect("self-signed IdP credentials");
        let metadata_xml = idp_metadata_xml(
            entity_id,
            sso_url,
            &provider.certificate().to_base64(),
            HTTP_REDIRECT_BINDING,
            None,
        );
        Self {
            entity_id: entity_id.to_owned(),
            sso_url: sso_url.to_owned(),
            provider,
            metadata_xml,
        }
    }

    fn metadata_with_binding(&self, binding: &str) -> String {
        idp_metadata_xml(
            &self.entity_id,
            &self.sso_url,
            &self.provider.certificate().to_base64(),
            binding,
            None,
        )
    }

    fn metadata_with_valid_until(&self, valid_until: Timestamp) -> String {
        idp_metadata_xml(
            &self.entity_id,
            &self.sso_url,
            &self.provider.certificate().to_base64(),
            HTTP_REDIRECT_BINDING,
            Some(valid_until),
        )
    }
}

struct ResponseSpec<'a> {
    issuer: &'a str,
    audience: &'a str,
    acs_url: &'a str,
    subject: &'a str,
    in_response_to: Option<&'a str>,
    attributes: &'a [ResponseAttribute<'a>],
    validity: SignedDuration,
    signing: ResponseSigning,
    name_id_format: &'a str,
}

impl<'a> ResponseSpec<'a> {
    fn for_connection(
        idp: &'a TestIdp,
        connection: &'a SamlConnection,
        request_id: &'a str,
        subject: &'a str,
    ) -> Self {
        Self {
            issuer: &idp.entity_id,
            audience: &connection.sp_entity_id,
            acs_url: &connection.acs_url,
            subject,
            in_response_to: Some(request_id),
            attributes: &[],
            validity: SignedDuration::from_secs(300),
            signing: ResponseSigning::ResponseAndAssertion,
            name_id_format: DEFAULT_NAME_ID_FORMAT,
        }
    }

    fn attributes(mut self, attributes: &'a [ResponseAttribute<'a>]) -> Self {
        self.attributes = attributes;
        self
    }

    fn signing(mut self, signing: ResponseSigning) -> Self {
        self.signing = signing;
        self
    }

    fn validity(mut self, validity: SignedDuration) -> Self {
        self.validity = validity;
        self
    }

    fn in_response_to(mut self, in_response_to: Option<&'a str>) -> Self {
        self.in_response_to = in_response_to;
        self
    }

    fn name_id_format(mut self, name_id_format: &'a str) -> Self {
        self.name_id_format = name_id_format;
        self
    }

    fn params(&self) -> AuthnResponseParams<'_> {
        let mut params =
            AuthnResponseParams::new(self.issuer, self.audience, self.acs_url, self.subject)
                .name_id_format(self.name_id_format)
                .validity(self.validity)
                .signing(self.signing)
                .attributes(self.attributes);
        if let Some(request_id) = self.in_response_to {
            params = params.in_response_to(request_id);
        }
        params
    }
}

fn sign_response(idp: &TestIdp, spec: &ResponseSpec<'_>, now: Timestamp) -> String {
    let params = spec.params();
    idp.provider
        .sign_authn_response_at(&params, now)
        .expect("sign SAML response")
}

fn sign_response_with_rng<R: EntropySource + ?Sized>(
    idp: &TestIdp,
    spec: &ResponseSpec<'_>,
    now: Timestamp,
    rng: &mut R,
) -> String {
    let params = spec.params();
    idp.provider
        .sign_authn_response_at_with_rng(&params, now, rng)
        .expect("sign SAML response")
}

fn sign_response_after_mutation(
    idp: &TestIdp,
    spec: &ResponseSpec<'_>,
    now: Timestamp,
    mutate: impl FnOnce(&mut SamlResponse),
) -> String {
    let params = spec.params();
    let mut response = idp
        .provider
        .build_response_template_at(&params, now)
        .expect("build response template");
    mutate(&mut response);
    let mut xml = response
        .to_xml_document()
        .expect("serialize response template");
    let key = idp.provider.credentials().private_key();
    let policy = idp.provider.signature_policy();
    if matches!(
        spec.signing,
        ResponseSigning::Assertion | ResponseSigning::ResponseAndAssertion
    ) {
        xml = samael::sign_xml(&xml, key, policy).expect("sign assertion template");
    }
    if matches!(
        spec.signing,
        ResponseSigning::Response | ResponseSigning::ResponseAndAssertion
    ) {
        xml = samael::sign_xml(&xml, key, policy).expect("sign response template");
    }
    xml
}

fn unsigned_response(idp: &TestIdp, spec: &ResponseSpec<'_>, now: Timestamp) -> String {
    let params = spec.params();
    let mut response = idp
        .provider
        .build_response_template_at(&params, now)
        .expect("build response template");
    response.signature = None;
    if let Some(assertion) = response.assertion.as_mut() {
        assertion.signature = None;
    }
    response
        .to_xml_document()
        .expect("serialize unsigned response")
}

fn encode_response(xml: &str) -> String {
    STANDARD.encode(xml.as_bytes())
}

struct Fixture {
    auth: Arc<AuthService<MemoryAuthStore>>,
    orgs: Arc<OrgService<MemoryOrgStore>>,
    store: MemorySamlStore,
    clock: Arc<ManualClock>,
    service: Arc<SamlService<MemoryAuthStore, MemoryOrgStore, MemorySamlStore>>,
    organization: Organization,
    idp: TestIdp,
}

impl Fixture {
    async fn new() -> Self {
        Self::build(Duration::from_secs(180), AuthConfig::default()).await
    }

    async fn with_clock_skew(skew: Duration) -> Self {
        Self::build(skew, AuthConfig::default()).await
    }

    async fn with_auth_config(config: AuthConfig) -> Self {
        Self::build(Duration::from_secs(180), config).await
    }

    async fn build(skew: Duration, config: AuthConfig) -> Self {
        let clock = Arc::new(ManualClock::new(
            UNIX_EPOCH + Duration::from_secs(BASE_UNIX),
        ));
        let clock_handle: Arc<dyn Clock> = clock.clone();
        let auth_store = MemoryAuthStore::new();
        let auth = Arc::new(
            AuthService::new(auth_store)
                .with_config(AuthConfig {
                    public_url: "https://app.acme.test".to_owned(),
                    secure_cookies: false,
                    ..config
                })
                .with_clock(clock_handle.clone()),
        );
        let orgs =
            Arc::new(OrgService::new(MemoryOrgStore::new()).with_clock(clock_handle.clone()));
        let organization = orgs
            .create_organization(OWNER_ID, "Acme")
            .await
            .expect("create organization");
        let store = MemorySamlStore::new();
        let service = Arc::new(
            SamlService::new(store.clone(), Arc::clone(&auth), Arc::clone(&orgs))
                .with_clock(clock_handle)
                .with_max_clock_skew(skew),
        );
        let idp = TestIdp::new(IDP_ENTITY_ID, IDP_SSO_URL, base_timestamp());
        Self {
            auth,
            orgs,
            store,
            clock,
            service,
            organization,
            idp,
        }
    }

    fn input(&self, connection_id: &str) -> NewSamlConnection {
        NewSamlConnection {
            organization_id: self.organization.id.clone(),
            display_name: "Acme IdP".to_owned(),
            idp_metadata_xml: self.idp.metadata_xml.clone(),
            sp_entity_id: SP_ENTITY_ID.to_owned(),
            acs_url: format!("https://app.acme.test/auth/saml/{connection_id}/acs"),
            allowed_email_domains: vec!["acme.test".to_owned()],
            auto_join: true,
            default_role: Role::Member,
            email_attribute: EMAIL_ATTRIBUTE.to_owned(),
            name_id_format: None,
            enabled: true,
        }
    }

    async fn create(&self, connection_id: &str) -> SamlConnection {
        self.service
            .create_connection_with_id(OWNER_ID, connection_id, self.input(connection_id))
            .await
            .expect("create SAML connection")
    }

    fn timestamp(&self) -> Timestamp {
        Timestamp::from_second(i64::try_from(self.clock.now_unix()).expect("clock fits i64"))
            .expect("clock timestamp")
    }

    async fn login_with_email(
        &self,
        connection: &SamlConnection,
        email: &str,
    ) -> Result<SamlLogin, SamlError> {
        let start = self
            .service
            .start(&connection.id)
            .await
            .expect("start login");
        let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, email)];
        let spec =
            ResponseSpec::for_connection(&self.idp, connection, &start.request_id, "subject-1")
                .attributes(&attributes);
        let response = sign_response(&self.idp, &spec, self.timestamp());
        self.service
            .complete(
                &connection.id,
                &encode_response(&response),
                &start.relay_state,
            )
            .await
    }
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

fn form_encode(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                output.push(char::from(byte));
            }
            _ => {
                output.push('%');
                output.push_str(&format!("{byte:02X}"));
            }
        }
    }
    output
}

struct FixedRng;

impl EntropySource for FixedRng {
    fn fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), EntropyError> {
        dest.fill(0xA5);
        Ok(())
    }
}

async fn complete_with_response(
    fixture: &Fixture,
    connection: &SamlConnection,
    start: &SamlStart,
    response_xml: &str,
) -> Result<SamlLogin, SamlError> {
    fixture
        .service
        .complete(
            &connection.id,
            &encode_response(response_xml),
            &start.relay_state,
        )
        .await
}

#[tokio::test]
async fn successful_sp_initiated_login_creates_account_and_auto_joins() {
    let fixture = Fixture::new().await;
    let connection = fixture.create("acme-saml").await;

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    assert_eq!(start.relay_state.len(), 43);
    assert!(start.relay_state.len() <= 80);
    assert!(start.authorization_url.starts_with(IDP_SSO_URL));
    assert!(start.authorization_url.contains("SAMLRequest="));
    assert!(start.authorization_url.contains("RelayState="));
    assert!(!start.request_id.is_empty());

    let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, "alice@acme.test")];
    let spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-1")
            .attributes(&attributes);
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let login = fixture
        .service
        .complete(
            &connection.id,
            &encode_response(&response),
            &start.relay_state,
        )
        .await
        .expect("complete login");
    assert_eq!(login.user.email, "alice@acme.test");
    assert_eq!(login.connection.id, connection.id);
    assert_eq!(login.connection.organization_id, fixture.organization.id);
    assert!(login.provisioned);
    assert_eq!(
        login.membership.as_ref().map(|membership| membership.role),
        Some(Role::Member)
    );
    let first_user_id = login.user.id.clone();

    let second = fixture
        .login_with_email(&connection, "alice@acme.test")
        .await
        .expect("second login");
    assert_eq!(second.user.id, first_user_id);
    assert!(!second.provisioned);
    assert_eq!(
        second.membership.as_ref().map(|membership| membership.role),
        Some(Role::Member)
    );
}

#[tokio::test]
async fn signed_response_or_signed_assertion_is_accepted_by_default() {
    let fixture = Fixture::new().await;
    let connection = fixture.create("signed-modes").await;

    for (signing, email) in [
        (ResponseSigning::Response, "response-only@acme.test"),
        (ResponseSigning::Assertion, "assertion-only@acme.test"),
    ] {
        let start = fixture
            .service
            .start(&connection.id)
            .await
            .expect("start login");
        let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, email)];
        let spec =
            ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, email)
                .attributes(&attributes)
                .signing(signing);
        let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
        let login = fixture
            .service
            .complete(
                &connection.id,
                &encode_response(&response),
                &start.relay_state,
            )
            .await
            .expect("signed response or assertion login");
        assert_eq!(login.user.email, email);
    }
}

#[tokio::test]
async fn optional_assertion_signature_requirement_rejects_response_only_signature() {
    let fixture = Fixture::new().await;
    let connection = fixture.create("strict-assertion").await;
    let clock: Arc<dyn Clock> = fixture.clock.clone();
    let strict = Arc::new(
        SamlService::new(
            fixture.store.clone(),
            Arc::clone(&fixture.auth),
            Arc::clone(&fixture.orgs),
        )
        .with_clock(clock)
        .with_require_assertions_signed(true),
    );
    assert!(strict.requires_assertions_signed());
    let start = strict.start(&connection.id).await.expect("start login");
    let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, "alice@acme.test")];
    let spec = ResponseSpec::for_connection(
        &fixture.idp,
        &connection,
        &start.request_id,
        "alice-subject",
    )
    .attributes(&attributes)
    .signing(ResponseSigning::Response);
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let error = strict
        .complete(
            &connection.id,
            &encode_response(&response),
            &start.relay_state,
        )
        .await
        .expect_err("assertion must be signed under strict policy");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn fully_unsigned_response_is_rejected() {
    let fixture = Fixture::new().await;
    let connection = fixture.create("unsigned").await;
    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, "alice@acme.test")];
    let spec = ResponseSpec::for_connection(
        &fixture.idp,
        &connection,
        &start.request_id,
        "alice-subject",
    )
    .attributes(&attributes);
    let response = unsigned_response(&fixture.idp, &spec, fixture.timestamp());
    let error = fixture
        .service
        .complete(
            &connection.id,
            &encode_response(&response),
            &start.relay_state,
        )
        .await
        .expect_err("unsigned response must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn wrong_signature_is_rejected() {
    let fixture = Fixture::new().await;
    let connection = fixture.create("wrong-signature").await;
    let other_idp = TestIdp::new(IDP_ENTITY_ID, IDP_SSO_URL, base_timestamp());
    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, "alice@acme.test")];
    let spec = ResponseSpec::for_connection(
        &fixture.idp,
        &connection,
        &start.request_id,
        "alice-subject",
    )
    .attributes(&attributes);
    let response = sign_response(&other_idp, &spec, fixture.timestamp());
    let error = fixture
        .service
        .complete(
            &connection.id,
            &encode_response(&response),
            &start.relay_state,
        )
        .await
        .expect_err("response signed by another key must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn malformed_and_oversized_responses_are_rejected() {
    let fixture = Fixture::new().await;
    let connection = fixture.create("malformed").await;

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let error = fixture
        .service
        .complete(
            &connection.id,
            &encode_response("<not-saml"),
            &start.relay_state,
        )
        .await
        .expect_err("malformed XML must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let oversized = STANDARD.encode(vec![b' '; MAX_RESPONSE_XML_BYTES + 1]);
    let error = fixture
        .service
        .complete(&connection.id, &oversized, &start.relay_state)
        .await
        .expect_err("oversized response must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn wrong_in_response_to_and_unsolicited_responses_are_rejected() {
    let fixture = Fixture::new().await;
    let connection = fixture.create("unsolicited").await;

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, "alice@acme.test")];
    let spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-1")
            .attributes(&attributes)
            .in_response_to(Some("wrong-request"));
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let error = complete_with_response(&fixture, &connection, &start, &response)
        .await
        .expect_err("wrong InResponseTo must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-1")
            .attributes(&attributes)
            .in_response_to(None);
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let error = complete_with_response(&fixture, &connection, &start, &response)
        .await
        .expect_err("unsolicited response must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn issuer_audience_and_acs_mismatches_are_rejected() {
    let fixture = Fixture::new().await;
    let connection = fixture.create("claims").await;
    let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, "alice@acme.test")];

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let mut spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-1")
            .attributes(&attributes);
    spec.issuer = "https://evil.example.test";
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let error = complete_with_response(&fixture, &connection, &start, &response)
        .await
        .expect_err("wrong issuer must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let mut spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-1")
            .attributes(&attributes);
    spec.audience = "https://evil.example.test";
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let error = complete_with_response(&fixture, &connection, &start, &response)
        .await
        .expect_err("wrong audience must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let mut spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-1")
            .attributes(&attributes);
    spec.acs_url = "https://evil.example.test/acs";
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let error = complete_with_response(&fixture, &connection, &start, &response)
        .await
        .expect_err("wrong destination and recipient must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn destination_and_recipient_are_each_checked() {
    let fixture = Fixture::new().await;
    let connection = fixture.create("routing").await;
    let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, "alice@acme.test")];

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-1")
            .attributes(&attributes);
    let response =
        sign_response_after_mutation(&fixture.idp, &spec, fixture.timestamp(), |response| {
            response.destination = Some("https://evil.example.test/acs".to_owned());
        });
    let error = complete_with_response(&fixture, &connection, &start, &response)
        .await
        .expect_err("wrong destination must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-1")
            .attributes(&attributes);
    let response =
        sign_response_after_mutation(&fixture.idp, &spec, fixture.timestamp(), |response| {
            let assertion = response.assertion.as_mut().expect("assertion");
            let confirmation = assertion
                .subject
                .as_mut()
                .expect("subject")
                .subject_confirmations
                .first_mut()
                .expect("subject confirmation");
            confirmation
                .subject_confirmation_data
                .as_mut()
                .expect("subject confirmation data")
                .recipient = Some("https://evil.example.test/acs".to_owned());
        });
    let error = complete_with_response(&fixture, &connection, &start, &response)
        .await
        .expect_err("wrong recipient must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn expired_and_not_yet_valid_assertions_are_rejected() {
    let fixture = Fixture::with_clock_skew(Duration::ZERO).await;
    let connection = fixture.create("expired").await;
    let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, "alice@acme.test")];

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-1")
            .attributes(&attributes)
            .validity(SignedDuration::from_secs(1));
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    fixture.clock.advance(Duration::from_secs(1));
    let error = complete_with_response(&fixture, &connection, &start, &response)
        .await
        .expect_err("expired assertion must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);

    let future = Fixture::with_clock_skew(Duration::ZERO).await;
    let future_connection = future.create("future").await;
    let start = future
        .service
        .start(&future_connection.id)
        .await
        .expect("start login");
    let spec = ResponseSpec::for_connection(
        &future.idp,
        &future_connection,
        &start.request_id,
        "subject-1",
    )
    .attributes(&attributes);
    let response = sign_response(
        &future.idp,
        &spec,
        Timestamp::from_second(BASE_UNIX as i64 + 1).expect("future timestamp"),
    );
    let error = complete_with_response(&future, &future_connection, &start, &response)
        .await
        .expect_err("future assertion must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn issue_instant_boundaries_use_the_injected_clock() {
    let fixture = Fixture::with_clock_skew(Duration::ZERO).await;
    let connection = fixture.create("issue-boundary").await;
    let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, "alice@acme.test")];

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-1")
            .attributes(&attributes);
    let response = sign_response(
        &fixture.idp,
        &spec,
        Timestamp::from_second(BASE_UNIX as i64 - 90).expect("past timestamp"),
    );
    let login = complete_with_response(&fixture, &connection, &start, &response)
        .await
        .expect("issue instant at the configured age boundary is accepted");
    assert_eq!(login.user.email, "alice@acme.test");

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-2")
            .attributes(&attributes);
    let response = sign_response(
        &fixture.idp,
        &spec,
        Timestamp::from_second(BASE_UNIX as i64 - 91).expect("past timestamp"),
    );
    let error = complete_with_response(&fixture, &connection, &start, &response)
        .await
        .expect_err("issue instant beyond the age boundary must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);

    let skewed = Fixture::new().await;
    let skewed_connection = skewed.create("future-skew").await;
    let start = skewed
        .service
        .start(&skewed_connection.id)
        .await
        .expect("start login");
    let spec = ResponseSpec::for_connection(
        &skewed.idp,
        &skewed_connection,
        &start.request_id,
        "subject-3",
    )
    .attributes(&attributes);
    let response = sign_response(
        &skewed.idp,
        &spec,
        Timestamp::from_second(BASE_UNIX as i64 + 60).expect("future timestamp"),
    );
    let login = complete_with_response(&skewed, &skewed_connection, &start, &response)
        .await
        .expect("issue instant within the default clock skew is accepted");
    assert_eq!(login.user.email, "alice@acme.test");
}

#[tokio::test]
async fn replayed_states_and_assertions_are_rejected() {
    let fixture = Fixture::new().await;
    let connection = fixture.create("replay").await;
    let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, "alice@acme.test")];

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-1")
            .attributes(&attributes);
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let encoded = encode_response(&response);
    fixture
        .service
        .complete(&connection.id, &encoded, &start.relay_state)
        .await
        .expect("first completion");
    let error = fixture
        .service
        .complete(&connection.id, &encoded, &start.relay_state)
        .await
        .expect_err("replayed RelayState must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);

    let first_start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start first login");
    let second_start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start second login");
    let mut rng = FixedRng;
    let first_spec = ResponseSpec::for_connection(
        &fixture.idp,
        &connection,
        &first_start.request_id,
        "subject-1",
    )
    .attributes(&attributes);
    let first_response =
        sign_response_with_rng(&fixture.idp, &first_spec, fixture.timestamp(), &mut rng);
    let second_spec = ResponseSpec::for_connection(
        &fixture.idp,
        &connection,
        &second_start.request_id,
        "subject-1",
    )
    .attributes(&attributes);
    let second_response =
        sign_response_with_rng(&fixture.idp, &second_spec, fixture.timestamp(), &mut rng);
    fixture
        .service
        .complete(
            &connection.id,
            &encode_response(&first_response),
            &first_start.relay_state,
        )
        .await
        .expect("first assertion is accepted");
    let error = fixture
        .service
        .complete(
            &connection.id,
            &encode_response(&second_response),
            &second_start.relay_state,
        )
        .await
        .expect_err("replayed assertion id must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
    assert!(error.detail().contains("already been used"));
}

#[tokio::test]
async fn missing_invalid_wrong_connection_and_expired_states_are_rejected() {
    let fixture = Fixture::new().await;
    let connection = fixture.create("state").await;
    let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, "alice@acme.test")];

    let error = fixture
        .service
        .complete(&connection.id, "Zm9v", "")
        .await
        .expect_err("missing RelayState must be rejected");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    let error = fixture
        .service
        .complete(&connection.id, "Zm9v", "not-a-state")
        .await
        .expect_err("unknown RelayState must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-1")
            .attributes(&attributes);
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let error = fixture
        .service
        .complete(
            "other-connection",
            &encode_response(&response),
            &start.relay_state,
        )
        .await
        .expect_err("connection mismatch must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
    let error = fixture
        .service
        .complete(
            &connection.id,
            &encode_response(&response),
            &start.relay_state,
        )
        .await
        .expect_err("a mismatched state is still consumed");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    fixture.clock.advance(Duration::from_secs(601));
    let spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-2")
            .attributes(&attributes);
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let error = complete_with_response(&fixture, &connection, &start, &response)
        .await
        .expect_err("expired RelayState must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn pending_ttl_and_clock_skew_are_clamped() {
    let fixture = Fixture::new().await;
    let minimum = fixture
        .service
        .as_ref()
        .clone()
        .with_pending_ttl(Duration::ZERO);
    assert_eq!(minimum.pending_ttl(), MIN_PENDING_TTL);
    let maximum = fixture
        .service
        .as_ref()
        .clone()
        .with_pending_ttl(Duration::from_secs(999_999));
    assert_eq!(maximum.pending_ttl(), MAX_PENDING_TTL);
    let skew = fixture
        .service
        .as_ref()
        .clone()
        .with_max_clock_skew(Duration::from_secs(999_999));
    assert_eq!(skew.max_clock_skew(), Duration::from_secs(600));
}

#[tokio::test]
async fn domain_and_email_attribute_rules_are_enforced() {
    let fixture = Fixture::new().await;
    let connection = fixture.create("email-policy").await;

    let error = fixture
        .login_with_email(&connection, "alice@evil.test")
        .await
        .expect_err("disallowed domain must be rejected");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    let error = fixture
        .login_with_email(&connection, "not-an-email")
        .await
        .expect_err("invalid email must be rejected");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-1");
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let error = complete_with_response(&fixture, &connection, &start, &response)
        .await
        .expect_err("missing email attribute must be rejected");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);

    let wrong_attribute = [ResponseAttribute::new("mail", "alice@acme.test")];
    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-1")
            .attributes(&wrong_attribute);
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let error = complete_with_response(&fixture, &connection, &start, &response)
        .await
        .expect_err("email must come from the configured attribute");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn configured_name_id_format_is_enforced() {
    let fixture = Fixture::new().await;
    let format = "urn:oasis:names:tc:SAML:2.0:nameid-format:persistent";
    let mut input = fixture.input("name-id-format");
    input.name_id_format = Some(format.to_owned());
    let connection = fixture
        .service
        .create_connection(OWNER_ID, input)
        .await
        .expect("create connection");
    let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, "alice@acme.test")];

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-1")
            .attributes(&attributes);
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let error = complete_with_response(&fixture, &connection, &start, &response)
        .await
        .expect_err("NameID format mismatch must be rejected");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-1")
            .attributes(&attributes)
            .name_id_format(format);
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let login = complete_with_response(&fixture, &connection, &start, &response)
        .await
        .expect("matching NameID format is accepted");
    assert_eq!(login.user.email, "alice@acme.test");
}

#[tokio::test]
async fn auto_join_default_roles_and_existing_memberships_are_safe() {
    let fixture = Fixture::new().await;
    let mut input = fixture.input("roles");
    input.default_role = Role::Admin;
    let connection = fixture
        .service
        .create_connection(OWNER_ID, input)
        .await
        .expect("create connection");
    let login = fixture
        .login_with_email(&connection, "alice@acme.test")
        .await
        .expect("login");
    assert_eq!(
        login.membership.as_ref().map(|membership| membership.role),
        Some(Role::Admin)
    );
    assert!(login.provisioned);

    let updated = fixture
        .service
        .update_connection(
            OWNER_ID,
            &fixture.organization.id,
            &connection.id,
            UpdateSamlConnection {
                default_role: Some(Role::Member),
                ..UpdateSamlConnection::default()
            },
        )
        .await
        .expect("lower default role");
    assert_eq!(updated.default_role, Role::Member);
    let second = fixture
        .login_with_email(&connection, "alice@acme.test")
        .await
        .expect("second login");
    assert!(!second.provisioned);
    assert_eq!(
        second.membership.as_ref().map(|membership| membership.role),
        Some(Role::Admin)
    );

    let mut owner_input = fixture.input("owner-role");
    owner_input.default_role = Role::Owner;
    let error = fixture
        .service
        .create_connection(OWNER_ID, owner_input)
        .await
        .expect_err("owner auto-join role must be rejected");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    let error = fixture
        .service
        .update_connection(
            OWNER_ID,
            &fixture.organization.id,
            &connection.id,
            UpdateSamlConnection {
                default_role: Some(Role::Owner),
                ..UpdateSamlConnection::default()
            },
        )
        .await
        .expect_err("owner default role update must be rejected");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let mut domainless = fixture.input("auto-join-without-domains");
    domainless.allowed_email_domains.clear();
    let error = fixture
        .service
        .create_connection(OWNER_ID, domainless)
        .await
        .expect_err("auto-join without domains must be rejected");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn account_linking_follows_auth_configuration() {
    let linking = Fixture::with_auth_config(AuthConfig {
        auto_link_verified_email: true,
        ..AuthConfig::default()
    })
    .await;
    let existing = linking
        .auth
        .register("alice@acme.test", "password123")
        .await
        .expect("register existing account");
    let connection = linking.create("link").await;
    let login = linking
        .login_with_email(&connection, "alice@acme.test")
        .await
        .expect("link existing account");
    assert_eq!(login.user.id, existing.id);
    let second = linking
        .login_with_email(&connection, "alice@acme.test")
        .await
        .expect("linked account signs in");
    assert_eq!(second.user.id, existing.id);

    let unlinked = Fixture::new().await;
    unlinked
        .auth
        .register("bob@acme.test", "password123")
        .await
        .expect("register existing account");
    let connection = unlinked.create("no-link").await;
    let error = unlinked
        .login_with_email(&connection, "bob@acme.test")
        .await
        .expect_err("silent linking is disabled by default");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn disabled_connections_and_pending_organization_mismatch_are_rejected() {
    let fixture = Fixture::new().await;
    let mut input = fixture.input("disabled");
    input.enabled = false;
    let connection = fixture
        .service
        .create_connection(OWNER_ID, input)
        .await
        .expect("create disabled connection");
    let error = fixture
        .service
        .start(&connection.id)
        .await
        .expect_err("disabled connection cannot start");
    assert_eq!(error.status(), StatusCode::NOT_FOUND);

    fixture
        .service
        .enable_connection(OWNER_ID, &fixture.organization.id, &connection.id)
        .await
        .expect("enable connection");
    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    fixture
        .service
        .disable_connection(OWNER_ID, &fixture.organization.id, &connection.id)
        .await
        .expect("disable connection");
    let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, "alice@acme.test")];
    let spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "subject-1")
            .attributes(&attributes);
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let error = complete_with_response(&fixture, &connection, &start, &response)
        .await
        .expect_err("disabled connection cannot complete");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);

    fixture
        .service
        .enable_connection(OWNER_ID, &fixture.organization.id, &connection.id)
        .await
        .expect("re-enable connection");
    let relay_state = "tampered-state";
    let now = fixture.clock.now_unix();
    fixture
        .store
        .insert_pending(
            &pending_state_hash(relay_state),
            PendingSamlLogin {
                connection_id: connection.id.clone(),
                organization_id: "other-organization".to_owned(),
                request_id: "request-1".to_owned(),
                created_at: now,
                expires_at: now + 600,
            },
            now,
        )
        .await
        .expect("insert tampered pending");
    let error = fixture
        .service
        .complete(&connection.id, "Zm9v", relay_state)
        .await
        .expect_err("pending organization mismatch must be rejected");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn metadata_is_validated_stored_and_not_exposed() {
    let fixture = Fixture::new().await;
    let connection = fixture.create("metadata").await;
    let record = fixture
        .store
        .find_connection(&connection.id)
        .await
        .expect("find connection")
        .expect("connection exists");
    assert_eq!(record.idp_metadata_xml, fixture.idp.metadata_xml);
    assert_eq!(connection.idp_entity_id, IDP_ENTITY_ID);
    assert_eq!(connection.idp_sso_url, IDP_SSO_URL);

    let serialized = serde_json::to_string(&connection).expect("serialize connection");
    assert!(!serialized.contains("EntityDescriptor"));
    assert!(!serialized.contains("idpMetadataXml"));
    assert!(!serialized.contains("X509Certificate"));

    let xml = fixture
        .service
        .metadata_xml(&connection.id)
        .await
        .expect("generate metadata");
    let descriptor = EntityDescriptor::from_xml(&xml).expect("generated metadata parses");
    assert_eq!(descriptor.entity_id, SP_ENTITY_ID);
    assert!(descriptor.valid_until.is_some());
    let sp = descriptor
        .sp_sso_descriptors
        .first()
        .expect("SP descriptor");
    assert_eq!(sp.assertion_consumer_services.len(), 1);
    assert_eq!(
        sp.assertion_consumer_services[0].location,
        connection.acs_url
    );
    assert_eq!(sp.authn_requests_signed, Some(false));
    assert_eq!(sp.want_assertions_signed, Some(true));
    assert!(sp.key_descriptors.is_empty());
}

#[tokio::test]
async fn invalid_metadata_is_rejected() {
    let fixture = Fixture::new().await;
    let certificate = fixture.idp.provider.certificate().to_base64();

    let mut input = fixture.input("bad-metadata");
    input.idp_metadata_xml = "not xml".to_owned();
    let error = fixture
        .service
        .create_connection(OWNER_ID, input)
        .await
        .expect_err("malformed metadata must be rejected");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let mut input = fixture.input("large-metadata");
    input.idp_metadata_xml = "x".repeat(MAX_METADATA_BYTES + 1);
    let error = fixture
        .service
        .create_connection(OWNER_ID, input)
        .await
        .expect_err("oversized metadata must be rejected");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let mut input = fixture.input("expired-metadata");
    input.idp_metadata_xml = fixture.idp.metadata_with_valid_until(
        Timestamp::from_second(BASE_UNIX as i64 - 1).expect("expired timestamp"),
    );
    let error = fixture
        .service
        .create_connection(OWNER_ID, input)
        .await
        .expect_err("expired metadata must be rejected");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let mut input = fixture.input("post-only-metadata");
    input.idp_metadata_xml = fixture.idp.metadata_with_binding(HTTP_POST_BINDING);
    let error = fixture
        .service
        .create_connection(OWNER_ID, input)
        .await
        .expect_err("metadata without an HTTP-Redirect endpoint must be rejected");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let mut input = fixture.input("insecure-sso-url");
    input.idp_metadata_xml = idp_metadata_xml(
        IDP_ENTITY_ID,
        "http://idp.acme.test/sso",
        &certificate,
        HTTP_REDIRECT_BINDING,
        None,
    );
    let error = fixture
        .service
        .create_connection(OWNER_ID, input)
        .await
        .expect_err("non-loopback http metadata endpoints must be rejected");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let mut input = fixture.input("unsigned-metadata");
    input.idp_metadata_xml = format!(
        r#"<md:EntityDescriptor xmlns:md="urn:oasis:names:tc:SAML:2.0:metadata" entityID="{IDP_ENTITY_ID}">
  <md:IDPSSODescriptor protocolSupportEnumeration="urn:oasis:names:tc:SAML:2.0:protocol">
    <md:SingleSignOnService Binding="{HTTP_REDIRECT_BINDING}" Location="{IDP_SSO_URL}"/>
  </md:IDPSSODescriptor>
</md:EntityDescriptor>"#
    );
    let error = fixture
        .service
        .create_connection(OWNER_ID, input)
        .await
        .expect_err("metadata without a signing certificate must be rejected");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    assert!(
        fixture
            .store
            .list_connections(&fixture.organization.id)
            .await
            .expect("list connections")
            .is_empty()
    );
}

#[tokio::test]
async fn expired_metadata_blocks_login_start_using_the_injected_clock() {
    let fixture = Fixture::new().await;
    let mut input = fixture.input("expiring-metadata");
    input.idp_metadata_xml = fixture.idp.metadata_with_valid_until(
        Timestamp::from_second(BASE_UNIX as i64 + 60).expect("future timestamp"),
    );
    let connection = fixture
        .service
        .create_connection(OWNER_ID, input)
        .await
        .expect("create connection");
    fixture
        .service
        .start(&connection.id)
        .await
        .expect("metadata is valid at creation time");
    fixture.clock.advance(Duration::from_secs(60));
    let error = fixture
        .service
        .start(&connection.id)
        .await
        .expect_err("expired metadata must prevent a new login start");
    assert_eq!(error.status(), StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn admin_operations_require_organization_admin() {
    let fixture = Fixture::new().await;
    let connection = fixture.create("admin").await;
    fixture
        .orgs
        .provision_membership(&fixture.organization.id, "member-1", Role::Member)
        .await
        .expect("provision member");

    let organization_id = fixture.organization.id.as_str();
    let denied = [
        fixture
            .service
            .list_connections("member-1", organization_id)
            .await
            .expect_err("member cannot list"),
        fixture
            .service
            .get_connection("member-1", organization_id, &connection.id)
            .await
            .expect_err("member cannot get"),
        fixture
            .service
            .update_connection(
                "member-1",
                organization_id,
                &connection.id,
                UpdateSamlConnection::default(),
            )
            .await
            .expect_err("member cannot update"),
        fixture
            .service
            .disable_connection("member-1", organization_id, &connection.id)
            .await
            .expect_err("member cannot disable"),
        fixture
            .service
            .delete_connection("member-1", organization_id, &connection.id)
            .await
            .expect_err("member cannot delete"),
        fixture
            .service
            .create_connection("member-1", fixture.input("member-created"))
            .await
            .expect_err("member cannot create"),
    ];
    for error in denied {
        assert_eq!(error.status(), StatusCode::FORBIDDEN);
    }

    let updated = fixture
        .service
        .update_connection(
            OWNER_ID,
            organization_id,
            &connection.id,
            UpdateSamlConnection {
                display_name: Some("Renamed IdP".to_owned()),
                ..UpdateSamlConnection::default()
            },
        )
        .await
        .expect("owner updates connection");
    assert_eq!(updated.display_name, "Renamed IdP");
    assert_eq!(
        fixture
            .service
            .list_connections(OWNER_ID, organization_id)
            .await
            .expect("owner lists connections")
            .len(),
        1
    );

    fixture
        .service
        .disable_connection(OWNER_ID, organization_id, &connection.id)
        .await
        .expect("disable connection");
    let error = fixture
        .service
        .start(&connection.id)
        .await
        .expect_err("disabled connection cannot start");
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
    fixture
        .service
        .enable_connection(OWNER_ID, organization_id, &connection.id)
        .await
        .expect("enable connection");
    fixture
        .service
        .start(&connection.id)
        .await
        .expect("enabled connection can start");

    let other = fixture
        .orgs
        .create_organization("owner-2", "Other")
        .await
        .expect("create other organization");
    let error = fixture
        .service
        .get_connection(OWNER_ID, &other.id, &connection.id)
        .await
        .expect_err("foreign organization access must be forbidden");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    assert!(
        fixture
            .service
            .list_connections("owner-2", &other.id)
            .await
            .expect("owner-2 lists")
            .is_empty()
    );

    fixture
        .service
        .delete_connection(OWNER_ID, organization_id, &connection.id)
        .await
        .expect("owner deletes connection");
    let error = fixture
        .service
        .get_connection(OWNER_ID, organization_id, &connection.id)
        .await
        .expect_err("deleted connection is gone");
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn update_revalidates_metadata_and_clears_name_id_format() {
    let fixture = Fixture::new().await;
    let mut input = fixture.input("update-metadata");
    input.name_id_format = Some("urn:oasis:names:tc:SAML:2.0:nameid-format:persistent".to_owned());
    let connection = fixture
        .service
        .create_connection(OWNER_ID, input)
        .await
        .expect("create connection");
    assert!(connection.name_id_format.is_some());

    let error = fixture
        .service
        .update_connection(
            OWNER_ID,
            &fixture.organization.id,
            &connection.id,
            UpdateSamlConnection {
                name_id_format: Some(
                    "urn:oasis:names:tc:SAML:2.0:nameid-format:transient".to_owned(),
                ),
                clear_name_id_format: true,
                ..UpdateSamlConnection::default()
            },
        )
        .await
        .expect_err("conflicting name-id update must be rejected");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let cleared = fixture
        .service
        .update_connection(
            OWNER_ID,
            &fixture.organization.id,
            &connection.id,
            UpdateSamlConnection {
                clear_name_id_format: true,
                ..UpdateSamlConnection::default()
            },
        )
        .await
        .expect("clear name-id format");
    assert!(cleared.name_id_format.is_none());

    let second_idp = TestIdp::new(
        "https://idp2.acme.test",
        "https://idp2.acme.test/sso",
        base_timestamp(),
    );
    let replaced = fixture
        .service
        .update_connection(
            OWNER_ID,
            &fixture.organization.id,
            &connection.id,
            UpdateSamlConnection {
                idp_metadata_xml: Some(second_idp.metadata_xml.clone()),
                ..UpdateSamlConnection::default()
            },
        )
        .await
        .expect("replace IdP metadata");
    assert_eq!(replaced.idp_entity_id, "https://idp2.acme.test");
    assert_eq!(replaced.idp_sso_url, "https://idp2.acme.test/sso");
    let record = fixture
        .store
        .find_connection(&connection.id)
        .await
        .expect("find connection")
        .expect("connection exists");
    assert_eq!(record.idp_metadata_xml, second_idp.metadata_xml);

    let error = fixture
        .service
        .update_connection(
            OWNER_ID,
            &fixture.organization.id,
            &connection.id,
            UpdateSamlConnection {
                idp_metadata_xml: Some("not xml".to_owned()),
                ..UpdateSamlConnection::default()
            },
        )
        .await
        .expect_err("replacement metadata must be validated");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn organization_deletion_guard_vetoes_until_connections_are_removed() {
    let fixture = Fixture::new().await;
    let _connection = fixture.create("guard").await;
    let guarded = OrgService::new(fixture.orgs.store().clone()).with_deletion_guard(
        SamlOrganizationDeletionGuard::new(Arc::new(fixture.store.clone())),
    );
    let error = guarded
        .delete_organization(OWNER_ID, &fixture.organization.id)
        .await
        .expect_err("organization deletion must be vetoed while a connection exists");
    assert_eq!(error.status(), StatusCode::CONFLICT);

    fixture
        .service
        .delete_connection(OWNER_ID, &fixture.organization.id, &_connection.id)
        .await
        .expect("delete connection");
    guarded
        .delete_organization(OWNER_ID, &fixture.organization.id)
        .await
        .expect("organization deletion succeeds after cleanup");
}

fn store_record(
    id: &str,
    idp_entity_id: &str,
    sp_entity_id: &str,
    created_at: u64,
) -> SamlConnectionRecord {
    SamlConnectionRecord {
        connection: SamlConnection {
            id: id.to_owned(),
            organization_id: "org-1".to_owned(),
            display_name: "Stored IdP".to_owned(),
            idp_entity_id: idp_entity_id.to_owned(),
            idp_sso_url: "https://idp.test/sso".to_owned(),
            sp_entity_id: sp_entity_id.to_owned(),
            acs_url: "https://sp.test/acs".to_owned(),
            allowed_email_domains: vec!["acme.test".to_owned()],
            auto_join: true,
            default_role: Role::Member,
            email_attribute: EMAIL_ATTRIBUTE.to_owned(),
            name_id_format: None,
            enabled: true,
            created_at,
            updated_at: created_at,
        },
        idp_metadata_xml: "<EntityDescriptor/>".to_owned(),
    }
}

fn store_pending(connection_id: &str, request_id: &str, now: u64) -> PendingSamlLogin {
    PendingSamlLogin {
        connection_id: connection_id.to_owned(),
        organization_id: "org-1".to_owned(),
        request_id: request_id.to_owned(),
        created_at: now,
        expires_at: now + 60,
    }
}

#[cfg(feature = "sqlite")]
async fn exercise_store<S: SamlStore>(store: &S) {
    let now = 1_000_u64;
    let first = store_record("conn-a", "https://idp-a.test", "https://sp-a.test", now);
    store
        .create_connection(first.clone())
        .await
        .expect("create first connection");
    let found = store
        .find_connection("conn-a")
        .await
        .expect("find connection")
        .expect("connection exists");
    assert_eq!(found, first);
    let duplicate = store
        .create_connection(first.clone())
        .await
        .expect_err("duplicate id must conflict");
    assert_eq!(duplicate.status(), StatusCode::CONFLICT);
    let same_config = store_record(
        "conn-a-copy",
        "https://idp-a.test",
        "https://sp-a.test",
        now + 1,
    );
    store
        .create_connection(same_config)
        .await
        .expect("connections may share IdP and SP entity ids");

    let second = store_record("conn-b", "https://idp-b.test", "https://sp-b.test", now + 2);
    store
        .create_connection(second)
        .await
        .expect("create second connection");
    let listed = store
        .list_connections("org-1")
        .await
        .expect("list connections");
    assert_eq!(
        listed
            .iter()
            .map(|record| record.connection.id.as_str())
            .collect::<Vec<_>>(),
        ["conn-a", "conn-a-copy", "conn-b"]
    );

    let mut updated = first.clone();
    updated.connection.display_name = "Updated IdP".to_owned();
    updated.connection.updated_at = now + 3;
    assert!(
        store
            .update_connection(updated.clone())
            .await
            .expect("update connection")
    );
    assert_eq!(
        store
            .find_connection("conn-a")
            .await
            .expect("find updated")
            .expect("connection exists"),
        updated
    );
    let mut missing = first.clone();
    missing.connection.id = "missing".to_owned();
    assert!(
        !store
            .update_connection(missing)
            .await
            .expect("missing update")
    );

    let hash_a = "a".repeat(64);
    let pending = store_pending("conn-a", "request-1", now);
    store
        .insert_pending(&hash_a, pending.clone(), now)
        .await
        .expect("insert pending");
    let duplicate_pending = store
        .insert_pending(&hash_a, pending.clone(), now)
        .await
        .expect_err("duplicate pending hash must conflict");
    assert_eq!(duplicate_pending.status(), StatusCode::CONFLICT);
    assert_eq!(
        store
            .consume_pending(&hash_a, now)
            .await
            .expect("consume pending"),
        Some(pending)
    );
    assert_eq!(
        store
            .consume_pending(&hash_a, now)
            .await
            .expect("second consume"),
        None
    );
    let hash_b = "b".repeat(64);
    let expired = store_pending("conn-a", "request-2", now);
    store
        .insert_pending(&hash_b, expired, now)
        .await
        .expect("insert expired pending");
    assert_eq!(
        store
            .consume_pending(&hash_b, now + 60)
            .await
            .expect("consume expired"),
        None
    );
    let oversized_request = store
        .insert_pending(
            &"c".repeat(64),
            PendingSamlLogin {
                connection_id: "conn-a".to_owned(),
                organization_id: "org-1".to_owned(),
                request_id: "x".repeat(MAX_REQUEST_ID_LEN + 1),
                created_at: now,
                expires_at: now + 60,
            },
            now,
        )
        .await
        .expect_err("oversized request id must be rejected");
    assert_eq!(oversized_request.status(), StatusCode::BAD_REQUEST);

    assert!(
        store
            .record_assertion("assertion-a", 2_000, now)
            .await
            .expect("record assertion")
    );
    assert!(
        !store
            .record_assertion("assertion-a", 3_000, now)
            .await
            .expect("duplicate assertion")
    );
    assert!(
        store
            .record_assertion("assertion-b", 4_000, now)
            .await
            .expect("record second assertion")
    );
    assert_eq!(
        store.cleanup_replay(2_000).await.expect("cleanup replay"),
        1
    );
    assert!(
        store
            .record_assertion("assertion-a", 5_000, 2_000)
            .await
            .expect("record assertion after expiry")
    );
    assert_eq!(
        store.cleanup_replay(4_000).await.expect("cleanup replay"),
        1
    );
    assert_eq!(
        store.cleanup_replay(5_000).await.expect("cleanup replay"),
        1
    );
    let oversized_assertion = store
        .record_assertion(&"x".repeat(MAX_ASSERTION_ID_LEN + 1), 6_000, 5_000)
        .await
        .expect_err("oversized assertion id must be rejected");
    assert_eq!(oversized_assertion.status(), StatusCode::BAD_REQUEST);

    assert!(
        store
            .delete_connection("org-1", "conn-a")
            .await
            .expect("delete connection")
    );
    assert!(
        !store
            .delete_connection("org-1", "conn-a")
            .await
            .expect("delete missing connection")
    );
    assert!(
        store
            .find_connection("conn-a")
            .await
            .expect("find deleted")
            .is_none()
    );
}

#[tokio::test]
async fn memory_store_is_bounded_and_never_evicts_live_state() {
    let store = MemorySamlStore::with_capacity(1, 1, 1);
    assert_eq!(store.connection_capacity(), 1);
    assert_eq!(store.pending_capacity(), 1);
    assert_eq!(store.replay_capacity(), 1);
    assert_eq!(
        MemorySamlStore::with_capacity(0, 0, 0).connection_capacity(),
        1
    );

    let now = 1_000_u64;
    store
        .create_connection(store_record(
            "conn-a",
            "https://idp-a.test",
            "https://sp-a.test",
            now,
        ))
        .await
        .expect("first connection fits");
    let error = store
        .create_connection(store_record(
            "conn-b",
            "https://idp-b.test",
            "https://sp-b.test",
            now,
        ))
        .await
        .expect_err("second connection must not evict the first");
    assert_eq!(error.status(), StatusCode::CONFLICT);

    let hash_a = "a".repeat(64);
    let hash_b = "b".repeat(64);
    let pending = store_pending("conn-a", "request-1", now);
    store
        .insert_pending(&hash_a, pending.clone(), now)
        .await
        .expect("first pending fits");
    let error = store
        .insert_pending(&hash_b, pending.clone(), now)
        .await
        .expect_err("second pending must not evict the first");
    assert_eq!(error.status(), StatusCode::CONFLICT);
    store
        .insert_pending(&hash_b, pending, now + 61)
        .await
        .expect("expired pending is purged before capacity checks");

    assert!(
        store
            .record_assertion("assertion-a", 2_000, now)
            .await
            .expect("first replay entry fits")
    );
    let error = store
        .record_assertion("assertion-b", 2_000, now)
        .await
        .expect_err("second replay entry must not evict the first");
    assert_eq!(error.status(), StatusCode::CONFLICT);
    assert!(
        !store
            .record_assertion("assertion-a", 2_000, now)
            .await
            .expect("duplicate replay entry is reported")
    );
    assert_eq!(
        store.cleanup_replay(2_000).await.expect("cleanup replay"),
        1
    );
    store
        .record_assertion("assertion-b", 3_000, 2_000)
        .await
        .expect("expired replay entries are purged before capacity checks");

    let concurrent = MemorySamlStore::new();
    let hash = "d".repeat(64);
    concurrent
        .insert_pending(&hash, store_pending("conn-a", "concurrent", now), now)
        .await
        .expect("insert concurrent pending");
    let (left, right) = tokio::join!(
        concurrent.consume_pending(&hash, now),
        concurrent.consume_pending(&hash, now)
    );
    let consumed = usize::from(left.expect("left consume").is_some())
        + usize::from(right.expect("right consume").is_some());
    assert_eq!(consumed, 1, "pending state must be consumed exactly once");
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_store_matches_memory_store_contract() {
    use sqlx::sqlite::SqlitePoolOptions;

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("sqlite pool");
    crate::setup_sqlite(&pool).await.expect("setup SAML sqlite");
    crate::setup_sqlite(&pool)
        .await
        .expect("setup is idempotent");

    let memory = MemorySamlStore::new();
    exercise_store(&memory).await;
    let sqlite = crate::SqlxSamlStore::new(pool);
    exercise_store(&sqlite).await;
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_store_shares_pending_state_between_service_instances() {
    use sqlx::sqlite::SqlitePoolOptions;

    let fixture = Fixture::new().await;
    let clock: Arc<dyn Clock> = fixture.clock.clone();
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("sqlite pool");
    crate::setup_sqlite(&pool).await.expect("setup SAML sqlite");
    let store = crate::SqlxSamlStore::new(pool);
    let first = Arc::new(
        SamlService::new(
            store.clone(),
            Arc::clone(&fixture.auth),
            Arc::clone(&fixture.orgs),
        )
        .with_clock(Arc::clone(&clock)),
    );
    let second = Arc::new(
        SamlService::new(store, Arc::clone(&fixture.auth), Arc::clone(&fixture.orgs))
            .with_clock(clock),
    );
    let connection = first
        .create_connection(OWNER_ID, fixture.input("sqlite-saml"))
        .await
        .expect("create connection");
    let start = first.start(&connection.id).await.expect("start login");
    let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, "alice@acme.test")];
    let spec = ResponseSpec::for_connection(
        &fixture.idp,
        &connection,
        &start.request_id,
        "sqlite-subject",
    )
    .attributes(&attributes);
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let login = second
        .complete(
            &connection.id,
            &encode_response(&response),
            &start.relay_state,
        )
        .await
        .expect("second instance completes the login");
    assert_eq!(login.user.email, "alice@acme.test");
}

#[tokio::test]
async fn routers_integrate_with_auth_session_orgs_and_admin_authorization() {
    use keldstone::cookies::CookieManager;
    use keldstone::sessions::{Key, MemorySessionStore, Sessions};
    use keldstone::testing::TestClient;
    use keldstone_auth_session::AuthRouter;
    use keldstone_orgs::OrgRouter;
    use serde_json::json;

    use crate::{SamlAdminRouter, SamlRouter};

    let fixture = Fixture::new().await;
    let auth_router = AuthRouter::new(Arc::clone(&fixture.auth));
    let org_router = OrgRouter::new(Arc::clone(&fixture.orgs));
    let saml_router = SamlRouter::new(Arc::clone(&fixture.service)).success_redirect("/dashboard");
    let admin_router = SamlAdminRouter::new(Arc::clone(&fixture.service));
    let sessions = Sessions::new(MemorySessionStore::new(), Key::from(&[7_u8; 64]))
        .secure(false)
        .ttl(Duration::from_secs(3600));
    let mut app = App::new(())
        .layer(CookieManager::new())
        .layer(sessions)
        .layer(auth_router.layer());
    auth_router.mount(&mut app).expect("mount auth routes");
    org_router.mount(&mut app).expect("mount org routes");
    saml_router.mount(&mut app).expect("mount SAML routes");
    admin_router
        .mount(&mut app)
        .expect("mount SAML admin routes");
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
    assert_eq!(response.status().as_u16(), 200);
    let owner_cookie = cookie_pair(&response);

    let response = client
        .post("/orgs")
        .header("cookie", &owner_cookie)
        .json(&json!({"name": "Routed Acme"}))
        .expect("organization json")
        .send()
        .await
        .expect("create organization");
    assert_eq!(
        response.status().as_u16(),
        200,
        "organization create failed: {}",
        String::from_utf8_lossy(response.body())
    );
    let organization: Organization = response.json().expect("organization response");

    let admin_list_path = format!(
        "/auth/saml/admin/organizations/{}/connections",
        organization.id
    );
    let response = client
        .get(&admin_list_path)
        .send()
        .await
        .expect("unauthenticated admin list");
    assert_eq!(response.status().as_u16(), 401);

    let acs_url = "https://app.acme.test/auth/saml/route-saml/acs";
    let create_body = json!({
        "id": "route-saml",
        "displayName": "Routed IdP",
        "idpMetadataXml": fixture.idp.metadata_xml,
        "spEntityId": SP_ENTITY_ID,
        "acsUrl": acs_url,
        "allowedEmailDomains": ["acme.test"],
        "autoJoin": true,
        "defaultRole": "member",
        "emailAttribute": EMAIL_ATTRIBUTE
    });
    let response = client
        .post(&admin_list_path)
        .header("cookie", &owner_cookie)
        .json(&create_body)
        .expect("create connection json")
        .send()
        .await
        .expect("create connection route");
    assert_eq!(
        response.status().as_u16(),
        200,
        "create connection failed: {}",
        String::from_utf8_lossy(response.body())
    );
    let body = response.text().expect("connection body").to_owned();
    assert!(!body.contains("<md:EntityDescriptor"));
    assert!(!body.contains("idpMetadataXml"));
    assert_eq!(response.header_str("cache-control"), Some("no-store"));
    assert_eq!(response.header_str("pragma"), Some("no-cache"));
    assert_eq!(
        response.header_str("x-content-type-options"),
        Some("nosniff")
    );
    let connection: SamlConnection = serde_json::from_str(&body).expect("connection response");
    assert_eq!(connection.id, "route-saml");

    let response = client
        .get("/auth/saml/route-saml/metadata")
        .send()
        .await
        .expect("metadata route");
    assert_eq!(response.status().as_u16(), 200);
    let content_type = response
        .header("content-type")
        .expect("metadata content type")
        .to_str()
        .expect("ascii content type");
    assert!(content_type.starts_with("application/samlmetadata+xml"));
    assert_eq!(
        response
            .header("x-content-type-options")
            .expect("nosniff")
            .to_str()
            .expect("ascii header"),
        "nosniff"
    );
    let metadata = response.text().expect("metadata body").to_owned();
    assert!(metadata.contains(acs_url));
    assert!(!metadata.contains("X509Certificate"));

    let response = client
        .get("/auth/saml/route-saml/start")
        .send()
        .await
        .expect("start route");
    assert_eq!(response.status().as_u16(), 302);
    assert_eq!(response.header_str("cache-control"), Some("no-store"));
    assert_eq!(response.header_str("pragma"), Some("no-cache"));
    let location = response
        .header("location")
        .expect("start location")
        .to_str()
        .expect("ascii location");
    assert!(location.starts_with(IDP_SSO_URL));
    assert!(location.contains("SAMLRequest="));
    assert!(location.contains("RelayState="));

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("service start");
    let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, "member@acme.test")];
    let spec = ResponseSpec::for_connection(
        &fixture.idp,
        &connection,
        &start.request_id,
        "routed-subject",
    )
    .attributes(&attributes);
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let form = format!(
        "SAMLResponse={}&RelayState={}",
        form_encode(&encode_response(&response)),
        form_encode(&start.relay_state)
    );
    let response = client
        .post("/auth/saml/route-saml/acs")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form)
        .send()
        .await
        .expect("ACS route");
    assert_eq!(
        response.status().as_u16(),
        302,
        "ACS failed: {}",
        String::from_utf8_lossy(response.body())
    );
    assert_eq!(
        response
            .header("location")
            .expect("location")
            .to_str()
            .unwrap(),
        "/dashboard"
    );
    let member_cookie = cookie_pair(&response);

    let response = client
        .get("/auth/me")
        .header("cookie", &member_cookie)
        .send()
        .await
        .expect("me route");
    assert_eq!(response.status().as_u16(), 200);
    let me: UserResponse = response.json().expect("me response");
    assert_eq!(me.email, "member@acme.test");

    let response = client
        .get("/orgs")
        .header("cookie", &member_cookie)
        .send()
        .await
        .expect("orgs route");
    assert_eq!(response.status().as_u16(), 200);
    let organizations: Vec<Organization> = response.json().expect("orgs response");
    assert_eq!(organizations.len(), 1);
    assert_eq!(organizations[0].id, organization.id);

    let response = client
        .get(&admin_list_path)
        .header("cookie", &member_cookie)
        .send()
        .await
        .expect("member admin route");
    assert_eq!(response.status().as_u16(), 403);
    let response = client
        .get(&admin_list_path)
        .header("cookie", &owner_cookie)
        .send()
        .await
        .expect("owner admin route");
    assert_eq!(response.status().as_u16(), 200);
    assert!(!String::from_utf8_lossy(response.body()).contains("<md:EntityDescriptor"));

    let response = client
        .post("/auth/saml/route-saml/acs")
        .header("content-type", "application/x-www-form-urlencoded")
        .body("SAMLResponse=Zm9v")
        .send()
        .await
        .expect("missing RelayState route");
    assert_eq!(response.status().as_u16(), 400);

    let response = client
        .post("/auth/saml/route-saml/acs")
        .header("content-type", "application/x-www-form-urlencoded")
        .body("SAMLResponse=Zm9v&RelayState=https%3A%2F%2Fevil.example.test")
        .send()
        .await
        .expect("stale RelayState route");
    assert_eq!(response.status().as_u16(), 401);
}

#[tokio::test]
async fn acs_returns_a_safe_login_response_without_a_redirect() {
    use keldstone::cookies::CookieManager;
    use keldstone::sessions::{Key, MemorySessionStore, Sessions};
    use keldstone::testing::TestClient;

    use crate::SamlRouter;

    let fixture = Fixture::new().await;
    let connection = fixture.create("json-acs").await;
    let sessions = Sessions::new(MemorySessionStore::new(), Key::from(&[8_u8; 64]))
        .secure(false)
        .ttl(Duration::from_secs(3600));
    let router = SamlRouter::new(Arc::clone(&fixture.service));
    let mut app = App::new(()).layer(CookieManager::new()).layer(sessions);
    router.mount(&mut app).expect("mount SAML routes");
    let client = TestClient::new(app);

    let start = fixture
        .service
        .start(&connection.id)
        .await
        .expect("start login");
    let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, "json@acme.test")];
    let spec =
        ResponseSpec::for_connection(&fixture.idp, &connection, &start.request_id, "json-subject")
            .attributes(&attributes);
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let form = format!(
        "SAMLResponse={}&RelayState={}",
        form_encode(&encode_response(&response)),
        form_encode(&start.relay_state)
    );
    let response = client
        .post("/auth/saml/json-acs/acs")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form)
        .send()
        .await
        .expect("ACS route");
    assert_eq!(
        response.status().as_u16(),
        200,
        "ACS failed: {}",
        String::from_utf8_lossy(response.body())
    );
    assert!(response.header("set-cookie").is_some());
    assert_eq!(response.header_str("cache-control"), Some("no-store"));
    assert_eq!(response.header_str("pragma"), Some("no-cache"));
    assert_eq!(
        response.header_str("x-content-type-options"),
        Some("nosniff")
    );
    let login: SamlLoginResponse = response.json().expect("login response");
    assert_eq!(login.user.email, "json@acme.test");
    assert_eq!(login.connection_id, connection.id);
    assert_eq!(login.organization_id, fixture.organization.id);
    assert!(login.provisioned);
    assert_eq!(login.role, Some(Role::Member));
}

#[cfg(feature = "audit")]
#[tokio::test]
async fn audit_events_redact_assertion_and_token_payloads() {
    use keldstone_audit::MemoryAuditSink;

    let fixture = Fixture::new().await;
    let sink = MemoryAuditSink::new(128);
    let clock: Arc<dyn Clock> = fixture.clock.clone();
    let service = Arc::new(
        SamlService::new(
            fixture.store.clone(),
            Arc::clone(&fixture.auth),
            Arc::clone(&fixture.orgs),
        )
        .with_clock(clock)
        .with_audit(sink.clone()),
    );
    let connection = service
        .create_connection(OWNER_ID, fixture.input("audit"))
        .await
        .expect("create connection");
    let start = service.start(&connection.id).await.expect("start login");
    let attributes = [ResponseAttribute::new(EMAIL_ATTRIBUTE, "audit@acme.test")];
    let spec = ResponseSpec::for_connection(
        &fixture.idp,
        &connection,
        &start.request_id,
        "audit-subject",
    )
    .attributes(&attributes);
    let response = sign_response(&fixture.idp, &spec, fixture.timestamp());
    let encoded = encode_response(&response);
    service
        .complete(&connection.id, &encoded, &start.relay_state)
        .await
        .expect("complete login");

    let events = sink.snapshot();
    let actions = events
        .iter()
        .map(|event| event.action.as_str())
        .collect::<Vec<_>>();
    assert!(actions.contains(&"saml.connection.create"));
    assert!(actions.contains(&"saml.login.start"));
    assert!(actions.contains(&"saml.login.success"));
    assert!(actions.contains(&"saml.membership.provision"));
    let serialized = serde_json::to_string(&events).expect("serialize audit events");
    assert!(!serialized.contains("audit@acme.test"));
    assert!(!serialized.contains("audit-subject"));
    assert!(!serialized.contains("EntityDescriptor"));
    assert!(!serialized.contains("X509Certificate"));
    assert!(!serialized.contains("SAMLResponse"));
    assert!(!serialized.contains(&start.relay_state));
    assert!(!serialized.contains(&encoded));
}
