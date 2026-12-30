use keldstone::{App, Ctx, Input, Json, JsonSchema};
use serde::{Deserialize, Serialize};

mod routes;

// keldstone:battery-functions:start
__BATTERY_FUNCTIONS__
// keldstone:battery-functions:end

#[derive(Input)]
struct HelloInput {
    #[input(path, min_len = 1, max_len = 64)]
    name: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct Greeting {
    message: String,
}

async fn hello(ctx: Ctx<HelloInput, ()>) -> Json<Greeting> {
    Json(Greeting {
        message: format!("hello, {}", ctx.input.name),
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
    app.get("/hello/{name}")
        .input::<HelloInput>()
        .operation_id("hello")
        .summary("Say hello")
        .tag("starter")
        .handle(hello)
        .expect("register hello route");
    // keldstone:battery-routes:start
__BATTERY_ROUTES__
    // keldstone:battery-routes:end
    routes::register(&mut app).expect("register generated routes");
    app
}
