pub mod alerts;
mod output;
pub mod policy;
mod schema;
pub mod settings;
pub mod summary;
pub mod telemetry;
pub mod users;

/// Version of the wire types in this crate. Nodes and monitors with different
/// versions still talk to each other: new fields are optional when read.
pub const SCHEMA_VERSION: u32 = 3;

pub use alerts::*;
pub use output::print_text;
pub use policy::*;
pub use schema::{request_definitions, tool_schema, wire_definitions};
pub use settings::*;
pub use summary::*;
pub use telemetry::*;
pub use users::*;

/// Parses a name such as `nvidia` or `firing` into its enum, ignoring case.
/// The error lists the valid names, so a typo cannot silently widen a filter.
pub fn parse_name<T: serde::de::DeserializeOwned>(name: &str) -> Result<T, String> {
    serde_json::from_value(serde_json::Value::String(name.trim().to_ascii_lowercase()))
        .map_err(|e| e.to_string())
}
