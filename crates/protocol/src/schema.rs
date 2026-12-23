use schemars::generate::{SchemaGenerator, SchemaSettings};
use schemars::{JsonSchema, Schema, json_schema};
use serde_json::{Map, Value};
use std::borrow::Cow;

use crate::*;

/// Describes a `jiff::Timestamp`, which `schemars` does not know by itself. It can go once
/// `schemars` supports `jiff` 1.
pub(crate) struct DateTime;

impl JsonSchema for DateTime {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "DateTime".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "string", "format": "date-time" })
    }
}

macro_rules! register {
    ($generator:expr, $($ty:ty),* $(,)?) => {
        $(let _ = $generator.subschema_for::<$ty>();)*
    };
}

fn generator(definitions_path: &str) -> SchemaGenerator {
    let path = definitions_path.to_string();
    SchemaSettings::draft2020_12()
        .for_serialize()
        .with(|s| s.definitions_path = path.into())
        .into_generator()
}

/// Schemas for everything Seebeck sends, for one document that keeps them at
/// `definitions_path` (`/$defs` or `/components/schemas`). References point at
/// that path, so they resolve from anywhere in the document.
pub fn wire_definitions(definitions_path: &str) -> Map<String, Value> {
    let mut g = generator(definitions_path);
    register!(
        g,
        AlertList,
        AuthStatus,
        CompareHostsResult,
        DiskList,
        FleetOverview,
        FleetSummary,
        GpuList,
        HostAlarmOverride,
        HostDetail,
        HostInspection,
        HostList,
        MetricHistoryResponse,
        MonitorHealth,
        MonitorSettingsView,
        NodeHealth,
        NodeSnapshot,
        NodeSummary,
        ProbeNodeResponse,
        SensorSearchResult,
        SilenceList,
        UserList,
        DoctorReport,
        CliError,
    );
    g.take_definitions(true)
}

/// Schemas for request bodies.
pub fn request_definitions(definitions_path: &str) -> Map<String, Value> {
    let path = definitions_path.to_string();
    let mut g = SchemaSettings::draft2020_12()
        .with(|s| s.definitions_path = path.into())
        .into_generator();
    register!(
        g,
        AccessSettings,
        AlarmPolicy,
        AlarmPolicyOverride,
        BootstrapAdminRequest,
        ChangePasswordRequest,
        CreateSilenceRequest,
        CreateUserRequest,
        EmailSettingsUpdate,
        LoginRequest,
        NodeConfigUpsert,
        ProbeNodeRequest,
        TelegramSettingsUpdate,
        UpdateUserRequest,
    );
    g.take_definitions(true)
}

/// A self-contained schema for one type, for use as a whole document.
pub fn tool_schema<T: JsonSchema>() -> Value {
    generator("/$defs").into_root_schema_for::<T>().to_value()
}
