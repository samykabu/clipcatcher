//! Offline publisher tool. Only public metadata and detached signatures go to stdout.
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use clipperfeed_plugin_host::{
    catalog::permissions, package_hash, validate_manifest_full, PluginManifest, Sandbox,
};
use ring::signature::Ed25519KeyPair;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Cursor, Read, Write},
    path::Path,
};

fn check(dir: &Path) -> Result<PluginManifest> {
    let m = validate_manifest_full(&fs::read_to_string(dir.join("manifest.json"))?)?;
    let path = dir.join(&m.entry_point);
    ensure!(
        path.canonicalize()?.starts_with(dir.canonicalize()?),
        "Entry outside package"
    );
    let wasm = Sandbox::load(&path)?;
    for import in wasm.module().imports() {
        ensure!(
            import.module() == "host"
                && matches!(
                    import.name(),
                    "host_log"
                        | "host_result"
                        | "host_read_item"
                        | "host_propose_write"
                        | "host_network_request"
                        | "host_network_request_with_headers"
                        | "host_get_state"
                        | "host_set_state"
                        | "host_document_write"
                        | "host_report_progress"
                ),
            "Unknown import"
        )
    }
    for name in ["init", "memory", "alloc", "dealloc"] {
        ensure!(wasm.module().get_export(name).is_some(), "Missing {name}")
    }
    for c in &m.commands {
        ensure!(
            wasm.module()
                .get_export(&clipperfeed_plugin_host::manifest::command_export_name(
                    &c.name
                ))
                .is_some(),
            "Missing command"
        )
    }
    if m.raw["previews"].is_array() {
        ensure!(
            wasm.module().get_export("on_preview").is_some(),
            "Missing preview"
        )
    }
    Ok(m)
}
fn build(
    dir: &Path,
    m: &PluginManifest,
    key: &Ed25519KeyPair,
) -> Result<(Vec<u8>, serde_json::Value)> {
    let mut zip = zip::ZipWriter::new(Cursor::new(vec![]));
    for name in ["manifest.json", &m.entry_point] {
        zip.start_file(
            name,
            zip::write::SimpleFileOptions::default().last_modified_time(zip::DateTime::default()),
        )?;
        zip.write_all(&fs::read(dir.join(name))?)?;
    }
    let bytes = zip.finish()?.into_inner();
    let sig = key.sign(&Sha256::digest(&bytes));
    let entry = json!({"pluginId":m.plugin_id,"publisher":m.publisher,"versions":[{"version":m.version,"apiRange":m.api_range,"permissions":permissions(m),"package":{"size":bytes.len(),"sha256":package_hash(&bytes),"publisherSignature":STANDARD.encode(sig.as_ref())}}]});
    Ok((bytes, entry))
}
fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let action = args
        .next()
        .context("check DIR | build DIR OUT | sign FILE")?;
    let source = args.next().context("Missing source")?;
    let path = Path::new(&source);
    if action == "check" {
        check(path)?;
        return Ok(());
    }
    ensure!(
        matches!(action.as_str(), "build" | "sign"),
        "Unknown action"
    );
    let mut der = vec![];
    std::io::stdin().take(4096).read_to_end(&mut der)?;
    let key = Ed25519KeyPair::from_pkcs8(&der)
        .map_err(|_| anyhow::anyhow!("Expected a test key on standard input"))?;
    if action == "sign" {
        let bytes = fs::read(path)?;
        let _: serde_json::Value = serde_json::from_slice(&bytes)?;
        println!("{}", json!([STANDARD.encode(key.sign(&bytes).as_ref())]));
        return Ok(());
    }
    let m = check(path)?;
    let (bytes, entry) = build(path, &m, &key)?;
    let out = args.next().context("Missing package directory")?;
    fs::create_dir_all(&out)?;
    let target = Path::new(&out).join(format!("{}.cfplugin", package_hash(&bytes)));
    fs::File::create_new(target)?.write_all(&bytes)?;
    println!("{entry}");
    Ok(())
}
#[test]
fn publisher_round_trip() {
    use ring::{rand::SystemRandom, signature::KeyPair};
    let dir = Path::new("../../plugins/diagrams/dist");
    let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    let key = Ed25519KeyPair::from_pkcs8(key.as_ref()).unwrap();
    let m = check(dir).unwrap();
    let (bytes, entry) = build(dir, &m, &key).unwrap();
    let sig = entry["versions"][0]["package"]["publisherSignature"]
        .as_str()
        .unwrap();
    clipperfeed_plugin_host::verify_signature(
        &STANDARD.encode(key.public_key().as_ref()),
        sig,
        &bytes,
    )
    .unwrap();
    let stage = tempfile::tempdir().unwrap();
    clipperfeed_plugin_host::catalog::extract_package(&bytes, stage.path()).unwrap();
    assert_eq!(check(stage.path()).unwrap(), m);
}
