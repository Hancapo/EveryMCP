mod archive;
pub(crate) mod batch;
mod binary_inspect;
mod binary_tools;
mod carve;
mod codec;
mod data;
mod dependencies;
mod desktop;
mod directory_tools;
mod file_extra;
mod files;
mod hardware;
mod image_compare;
mod inspect;
mod json_edit;
mod locks;
mod manifest;
mod minidump;
mod network;
mod object_inspect;
mod pe_extra;
mod performance;
mod process;
mod process_dump;
mod process_memory;
mod read;
mod reports;
mod shell;
mod wait;
mod windows;
mod windows_inspect;
mod workspace;

use serde_json::Value;

const MAX_COLLECTION_ENTRIES: usize = 100_000;
pub(crate) const MAX_QUERY_POINTERS: usize = 64;

pub fn execute(name: &str, args: &Value) -> Result<Value, String> {
    if name == "batch" {
        return batch::execute(args);
    }
    if name == "read" {
        return read::execute(args);
    }
    if args.get("compact").is_some() {
        return batch::read(name, args, false);
    }
    dispatch(name, args, false)
}

fn dispatch(name: &str, args: &Value, compact: bool) -> Result<Value, String> {
    match name {
        "process_start" | "process_run" | "process_get" | "process_list" | "process_tree"
        | "process_wait" | "process_output" | "process_input" | "process_stop" | "system_info" => {
            process::execute(name, args)
        }
        "wait_for" => wait::execute(args),
        "http_request" => network::request(args),
        "json_patch" => json_edit::patch(args),
        "image_compare" => image_compare::compare(args),
        "directory_size" | "file_duplicates" | "directory_sync" => {
            directory_tools::execute(name, args)
        }
        "process_connections" | "process_memory_map" => windows_inspect::execute(name, args),
        "minidump_inspect" => minidump::inspect(args),
        "binary_strings" | "binary_entropy" | "pe_dependencies" => {
            binary_tools::execute(name, args)
        }
        "http_download_file" => network::download_file(args),
        "network_probe" => network::probe(args),
        "dns_query" => network::dns_query(args),
        "executable_resolve" => inspect::executable_resolve(args),
        "performance_sample" => performance::sample(args),
        "file_find" | "text_search" | "file_stat" | "file_hash" | "file_read_range"
        | "file_write_atomic" | "file_copy_move" | "file_patch" | "directory_manifest" => {
            files::execute(name, args, compact)
        }
        "archive_create" | "archive_extract" => archive::execute(name, args),
        "archive_inspect" | "archive_extract_selected" | "archive_test" => {
            archive::execute(name, args)
        }
        "hardware_inventory" => hardware::inventory(),
        "file_tail"
        | "file_diff"
        | "file_trash"
        | "binary_pattern_search"
        | "image_inspect"
        | "text_transcode" => file_extra::execute(name, args, compact),
        "pe_inspect" => binary_inspect::pe_inspect(args),
        "binary_carve" => carve::carve(args),
        "pe_debug_info" | "pe_resources" | "pe_runtime_functions" => pe_extra::execute(name, args),
        "elf_inspect" | "macho_inspect" => object_inspect::execute(name, args),
        "data_transform" | "hash_dictionary_match" => codec::execute(name, args),
        "process_module_dump" => process_dump::dump(args),
        "process_memory_read" | "pointer_chain_resolve" | "process_pattern_scan" => {
            process_memory::execute(name, args)
        }
        "file_lock_holders" => locks::holders(args),
        "workspace_scan"
        | "repo_status_batch"
        | "command_pipeline"
        | "environment_snapshot"
        | "file_watch" => workspace::execute(name, args),
        "structured_data_query" | "structured_data_diff" => data::execute(name, args),
        "dependency_inventory" => dependencies::execute(args),
        "artifact_manifest" | "manifest_diff" => manifest::execute(name, args),
        "diagnostics_parse" | "test_results_parse" => reports::execute(name, args),
        "file_open" => shell::open(args),
        "window_list" | "screen_capture" | "clipboard_get" | "clipboard_set" => {
            desktop::execute(name, args)
        }
        "process_modules" | "port_owner" | "service_get" | "service_control" | "eventlog_query"
        | "registry_read" | "environment_get" | "powershell_run" | "file_signature"
        | "scheduled_task" | "eventlog_follow" | "acl_get" => windows::execute(name, args),
        _ => Err(format!("Unknown host tool '{name}'.")),
    }
}

fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("'{key}' must be a string."))
}

fn optional_str<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match args.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_str()
            .map(Some)
            .ok_or_else(|| format!("'{key}' must be a string.")),
    }
}

fn required_u64(args: &Value, key: &str) -> Result<u64, String> {
    args.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("'{key}' must be a nonnegative integer."))
}

fn optional_u64(args: &Value, key: &str, default: u64, max: u64) -> Result<u64, String> {
    let value = match args.get(key) {
        None => default,
        Some(_) => required_u64(args, key)?,
    };
    if value > max {
        return Err(format!("'{key}' must be at most {max}."));
    }
    Ok(value)
}

fn optional_bool(args: &Value, key: &str, default: bool) -> Result<bool, String> {
    match args.get(key) {
        None => Ok(default),
        Some(value) => value
            .as_bool()
            .ok_or_else(|| format!("'{key}' must be a boolean.")),
    }
}

fn string_array(args: &Value, key: &str, required: bool) -> Result<Vec<String>, String> {
    let Some(value) = args.get(key) else {
        return if required {
            Err(format!("'{key}' is required."))
        } else {
            Ok(Vec::new())
        };
    };
    let array = value
        .as_array()
        .ok_or_else(|| format!("'{key}' must be an array of strings."))?;
    if array.len() > 1024 {
        return Err(format!("'{key}' may contain at most 1024 strings."));
    }
    array
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("'{key}' must contain only strings."))
        })
        .collect()
}

fn io_error(context: &str, error: impl std::fmt::Display) -> String {
    format!("{context}: {error}")
}
