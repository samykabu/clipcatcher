use clipperfeed_plugin_host::manifest::validate_manifest_full;
#[test]
fn all_places() {
    let mut m = validate_manifest_full(include_str!("../../../plugins/diagrams/manifest.json"))
        .unwrap()
        .raw;
    m["previews"] = serde_json::json!([]);
    assert!(validate_manifest_full(&m.to_string()).is_err());
    m["apiRange"] = ">=2.0.0".into();
    m["future"] = true.into();
    assert!(validate_manifest_full(&m.to_string())
        .unwrap_err()
        .to_string()
        .contains("incompatible"));
}

use clipperfeed_plugin_host::{Broker, PluginBus, PluginRuntime, PluginStore};
use serde_json::json;
use std::{path::Path, sync::Arc};
#[test]
fn real_wasm_and_vault_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let store = PluginStore::open(&db, &dir.path().join("managed")).unwrap();
    let rt = PluginRuntime::new(
        store,
        Arc::new(PluginBus::new()),
        Arc::new(Broker::new(|_| panic!())),
        db,
    );
    let m = rt
        .store()
        .install_from_folder(Path::new("../../plugins/diagrams/dist"))
        .unwrap();
    let id = &m.plugin_id;
    rt.approve("one", id, &m.version, &m.approval()).unwrap();
    let request = json!({"command":"make-diagram","text":"مرحبا -> 🙂","preview":"diagram","theme":"dark","direction":"rtl"});
    assert!(rt.execute("two", id, &request).is_err());
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(true));
    assert!(rt.execute_cancellable("one", id, &request, stop).is_err());
    let frame = rt.execute("one", id, &request).unwrap();
    assert_eq!(frame["preview"]["sandbox"], "");
    assert!(frame["preview"]["srcdoc"]
        .as_str()
        .unwrap()
        .contains("مرحبا"));
    assert!(rt
        .execute(
            "one",
            id,
            &json!({"command":"make-diagram","options":{"direction":"bogus"}})
        )
        .is_err());
    let edit = rt
        .execute(
            "one",
            id,
            &json!({"command":"make-diagram","text":"a -> b"}),
        )
        .unwrap();
    assert!(edit["edit"]["replace"].as_str().unwrap().contains("a -> b"));
    rt.store()
        .pin(&m, "editorToolbar", "make-diagram", true)
        .unwrap();
    assert_eq!(
        rt.registry("one").unwrap()["pins"]["editorToolbar"]["dev.example.diagrams/make-diagram"],
        true
    );
    assert_eq!(rt.registry("two").unwrap()["plugins"][0]["enabled"], false);
    rt.store()
        .fields(
            "one",
            &m,
            "settings",
            Some(&json!({"maxNodes":15,"theme":"plain"})),
        )
        .unwrap();
    assert_eq!(
        rt.store().app_settings(&m, None).unwrap()["values"],
        json!({"theme":"plain"})
    );
    assert!(rt
        .store()
        .app_settings(&m, Some(&json!({"maxNodes":20})))
        .is_err());
    let other = rt.store().fields("two", &m, "settings", None).unwrap();
    assert_eq!(other["values"], json!({"maxNodes":60,"theme":"plain"}));
    let pdf = rt
        .store()
        .install_from_folder(Path::new("../../plugins/clip-to-pdf/dist"))
        .unwrap();
    assert_eq!(pdf.approval().len(), pdf.capabilities.len());
    std::fs::write(
        dir.path().join("pdf.json"),
        r#"{"look":{"paper":"Letter","cover":false}}"#,
    )
    .unwrap();
    let migrated = rt.store().fields("one", &pdf, "options", None).unwrap();
    assert_eq!(migrated["values"]["paper"], "Letter");
    assert_eq!(migrated["values"]["cover"], false);
    rt.approve("one", &pdf.plugin_id, &pdf.version, &pdf.approval())
        .unwrap();
    let frame = rt
        .execute(
            "one",
            &pdf.plugin_id,
            &json!({"command":"save-pdf","preview":"pdf","text":"First paragraph","options":{"title":"Example"}}),
        )
        .unwrap();
    assert!(frame["preview"]["srcdoc"]
        .as_str()
        .unwrap()
        .contains("First paragraph"));
    assert!(frame["preview"]["srcdoc"]
        .as_str()
        .unwrap()
        .contains("Example"));
}
#[test]
fn double_result_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let store = PluginStore::open(&db, &dir.path().join("managed")).unwrap();
    let rt = PluginRuntime::new(
        store,
        Arc::new(PluginBus::new()),
        Arc::new(Broker::new(|_| panic!())),
        db,
    );
    let src = dir.path().join("source");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(src.join("manifest.json"),json!({"pluginId":"test.double","version":"1.0.0","publisher":"Tests","entryPoint":"double.wasm","apiRange":">=1.3.0","capabilities":[],"commands":[{"name":"double"}]}).to_string()).unwrap();
    std::fs::write(
        src.join("double.wasm"),
        wat::parse_str(
            r#"(module
 (import "host" "host_result" (func $result (param i32 i32)(result i32)))
 (memory (export "memory") 1)
 (func (export "alloc")(param i32)(result i32) i32.const 42)
 (func (export "dealloc")(param i32 i32))
 (func (export "init")(param i32 i32)(result i32)i32.const 0)
 (data(i32.const 0)"{}")
 (func (export "on_double")(param i32 i32)(result i32)
 (drop(call $result(i32.const 0)(i32.const 2)))
 (call $result(i32.const 0)(i32.const 2))))"#,
        )
        .unwrap(),
    )
    .unwrap();
    let m = rt.store().install_from_folder(&src).unwrap();
    rt.approve("one", &m.plugin_id, &m.version, &[]).unwrap();
    assert!(rt.dispatch_command(&m.plugin_id, "double", b"{}").is_err());
}

