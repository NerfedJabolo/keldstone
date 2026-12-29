//! Demo application for the embedded Keldstone developer panel.
//!
//! The example exposes a small in-memory widgets API, typed streaming input,
//! an SSE stream, multipart upload, a typed WebSocket echo route, and a raw
//! ping route. Open the panel to browse the generated contracts and try them
//! from the browser. The panel enables its bounded request log and, when built
//! with the `metrics` feature, the read-only Prometheus metrics view.
//!
//! ```sh
//! cargo run -p keldstone-panel --example dev_panel
//! # open http://127.0.0.1:3000/_keldstone/
//! ```

use std::collections::BTreeMap;
use std::error::Error;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use futures_util::stream;
use keldstone::http::StatusCode;
use keldstone::{
    App, Created, Ctx, Html, Input, Json, JsonSchema, NdjsonStream, ProblemDetails, RawCtx,
    ServerConfig, Sse, SseEvent, StreamingBodyError, Upload, WebSocketSession,
};
use keldstone_panel::Panel;
use serde::{Deserialize, Serialize};

struct AppState {
    widgets: Mutex<BTreeMap<u32, Widget>>,
    next_id: AtomicU32,
}

impl AppState {
    fn seeded() -> Self {
        let mut widgets = BTreeMap::new();
        widgets.insert(
            1,
            Widget {
                id: 1,
                name: "Keldstone".to_owned(),
                description: Some("HTTP framework demo data".to_owned()),
                tags: vec!["rust".to_owned(), "framework".to_owned()],
            },
        );
        widgets.insert(
            2,
            Widget {
                id: 2,
                name: "Developer panel".to_owned(),
                description: Some("Try the routes from the browser".to_owned()),
                tags: vec!["tooling".to_owned()],
            },
        );
        Self {
            widgets: Mutex::new(widgets),
            next_id: AtomicU32::new(3),
        }
    }
}

