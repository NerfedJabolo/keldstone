#![cfg(any(feature = "postgres", feature = "mysql"))]

use std::sync::Arc;

use keldstone::http::StatusCode;
use keldstone_clock::ManualClock;
use keldstone_orgs::{OrgService, OrgStore, Role, SqlxOrgStore};

async fn exercise_lifecycle<S: OrgStore>(store: S) {
    let clock: Arc<dyn keldstone_clock::Clock> = Arc::new(ManualClock::unix_epoch());
    let service = OrgService::new(store).with_clock(clock);
    let organization = service
        .create_organization("owner-1", "Acme")
        .await
        .expect("create organization");
    service
        .provision_membership(&organization.id, "bob-1", Role::Member)
        .await
        .expect("provision bob");
    service
        .provision_membership(&organization.id, "carol-1", Role::Member)
        .await
        .expect("provision carol");

    let error = service
        .store()
        .transfer_ownership(&organization.id, "owner-1", "missing-user", 0)
        .await
        .expect_err("missing target rolls back");
    assert_eq!(error.status(), StatusCode::CONFLICT);
    assert_eq!(
        service
            .membership("owner-1", &organization.id)
            .await
            .expect("owner remains")
            .role,
        Role::Owner
    );

    service
        .change_role("owner-1", &organization.id, "bob-1", Role::Admin)
        .await
        .expect("promote bob");
    let error = service
        .store()
        .delete_organization(&organization.id, "bob-1")
        .await
        .expect_err("store rechecks owner authority");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    assert!(
        service
            .organization("owner-1", &organization.id)
            .await
            .is_ok()
    );

    let renamed = service
        .rename_organization("bob-1", &organization.id, "  Acme Labs  ")
        .await
        .expect("admin rename");
    assert_eq!(renamed.name, "Acme Labs");
    let transfer = service
        .transfer_ownership(&organization.id, "owner-1", "bob-1")
        .await
        .expect("transfer ownership");
    assert_eq!(transfer.previous_owner.role, Role::Admin);
    assert_eq!(transfer.new_owner.role, Role::Owner);

    let pending = service
        .invite("bob-1", &organization.id, "dave@example.com", Role::Member)
        .await
        .expect("pending invitation");
    service
        .switch_active_organization("bob-1", &organization.id)
        .await
        .expect("active selection");
    service
        .delete_organization("bob-1", &organization.id)
        .await
        .expect("delete organization");
    assert_eq!(
        service
            .membership("bob-1", &organization.id)
            .await
            .expect_err("membership cleaned")
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(
        service
            .list_organizations("owner-1")
            .await
            .expect("organizations")
            .is_empty()
    );
    let error = service
        .accept_invitation("dave-1", "dave@example.com", &pending.token)
        .await
        .expect_err("invitation cleaned");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    let error = service
        .delete_organization("bob-1", &organization.id)
        .await
        .expect_err("deletion is not idempotent");
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
}

macro_rules! drop_org_tables {
    ($pool:expr) => {
        for sql in [
            "DROP TABLE IF EXISTS keldstone_org_active",
            "DROP TABLE IF EXISTS keldstone_org_invitations",
            "DROP TABLE IF EXISTS keldstone_org_memberships",
            "DROP TABLE IF EXISTS keldstone_organizations",
        ] {
            sqlx::query(sql)
                .execute($pool)
                .await
                .expect("drop organization table");
        }
    };
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_org_lifecycle_round_trips_when_url_is_available() {
    let Ok(url) = std::env::var("KELDSTONE_TEST_POSTGRES_URL") else {
        eprintln!(
            "skipping PostgreSQL organization lifecycle test: KELDSTONE_TEST_POSTGRES_URL is not set"
        );
        return;
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("postgres pool");
    drop_org_tables!(&pool);
    keldstone_orgs::setup_postgres(&pool)
        .await
        .expect("setup postgres");
    exercise_lifecycle(SqlxOrgStore::new(pool)).await;
}

#[cfg(feature = "mysql")]
#[tokio::test]
async fn mysql_org_lifecycle_round_trips_when_url_is_available() {
    let Ok(url) = std::env::var("KELDSTONE_TEST_MYSQL_URL") else {
        eprintln!(
            "skipping MySQL organization lifecycle test: KELDSTONE_TEST_MYSQL_URL is not set"
        );
        return;
    };
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("mysql pool");
    drop_org_tables!(&pool);
    keldstone_orgs::setup_mysql(&pool)
        .await
        .expect("setup mysql");
    exercise_lifecycle(SqlxOrgStore::new(pool)).await;
}
