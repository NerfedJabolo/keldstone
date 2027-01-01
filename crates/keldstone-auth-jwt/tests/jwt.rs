use std::time::Duration;

use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode, get_current_timestamp};
use keldstone::authorization::Principal;
use keldstone::{App, Ctx, Text};
use serde_json::json;

use keldstone_auth_jwt::jsonwebtoken::jwk::Jwk as JsonJwk;
use keldstone_auth_jwt::{JwksSource, JwtAuthentication, JwtConfig, JwtError, JwtVerifier};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn encoding_key() -> EncodingKey {
    EncodingKey::from_ed_pem(include_bytes!("keys/private_ed25519_key.pem")).unwrap()
}

fn key_set() -> JwkSet {
    let mut jwk = JsonJwk::from_encoding_key(&encoding_key(), Algorithm::EdDSA).unwrap();
    jwk.common.key_id = Some("test-key".to_owned());
    JwkSet { keys: vec![jwk] }
}

fn token(claims: serde_json::Value, kid: Option<&str>) -> String {
    let mut header = Header::new(Algorithm::EdDSA);
    header.kid = kid.map(str::to_owned);
    encode(&header, &claims, &encoding_key()).unwrap()
}

fn claims() -> serde_json::Value {
    json!({
        "sub": "alice",
        "iss": "https://issuer.example",
        "aud": "api",
        "exp": get_current_timestamp() + 3600,
        "nbf": get_current_timestamp() - 10,
        "roles": ["admin", "user"],
        "scope": "read write",
    })
}

fn verifier() -> JwtVerifier {
    JwtVerifier::new(
        JwtConfig::new(JwksSource::Static(key_set()))
            .issuer("https://issuer.example")
            .audience("api")
            .leeway(Duration::from_secs(30)),
    )
    .unwrap()
}

#[tokio::test]
async fn verifies_signature_claims_and_maps_principal() {
    let verified = verifier()
        .verify(&token(claims(), Some("test-key")))
        .await
        .unwrap();
    assert_eq!(verified.subject.as_deref(), Some("alice"));
    assert_eq!(verified.roles, ["admin", "user"]);
    assert_eq!(verified.scopes, ["read", "write"]);
    let principal = verified.principal();
    assert_eq!(principal.subject, "alice");
    assert_eq!(principal.roles, ["admin", "user"]);
}

#[tokio::test]
async fn rejects_wrong_claims_algorithms_keys_and_oversized_tokens() {
    let verifier = verifier();
    let mut wrong_issuer = claims();
    wrong_issuer["iss"] = json!("https://other.example");
    assert_eq!(
        verifier
            .verify(&token(wrong_issuer, Some("test-key")))
            .await
            .unwrap_err(),
        JwtError::InvalidToken
    );

    let mut wrong_audience = claims();
    wrong_audience["aud"] = json!("other-api");
    assert_eq!(
        verifier
            .verify(&token(wrong_audience, Some("test-key")))
            .await
            .unwrap_err(),
        JwtError::InvalidToken
    );

    let mut expired = claims();
    expired["exp"] = json!(get_current_timestamp() - 300);
    assert_eq!(
        verifier
            .verify(&token(expired, Some("test-key")))
            .await
            .unwrap_err(),
        JwtError::InvalidToken
    );

    assert_eq!(
        verifier
            .verify(&token(claims(), Some("other-key")))
            .await
            .unwrap_err(),
        JwtError::MissingKey
    );

    let restricted = JwtVerifier::new(
        JwtConfig::new(JwksSource::Static(key_set())).allowed_algorithms([Algorithm::RS256]),
    )
    .unwrap();
    assert_eq!(
        restricted
            .verify(&token(claims(), Some("test-key")))
            .await
            .unwrap_err(),
        JwtError::UnsupportedAlgorithm
    );

    let bounded =
        JwtVerifier::new(JwtConfig::new(JwksSource::Static(key_set())).max_token_bytes(10))
            .unwrap();
    assert_eq!(
        bounded
            .verify(&token(claims(), Some("test-key")))
            .await
            .unwrap_err(),
        JwtError::TokenTooLarge
    );
}

#[test]
fn rejects_hmac_algorithms_for_the_jwks_verifier() {
    for algorithm in [Algorithm::HS256, Algorithm::HS384, Algorithm::HS512] {
        let error = JwtVerifier::new(
            JwtConfig::new(JwksSource::Static(key_set())).allowed_algorithms([algorithm]),
        )
        .err()
        .expect("HMAC must be rejected");
        assert!(matches!(error, JwtError::InvalidConfiguration(_)));
    }
}

