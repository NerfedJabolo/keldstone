//! A small JSON API whose contract manifest drives the TypeScript consumer in
//! `client/`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use keldstone::{App, Created, Ctx, Input, Json, JsonSchema, NoContent, ProblemDetails};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WidgetStatus {
    Active,
    Archived,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Widget {
    pub id: u32,
    pub name: String,
    pub tags: Vec<String>,
    pub status: WidgetStatus,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NewWidget {
    pub name: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Input)]
pub struct GetWidgetInput {
    #[input(path)]
    pub id: u32,
    #[input(query)]
    pub verbose: Option<bool>,
}

#[derive(Input)]
pub struct CreateWidgetInput {
    #[input(body)]
    pub draft: NewWidget,
}

#[derive(Input)]
pub struct DeleteWidgetInput {
    #[input(path)]
    pub id: u32,
}

/// Cloneable in-memory widget storage used by the API.
#[derive(Clone)]
pub struct WidgetStore {
    widgets: Arc<Mutex<HashMap<u32, Widget>>>,
    next: Arc<AtomicU32>,
}

impl WidgetStore {
    pub fn new() -> Self {
        let mut widgets = HashMap::new();
        widgets.insert(
            1,
            Widget {
                id: 1,
                name: "Seeded widget".to_owned(),
                tags: vec!["seed".to_owned()],
                status: WidgetStatus::Active,
            },
        );
        Self {
            widgets: Arc::new(Mutex::new(widgets)),
            next: Arc::new(AtomicU32::new(2)),
        }
    }

    pub fn get(&self, id: u32) -> Option<Widget> {
        self.widgets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&id)
            .cloned()
    }

    pub fn insert(&self, draft: NewWidget) -> Widget {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let widget = Widget {
            id,
            name: draft.name,
            tags: draft.tags,
            status: WidgetStatus::Active,
        };
        self.widgets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id, widget.clone());
        widget
    }

    pub fn remove(&self, id: u32) -> bool {
        self.widgets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&id)
            .is_some()
    }
}

impl Default for WidgetStore {
    fn default() -> Self {
        Self::new()
    }
}

async fn get_widget(ctx: Ctx<GetWidgetInput, WidgetStore>) -> Result<Json<Widget>, ProblemDetails> {
    ctx.state()
        .get(ctx.input.id)
        .map(Json)
        .ok_or_else(|| ProblemDetails::not_found("widget not found"))
}

async fn create_widget(
    ctx: Ctx<CreateWidgetInput, WidgetStore>,
) -> Result<Created<Widget>, ProblemDetails> {
    if ctx.input.draft.name.trim().is_empty() {
        return Err(ProblemDetails::bad_request("name must not be empty"));
    }
    Ok(Created(ctx.state().insert(NewWidget {
        name: ctx.input.draft.name.trim().to_owned(),
        tags: ctx.input.draft.tags.clone(),
    })))
}

async fn delete_widget(
    ctx: Ctx<DeleteWidgetInput, WidgetStore>,
) -> Result<NoContent, ProblemDetails> {
    if ctx.state().remove(ctx.input.id) {
        Ok(NoContent)
    } else {
        Err(ProblemDetails::not_found("widget not found"))
    }
}

/// Build the fixture API.
pub fn app() -> App<WidgetStore> {
    let mut app = App::new(WidgetStore::new());
    app.get("/api/widgets/{id}")
        .input::<GetWidgetInput>()
        .operation_id("getWidget")
        .summary("Get a widget")
        .tag("widgets")
        .handle(get_widget)
        .expect("register get widget route");
    app.post("/api/widgets")
        .input::<CreateWidgetInput>()
        .operation_id("createWidget")
        .summary("Create a widget")
        .tag("widgets")
        .handle(create_widget)
        .expect("register create widget route");
    app.delete("/api/widgets/{id}")
        .input::<DeleteWidgetInput>()
        .operation_id("deleteWidget")
        .summary("Delete a widget")
        .tag("widgets")
        .handle(delete_widget)
        .expect("register delete widget route");
    app
}
