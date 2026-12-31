mod common;
use common::call;
use serde_json::json;

#[test]
fn structured_data_query_reads_five_formats_with_one_pointer() {
    let temp = tempfile::tempdir().unwrap();
    let cases = [
        (
            "sample.json",
            "{\"items\":[{\"name\":\"Ada\"}]}",
            "/items/0/name",
            "Ada",
        ),
        (
            "sample.toml",
            "[person]\nname = 'Ada'\n",
            "/person/name",
            "Ada",
        ),
        (
            "sample.yaml",
            "person:\n  name: Ada\n",
            "/person/name",
            "Ada",
        ),
        (
            "sample.xml",
            "<person><name>Ada</name></person>",
            "/person/name",
            "Ada",
        ),
        ("sample.csv", "name,age\nAda,30\n", "/0/name", "Ada"),
    ];
    for (filename, data, pointer, expected) in cases {
        let path = temp.path().join(filename);
        std::fs::write(&path, data).unwrap();
        let result = call(
            "structured_data_query",
            json!({"path":path,"pointer":pointer}),
        );
        assert_eq!(result["value"], expected, "{filename}");
    }
}

#[test]
fn structured_data_query_preserves_parser_reserved_keys_in_toml_and_yaml() {
    let temp = tempfile::tempdir().unwrap();
    for (name, source) in [
        (
            "reserved.toml",
            "\"$serde_json::private::Number\" = \"42\"\n",
        ),
        ("reserved.yaml", "'$serde_json::private::Number': '42'\n"),
    ] {
        let path = temp.path().join(name);
        std::fs::write(&path, source).unwrap();
        let response = common::response("structured_data_query", json!({"path":path}));
        assert_eq!(response["result"]["isError"], false, "{response}");
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains(r#""$serde_json::private::Number":"42""#),
            "{text}"
        );
    }
}

#[test]
fn xml_parent_does_not_duplicate_child_text() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("sample.xml");
    std::fs::write(&path, "<person><name>Ada</name></person>").unwrap();
    let result = call("structured_data_query", json!({"path":path}));
    assert_eq!(result["value"], json!({"person":{"name":"Ada"}}));
}

