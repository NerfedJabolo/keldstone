#![cfg(feature = "oidc")]

use std::time::Duration;

use jsonwebtoken::jwk::{Jwk, JwkSet};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode, get_current_timestamp};
use keldstone::authorization::Principal;
use keldstone::{App, Ctx, Text};
use keldstone_auth_jwt::{JwtAuthentication, JwtError, OidcConfig, OidcVerifier};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn encoding_key() -> EncodingKey {
    EncodingKey::from_ed_pem(include_bytes!("keys/private_ed25519_key.pem")).unwrap()
}

fn key_set() -> JwkSet {
    let mut jwk = Jwk::from_encoding_key(&encoding_key(), Algorithm::EdDSA).unwrap();
    jwk.common.key_id = Some("test-key".to_owned());
    JwkSet { keys: vec![jwk] }
}

async fn provider() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let issuer = format!("http://{address}");
    let jwks = serde_json::to_vec(&key_set()).unwrap();
    let metadata = serde_json::to_vec(&json!({
        "issuer": issuer.clone(),
        "authorization_endpoint": format!("{issuer}/authorize"),
        "jwks_uri": format!("{issuer}/jwks"),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["EdDSA"]
    }))
    .unwrap();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut request = Vec::new();
            let mut chunk = [0_u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let Ok(read) = stream.read(&mut chunk).await else {
                    break;
                };
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
            }
            let request = String::from_utf8_lossy(&request);
            let path = request
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("");
            let body = if path.starts_with("/.well-known/openid-configuration") {
                metadata.as_slice()
            } else if path == "/jwks" {
                jwks.as_slice()
            } else {
                b"{}".as_slice()
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.write_all(body).await;
            let _ = stream.shutdown().await;
        }
    });
    (issuer, task)
}

fn token(issuer: &str, client_id: &str, extra: Value) -> String {
    let mut claims = json!({
        "iss": issuer,
        "sub": "alice",
        "aud": client_id,
        "exp": get_current_timestamp() + 3600,
        "iat": get_current_timestamp(),
        "roles": ["admin", "user"],
        "scope": "read write",
    });
    if let (Some(claims), Value::Object(extra)) = (claims.as_object_mut(), extra) {
        claims.extend(extra);
    }
    let mut header = Header::new(Algorithm::EdDSA);
    header.kid = Some("test-key".to_owned());
    encode(&header, &claims, &encoding_key()).unwrap()
}

async fn verifier(issuer: String) -> OidcVerifier {
    OidcVerifier::discover(
        OidcConfig::new(issuer, "client-id")
            .allow_insecure_http(true)
            .allow_private_addresses(true)
            .fetch_timeout(Duration::from_secs(5)),
    )
    .await
    .unwrap()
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

#[tokio::test]
async fn discovers_provider_and_verifies_id_token_without_nonce() {
    let (issuer, task) = provider().await;
    let verifier = verifier(issuer.clone()).await;
    let verified = verifier
        .verify_id_token(&token(&issuer, "client-id", json!({})))
        .await
        .unwrap();
    assert_eq!(verified.subject.as_deref(), Some("alice"));
    assert_eq!(verified.header.alg, Algorithm::EdDSA);
    assert_eq!(verified.roles, ["admin", "user"]);
    assert_eq!(verified.scopes, ["read", "write"]);

    let wrong_audience = verifier
        .verify_id_token(&token(&issuer, "other-client", json!({})))
        .await;
    assert!(wrong_audience.is_err());
    task.abort();
}

#[tokio::test]
async fn verifies_nonce_when_expected_and_rejects_unexpected_nonce() {
    let (issuer, task) = provider().await;
    let verifier = verifier(issuer.clone()).await;
    let issued = token(&issuer, "client-id", json!({"nonce": "expected-nonce"}));
    assert!(verifier.verify_id_token(&issued).await.is_err());
    let verified = verifier
        .verify_id_token_with_nonce(&issued, "expected-nonce")
        .await
        .unwrap();
    assert_eq!(verified.subject.as_deref(), Some("alice"));
    assert!(
        verifier
            .verify_id_token_with_nonce(&issued, "other-nonce")
            .await
            .is_err()
    );
    task.abort();
}

#[tokio::test]
async fn oidc_verifier_integrates_with_authentication_middleware() {
    let (issuer, task) = provider().await;
    let verifier = verifier(issuer.clone()).await;
    let mut app = App::new(()).layer(JwtAuthentication::from_verifier(verifier));
    app.get("/me").input::<()>().handle(me).unwrap();
    let client = app.test_client();
    let header = format!("Bearer {}", token(&issuer, "client-id", json!({})));
    let response = client
        .get("/me")
        .header("authorization", &header)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), http::StatusCode::OK);
    assert_eq!(response.text().unwrap(), "alice|admin,user|read write");
    task.abort();
}

#[tokio::test]
async fn rejects_loopback_private_and_plaintext_issuers_by_default() {
    for issuer in [
        "https://127.0.0.1",
        "https://10.0.0.1",
        "https://169.254.169.254",
        "http://93.184.216.34",
    ] {
        let error = OidcVerifier::discover(OidcConfig::new(issuer, "client-id"))
            .await
            .err()
            .unwrap_or_else(|| panic!("{issuer} must be rejected"));
        assert!(
            matches!(error, JwtError::InvalidConfiguration(_)),
            "{issuer} returned {error:?}"
        );
    }
}

#[tokio::test]
async fn rejects_discovered_jwks_and_token_endpoints_on_private_addresses() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let issuer = format!("http://{address}");
    let metadata = serde_json::to_vec(&json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/authorize"),
        "token_endpoint": "https://10.0.0.2/token",
        "jwks_uri": "https://169.254.169.254/jwks",
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["EdDSA"]
    }))
    .unwrap();
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut chunk = [0_u8; 1024];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            let read = stream.read(&mut chunk).await.unwrap();
            if read == 0 {
                break;
            }
            request.extend_from_slice(&chunk[..read]);
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            metadata.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.write_all(&metadata).await;
        let _ = stream.shutdown().await;
    });

    let error = OidcVerifier::discover(
        OidcConfig::new(issuer, "client-id")
            .allow_insecure_http(true)
            .allow_host("127.0.0.1"),
    )
    .await
    .err()
    .expect("private discovered endpoint must be rejected");
    assert!(matches!(error, JwtError::InvalidConfiguration(_)));
    task.await.unwrap();
}
