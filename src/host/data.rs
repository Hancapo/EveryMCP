use super::{
    MAX_COLLECTION_ENTRIES, MAX_QUERY_POINTERS, io_error, optional_str, optional_u64, required_str,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::Path;

const MAX_SOURCE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_RESULT_BYTES: usize = 1024 * 1024;
const RESULT_TOO_LARGE: &str = "Result exceeds 1 MiB; select a narrower pointer.";

pub fn execute(name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "structured_data_query" => query(args),
        "structured_data_diff" => diff(args),
        _ => Err(format!("Unknown data tool '{name}'.")),
    }
}

pub(super) fn read_text(path: &Path) -> Result<String, String> {
    let metadata = std::fs::metadata(path).map_err(|e| io_error("Cannot inspect input file", e))?;
    if !metadata.is_file() {
        return Err("Input path must be a file.".into());
    }
    if metadata.len() > MAX_SOURCE_BYTES {
        return Err("Input file exceeds 8 MiB.".into());
    }
    std::fs::read_to_string(path).map_err(|e| io_error("Cannot read UTF-8 input file", e))
}

pub(super) fn load(path: &Path, format: Option<&str>) -> Result<(String, Value), String> {
    let format = match format {
        Some(value) => value.to_ascii_lowercase(),
        None => match path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "json" => "json",
            "toml" => "toml",
            "yaml" | "yml" => "yaml",
            "xml" | "csproj" | "props" => "xml",
            "csv" => "csv",
            _ => return Err("Cannot infer format; pass 'format'.".into()),
        }
        .to_owned(),
    };
    let source = read_text(path)?;
    let value = match format.as_str() {
        "json" => crate::json_value::parse(&source)?,
        "toml" => serde_json::to_value(
            toml::from_str::<toml::Value>(&source).map_err(|e| io_error("Invalid TOML", e))?,
        )
        .map_err(|e| io_error("Cannot represent TOML as JSON", e))?,
        "yaml" => serde_json::to_value(
            serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&source)
                .map_err(|e| io_error("Invalid YAML", e))?,
        )
        .map_err(|e| io_error("Cannot represent YAML as JSON", e))?,
        "xml" => parse_xml(&source)?,
        "csv" => parse_csv(&source)?,
        _ => return Err("'format' must be json, toml, yaml, xml or csv.".into()),
    };
    Ok((format, value))
}

fn parse_xml(source: &str) -> Result<Value, String> {
    let document = roxmltree::Document::parse(source).map_err(|e| io_error("Invalid XML", e))?;
    fn element(node: roxmltree::Node<'_, '_>, depth: usize) -> Result<Value, String> {
        if depth > 128 {
            return Err("XML nesting exceeds 128 levels.".into());
        }
        let mut object = Map::new();
        for attr in node.attributes() {
            object.insert(format!("@{}", attr.name()), json!(attr.value()));
        }
        let mut child_names = BTreeSet::new();
        for child in node.children().filter(|child| child.is_element()) {
            let name = child.tag_name().name().to_owned();
            let value = element(child, depth + 1)?;
            if child_names.contains(&name) {
                let current = object.get_mut(&name).ok_or("XML child grouping failed.")?;
                if let Some(array) = current.as_array_mut() {
                    array.push(value);
                } else {
                    *current = json!([current.clone(), value]);
                }
            } else {
                object.insert(name.clone(), value);
                child_names.insert(name);
            }
        }
        let text = node
            .children()
            .filter(|child| child.is_text())
            .filter_map(|child| child.text())
            .collect::<String>();
        let text = text.trim();
        if object.is_empty() {
            return Ok(json!(text));
        }
        if !text.is_empty() {
            object.insert("#text".into(), json!(text));
        }
        Ok(Value::Object(object))
    }
    let root = document.root_element();
    Ok(json!({root.tag_name().name():element(root, 0)?}))
}

fn parse_csv(source: &str) -> Result<Value, String> {
    let mut reader = csv::ReaderBuilder::new().from_reader(source.as_bytes());
    let headers = reader
        .headers()
        .map_err(|e| io_error("Invalid CSV header", e))?
        .clone();
    if headers.len() > 256 {
        return Err("CSV has more than 256 columns.".into());
    }
    let mut unique = BTreeSet::new();
    if headers.iter().any(|name| !unique.insert(name)) {
        return Err("CSV headers must be unique.".into());
    }
    let mut rows = Vec::new();
    for record in reader.records() {
        if rows.len() >= MAX_COLLECTION_ENTRIES {
            return Err(format!("CSV has more than {MAX_COLLECTION_ENTRIES} rows."));
        }
        let record = record.map_err(|e| io_error("Invalid CSV row", e))?;
        let row: Map<String, Value> = headers
            .iter()
            .zip(record.iter())
            .map(|(key, value)| (key.to_owned(), json!(value)))
            .collect();
        rows.push(Value::Object(row));
    }
    Ok(Value::Array(rows))
}

fn pointer_error(pointer: &str) -> String {
    if pointer.starts_with('/') {
        format!("Pointer '{pointer}' was not found.")
    } else {
        "'pointer' must be empty or start with '/'.".into()
    }
}

