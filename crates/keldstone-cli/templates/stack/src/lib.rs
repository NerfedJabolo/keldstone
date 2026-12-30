use keldstone::{App, Ctx, Json, JsonSchema};
use keldstone_sqlx::Database;
use keldstone_stack::AppContext;
use serde::Serialize;
use sqlx::Sqlite;

mod routes;

// keldstone:battery-functions:start
__BATTERY_FUNCTIONS__
// keldstone:battery-functions:end

#[derive(Clone, Serialize, JsonSchema)]
struct StackStatus {
    ok: bool,
    message: String,
}

async fn status(ctx: Ctx<(), AppContext<()>>) -> Json<StackStatus> {
    let database_ready = ctx.state().database::<Sqlite>().is_some();
    let jobs_ready = ctx.state().jobs().is_some();
    Json(StackStatus {
        ok: database_ready && jobs_ready,
        message: "Keldstone stack is ready".to_owned(),
    })
}

/// Build the stack starter application.
pub fn app(database: Database<Sqlite>) -> App<AppContext<()>> {
    let context = AppContext::builder(())
        .with_memory_jobs()
        .with_memory_mail()
        .with_memory_storage()
        // keldstone:battery-services:start
__BATTERY_SERVICES__
        // keldstone:battery-services:end
        .build()
        .with_database(database);
    // keldstone:battery-preamble:start
    __BATTERY_PREAMBLE__
    // keldstone:battery-preamble:end
    let mut app = App::new(context);
    // keldstone:battery-layers:start
__BATTERY_LAYERS__
    // keldstone:battery-layers:end
    app.get("/")
        .input::<()>()
        .operation_id("stackStatus")
        .summary("Stack starter status")
        .handle(status)
        .expect("register stack status route");
    // keldstone:battery-routes:start
__BATTERY_ROUTES__
    // keldstone:battery-routes:end
    let context = app.state().clone();
    routes::register(&mut app, &context).expect("register generated routes");
    app
}
