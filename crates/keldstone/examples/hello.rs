use std::error::Error;

use keldstone::{App, Ctx, Input, Json, JsonSchema, ProblemDetails, ServerConfig};
use serde::Serialize;

struct AppState {
    greeting: String,
}

#[derive(Input)]
struct GetUser {
    #[input(path)]
    id: u32,
}

#[derive(Serialize, JsonSchema)]
struct User {
    id: u32,
    greeting: String,
}

async fn get_user(ctx: Ctx<GetUser, AppState>) -> Result<Json<User>, ProblemDetails> {
    if ctx.id == 0 {
        return Err(
            ProblemDetails::new(http::StatusCode::NOT_FOUND, "Not Found")
                .with_detail("user 0 does not exist"),
        );
    }

    Ok(Json(User {
        id: ctx.id,
        greeting: ctx.state().greeting.clone(),
    }))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut app = App::new(AppState {
        greeting: "Hello from Keldstone".to_owned(),
    });
    app.get("/users/{id}").input::<GetUser>().handle(get_user)?;

    let (server, handle) = app.bind("127.0.0.1:3000", ServerConfig::default()).await?;
    println!("listening on http://{}", handle.local_addr());

    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            println!("shutting down");
            handle.shutdown();
        }
    });

    server.serve().await?;
    Ok(())
}