fn selected<'a>(value: &'a Value, pointer: &str) -> Result<&'a Value, String> {
    value.pointer(pointer).ok_or_else(|| pointer_error(pointer))
}

fn bounded(value: Value) -> Result<Value, String> {
    crate::json_value::encoded_size(&value, MAX_RESULT_BYTES).ok_or(RESULT_TOO_LARGE)?;
    Ok(value)
}

fn query(args: &Value) -> Result<Value, String> {
    let path = Path::new(required_str(args, "path")?);
    let (format, mut document) = load(path, optional_str(args, "format")?)?;
    if let Some(pointers) = args.get("pointers") {
        if args.get("pointer").is_some() {
            return Err("Pass either 'pointer' or 'pointers'.".into());
        }
        let paths = pointers
            .as_array()
            .filter(|p| (1..=MAX_QUERY_POINTERS).contains(&p.len()))
            .ok_or_else(|| {
                format!("'pointers' must contain 1 to {MAX_QUERY_POINTERS} JSON Pointers.")
            })?;
        let mut remaining = MAX_RESULT_BYTES;
        let mut values = Vec::with_capacity(paths.len());
        for (index, pointer) in paths.iter().enumerate() {
            let pointer = pointer
                .as_str()
                .ok_or("'pointers' must contain only strings.")?;
            let value =
                selected(&document, pointer).map_err(|e| format!("pointers[{index}]: {e}"))?;
            // Check before cloning. Repeated pointers can select the same large subtree.
            remaining -=
                crate::json_value::encoded_size(value, remaining).ok_or(RESULT_TOO_LARGE)?;
            values.push(value.clone());
        }
        let mut output = json!({"path":path,"format":format,"pointers":pointers});
        output["value"] = Value::Array(values);
        return bounded(output);
    }
    let pointer = optional_str(args, "pointer")?.unwrap_or("");
    let mut output = json!({"path":path,"format":format,"pointer":pointer});
    output["value"] = document
        .pointer_mut(pointer)
        .ok_or_else(|| pointer_error(pointer))?
        .take();
    bounded(output)
}

fn escaped(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

fn collect_changes(
    left: &Value,
    right: &Value,
    path: &str,
    depth: usize,
    changes: &mut Vec<Value>,
    total: &mut usize,
    limit: usize,
) -> Result<(), String> {
    if depth > 128 {
        return Err("Document nesting exceeds 128 levels.".into());
    }
    if left == right {
        return Ok(());
    }
    match (left, right) {
        (Value::Object(a), Value::Object(b)) => {
            let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
            for key in keys {
                let child_path = format!("{path}/{}", escaped(key));
                match (a.get(key), b.get(key)) {
                    (Some(av), Some(bv)) => {
                        collect_changes(av, bv, &child_path, depth + 1, changes, total, limit)?
                    }
                    (Some(av), None) => push_change(
                        changes,
                        total,
                        limit,
                        json!({"path":child_path,"kind":"removed","left":av}),
                    ),
                    (None, Some(bv)) => push_change(
                        changes,
                        total,
                        limit,
                        json!({"path":child_path,"kind":"added","right":bv}),
                    ),
                    _ => {}
                }
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            for index in 0..a.len().max(b.len()) {
                let child_path = format!("{path}/{index}");
                match (a.get(index), b.get(index)) {
                    (Some(av), Some(bv)) => {
                        collect_changes(av, bv, &child_path, depth + 1, changes, total, limit)?
                    }
                    (Some(av), None) => push_change(
                        changes,
                        total,
                        limit,
                        json!({"path":child_path,"kind":"removed","left":av}),
                    ),
                    (None, Some(bv)) => push_change(
                        changes,
                        total,
                        limit,
                        json!({"path":child_path,"kind":"added","right":bv}),
                    ),
                    _ => {}
                }
            }
        }
        _ if !crate::json_value::equivalent(left, right) => push_change(
            changes,
            total,
            limit,
            json!({"path":path,"kind":"changed","left":left,"right":right}),
        ),
        _ => {}
    }
    Ok(())
}

fn push_change(changes: &mut Vec<Value>, total: &mut usize, limit: usize, change: Value) {
    *total += 1;
    if changes.len() < limit {
        changes.push(change);
    }
}

fn diff(args: &Value) -> Result<Value, String> {
    let left_path = Path::new(required_str(args, "leftPath")?);
    let right_path = Path::new(required_str(args, "rightPath")?);
    let format = optional_str(args, "format")?;
    let (left_format, left) = load(left_path, format)?;
    let (right_format, right) = load(right_path, format)?;
    if left_format != right_format {
        return Err("Input formats differ; pass an explicit common 'format'.".into());
    }
    let pointer = optional_str(args, "pointer")?.unwrap_or("");
    let left = selected(&left, pointer)?;
    let right = selected(&right, pointer)?;
    let limit = optional_u64(args, "limit", 100, 1000)? as usize;
    let mut changes = Vec::new();
    let mut total = 0;
    collect_changes(left, right, pointer, 0, &mut changes, &mut total, limit)?;
    bounded(
        json!({"equal":total==0,"totalChanges":total,"limitReached":total>limit,"changes":changes,"pointer":pointer,"format":left_format}),
    )
}