#[test]
fn bound_vault_switch_and_lock() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let store = PluginStore::open(&db, &dir.path().join("managed")).unwrap();
    let rt = PluginRuntime::new(
        store,
        Arc::new(PluginBus::new()),
        Arc::new(Broker::new(|_| panic!())),
        db,
    );
    let active = Arc::new(std::sync::Mutex::new(Some(String::from("one"))));
    let current = active.clone();
    rt.bind_vault(Arc::new(move || current.lock().unwrap().clone()));
    let m = rt
        .store()
        .install_from_folder(Path::new("../../plugins/diagrams/dist"))
        .unwrap();
    let id = &m.plugin_id;
    rt.approve("one", id, &m.version, &m.approval()).unwrap();
    let req = json!({"command":"make-diagram","text":"A -> B"});
    assert!(rt.execute("one", id, &req).is_ok());
    *active.lock().unwrap() = Some("two".into());
    assert!(rt.execute("one", id, &req).is_err());
    assert!(rt.enable(id).is_err());
    assert!(rt.approve("one", id, &m.version, &m.approval()).is_err());
    rt.approve_once("two", &m).unwrap();
    let detail = rt.detail(Some("two"), id).unwrap();
    assert_eq!(detail["allowedHere"], true);
    assert_eq!(detail["places"]["codeBlocks"][0]["key"], "diagram");
    assert_eq!(detail["places"]["slashMenu"][0]["ready"], true);
    assert_eq!(detail["places"].as_object().unwrap().len(), 8);
    assert!(rt.execute("two", id, &req).is_ok());
    rt.store().clear_session("").unwrap();
    assert!(!rt.store().allowed("two", &m).unwrap());
    assert!(rt.store().allowed("one", &m).unwrap());
    *active.lock().unwrap() = None;
    assert!(rt.execute("two", id, &req).is_err());
    assert!(rt.enable(id).is_err());
}
