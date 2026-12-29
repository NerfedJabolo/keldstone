//! Runnable server for the session-auth and organization route examples.
//!
//! ```sh
//! cargo run -p keldstone-docs-examples --example auth_org_server
//! curl -H 'content-type: application/json' \
//!   -d '{"email":"alice@example.com","password":"password123"}' \
//!   http://127.0.0.1:8080/auth/register
//! curl -i -c /tmp/keldstone.cookies -H 'content-type: application/json' \
//!   -d '{"email":"alice@example.com","password":"password123"}' \
//!   http://127.0.0.1:8080/auth/login
//! ```
//!
//! Registration and login use the session and auth layers. Open
//! `/orgs`, create an organization, invite a second account, then use the
//! `x-org-id` header with `/reports/admin`.

use std::error::Error;

use keldstone::ServerConfig;
use keldstone_docs_examples::orgs;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let address = std::env::var("KELDSTONE_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let fixture = orgs::org_fixture()?;
    let (server, handle) = fixture.app.bind(&address, ServerConfig::default()).await?;
    println!(
        "auth/org example listening on http://{}",
        handle.local_addr()
    );
    println!("auth routes: /auth/register, /auth/login, /auth/me, /auth/step-up");
    println!("org routes:  /orgs, /orgs/active, /orgs/{{id}}/invitations");
    println!("guarded:     /reports/admin, /reports/owner, /active-reports/admin");
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            handle.shutdown();
        }
    });
    server.serve().await?;
    Ok(())
}
