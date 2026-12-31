use super::batch;
use serde_json::{Value, json};

pub fn execute(args: &Value) -> Result<Value, String> {
    let queries = &args["queries"];
    match queries.get(0) {
        Some(Value::String(_)) => query(queries).and_then(batch::bounded),
        Some(Value::Array(_)) => batch::run(queries, "queries", query),
        _ => Err("'queries' must be a read tuple or a nonempty list of read tuples.".into()),
    }
}

fn query(item: &Value) -> Result<Value, String> {
    let Some([Value::String(op), Value::String(path), params @ ..]) =
        item.as_array().map(Vec::as_slice)
    else {
        return Err("Expected [operation,path,...].".into());
    };
    // Only construct arguments for existing allowlisted reads. No command strings or writes.
    let (tool, args, field) = match (op.as_str(), params) {
        ("size", []) => ("file_stat", json!({"path":path}), Some("sizeBytes")),
        ("hash", []) => ("file_hash", json!({"path":path}), None),
        ("get", [pointer]) => (
            "structured_data_query",
            json!({"path":path,"pointer":pointer}),
            None,
        ),
        ("tail", [lines]) => (
            "file_tail",
            json!({"path":path,"lines":lines}),
            Some("text"),
        ),
        ("range", [offset, length]) => (
            "file_read_range",
            json!({"path":path,"offset":offset,"length":length}),
            None,
        ),
        ("find", [pattern]) => (
            "file_find",
            json!({"root":path,"pattern":pattern,"relative":true}),
            Some("entries"),
        ),
        ("search", [pattern]) => (
            "text_search",
            json!({"root":path,"pattern":pattern,"relative":true}),
            Some("matches"),
        ),
        ("diagnostics", []) => (
            "diagnostics_parse",
            json!({"path":path}),
            Some("diagnostics"),
        ),
        ("failures", []) => ("test_results_parse", json!({"path":path}), Some("failures")),
        ("zip", []) => ("archive_inspect", json!({"archive":path}), Some("entries")),
        ("diff", [right]) => (
            "file_diff",
            json!({"leftPath":path,"rightPath":right}),
            Some("changes"),
        ),
        ("changes", [right]) => (
            "structured_data_diff",
            json!({"leftPath":path,"rightPath":right}),
            Some("changes"),
        ),
        ("manifest", []) => ("directory_manifest", json!({"root":path}), None),
        ("usage", []) => ("directory_size", json!({"root":path}), None),
        ("projects", []) => ("workspace_scan", json!({"root":path}), Some("projects")),
        _ => return Err("Unknown read operation or incorrect argument count.".into()),
    };
    let mut output = batch::read(tool, &args, true)?;
    let Some(key) = field else {
        // A selected JSON value may itself contain any of the metadata keys below.
        return Ok(output);
    };
    // Keep the full compact envelope when the value alone would be misleading.
    if output
        .as_object()
        .is_some_and(|fields| fields.iter().any(|(k, v)| batch::is_notice(k, v)))
        || (op == "size" && output["kind"] != "file")
        || (op == "failures" && (output["skipped"] != 0 || output["total"] == 0))
    {
        return Ok(output);
    }
    output
        .get_mut(key)
        .map(Value::take)
        .ok_or_else(|| format!("Missing '{key}' in {tool} result."))
}
