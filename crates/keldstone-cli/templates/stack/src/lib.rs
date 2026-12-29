use keldstone::{App, Ctx, Json, JsonSchema};
use keldstone_sqlx::Database;
use keldstone_stack::AppContext;
use serde::Serialize;
use sqlx::Sqlite;

mod routes;

__BATTERY_FUNCTIONS__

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
__BATTERY_SERVICES__
        .build()
        .with_database(database);
    let mut app = App::new(context);
__BATTERY_LAYERS__
    app.get("/")
        .input::<()>()
        .operation_id("stackStatus")
        .summary("Stack starter status")
        .handle(status)
        .expect("register stack status route");
__BATTERY_ROUTES__
    let context = app.state().clone();
    routes::register(&mut app, &context).expect("register generated routes");
    app
}
