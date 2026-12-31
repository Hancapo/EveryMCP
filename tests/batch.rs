mod common;

use common::{call, response};
use serde_json::json;
use std::fs::{self, File};
use zip::{ZipWriter, write::SimpleFileOptions};

#[test]
fn compact_reads_are_opt_in_and_batch_overrides_are_local() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("log.txt");
    fs::write(&path, "one\ntwo\n").unwrap();
    let full = call("file_stat", json!({"path":path}));
    assert!(full.get("modifiedUnixMs").is_some());
    assert_eq!(
        full,
        call("file_stat", json!({"path":path,"compact":false}))
    );
    let small = json!({"kind":"file","sizeBytes":8});
    assert_eq!(
        small,
        call("file_stat", json!({"path":path,"compact":true}))
    );
    let digest = call("file_hash", json!({"path":path}))["digest"].clone();
    let mixed = call(
        "batch",
        json!({"compact":false, "calls":[
            {"tool":"file_stat","args":{"path":path}},
            {"tool":"file_hash","args":{"path":path,"compact":true}}
        ]}),
    );
    assert_eq!(mixed, json!({"results":[full,digest]}));
    let batch = call(
        "batch",
        json!({"calls":[
            {"tool":"file_stat","args":{"path":path}},
            {"tool":"file_read_range","args":{"path":path,"offset":4,"length":3}},
            {"tool":"file_stat","args":{"path":path,"compact":false}},
            {"tool":"file_tail","args":{"path":path,"cursor":0,"maxBytes":5}},
            {"tool":"file_tail","args":{"path":path,"cursor":12,"lines":1}}
        ]}),
    );
    assert_eq!(
        batch,
        json!({"results":[
            small, {"data":"two","bytesRead":3}, full,
            {"text":"two","nextCursor":8,"truncated":true},
            {"text":"two","nextCursor":8,"rotated":true}
        ]})
    );
}

#[test]
fn errors_cannot_be_confused_with_null_values_or_execute_writes() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("values.json");
    let source = r#"{"value":null,"limitReached":false,"huge":18446744073709551616}"#;
    fs::write(&path, source).unwrap();
    let output = call(
        "batch",
        json!({"calls":[
            {"tool":"structured_data_query","args":{"path":path,"pointer":"/value"}},
            {"tool":"structured_data_query","args":{"path":path,"pointer":"/missing"}},
            {"tool":"batch","args":{"calls":[]}},
            {"tool":"file_write_atomic","args":{"path":path,"content":"broken","overwrite":true,"compact":false}},
            {"tool":"structured_data_query","args":{"path":path}},
            {"tool":"file_stat","args":{"path":path,"compact":1}},
            {"tool":"file_stat","args":"invalid"},
            {"tool":"unknown","args":{}}
        ]}),
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
    assert_eq!(output["results"].as_array().unwrap().len(), 8);
    assert!(output["results"][0].is_null());
    assert_eq!(
        output["results"][4],
        serde_json::from_str::<serde_json::Value>(source).unwrap()
    );
    let errors = output["errors"].as_object().unwrap();
    assert_eq!(errors.len(), 6);
    for index in [1, 2, 3, 5, 6, 7] {
        assert!(output["results"][index].is_null());
        assert!(errors[&index.to_string()].is_string());
    }
}

#[test]
fn compact_collections_preserve_limits_and_warnings() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let first = root.join("a.txt");
    fs::write(&first, "line\nfound it\n").unwrap();
    fs::write(root.join("b.txt"), [0xff]).unwrap();
    let files = call("file_find", json!({"root":root,"limit":1,"compact":true}));
    assert_eq!(
        files,
        json!({"entries":[first],"limitReached":true,"nextOffset":1})
    );
    let hits = call(
        "text_search",
        json!({"root":root,"pattern":"it","compact":true}),
    );
    assert_eq!(
        hits,
        json!({"matches":[[first,2,7,"found it"]],"skippedFiles":1})
    );
    let archive = root.join("example.zip");
    let mut writer = ZipWriter::new(File::create(&archive).unwrap());
    for name in ["safe.txt", "../unsafe"] {
        writer
            .start_file(name, SimpleFileOptions::default())
            .unwrap();
    }
    writer.finish().unwrap();
    let page = call(
        "archive_inspect",
        json!({"archive":archive,"compact":true,"limit":1}),
    );
    assert_eq!(
        page,
        json!({"entries":["safe.txt"],"nextOffset":1,"truncated":true,"unsafeEntryCount":1})
    );
    let page = call(
        "archive_inspect",
        json!({"archive":archive,"compact":true,"offset":1}),
    );
    assert_eq!(
        page,
        json!({"entries":["../unsafe"],"unsafePath":["../unsafe"],"unsafeEntryCount":1})
    );
}

#[test]
fn compact_rows_keep_change_kinds_and_multiline_diagnostics() {
    let temp = tempfile::tempdir().unwrap();
    let left = temp.path().join("before.json");
    let right = temp.path().join("after.json");
    fs::write(&left, r#"{"a":null,"b":1}"#).unwrap();
    fs::write(&right, r#"{"b":2,"c":null}"#).unwrap();
    let report = temp.path().join("suite.tap");
    fs::write(&report, "ok 1 - pass\nnot ok 2 - fail\nnot ok 3 - other\n").unwrap();
    let output = call(
        "batch",
        json!({"calls":[
            {"tool":"structured_data_diff","args":{"leftPath":left,"rightPath":right}},
            {"tool":"diagnostics_parse","args":{"text":"error[E123]: bad\n  --> lib.rs:2:3\nwarning: more","limit":1}},
            {"tool":"test_results_parse","args":{"path":report,"limit":1}}
        ]}),
    );
    assert_eq!(
        output,
        json!({"results":[
            {"changes":[["removed","/a",null,null],["changed","/b",1,2],["added","/c",null,null]],"totalChanges":3},
            {"diagnostics":[["lib.rs",2,3,"error","E123","bad"]],"totalMatched":2,"limitReached":true},
            {"failures":["fail"],"total":3,"skipped":0,"failed":2,"limitReached":true}
        ]})
    );
}

#[test]
fn bounds_apply_before_returning_large_results() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("large.txt");
    fs::write(&path, vec![b'x'; 262144]).unwrap();
    let stat = json!({"tool":"file_stat","args":{"path":path}});
    for args in [
        json!({}),
        json!({"calls":[]}),
        json!({"calls":vec![&stat;17]}),
        json!({"calls":[stat],"compact":"yes"}),
    ] {
        assert_eq!(response("batch", args)["result"]["isError"], true);
    }
    let mut calls = vec![stat; 16];
    calls[0] = json!({"tool":"file_read_range","args":{"path":path,"offset":0,"length":262144}});
    let output = call("batch", json!({"calls":calls}));
    assert!(output["errors"]["0"].as_str().unwrap().contains("256 KiB"));
    assert!(output["results"][0].is_null());
    assert_eq!(output["results"][15]["sizeBytes"], 262144);
}
