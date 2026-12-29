use std::collections::BTreeMap;
use std::error::Error;
use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use http::StatusCode;
use keldstone::{
    App, Created, Ctx, Input, Json, JsonSchema, NoContent, ProblemDetails, ServerConfig,
};
use serde::Serialize;

struct AppState {
    users: Mutex<BTreeMap<u32, User>>,
    next_id: AtomicU32,
}

#[derive(Input)]
struct GetUser {
    #[input(path)]
    id: u32,
    #[input(query)]
    verbose: Option<bool>,
    #[input(query)]
    tags: Vec<String>,
}

#[derive(keldstone::Input)]
struct DeleteUser {
    #[input(path)]
    id: u32,
}

#[derive(serde::Deserialize, JsonSchema)]
struct NewUser {
    name: String,
    email: Option<String>,
}

#[derive(Input)]
struct CreateUser {
    #[input(body)]
    draft: NewUser,
}

#[derive(Clone, Serialize, JsonSchema)]
enum Role {
    Admin,
    Member,
}

#[derive(Clone, Serialize, JsonSchema)]
#[allow(dead_code)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Status {
    Active { since: u32 },
    Suspended { reason: Option<String> },
}

#[derive(Clone, Serialize, JsonSchema)]
struct User {
    id: u32,
    name: String,
    email: Option<String>,
    roles: Vec<Role>,
    status: Status,
    metadata: BTreeMap<String, String>,
}

#[derive(Serialize, JsonSchema)]
struct CreatedUser {
    id: u32,
    name: String,
}

async fn get_user(ctx: Ctx<GetUser, AppState>) -> Result<Json<User>, ProblemDetails> {
    let _ = (&ctx.verbose, &ctx.tags);
    let users = ctx.state().users.lock().map_err(|_| {
        ProblemDetails::new(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
    })?;
    let Some(user) = users.get(&ctx.id) else {
        return Err(ProblemDetails::new(StatusCode::NOT_FOUND, "Not Found")
            .with_detail("user does not exist"));
    };
    Ok(Json(user.clone()))
}

async fn create_user(ctx: Ctx<CreateUser, AppState>) -> Created<CreatedUser> {
    let id = ctx.state().next_id.fetch_add(1, Ordering::Relaxed);
    let name = ctx.draft.name.clone();
    let user = User {
        id,
        name: name.clone(),
        email: ctx.draft.email.clone(),
        roles: vec![Role::Member],
        status: Status::Active { since: 2024 },
        metadata: BTreeMap::new(),
    };
    ctx.state()
        .users
        .lock()
        .expect("user store is not poisoned")
        .insert(id, user);
    Created(CreatedUser { id, name })
}

async fn delete_user(ctx: Ctx<DeleteUser, AppState>) -> NoContent {
    ctx.state()
        .users
        .lock()
        .expect("user store is not poisoned")
        .remove(&ctx.id);
    NoContent
}

async fn get_empty(_ctx: Ctx<(), AppState>) -> NoContent {
    NoContent
}

fn build_app() -> App<AppState> {
    let mut users = BTreeMap::new();
    users.insert(
        1,
        User {
            id: 1,
            name: "Ada".to_owned(),
            email: None,
            roles: vec![Role::Admin],
            status: Status::Active { since: 2020 },
            metadata: BTreeMap::from([("source".to_owned(), "keldstone".to_owned())]),
        },
    );

    let mut app = App::new(AppState {
        users: Mutex::new(users),
        next_id: AtomicU32::new(2),
    });
    app.get("/users/{id}")
        .input::<GetUser>()
        .operation_id("getUser")
        .handle(get_user)
        .unwrap();
    app.post("/users")
        .input::<CreateUser>()
        .operation_id("createUser")
        .handle(create_user)
        .unwrap();
    app.delete("/users/{id}")
        .input::<DeleteUser>()
        .operation_id("deleteUser")
        .handle(delete_user)
        .unwrap();
    app.get("/empty")
        .input::<()>()
        .operation_id("getEmpty")
        .handle(get_empty)
        .unwrap();
    app
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mode = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "serve".to_owned());
    match mode.as_str() {
        "manifest" => {
            let app = build_app();
            print!("{}", app.contract_manifest_json()?);
        }
        "manifest-v2" => {
            let app = build_app();
            print!("{}", app.contract_manifest_v2_json()?);
        }
        "serve" => {
            let address = std::env::args()
                .nth(2)
                .unwrap_or_else(|| "127.0.0.1:3000".to_owned());
            let app = build_app();
            let (server, handle) = app.bind(address, ServerConfig::default()).await?;
            println!("listening on http://{}", handle.local_addr());
            std::io::stdout().flush()?;
            server.serve().await?;
        }
        _ => {
            eprintln!("usage: contract_api [manifest | manifest-v2 | serve <address>]");
            std::process::exit(2);
        }
    }
    Ok(())
}
