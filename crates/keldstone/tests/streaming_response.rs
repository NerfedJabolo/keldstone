#![cfg(all(feature = "testing", feature = "streaming-response"))]

use std::io;

use futures_util::stream;
use keldstone::testing::TestClient;
use keldstone::{App, CsvResponse, Ctx, JsonSchema, NdjsonResponse};
use serde::Serialize;

#[derive(Serialize, JsonSchema)]
struct Row {
    id: u32,
    label: String,
}

async fn ndjson(_ctx: Ctx<(), ()>) -> NdjsonResponse<Row, io::Error> {
    NdjsonResponse::new(stream::iter([
        Ok(Row {
            id: 1,
            label: "one".to_owned(),
        }),
        Ok(Row {
            id: 2,
            label: "two".to_owned(),
        }),
    ]))
}

async fn csv(_ctx: Ctx<(), ()>) -> CsvResponse<Row, io::Error> {
    CsvResponse::new(
        ["id", "label"],
        stream::iter([Ok(Row {
            id: 1,
            label: "one, \"quoted\"".to_owned(),
        })]),
    )
}

#[test]
fn csv_formula_neutralization_is_opt_in() {
    assert_eq!(keldstone::neutralize_csv_formula("=SUM(1,2)"), "'=SUM(1,2)");
    assert_eq!(keldstone::neutralize_csv_formula("+1"), "'+1");
    assert_eq!(keldstone::neutralize_csv_formula("-1"), "'-1");
    assert_eq!(keldstone::neutralize_csv_formula("@cmd"), "'@cmd");
    assert_eq!(keldstone::neutralize_csv_formula("normal"), "normal");
}

#[tokio::test]
async fn ndjson_response_streams_one_object_per_line() {
    let mut app = App::new(());
    app.get("/rows")
        .input::<()>()
        .response_ndjson::<Row>()
        .handle(ndjson)
        .unwrap();
    let response = TestClient::new(app).get("/rows").send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.header("content-type").unwrap(),
        "application/x-ndjson"
    );
    assert_eq!(
        response.text().unwrap(),
        "{\"id\":1,\"label\":\"one\"}\n{\"id\":2,\"label\":\"two\"}\n"
    );
}

#[tokio::test]
async fn csv_response_serializes_header_and_quotes_fields() {
    let mut app = App::new(());
    app.get("/rows")
        .input::<()>()
        .response_bytes()
        .handle(csv)
        .unwrap();
    let response = TestClient::new(app).get("/rows").send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert!(
        response
            .header("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/csv")
    );
    assert_eq!(
        response.text().unwrap(),
        "id,label\n1,\"one, \"\"quoted\"\"\"\n"
    );
}
