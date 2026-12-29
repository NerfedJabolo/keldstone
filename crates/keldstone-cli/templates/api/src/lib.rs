use keldstone::{App, Ctx, Input, Json, JsonSchema};
use serde::{Deserialize, Serialize};

mod routes;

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
    let mut app = App::new(());
    app.get("/hello/{name}")
        .input::<HelloInput>()
        .operation_id("hello")
        .summary("Say hello")
        .tag("starter")
        .handle(hello)
        .expect("register hello route");
    routes::register(&mut app).expect("register generated routes");
    app
}
