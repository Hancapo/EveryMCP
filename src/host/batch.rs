use super::{dispatch, optional_bool, required_str};
use serde_json::{Map, Value, json};
use std::thread;

pub const MAX_CALLS: usize = 16;
const PARALLELISM: usize = 4;
const MAX_ITEM_BYTES: usize = 256 * 1024;

// This list controls both discovery and dispatch. Only independent local reads belong here.
pub const READS: &[(&str, &str)] = &[
    ("file_stat", "Kind and sizeBytes."),
    ("file_hash", "Digest string."),
    ("file_read_range", "Data and bytesRead."),
    ("file_tail", "Text, nextCursor and active warnings."),
    ("file_find", "Paths only, with pagination."),
    ("text_search", "Matches as [path,line,column,text]."),
    ("structured_data_query", "Selected JSON value only."),
    ("structured_data_diff", "Changes as [kind,path,left,right]."),
    (
        "diagnostics_parse",
        "Rows of [file,line,column,severity,code,message].",
    ),
    ("test_results_parse", "Counts and failing test names."),
    ("archive_inspect", "Entry names, pagination and warnings."),
];

pub fn read(name: &str, args: &Value, default_compact: bool) -> Result<Value, String> {
    if !READS.iter().any(|&(tool, _)| tool == name) {
        return Err(format!("'{name}' does not support compact or batch reads."));
    }
    let compact = optional_bool(args, "compact", default_compact)?;
    let output = dispatch(name, args)?;
    Ok(if compact {
        project(name, output)
    } else {
        output
    })
}

fn columns(rows: &mut Value, keys: &[&str]) {
    for row in rows.as_array_mut().unwrap() {
        *row = if let [key] = keys {
            row[*key].take()
        } else {
            Value::Array(keys.iter().map(|key| row[*key].take()).collect())
        };
    }
}

fn project(name: &str, mut output: Value) -> Value {
    // Project only the tool envelope. A selected value can itself contain any of these keys.
    let keep: &[&str] = match name {
        "file_hash" => return output["digest"].take(),
        "structured_data_query" => return output["value"].take(),
        "file_stat" => &["kind", "sizeBytes"],
        "file_read_range" => &["data", "bytesRead"],
        "file_tail" => &["text", "nextCursor"],
        "file_find" => {
            columns(&mut output["entries"], &["path"]);
            &["entries"]
        }
        "text_search" => {
            columns(&mut output["matches"], &["path", "line", "column", "text"]);
            &["matches"]
        }
        "structured_data_diff" => {
            columns(&mut output["changes"], &["kind", "path", "left", "right"]);
            &["changes", "totalChanges"]
        }
        "diagnostics_parse" => {
            columns(
                &mut output["diagnostics"],
                &["file", "line", "column", "severity", "code", "message"],
            );
            &["diagnostics", "totalMatched"]
        }
        "test_results_parse" => {
            columns(&mut output["failures"], &["name"]);
            &["total", "failed", "skipped", "failures"]
        }
        "archive_inspect" => {
            for flag in ["unsafePath", "encrypted"] {
                let names: Vec<_> = output["entries"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|entry| entry[flag] == true)
                    .map(|entry| entry["name"].clone())
                    .collect();
                if !names.is_empty() {
                    output[flag] = Value::Array(names);
                }
            }
            columns(&mut output["entries"], &["name"]);
            &["entries", "unsafePath", "encrypted"]
        }
        _ => unreachable!("unregistered compact read"),
    };
    output.as_object_mut().unwrap().retain(|key, value| {
        keep.contains(&key.as_str())
            || match key.as_str() {
                "limitReached" | "rotated" | "truncated" => value == true,
                "skippedFiles" | "unsafeEntryCount" => value != 0,
                "nextOffset" => !value.is_null(),
                _ => false,
            }
    });
    output
}

fn run_one(call: &Value, compact: bool) -> Result<Value, String> {
    let tool = required_str(call, "tool")?;
    let args = call
        .get("args")
        .filter(|a| a.is_object())
        .ok_or("'args' must be an object.")?;
    let value = read(tool, args, compact)?;
    if value.to_string().len() > MAX_ITEM_BYTES {
        return Err("Result exceeds 256 KiB. Narrow this read or call it individually.".into());
    }
    Ok(value)
}

pub fn execute(args: &Value) -> Result<Value, String> {
    let calls = args
        .get("calls")
        .and_then(Value::as_array)
        .filter(|calls| (1..=MAX_CALLS).contains(&calls.len()))
        .ok_or_else(|| format!("'calls' must contain 1 to {MAX_CALLS} reads."))?;
    let compact = optional_bool(args, "compact", true)?;
    let mut results = Vec::with_capacity(calls.len());
    let mut errors = Map::new();
    for group in calls.chunks(PARALLELISM) {
        thread::scope(|scope| {
            let jobs: Vec<_> = group
                .iter()
                .map(|call| {
                    thread::Builder::new().spawn_scoped(scope, move || run_one(call, compact))
                })
                .collect();
            // Join in input order. A valid query can return null, so keep errors separate.
            for job in jobs {
                let result = job.map_err(|e| e.to_string()).and_then(|handle| {
                    handle
                        .join()
                        .map_err(|_| "Read worker failed.".to_owned())?
                });
                results.push(match result {
                    Ok(value) => value,
                    Err(message) => {
                        errors.insert(results.len().to_string(), Value::String(message));
                        Value::Null
                    }
                });
            }
        });
    }
    let mut output = json!({});
    output["results"] = Value::Array(results);
    if !errors.is_empty() {
        output["errors"] = Value::Object(errors);
    }
    Ok(output)
}
