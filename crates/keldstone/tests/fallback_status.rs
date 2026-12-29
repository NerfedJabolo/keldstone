#![cfg(feature = "testing")]

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use http::header::{self, HeaderName, HeaderValue};
use http::{Method, StatusCode};
use keldstone::{
    AllowedMethods, App, Ctx, Middleware, NextHttp, NoContent, RawCtx, RequestContext, Response,
    ResponseFuture, StatusContext,
};

struct TestHeader;

impl<S> Middleware<S> for TestHeader
where
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, ctx: RequestContext<'a, S>, next: NextHttp<'a, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            let mut response = next.run(ctx).await;
            response.headers_mut().append(
                HeaderName::from_static("x-fallback-test"),
                HeaderValue::from_static("applied"),
            );
            response
        })
    }
}

async fn no_content(_ctx: Ctx<(), String>) -> NoContent {
    NoContent
}

async fn panicking(_ctx: Ctx<(), ()>) -> NoContent {
    panic!("test panic");
}

async fn slow(_ctx: Ctx<(), ()>) -> NoContent {
    tokio::time::sleep(Duration::from_millis(80)).await;
    NoContent
}

async fn panicking_status(_ctx: StatusContext<()>) -> Response {
    panic!("status handler panic");
}

#[tokio::test]
async fn fallback_and_method_not_allowed_are_shaped_and_receive_extensions() {
    let mut app = App::new("state".to_owned())
        .layer(TestHeader)
        .fallback(|ctx: RawCtx<String>| async move {
            let state = ctx.state().clone();
            let path = ctx.request.path.clone();
            let body = String::from_utf8_lossy(&ctx.request.body).into_owned();
            Response::full(
                StatusCode::NOT_FOUND,
                format!("fallback:{path}:{body}:{state}"),
            )
        })
        .method_not_allowed(|ctx: RawCtx<String>| async move {
            let allowed = ctx
                .extensions()
                .get::<AllowedMethods>()
                .expect("method-not-allowed handler receives allowed methods")
                .methods()
                .iter()
                .map(Method::as_str)
                .collect::<Vec<_>>()
                .join(",");
            Response::full(StatusCode::METHOD_NOT_ALLOWED, allowed)
                .with_header(header::ALLOW, HeaderValue::from_static("DELETE"))
        });
    app.get("/resource")
        .input::<()>()
        .handle(no_content)
        .unwrap();
    app.post("/resource")
        .input::<()>()
        .handle(no_content)
        .unwrap();
    let client = app.test_client();

    let response = client
        .post("/missing/path")
        .body("hello".as_bytes().to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        response.text().unwrap(),
        "fallback:/missing/path:hello:state"
    );
    assert_eq!(
        response
            .header("x-fallback-test")
            .and_then(|value| value.to_str().ok()),
        Some("applied")
    );

    let response = client.delete("/resource").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    let body = response.text().unwrap();
    assert!(body.contains("GET"));
    assert!(body.contains("POST"));
    assert!(body.contains("OPTIONS"));
    let allow = response
        .header("allow")
        .and_then(|value| value.to_str().ok())
        .expect("framework sets Allow after the handler");
    assert!(allow.contains("GET"));
    assert!(allow.contains("POST"));
    assert!(!allow.contains("DELETE"));
    assert_eq!(
        response
            .header("x-fallback-test")
            .and_then(|value| value.to_str().ok()),
        Some("applied")
    );
}

#[tokio::test]
async fn status_handlers_see_metadata_shape_after_handlers_and_run_once() {
    let seen = Arc::new(Mutex::new(
        Vec::<(String, String, StatusCode, StatusCode)>::new(),
    ));
    let seen_by_handler = Arc::clone(&seen);
    let app =
        App::new(()).with_status_handler(StatusCode::NOT_FOUND, move |ctx: StatusContext<()>| {
            let seen = Arc::clone(&seen_by_handler);
            async move {
                let method = ctx.method().to_string();
                let path = ctx.path().to_owned();
                let original = ctx.original_response().status();
                let replacement = StatusCode::IM_A_TEAPOT;
                seen.lock()
                    .unwrap()
                    .push((method, path, original, replacement));
                Response::full(replacement, "status-handler")
            }
        });
    let client = app.test_client();

    let response = client
        .get("/missing?x=1")
        .header("x-test", "yes")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::IM_A_TEAPOT);
    assert_eq!(response.text().unwrap(), "status-handler");
    let seen = seen.lock().unwrap();
    assert_eq!(
        *seen,
        vec![(
            "GET".to_owned(),
            "/missing".to_owned(),
            StatusCode::NOT_FOUND,
            StatusCode::IM_A_TEAPOT,
        )]
    );
}

#[tokio::test]
async fn status_handler_changes_are_visible_to_metrics_hook_and_not_recursive() {
    let seen = Arc::new(Mutex::new(Vec::<StatusCode>::new()));
    let hook_seen = Arc::clone(&seen);
    let app = App::new(())
        .with_status_handler(
            StatusCode::NOT_FOUND,
            |_ctx: StatusContext<()>| async move { Response::full(StatusCode::OK, "custom-ok") },
        )
        .with_error_hook(move |ctx| {
            hook_seen.lock().unwrap().push(ctx.status);
        });
    let client = app.test_client();
    let response = client.get("/missing").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().unwrap(), "custom-ok");
    assert!(seen.lock().unwrap().is_empty());

    let seen = Arc::new(Mutex::new(Vec::<StatusCode>::new()));
    let hook_seen = Arc::clone(&seen);
    let app = App::new(())
        .with_status_handler(
            StatusCode::NOT_FOUND,
            |_ctx: StatusContext<()>| async move {
                Response::full(StatusCode::SERVICE_UNAVAILABLE, "custom-503")
            },
        )
        .with_error_hook(move |ctx| {
            hook_seen.lock().unwrap().push(ctx.status);
        });
    let client = app.test_client();
    let response = client.get("/missing").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.text().unwrap(), "custom-503");
    assert_eq!(*seen.lock().unwrap(), [StatusCode::SERVICE_UNAVAILABLE]);
}

#[tokio::test]
async fn status_handlers_cover_panics_and_timeouts_and_fail_safely() {
    let mut app = App::new(())
        .with_status_handler(
            StatusCode::INTERNAL_SERVER_ERROR,
            |ctx: StatusContext<()>| async move {
                Response::full(
                    StatusCode::SERVICE_UNAVAILABLE,
                    format!("handled-panic:{}", ctx.path()),
                )
            },
        )
        .with_status_handler(
            StatusCode::GATEWAY_TIMEOUT,
            |_ctx: StatusContext<()>| async move {
                Response::full(StatusCode::SERVICE_UNAVAILABLE, "handled-timeout")
            },
        );
    app.get("/panic").input::<()>().handle(panicking).unwrap();
    let client = app.test_client();
    let response = client.get("/panic").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.text().unwrap(), "handled-panic:/panic");

    let mut app = App::new(())
        .with_handler_timeout(Duration::from_millis(10))
        .with_status_handler(
            StatusCode::GATEWAY_TIMEOUT,
            |_ctx: StatusContext<()>| async move {
                Response::full(StatusCode::SERVICE_UNAVAILABLE, "handled-timeout")
            },
        );
    app.get("/slow").input::<()>().handle(slow).unwrap();
    let client = app.test_client();
    let response = client.get("/slow").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.text().unwrap(), "handled-timeout");

    let app = App::new(()).with_status_handler(StatusCode::NOT_FOUND, panicking_status);
    let client = app.test_client();
    let response = client.get("/missing").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
}
