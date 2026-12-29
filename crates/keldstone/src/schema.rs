//! JSON Schema metadata generation for contract types.

use keldstone_core::JsonSchemaDocument;

pub use schemars::JsonSchema;

/// Generate the schemars JSON Schema document for a Rust type.
///
/// This is used by the `Input` derive and schema-bearing response wrappers. The
/// document is lowered into the narrow client manifest schema when a contract
/// manifest is exported.
pub fn document_for<T: JsonSchema>() -> JsonSchemaDocument {
    let schema = schemars::schema_for!(T);
    JsonSchemaDocument(
        serde_json::to_value(schema).expect("schemars schema must serialize as JSON"),
    )
}
