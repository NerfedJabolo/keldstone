use keldstone::{Input, JsonSchema};
use serde::Deserialize;

#[derive(Debug, Deserialize, JsonSchema)]
#[allow(dead_code)]
struct Item {
    name: String,
}

#[derive(Deserialize, Input)]
#[allow(dead_code)]
struct Paginated<T> {
    #[input(query)]
    limit: u32,
    #[input(body)]
    body: T,
}

mod facade {
    pub use keldstone::*;
}

#[derive(Deserialize, facade::Input)]
#[allow(dead_code)]
#[input(crate = "crate::facade")]
struct CustomWrapper<T> {
    #[input(query)]
    limit: u32,
    #[input(body)]
    value: T,
}

#[test]
fn generic_input_and_crate_override_compile() {
    let contract = Paginated::<Item>::contract().expect("generic contract");
    assert_eq!(contract.query.len(), 1);
    assert!(contract.body.is_some());

    let contract = CustomWrapper::<Item>::contract().expect("custom crate contract");
    assert_eq!(contract.query.len(), 1);
    assert!(contract.body.is_some());
}