#[test]
fn structured_data_diff_reports_changed_added_and_removed() {
    let temp = tempfile::tempdir().unwrap();
    let left = temp.path().join("left.json");
    let right = temp.path().join("right.json");
    std::fs::write(&left, r#"{"same":1,"changed":2,"removed":3}"#).unwrap();
    std::fs::write(&right, r#"{"same":1,"changed":4,"added":5}"#).unwrap();
    let result = call(
        "structured_data_diff",
        json!({"leftPath":left,"rightPath":right}),
    );
    assert_eq!(result["equal"], false);
    let changes = result["changes"].as_array().unwrap();
    assert!(
        changes
            .iter()
            .any(|v| v["path"] == "/changed" && v["kind"] == "changed")
    );
    assert!(
        changes
            .iter()
            .any(|v| v["path"] == "/added" && v["kind"] == "added")
    );
    assert!(
        changes
            .iter()
            .any(|v| v["path"] == "/removed" && v["kind"] == "removed")
    );
}

#[test]
fn structured_data_diff_compares_number_values_without_rounding() {
    let temp = tempfile::tempdir().unwrap();
    let left = temp.path().join("left.json");
    let right = temp.path().join("right.json");
    std::fs::write(
        &left,
        r#"{"same":[1.0,1e3,-0.0,0.0000100,1e1000001],"different":18446744073709551617}"#,
    )
    .unwrap();
    std::fs::write(
        &right,
        r#"{"same":[1.00,1000.0,0.0,1e-5,10e1000000],"different":18446744073709551618}"#,
    )
    .unwrap();
    let result = call(
        "structured_data_diff",
        json!({"leftPath":left,"rightPath":right}),
    );
    assert_eq!(result["totalChanges"], 1, "{result}");
    assert_eq!(result["changes"][0]["path"], "/different");
}

#[test]
fn dependency_inventory_reports_declarations_and_lock_versions() {
    let temp = tempfile::tempdir().unwrap();
    let rust = temp.path().join("rust");
    let python = temp.path().join("python");
    let node = temp.path().join("node");
    for path in [&rust, &python, &node] {
        std::fs::create_dir(path).unwrap();
    }
    std::fs::write(
        rust.join("Cargo.toml"),
        "[package]\nname='example'\nversion='0.1.0'\n[dependencies]\nserde='1.0'\n",
    )
    .unwrap();
    std::fs::write(
        rust.join("Cargo.lock"),
        "version = 3\n[[package]]\nname = 'serde'\nversion = '1.0.200'\n",
    )
    .unwrap();
    std::fs::write(
        python.join("pyproject.toml"),
        "[project]\nname='example'\nversion='0.1.0'\ndependencies=['requests==2.32.0']\n",
    )
    .unwrap();
    std::fs::write(
        node.join("package.json"),
        r#"{"dependencies":{"react":"^19.0.0"}}"#,
    )
    .unwrap();
    std::fs::write(
        node.join("package-lock.json"),
        r#"{"packages":{"node_modules/react":{"version":"19.1.0"}}}"#,
    )
    .unwrap();
    let result = call("dependency_inventory", json!({"root":temp.path()}));
    let projects = result["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 3);
    let rust_deps = projects.iter().find(|p| p["ecosystem"] == "cargo").unwrap()["dependencies"]
        .as_array()
        .unwrap();
    assert!(
        rust_deps
            .iter()
            .any(|d| d["name"] == "serde" && d["resolvedVersion"] == "1.0.200")
    );
    let py_deps = projects
        .iter()
        .find(|p| p["ecosystem"] == "python")
        .unwrap()["dependencies"]
        .as_array()
        .unwrap();
    assert!(
        py_deps
            .iter()
            .any(|d| d["name"] == "requests" && d["requirement"] == "requests==2.32.0")
    );
    let node_deps = projects.iter().find(|p| p["ecosystem"] == "npm").unwrap()["dependencies"]
        .as_array()
        .unwrap();
    assert!(
        node_deps
            .iter()
            .any(|d| d["name"] == "react" && d["resolvedVersion"] == "19.1.0")
    );
}

#[test]
fn dependency_inventory_marks_ambiguous_lock_versions() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(
        temp.path().join("Cargo.toml"),
        "[package]\nname='example'\nversion='0.1.0'\n[dependencies]\nserde='1.0'\n",
    )
    .unwrap();
    std::fs::write(temp.path().join("Cargo.lock"), "version = 3\n[[package]]\nname = 'serde'\nversion = '1.0.100'\n[[package]]\nname = 'serde'\nversion = '1.0.200'\n").unwrap();
    let result = call("dependency_inventory", json!({"root":temp.path()}));
    let dep = &result["projects"][0]["dependencies"][0];
    assert!(dep["resolvedVersion"].is_null());
    assert_eq!(dep["resolvedVersions"], json!(["1.0.100", "1.0.200"]));
}

#[test]
fn dependency_inventory_reads_nuget_and_local_python_install() {
    let temp = tempfile::tempdir().unwrap();
    let dotnet = temp.path().join("dotnet");
    let python = temp.path().join("python");
    std::fs::create_dir(&dotnet).unwrap();
    std::fs::create_dir_all(python.join(".venv/Lib/site-packages/requests-2.32.0.dist-info"))
        .unwrap();
    std::fs::write(dotnet.join("App.csproj"), "<Project><ItemGroup><PackageReference Include=\"Example\" Version=\"1.2.3\" /></ItemGroup></Project>").unwrap();
    std::fs::write(
        python.join("pyproject.toml"),
        "[project]\nname='example'\nversion='0.1.0'\ndependencies=['requests==2.32.0']\n",
    )
    .unwrap();
    let result = call("dependency_inventory", json!({"root":temp.path()}));
    let projects = result["projects"].as_array().unwrap();
    let nuget = projects.iter().find(|p| p["ecosystem"] == "nuget").unwrap();
    assert_eq!(nuget["dependencies"][0]["name"], "Example");
    let python = projects
        .iter()
        .find(|p| p["ecosystem"] == "python")
        .unwrap();
    assert_eq!(python["dependencies"][0]["installedVersion"], "2.32.0");
}

#[test]
fn multiple_pointers_preserve_order_nulls_and_exact_numbers() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.json");
    let source = r#"{"a/b":{"~":null},"long":18446744073709551617,"v":["first","second"]}"#;
    std::fs::write(&path, source).unwrap();
    let pointers = json!(["/v/1", "/a~1b/~0", "/long", "/v/1", ""]);
    let full = call(
        "structured_data_query",
        json!({"path":path,"pointers":pointers}),
    );
    assert_eq!(full["pointers"], pointers);
    assert_eq!(full["value"][0], "second");
    assert!(full["value"][1].is_null());
    assert_eq!(full["value"][2].to_string(), "18446744073709551617");
    assert_eq!(full["value"][3], "second");
    assert_eq!(
        full["value"][4],
        serde_json::from_str::<serde_json::Value>(source).unwrap()
    );
    let compact = call(
        "structured_data_query",
        json!({"path":path,"pointers":pointers,"compact":true}),
    );
    assert_eq!(compact, full["value"]);
    let batch = call(
        "batch",
        json!({"calls":[
            {"tool":"structured_data_query","args":{"path":path,"pointers":["/long","/missing"]}},
            {"tool":"structured_data_query","args":{"path":path,"pointers":["/v/0","/v/1"]}}
        ]}),
    );
    assert!(
        batch["errors"]["0"]
            .as_str()
            .unwrap()
            .contains("pointers[1]")
    );
    assert_eq!(batch["results"][1], json!(["first", "second"]));
}

#[test]
fn multi_query_rejects_conflicts_and_bounds_repeated_values() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("data.json");
    std::fs::write(&path, r#"{"name":"a"}"#).unwrap();
    for args in [
        json!({"pointer":"","pointers":[""]}),
        json!({"pointers":false}),
        json!({"pointers":[]}),
        json!({"pointers":[null]}),
        json!({"pointers":vec!["/name";65]}),
        json!({"pointers":["bad"]}),
    ] {
        let mut args = args;
        args["path"] = json!(path);
        assert_eq!(
            common::response("structured_data_query", args)["result"]["isError"],
            true
        );
    }
    let values = call(
        "structured_data_query",
        json!({"path":path,"pointers":vec!["/name";64],"compact":true}),
    );
    assert_eq!(values.as_array().unwrap().len(), 64);
    // Escapes count toward the encoded cap even when the decoded text would fit.
    std::fs::write(&path, json!({"data":"\n".repeat(270_000)}).to_string()).unwrap();
    let over = common::response(
        "structured_data_query",
        json!({"path":path,"pointers":["/data","/data"]}),
    );
    assert_eq!(over["result"]["isError"], true);
    assert!(
        over["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("1 MiB")
    );
}

#[test]
fn escaped_reserved_keys_are_rejected_but_strings_are_preserved() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("data.json");
    std::fs::write(
        &path,
        r#"{"safe":"$serde_json::private::Number","é":"\u00e9"}"#,
    )
    .unwrap();
    let result = call("structured_data_query", json!({"path":path,"compact":true}));
    assert_eq!(result["safe"], "$serde_json::private::Number");
    assert_eq!(result["é"], "é");
    std::fs::write(
        &path,
        r#"{"nested":{"$serde\u005fjson::private::Number":"1"}}"#,
    )
    .unwrap();
    assert_eq!(
        common::response("structured_data_query", json!({"path":path}))["result"]["isError"],
        true
    );
}
