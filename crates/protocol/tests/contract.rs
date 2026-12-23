use seebeck_protocol::{
    AlertState, GpuMetrics, GpuPowerState, GpuVendor, NodeSnapshot, UserRole, parse_name,
    wire_definitions,
};

fn unresolved_refs(doc: &serde_json::Value) -> Vec<String> {
    fn walk(v: &serde_json::Value, doc: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(m) => {
                if let Some(r) = m.get("$ref").and_then(|r| r.as_str()) {
                    let ok = r
                        .strip_prefix('#')
                        .is_some_and(|p| doc.pointer(p).is_some());
                    if !ok {
                        out.push(r.to_string());
                    }
                }
                m.values().for_each(|x| walk(x, doc, out));
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, doc, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(doc, doc, &mut out);
    out
}

#[test]
fn every_reference_in_the_wire_definitions_resolves() {
    for (path, doc) in [
        (
            "/$defs",
            serde_json::json!({ "$defs": wire_definitions("/$defs") }),
        ),
        (
            "/components/schemas",
            serde_json::json!({ "components": { "schemas": wire_definitions("/components/schemas") } }),
        ),
    ] {
        assert_eq!(unresolved_refs(&doc), Vec::<String>::new(), "at {path}");
        let defs = doc.pointer(path).unwrap().as_object().unwrap();
        for name in ["FleetSummary", "NodeSnapshot", "HostDetail", "AlertList"] {
            assert!(defs.contains_key(name), "{name} missing at {path}");
        }
    }
}

fn gpu(uuid: Option<&str>, pci: Option<&str>) -> GpuMetrics {
    GpuMetrics {
        index: 3,
        vendor: GpuVendor::Nvidia,
        model: "Test".into(),
        uuid: uuid.map(Into::into),
        pci_bus_id: pci.map(Into::into),
        power_state: GpuPowerState::Active,
        temp_c: None,
        hotspot_temp_c: None,
        memory_temp_c: None,
        util_pct: None,
        vram_used_bytes: None,
        vram_total_bytes: None,
        vram_pct: None,
        power_watts: None,
        fan_pct: None,
    }
}

#[test]
fn gpu_identity_prefers_uuid_then_pci_address_then_position() {
    assert_eq!(
        gpu(Some("GPU-1"), Some("0000:01:00.0")).stable_id(),
        "GPU-1"
    );
    assert_eq!(
        gpu(None, Some("0000:01:00.0")).stable_id(),
        "pci:0000:01:00.0"
    );
    assert_eq!(gpu(None, None).stable_id(), "index:3");
}

#[test]
fn a_snapshot_from_a_v0_1_0_node_is_still_readable() {
    let raw = include_str!("fixtures/snapshot_v0.1.0.json");
    let snap: NodeSnapshot = serde_json::from_str(raw).unwrap();
    assert!(snap.unsupported.is_empty());
    assert_eq!(snap.sample_interval_sec, None);
}

#[test]
fn unknown_names_are_errors_that_list_the_choices() {
    assert_eq!(parse_name::<GpuVendor>("NVIDIA"), Ok(GpuVendor::Nvidia));
    assert_eq!(parse_name::<UserRole>("admin"), Ok(UserRole::Admin));
    assert_eq!(parse_name::<AlertState>("firing"), Ok(AlertState::Firing));
    let err = parse_name::<UserRole>("amdin").unwrap_err();
    assert!(err.contains("amdin") && err.contains("viewer"), "{err}");
}

#[test]
fn every_time_is_described_as_a_date_time() {
    fn walk(name: &str, v: &serde_json::Value, times: &mut usize) {
        if let Some(properties) = v.get("properties").and_then(|p| p.as_object()) {
            for (key, schema) in properties {
                if key.ends_with("_at") || key == "since" || key == "ts" {
                    assert_eq!(schema["format"], "date-time", "{name}.{key}: {schema}");
                    let kind = schema["type"].to_string();
                    assert!(kind.contains("string"), "{name}.{key}: {schema}");
                    *times += 1;
                }
            }
        }
        match v {
            serde_json::Value::Object(m) => m.iter().for_each(|(k, x)| walk(k, x, times)),
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(name, x, times)),
            _ => {}
        }
    }
    let mut times = 0;
    walk("", &wire_definitions("/$defs").into(), &mut times);
    assert!(times >= 20, "{times}");
}
