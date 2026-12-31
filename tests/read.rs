mod common;
use common::{call, response};
use serde_json::{Value, json};
use std::fs::{self, File};
use zip::{ZipWriter, write::SimpleFileOptions};

#[test]
fn one_query_returns_its_value_and_lists_keep_input_order() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let log = root.join("build.log");
    let before = root.join("before.json");
    let after = root.join("after.json");
    let tests = root.join("suite.tap");
    let archive = root.join("build.zip");
    fs::write(&log, "hello\nsrc.rs:4:1: error: broken\n").unwrap();
    fs::write(&before, r#"{"a":1}"#).unwrap();
    fs::write(&after, r#"{"a":2}"#).unwrap();
    fs::write(&tests, "ok 1 - first\nnot ok 2 - second\n").unwrap();
    let mut writer = ZipWriter::new(File::create(&archive).unwrap());
    writer
        .start_file("ok.txt", SimpleFileOptions::default())
        .unwrap();
    writer.finish().unwrap();

    let hash = call("file_hash", json!({"path":log,"compact":true}));
    let manifest = call("directory_manifest", json!({"root":root,"compact":true}));
    let usage = call("directory_size", json!({"root":root,"compact":true}));
    let queries = json!([
        ["size", before],
        ["hash", log],
        ["get", before, "/a"],
        ["tail", log, 1],
        ["range", log, 0, 5],
        ["find", root, "*.log"],
        ["search", log, "broken"],
        ["diagnostics", log],
        ["failures", tests],
        ["zip", archive],
        ["diff", before, after],
        ["changes", before, after],
        ["manifest", root],
        ["usage", root],
        ["projects", root]
    ]);
    let expected = json!([
        7,hash,1,"src.rs:4:1: error: broken",{"bytesRead":5,"data":"hello"},
        ["build.log"],[["build.log",2,20,"src.rs:4:1: error: broken"]],
        [["src.rs",4,1,"error",null,"broken"]],["second"],["ok.txt"],
        [[1,"{\"a\":1}","{\"a\":2}"]],[["changed","/a",1,2]],manifest,usage,[]
    ]);
    assert_eq!(
        call("read", json!({"queries":queries})),
        json!({"results":expected})
    );
    for (i, query) in queries.as_array().unwrap().iter().enumerate() {
        assert_eq!(
            call("read", json!({"queries":query})),
            expected[i],
            "{query}"
        );
    }
}

#[test]
fn selected_json_is_never_confused_with_metadata_or_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("values.json");
    let source =
        r#"{"limitReached":true,"errors":{"1":"value"},"results":[null],"x":18446744073709551617}"#;
    fs::write(&path, source).unwrap();
    let result = call(
        "read",
        json!({"queries":[
            ["get",path,""],["get",path,"/results/0"],["get",path,"/missing"],
            ["get",path,"/x"],["get",path,"/errors/1"]
        ]}),
    );
    assert_eq!(
        result["results"][0],
        serde_json::from_str::<Value>(source).unwrap()
    );
    assert!(result["results"][1].is_null());
    assert!(result["results"][2].is_null());
    assert_eq!(result["errors"].as_object().unwrap().len(), 1);
    assert!(result["errors"]["2"].as_str().unwrap().contains("/missing"));
    assert_eq!(result["results"][3].to_string(), "18446744073709551617");
    assert_eq!(result["results"][4], "value");
}

#[test]
fn partial_and_unsafe_results_keep_their_notices() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let text = root.join("hits.txt");
    let binary = root.join("binary.txt");
    let report = root.join("report.tap");
    let archive = root.join("unsafe.zip");
    fs::write(&text, "hit\n".repeat(105)).unwrap();
    fs::write(&binary, [0xff]).unwrap();
    fs::write(&report, "ok 1 - later # SKIP reason\n").unwrap();
    let mut writer = ZipWriter::new(File::create(&archive).unwrap());
    writer
        .start_file("../escape", SimpleFileOptions::default())
        .unwrap();
    writer.finish().unwrap();
    let result = call(
        "read",
        json!({"queries":[
            ["search",text,"hit"],["search",binary,"absent"],["zip",archive],
            ["failures",report],["size",root]
        ]}),
    );
    let values = &result["results"];
    assert_eq!(values[0]["limitReached"], true);
    assert_eq!(values[0]["matches"].as_array().unwrap().len(), 100);
    assert_eq!(values[1]["skippedFiles"], 1);
    assert_eq!(values[2]["unsafeEntryCount"], 1);
    assert_eq!(values[2]["unsafePath"], json!(["../escape"]));
    assert_eq!(values[3]["skipped"], 1);
    assert_eq!(values[4]["kind"], "directory");
    for i in 0..100 {
        fs::write(root.join(format!("{i}.txt")), "").unwrap();
    }
    let page = call("read", json!({"queries":["find",root,"*.txt"]}));
    assert_eq!(page["nextOffset"], 100);
    assert_eq!(page["limitReached"], true);
}

#[test]
fn bad_operations_are_isolated_and_size_limits_apply_to_single_and_grouped_reads() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("large.txt");
    fs::write(&path, vec![b'x'; 262144]).unwrap();
    let size = json!(["size", path]);
    let large = json!(["range", path, 0, 262144]);
    for bad in [
        Value::Null,
        json!([]),
        json!([1, 2]),
        json!(["size"]),
        json!(["hash", path, "extra"]),
        json!(["tail", path, "1"]),
        json!(["file_trash", path]),
        json!(vec![&size; 17]),
        large.clone(),
    ] {
        assert_eq!(
            response("read", json!({"queries":bad}))["result"]["isError"],
            true,
            "{bad}"
        );
    }
    let mut queries = vec![size; 16];
    queries[0] = json!(["file_trash", path]);
    queries[1] = json!(["read", path]);
    queries[2] = json!(["batch", path]);
    queries[3] = large;
    let result = call("read", json!({"queries":queries}));
    assert_eq!(result["errors"].as_object().unwrap().len(), 4);
    assert!(result["errors"]["3"].as_str().unwrap().contains("256 KiB"));
    assert_eq!(result["results"][15], 262144);
    assert!(path.exists());
}