#[tokio::test]
async fn rejects_unsigned_and_public_key_hmac_confusion_tokens() {
    let verifier = verifier();
    let mut header = Header::new(Algorithm::HS256);
    header.kid = Some("test-key".to_owned());
    let forged_key =
        EncodingKey::from_secret(include_bytes!("keys/public_ed25519_key.pem")).unwrap();
    let forged = encode(&header, &claims(), &forged_key).unwrap();
    assert!(verifier.verify(&forged).await.is_err());

    for token in [
        "eyJhbGciOiJub25lIn0.eyJzdWIiOiJhbGljZSJ9.",
        "not.a.jwt",
        "abc",
    ] {
        assert!(verifier.verify(token).await.is_err(), "token: {token}");
    }
}

async fn me(ctx: Ctx<(), ()>) -> Text<String> {
    let principal = ctx.extensions().get::<Principal>().unwrap();
    Text(format!(
        "{}|{}|{}",
        principal.subject,
        principal.roles.join(","),
        principal.scopes.join(" ")
    ))
}

async fn public(_ctx: Ctx<(), ()>) -> Text<&'static str> {
    Text("public")
}

#[tokio::test]
async fn middleware_installs_principal_and_handles_optional_auth() {
    let verifier = verifier();
    let mut app = App::new(()).layer(JwtAuthentication::new(verifier.clone()));
    app.get("/me").input::<()>().handle(me).unwrap();
    let client = app.test_client();
    let response = client.get("/me").send().await.unwrap();
    assert_eq!(response.status(), http::StatusCode::UNAUTHORIZED);
    assert!(
        response
            .headers()
            .get(&http::header::WWW_AUTHENTICATE)
            .is_some()
    );

    let response = client
        .get("/me")
        .header(
            "Authorization",
            &format!("Bearer {}", token(claims(), Some("test-key"))),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), http::StatusCode::OK);
    assert_eq!(response.body(), b"alice|admin,user|read write");

    let invalid = client
        .get("/me")
        .header("Authorization", "Bearer not-a-token")
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), http::StatusCode::UNAUTHORIZED);

    let mut app = App::new(()).layer(JwtAuthentication::new(verifier).optional());
    app.get("/public").input::<()>().handle(public).unwrap();
    let client = app.test_client();
    let response = client.get("/public").send().await.unwrap();
    assert_eq!(response.status(), http::StatusCode::OK);
    assert_eq!(response.body(), b"public");
}

#[tokio::test]
async fn fetches_remote_jwks_over_an_explicitly_allowed_http_url() {
    let body = serde_json::to_vec(&key_set()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = [0_u8; 4096];
        let _ = stream.read(&mut request).await;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
        stream.write_all(&body).await.unwrap();
        stream.shutdown().await.unwrap();
    });

    let verifier = JwtVerifier::new(
        JwtConfig::new(JwksSource::Remote {
            url: format!("http://{address}/jwks"),
        })
        .allow_insecure_jwks_http(true)
        .allow_private_jwks_addresses(true)
        .issuer("https://issuer.example")
        .audience("api"),
    )
    .unwrap();
    let verified = verifier
        .verify(&token(claims(), Some("test-key")))
        .await
        .unwrap();
    assert_eq!(verified.subject.as_deref(), Some("alice"));
    server.await.unwrap();
}

#[test]
fn remote_jwks_rejects_private_addresses_unless_explicitly_allowed() {
    for url in [
        "https://127.0.0.1/jwks",
        "https://10.0.0.1/jwks",
        "https://169.254.169.254/latest/meta-data",
    ] {
        let error = JwtVerifier::new(JwtConfig::new(JwksSource::Remote {
            url: url.to_owned(),
        }))
        .err()
        .unwrap_or_else(|| panic!("{url} must be rejected"));
        assert!(matches!(error, JwtError::InvalidConfiguration(_)));
    }

    JwtVerifier::new(JwtConfig::new(JwksSource::Remote {
        url: "https://93.184.216.34/jwks".to_owned(),
    }))
    .expect("a public HTTPS JWKS URL is valid");
    JwtVerifier::new(
        JwtConfig::new(JwksSource::Remote {
            url: "https://127.0.0.1/jwks".to_owned(),
        })
        .allow_jwks_host("127.0.0.1"),
    )
    .expect("an explicit host allowlist permits a local JWKS");
}
