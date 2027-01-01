//! Framework-independent pieces of Keldstone.
//!
//! The router, typed input contracts, and RFC 9457 error model live here. The
//! engine and the public facade depend on this crate; this crate never depends
//! on a particular HTTP wire implementation.

pub mod contract;
pub mod input;
pub mod keys;
pub mod problem;
pub mod router;
pub mod text;

pub use contract::{
    BodyFormat, InputBody, InputContract, InputField, InputFile, JsonSchemaDocument,
    ResponseContract,
};
pub use input::{
    FromInput, Input, InputBound, InputConstraint, InputError, InputFieldConstraints, InputPart,
    InputSecurity, InputSecurityScheme, LengthConstraint, NumericConstraint, PathParams,
    QueryParams, RawInput, RequestFields, Scalar, ValueInConstraint, decode_json_body,
    decode_path_params, parse_query,
};
pub use keys::{KeyBuilder, hex_lower};
pub use problem::{ProblemDetails, ValidationErrors, ValidationIssue};
pub use router::{
    CaptureValues, PatternError, RouteConflict, RouteMatch, RoutePattern, RouteRenderError, Router,
    expand_allowed_methods,
};
pub use text::{truncate_utf8, truncate_utf8_str};
