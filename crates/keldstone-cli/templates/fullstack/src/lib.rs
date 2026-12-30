use keldstone::{App, Ctx, Health, Json, JsonSchema, StaticFiles};
use keldstone_stack::AppContext;
use serde::Serialize;

// keldstone:battery-functions:start
__BATTERY_FUNCTIONS__
// keldstone:battery-functions:end

mod routes;

#[derive(Serialize, JsonSchema)]
struct Status {
    status: String,
}

async fn status(_ctx: Ctx<(), AppContext<()>>) -> Json<Status> {
    Json(Status {
        status: "ok".to_owned(),
    })
}

/// Build the full-stack starter application.
///
/// The Vite app in `frontend/` builds into `public/`; `keldstone dev` restarts
/// the Rust API server and the frontend dev server proxies `/api` to it.
// keldstone:battery-app-signature:start
__BATTERY_APP_SIGNATURE__
// keldstone:battery-app-signature:end
    let context = AppContext::builder(())
        // keldstone:battery-services:start
__BATTERY_SERVICES__
        // keldstone:battery-services:end
        .build()
        // keldstone:battery-database:start
        __BATTERY_DATABASE_ATTACH__
        // keldstone:battery-database:end
        ;
    // keldstone:battery-preamble:start
    __BATTERY_PREAMBLE__
    // keldstone:battery-preamble:end
    let mut app = App::new(context);
    // keldstone:battery-layers:start
__BATTERY_LAYERS__
    // keldstone:battery-layers:end
    app.get("/api/status")
        .input::<()>()
        .operation_id("status")
        .summary("Service status")
        .tag("starter")
        .handle(status)
        .expect("register status route");
    app.serve_static(
        "/",
        StaticFiles::new("public").expect("public static directory"),
    )
    .expect("register static files");
    app.get("/health/live")
        .handle_raw(Health::liveness())
        .expect("register liveness");
    app.get("/health/ready")
        .handle_raw(Health::new())
        .expect("register readiness");
    // keldstone:battery-routes:start
__BATTERY_ROUTES__
    // keldstone:battery-routes:end
    let context = app.state().clone();
    routes::register(&mut app, &context).expect("register generated routes");
    app
}