#[derive(Clone, Serialize, JsonSchema)]
struct Widget {
    id: u32,
    name: String,
    description: Option<String>,
    tags: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
struct WidgetList {
    items: Vec<Widget>,
    total: u32,
}

#[derive(Input)]
struct ListWidgets {
    #[input(query)]
    tag: Option<String>,
    #[input(query, min = 1, max = 100)]
    limit: Option<u32>,
}

async fn list_widgets(ctx: Ctx<ListWidgets, AppState>) -> Result<Json<WidgetList>, ProblemDetails> {
    let widgets = ctx.state().widgets.lock().map_err(|_| internal_error())?;
    let mut items = widgets
        .values()
        .filter(|widget| {
            ctx.tag
                .as_deref()
                .is_none_or(|tag| widget.tags.iter().any(|candidate| candidate == tag))
        })
        .cloned()
        .collect::<Vec<_>>();
    let total = u32::try_from(items.len()).unwrap_or(u32::MAX);
    items.truncate(ctx.limit.unwrap_or(50).min(100) as usize);
    Ok(Json(WidgetList { items, total }))
}

#[derive(Input)]
struct GetWidget {
    #[input(path)]
    id: u32,
    #[input(header = "x-request-id")]
    request_id: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct WidgetLookup {
    widget: Widget,
    request_id: Option<String>,
}

async fn get_widget(ctx: Ctx<GetWidget, AppState>) -> Result<Json<WidgetLookup>, ProblemDetails> {
    let widgets = ctx.state().widgets.lock().map_err(|_| internal_error())?;
    let widget = widgets
        .get(&ctx.id)
        .cloned()
        .ok_or_else(|| not_found(ctx.id))?;
    Ok(Json(WidgetLookup {
        widget,
        request_id: ctx.request_id.clone(),
    }))
}

#[derive(Deserialize, JsonSchema)]
struct NewWidget {
    name: String,
    description: Option<String>,
    tags: Vec<String>,
}

#[derive(Input)]
struct CreateWidget {
    #[input(body)]
    widget: NewWidget,
}

async fn create_widget(
    ctx: Ctx<CreateWidget, AppState>,
) -> Result<Created<Widget>, ProblemDetails> {
    if ctx.widget.name.trim().is_empty() {
        return Err(
            ProblemDetails::new(StatusCode::UNPROCESSABLE_ENTITY, "Unprocessable Entity")
                .with_detail("widget name must not be empty"),
        );
    }
    let id = ctx.state().next_id.fetch_add(1, Ordering::Relaxed);
    let widget = Widget {
        id,
        name: ctx.widget.name.clone(),
        description: ctx.widget.description.clone(),
        tags: ctx.widget.tags.clone(),
    };
    ctx.state()
        .widgets
        .lock()
        .map_err(|_| internal_error())?
        .insert(id, widget.clone());
    Ok(Created(widget))
}

#[derive(Input)]
struct DeleteWidget {
    #[input(path)]
    id: u32,
}

async fn delete_widget(ctx: Ctx<DeleteWidget, AppState>) -> Result<Json<Widget>, ProblemDetails> {
    let removed = ctx
        .state()
        .widgets
        .lock()
        .map_err(|_| internal_error())?
        .remove(&ctx.id)
        .ok_or_else(|| not_found(ctx.id))?;
    Ok(Json(removed))
}

#[derive(Deserialize, JsonSchema)]
struct IncomingEvent {
    kind: String,
    value: Option<u32>,
}

#[derive(Serialize, JsonSchema)]
struct EventSummary {
    count: u32,
    total: u32,
    last_kind: Option<String>,
}

async fn ingest_events(
    _ctx: Ctx<(), AppState>,
    mut body: NdjsonStream<IncomingEvent>,
) -> Result<Json<EventSummary>, StreamingBodyError> {
    let mut count = 0;
    let mut total = 0;
    let mut last_kind = None;
    while let Some(event) = body.next().await? {
        count += 1;
        total += event.value.unwrap_or(0);
        last_kind = Some(event.kind);
    }
    Ok(Json(EventSummary {
        count,
        total,
        last_kind,
    }))
}

#[derive(Input)]
struct TickQuery {
    #[input(query, min = 1, max = 20)]
    count: Option<u32>,
}

#[derive(Serialize, JsonSchema)]
struct Tick {
    n: u32,
}

async fn ticks(ctx: Ctx<TickQuery, AppState>) -> Sse {
    let count = ctx.count.unwrap_or(5).clamp(1, 20);
    let events = stream::iter((0..count).map(|n| -> std::io::Result<SseEvent> {
        Ok(SseEvent::data(format!(r#"{{"n":{n}}}"#))
            .event("tick")
            .id(n.to_string()))
    }));
    Sse::new(events).keep_alive(Duration::from_secs(1))
}

#[derive(Deserialize, JsonSchema)]
struct UploadMetadata {
    label: String,
}

#[derive(Input)]
struct UploadInput {
    #[input(body, format = "multipart")]
    metadata: UploadMetadata,
    #[input(file)]
    file: Upload,
}

#[derive(Serialize, JsonSchema)]
struct UploadReply {
    label: String,
    file_name: Option<String>,
    content_type: Option<String>,
    bytes: u64,
}

async fn upload(ctx: Ctx<UploadInput, AppState>) -> Json<UploadReply> {
    Json(UploadReply {
        label: ctx.metadata.label.clone(),
        file_name: ctx.file.file_name().map(str::to_owned),
        content_type: ctx.file.content_type().map(str::to_owned),
        bytes: ctx.file.len(),
    })
}

#[derive(Input)]
struct RoomInput {
    #[input(path)]
    room: String,
    #[input(query)]
    name: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct ChatMessage {
    text: String,
}

async fn chat(mut session: WebSocketSession<RoomInput, AppState, ChatMessage, ChatMessage>) {
    let room = session.input.room.clone();
    let name = session
        .input
        .name
        .clone()
        .unwrap_or_else(|| "anonymous".to_owned());
    while let Ok(Some(message)) = session.recv().await {
        let reply = ChatMessage {
            text: format!("{name}@{room}: {}", message.text),
        };
        if session.send(reply).await.is_err() {
            break;
        }
    }
}

#[derive(Serialize, JsonSchema)]
struct Pong {
    ok: bool,
    service: &'static str,
}

async fn ping(_ctx: RawCtx<AppState>) -> Json<Pong> {
    Json(Pong {
        ok: true,
        service: "panel-demo",
    })
}

async fn home(_ctx: RawCtx<AppState>) -> Html<&'static str> {
    Html(
        "<!doctype html><title>Keldstone panel demo</title><body><h1>Keldstone panel demo</h1><p>Open the <a href=\"/_keldstone/\">developer panel</a> to explore the API.</p></body>",
    )
}

fn internal_error() -> ProblemDetails {
    ProblemDetails::new(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
}

fn not_found(id: u32) -> ProblemDetails {
    ProblemDetails::new(StatusCode::NOT_FOUND, "Not Found")
        .with_detail(format!("widget {id} does not exist"))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let addr = std::env::var("KELDSTONE_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".to_owned());
    #[cfg(feature = "metrics")]
    let metrics = keldstone::Metrics::new();
    #[cfg(feature = "metrics")]
    let mut app = App::new(AppState::seeded()).with_metrics(metrics.clone());
    #[cfg(not(feature = "metrics"))]
    let mut app = App::new(AppState::seeded());

    app.get("/")
        .name("demo_home")
        .summary("Demo landing page")
        .handle_raw(home)?;

    app.get("/api/widgets")
        .name("list_widgets")
        .summary("List widgets, optionally filtered by tag")
        .tag("widgets")
        .input::<ListWidgets>()
        .handle(list_widgets)?;
    app.get("/api/widgets/{id}")
        .name("get_widget")
        .summary("Fetch one widget")
        .tag("widgets")
        .input::<GetWidget>()
        .handle(get_widget)?;
    app.post("/api/widgets")
        .name("create_widget")
        .summary("Create a widget")
        .tag("widgets")
        .input::<CreateWidget>()
        .handle(create_widget)?;
    app.delete("/api/widgets/{id}")
        .name("delete_widget")
        .summary("Delete a widget")
        .tag("widgets")
        .input::<DeleteWidget>()
        .handle(delete_widget)?;

    app.post("/api/events")
        .name("ingest_events")
        .summary("Ingest NDJSON events")
        .tag("streaming")
        .input::<()>()
        .ndjson_body::<IncomingEvent>()
        .handle(ingest_events)?;
    app.get("/api/events/ticks")
        .name("tick_stream")
        .summary("Stream server-sent tick events")
        .tag("streaming")
        .input::<TickQuery>()
        .response_sse::<Tick>()
        .handle(ticks)?;

    app.post("/api/upload")
        .name("upload_file")
        .summary("Upload a labelled file")
        .tag("uploads")
        .input::<UploadInput>()
        .handle(upload)?;

    app.websocket("/ws/rooms/{room}")
        .name("room_chat")
        .summary("Typed WebSocket room echo")
        .tag("realtime")
        .input::<RoomInput>()
        .messages::<ChatMessage, ChatMessage>()
        .handle(chat)?;

    app.get("/api/ping")
        .name("ping")
        .summary("Raw health probe")
        .tag("debug")
        .handle_raw(ping)?;

    // Mount after all application routes: the panel captures a catalog snapshot.
    #[cfg(feature = "metrics")]
    let panel = Panel::new().with_request_log(256).with_metrics(metrics);
    #[cfg(not(feature = "metrics"))]
    let panel = Panel::new().with_request_log(256);
    panel.mount(&mut app, "/_keldstone")?;

    let (server, handle) = app
        .bind(
            addr,
            ServerConfig::default().with_streaming_request_bodies(),
        )
        .await?;
    println!("demo app:    http://{}/", handle.local_addr());
    println!("panel:       http://{}/_keldstone/", handle.local_addr());
    println!(
        "OpenAPI:     http://{}/_keldstone/api/openapi.json",
        handle.local_addr()
    );
    #[cfg(feature = "metrics")]
    println!(
        "Metrics:     http://{}/_keldstone/api/metrics",
        handle.local_addr()
    );
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            handle.shutdown();
        }
    });
    server.serve().await?;
    Ok(())
}
