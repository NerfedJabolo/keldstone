#![cfg(feature = "testing")]

use std::sync::{Arc, Mutex};

use http::StatusCode;
use keldstone::testing::TestClient;
use keldstone::{
    App, Ctx, Middleware, NextHttp, RequestContext, Response, ResponseFuture, RouteError, Text,
};

struct Mark {
    label: &'static str,
    log: Arc<Mutex<Vec<&'static str>>>,
}

impl Middleware<()> for Mark {
    fn call<'a>(
        &'a self,
        ctx: RequestContext<'a, ()>,
        next: NextHttp<'a, ()>,
    ) -> ResponseFuture<'a> {
        self.log.lock().unwrap().push(self.label);
        Box::pin(async move { next.run(ctx).await })
    }
}

struct Reject;

impl Middleware<()> for Reject {
    fn call<'a>(
        &'a self,
        _ctx: RequestContext<'a, ()>,
        _next: NextHttp<'a, ()>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move { Response::full(StatusCode::UNAUTHORIZED, b"blocked".to_vec()) })
    }
}

async fn ok(_ctx: Ctx<(), ()>) -> Text<&'static str> {
    Text("ok")
}

fn app(log: Arc<Mutex<Vec<&'static str>>>) -> App<()> {
    let mut app = App::new(()).layer(Mark {
        label: "app",
        log: Arc::clone(&log),
    });
    app.group("/api", |group| -> Result<(), RouteError> {
        group.layer(Mark {
            label: "group",
            log: Arc::clone(&log),
        });
        group
            .get("/with")
            .middleware(Mark {
                label: "route",
                log: Arc::clone(&log),
            })
            .input::<()>()
            .handle(ok)?;
        group.get("/without").input::<()>().handle(ok)?;
        group
            .get("/blocked")
            .middleware(Reject)
            .input::<()>()
            .handle(ok)?;
        Ok(())
    })
    .unwrap();
    app
}

#[tokio::test]
async fn route_middleware_runs_after_group_layers_and_only_for_that_route() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let client = TestClient::new(app(Arc::clone(&log)));

    let response = client.get("/api/with").send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(*log.lock().unwrap(), vec!["app", "group", "route"]);

    log.lock().unwrap().clear();
    let response = client.get("/api/without").send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(*log.lock().unwrap(), vec!["app", "group"]);
}

#[tokio::test]
async fn route_middleware_can_short_circuit_before_input_extraction() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let client = TestClient::new(app(Arc::clone(&log)));
    let response = client.get("/api/blocked").send().await.unwrap();
    assert_eq!(response.status(), 401);
    assert_eq!(*log.lock().unwrap(), vec!["app", "group"]);
}
