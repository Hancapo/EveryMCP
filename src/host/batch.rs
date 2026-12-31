use super::{dispatch, optional_bool, required_str};
use serde_json::{Map, Value, json};
use std::sync::Mutex;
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
    (
        "file_diff",
        "Changes as [line or byte offset,left,right], no hashes.",
    ),
    (
        "directory_manifest",
        "Rows of [path,kind,sizeBytes] plus SHA-256 when requested.",
    ),
    ("directory_size", "Totals and [path,sizeBytes] rankings."),
    ("workspace_scan", "Projects as [path,git,manifests]."),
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
    let output = dispatch(name, args, compact)?;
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
        "file_diff" => &["mode", "equal", "changeCount", "changes"],
        "file_find" => &["entries"],
        "text_search" => &["matches"],
        "directory_manifest" => &["fileCount", "directoryCount", "totalBytes", "entries"],
        "directory_size" => {
            for key in ["largestFiles", "largestDirectories"] {
                columns(&mut output[key], &["path", "sizeBytes"]);
            }
            &[
                "fileCount",
                "directoryCount",
                "totalBytes",
                "largestFiles",
                "largestDirectories",
            ]
        }
        "workspace_scan" => {
            columns(&mut output["projects"], &["path", "git", "manifests"]);
            &["projects", "totalMatched"]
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
            &["entries"]
        }
        _ => unreachable!("unregistered compact read"),
    };
    output
        .as_object_mut()
        .unwrap()
        .retain(|key, value| keep.contains(&key.as_str()) || is_notice(key, value));
    output
}

pub(super) fn is_notice(key: &str, value: &Value) -> bool {
    match key {
        "limitReached" | "rotated" | "truncated" => value == true,
        "skippedFiles" | "unsafeEntryCount" => value != 0,
        "nextOffset" => !value.is_null(),
        "unsafePath" | "encrypted" => value.is_array(),
        _ => false,
    }
}

pub(super) fn bounded(value: Value) -> Result<Value, String> {
    if crate::json_value::encoded_size(&value, MAX_ITEM_BYTES).is_none() {
        return Err("Result exceeds 256 KiB. Narrow this read or call it individually.".into());
    }
    Ok(value)
}

pub fn execute(args: &Value) -> Result<Value, String> {
    let compact = optional_bool(args, "compact", true)?;
    run(&args["calls"], "calls", |call| {
        let tool = required_str(call, "tool")?;
        let args = call
            .get("args")
            .filter(|a| a.is_object())
            .ok_or("'args' must be an object.")?;
        read(tool, args, compact)
    })
}

pub(super) fn run(
    items: &Value,
    key: &str,
    run_one: impl Fn(&Value) -> Result<Value, String> + Sync + std::panic::RefUnwindSafe,
) -> Result<Value, String> {
    let calls = items
        .as_array()
        .filter(|calls| (1..=MAX_CALLS).contains(&calls.len()))
        .ok_or_else(|| format!("'{key}' must contain 1 to {MAX_CALLS} reads."))?;
    // Each worker owns its output slot while reading. Only taking the next job needs a lock.
    let mut slots = vec![Ok(Value::Null); calls.len()];
    let jobs = Mutex::new(calls.iter().zip(&mut slots));
    let worker = || loop {
        let next = jobs.lock().unwrap().next();
        let Some((call, slot)) = next else { break };
        *slot = std::panic::catch_unwind(|| run_one(call).and_then(bounded))
            .unwrap_or_else(|_| Err("Read worker failed.".into()));
    };
    thread::scope(|scope| {
        for _ in 1..calls.len().min(PARALLELISM) {
            if thread::Builder::new().spawn_scoped(scope, worker).is_err() {
                break;
            }
        }
        worker();
    });

    // A valid query can return null, so keep errors separate.
    let mut errors = Map::new();
    let results = slots
        .into_iter()
        .enumerate()
        .map(|(index, result)| {
            result.unwrap_or_else(|message| {
                errors.insert(index.to_string(), Value::String(message));
                Value::Null
            })
        })
        .collect();
    let mut output = json!({});
    output["results"] = Value::Array(results);
    if !errors.is_empty() {
        output["errors"] = Value::Object(errors);
    }
    Ok(output)
}
