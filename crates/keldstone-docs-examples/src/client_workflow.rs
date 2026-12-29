//! Contract manifest export and the Rust client generator workflow.
//!
//! Backs `docs/recipes.md#contracts-and-generated-clients`, `docs/client.md`,
//! and the `keldstone-client-gen` README.

use std::error::Error;

use keldstone::testing::TestServer;
use keldstone::{App, Created, Ctx, Input, Json, JsonSchema};
use serde::{Deserialize, Serialize};

/// Path to the checked-in manifest v6 fixture.
pub const MANIFEST_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/contracts/items-manifest-v6.json"
);

/// API error type whose declared responses are exported into the manifest.
#[derive(Debug, keldstone::ApiError)]
pub enum ItemError {
    /// The requested item does not exist.
    #[api_error(
        status = 404,
        title = "Item not found",
        type_uri = "https://example.test/problems/item-not-found",
        description = "The requested item does not exist."
    )]
    NotFound,
    /// An item with that identity already exists.
    #[api_error(status = 409, title = "Item already exists")]
    Conflict,
    /// The request was not valid.
    #[api_error(status = 400, title = "Bad Request")]
    Invalid,
}

/// Item response body.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Item {
    /// Stable item id.
    pub id: String,
    /// Display name.
    pub name: String,
}

#[derive(Input)]
/// Input for the generated `getItem` operation.
pub struct GetItemInput {
    /// Path parameter.
    #[input(path)]
    pub id: String,
}

/// Request body for creating an item.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
pub struct CreateItemBody {
    /// Display name.
    pub name: String,
}

#[derive(Input)]
/// Input for the generated `createItem` operation.
pub struct CreateItemInput {
    /// JSON request body.
    #[input(body)]
    pub draft: CreateItemBody,
}

async fn get_item(ctx: Ctx<GetItemInput, ()>) -> Result<Json<Item>, ItemError> {
    if ctx.id == "0" {
        return Err(ItemError::NotFound);
    }
    Ok(Json(Item {
        id: ctx.id.clone(),
        name: format!("item-{}", ctx.id),
    }))
}

async fn create_item(ctx: Ctx<CreateItemInput, ()>) -> Result<Created<Item>, ItemError> {
    if ctx.draft.name.trim().is_empty() {
        return Err(ItemError::Invalid);
    }
    Ok(Created(Item {
        id: "item-1".to_owned(),
        name: ctx.draft.name.clone(),
    }))
}

/// Build the contract-bearing application used by the client workflow.
pub fn items_app() -> Result<App<()>, Box<dyn Error>> {
    let mut app = App::new(());
    app.get("/items/{id}")
        .input::<GetItemInput>()
        .operation_id("getItem")
        .summary("Get an item")
        .tag("items")
        .errors::<ItemError>()
        .handle(get_item)?;
    app.post("/items")
        .input::<CreateItemInput>()
        .operation_id("createItem")
        .summary("Create an item")
        .tag("items")
        .errors::<ItemError>()
        .handle(create_item)?;
    Ok(app)
}

/// Render the manifest v6 JSON for the sample application.
pub fn manifest_json() -> Result<String, Box<dyn Error>> {
    Ok(items_app()?.contract_manifest_v6_json()?)
}

/// Check that the checked-in manifest still matches the application routes.
pub fn validate_contract() -> Result<String, Box<dyn Error>> {
    let expected = std::fs::read_to_string(MANIFEST_PATH)?;
    let actual = manifest_json()?;
    if actual != expected {
        return Err(
            "contracts/items-manifest-v6.json is stale; regenerate it from the sample app".into(),
        );
    }
    Ok(actual)
}

/// Run the manifest export/generation workflow and return a summary.
pub async fn run() -> Result<String, Box<dyn Error>> {
    let manifest = validate_contract()?;
    let generated = keldstone_client_gen::generate_manifest_v6(&manifest)?;
    if generated.operation_count() != 2 {
        return Err(format!(
            "expected two generated operations, got {}",
            generated.operation_count()
        )
        .into());
    }
    let source = generated.source();
    if !source.contains("pub async fn get_item")
        || !source.contains("pub async fn create_item")
        || !source.contains("GetItemError::NotFound")
    {
        return Err("generated client is missing the expected operations or errors".into());
    }

    // The generated module compiled into this crate is exercised end to end
    // against the application that exported the manifest.
    let server = TestServer::start(items_app()?).await?;
    let client = crate::generated_client::Client::with_auth(
        server.base_url(),
        crate::generated_client::bearer_auth("docs-token"),
    )?;
    let item = client
        .get_item(&crate::generated_client::GetItemInput {
            id: "42".to_owned(),
        })
        .await?;
    if item.id != "42" || item.name != "item-42" {
        return Err("generated getItem returned unexpected data".into());
    }
    let missing = client
        .get_item(&crate::generated_client::GetItemInput { id: "0".to_owned() })
        .await
        .err()
        .ok_or("generated getItem did not map the declared 404")?;
    match missing {
        crate::generated_client::GetItemError::NotFound(problem) => {
            if problem.title != "Item not found" || problem.status != 404 {
                return Err("generated 404 variant decoded the wrong problem".into());
            }
        }
        other => return Err(format!("unexpected getItem error: {other}").into()),
    }
    let created = client
        .create_item(&crate::generated_client::CreateItemInput {
            draft: crate::generated_client::CreateItemBody {
                name: "Widget".to_owned(),
            },
        })
        .await?;
    if created.id != "item-1" || created.name != "Widget" {
        return Err("generated createItem returned unexpected data".into());
    }
    let invalid = client
        .create_item(&crate::generated_client::CreateItemInput {
            draft: crate::generated_client::CreateItemBody {
                name: String::new(),
            },
        })
        .await
        .err()
        .ok_or("generated createItem did not map the declared 400")?;
    if !matches!(
        invalid,
        crate::generated_client::CreateItemError::BadRequest(_)
    ) {
        return Err(format!("unexpected createItem error: {invalid}").into());
    }
    server.shutdown().await?;
    Ok("manifest v6 drift check, generated Rust client compile check, and local runtime round-trip passed".to_owned())
}
