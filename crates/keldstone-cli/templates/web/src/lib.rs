use keldstone::{App, Ctx, Health, Json, JsonSchema, StaticFiles};
use serde::Serialize;

mod routes;

// keldstone:battery-functions:start
__BATTERY_FUNCTIONS__
// keldstone:battery-functions:end

#[derive(Serialize, JsonSchema)]
struct Status {
    status: String,
}

async fn status(_ctx: Ctx<(), ()>) -> Json<Status> {
    Json(Status {
        status: "ok".to_owned(),
    })
}

/// Build the starter application.
pub fn app() -> App<()> {
    // keldstone:battery-preamble:start
    __BATTERY_PREAMBLE__
    // keldstone:battery-preamble:end
    let mut app = App::new(());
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
    app.get("/health/live").handle_raw(Health::liveness()).expect("register liveness");
    app.get("/health/ready")
        .handle_raw(Health::new())
        .expect("register readiness");
    // keldstone:battery-routes:start
__BATTERY_ROUTES__
    // keldstone:battery-routes:end
    routes::register(&mut app).expect("register generated routes");
    app
}
