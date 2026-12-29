use keldstone::{Input, JsonSchema};

#[derive(serde::Deserialize, JsonSchema)]
struct Item {
    name: String,
}

#[derive(serde::Deserialize, Input)]
struct Page<T> {
    #[input(query)]
    limit: u32,
    #[input(body)]
    body: T,
}

fn main() {
    let _ = Page::<Item>::contract();
}
