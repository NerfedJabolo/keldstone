use keldstone::{App, Ctx, Health, Json, JsonSchema, StaticFiles};
use keldstone_stack::AppContext;
use serde::Serialize;

__BATTERY_FUNCTIONS__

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
pub fn app() -> App<AppContext<()>> {
    let context = AppContext::builder(())
__BATTERY_SERVICES__
        .build();
    let mut app = App::new(context);
__BATTERY_LAYERS__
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
__BATTERY_ROUTES__
    let context = app.state().clone();
    routes::register(&mut app, &context).expect("register generated routes");
    app
}
