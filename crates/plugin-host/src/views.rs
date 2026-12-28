//! Cutting mat's read models. Keep all plugin-controlled strings as data.
use crate::{
    catalog::cached, declarations::rows, permissions, PluginManifest, PluginRuntime, PluginSource,
    PluginState, TrustState,
};
use anyhow::{Context, Result};
use serde_json::{json, Value as V};
pub const PLACES: [&str; 8] = [
    "editorToolbar",
    "slashMenu",
    "clipToolbar",
    "folderMenu",
    "commandPalette",
    "sidebarPanel",
    "export",
    "codeBlocks",
];
pub fn empty_places() -> V {
    let mut out = json!({});
    for k in PLACES {
        out[k] = json!([])
    }
    out
}
pub fn permission_set(m: &PluginManifest) -> V {
    let words = permissions::describe(m);
    let can = m
        .capabilities
        .iter()
        .map(|cap| json!({"capability":cap,"text":permissions::sentence(cap,m)}))
        .collect::<Vec<_>>();
    let network = m.capabilities.iter().any(|s| s == "network.request");
    json!({"can":can,"cannot":words.cannot,"hosts":network.then(||rows(&m.raw["network"]["hosts"])),"canSendOut":words.can.len()>can.len()})
}
pub fn localized(v: &V) -> &str {
    v.as_str()
        .or_else(|| v["en"].as_str())
        .or_else(|| v.as_object()?.values().find_map(V::as_str))
        .unwrap_or_default()
}
#[test]
fn review_latest_usable_release() {
    let plugin = json!({"pluginId":"dev.example.test","publisher":"test","versions":[
        {"version":"1.3.0","apiRange":"^1.2.0"},
        {"version":"1.4.0","apiRange":"^2.0.0"}
    ]});
    assert_eq!(latest(&V::Null, &plugin).unwrap()["version"], "1.3.0");
    let index = json!({"revoked":[{"pluginId":"dev.example.test","versions":"1.3.0","reason":"removed"}]});
    assert!(latest(&index, &plugin).is_none());
}

pub fn latest<'a>(index: &V, p: &'a V) -> Option<&'a V> {
    rows(&p["versions"])
        .iter()
        .filter(|v| {
            crate::manifest::check_range(v["apiRange"].as_str().unwrap_or_default()).is_ok()
                && crate::catalog::revocation(index, p["pluginId"].as_str().unwrap_or_default(),
                    p["publisher"].as_str().unwrap_or_default(), v["version"].as_str().unwrap_or_default(),
                    v["package"]["sha256"].as_str().unwrap_or_default()).is_none()
        })
        .max_by_key(|v| semver::Version::parse(v["version"].as_str().unwrap_or("")).ok())
}
pub fn review(v: &V) -> V {
    match v["review"]["level"].as_str() {
        Some(level @ ("checked" | "automatic")) => json!({"level":level,"version":v["version"]}),
        _ => V::Null,
    }
}
pub fn seconds(v: &V) -> Option<i64> {
    v.as_str()?
        .parse::<chrono::DateTime<chrono::Utc>>()
        .ok()
        .map(|t| t.timestamp())
}
pub fn catalog_permissions(p: &V, v: &V) -> V {
    let raw = json!({"pluginId":p["pluginId"],"publisher":p["publisher"],"version":v["version"],"entryPoint":"module.wasm","apiRange":">=1.0.0","capabilities":v["permissions"]["capabilities"]});
    let Ok(mut m) = crate::validate_manifest(&raw.to_string()) else {
        return V::Null;
    };
    m.raw["network"] = json!({"hosts":v["permissions"]["hosts"]});
    permission_set(&m)
}
impl PluginRuntime {
    pub fn detail(&self, vault: Option<&str>, id: &str) -> Result<V> {
        let m = self.manifest(id)?;
        let raw = &m.raw;
        let store = self.store();
        let i = store.get_instance(id)?.context("Missing plugin")?;
        let name = m.display_name.as_deref().unwrap_or(id);
        let allowed = match vault {
            Some(v) => store.allowed(v, &m)?,
            None => false,
        };
        let enabled = i.state == PluginState::Enabled;
        let ready = enabled && allowed;
        let mut commands = vec![];
        for c in rows(&raw["commands"]) {
            let legacy = m.folder_actions.iter().find(|a| a.command == c["name"]);
            commands.push(json!({"name":c["name"],"title":c["title"].as_str().or_else(||legacy.map(|a|a.label.as_str())).or(c["name"].as_str()),"description":c["description"],"input":c["input"].as_str().unwrap_or(if legacy.is_some(){"clips"}else{"none"}),"output":c["output"].as_str().unwrap_or(if legacy.is_some(){"pdf"}else{"none"}),"options":rows(&c["options"]),"preview":c["preview"]}))
        }
        let mut places = empty_places();
        for place in PLACES {
            let pins = store.preferences("", "", place)?;
            let mut items = rows(&raw["contributes"][place]).to_vec();
            if matches!(place, "folderMenu" | "export") {
                for a in &m.folder_actions {
                    items.push(json!({"command":a.command,"format":"pdf"}))
                }
            }
            for item in items {
                let key = match place {
                    "sidebarPanel" => &item["id"],
                    "codeBlocks" => &item["language"],
                    "export" => &item["format"],
                    _ => &V::Null,
                };
                let cmd = item["command"]
                    .as_str()
                    .or(key.as_str())
                    .unwrap_or_default();
                let c = commands
                    .iter()
                    .find(|c| c["name"] == cmd)
                    .unwrap_or(&V::Null);
                let title = c["title"]
                    .as_str()
                    .or(item["title"].as_str())
                    .unwrap_or(cmd);
                let input = c["input"].as_str().or(item["input"].as_str()).unwrap_or(
                    if place == "codeBlocks" {
                        "block"
                    } else {
                        "none"
                    },
                );
                places[place].as_array_mut().unwrap().push(json!({"place":place,"pluginId":id,"pluginName":name,"command":cmd,"title":title,"icon":item["icon"].as_str().unwrap_or("plug"),"keywords":rows(&item["keywords"]),"input":input,"output":c["output"].as_str().unwrap_or("none"),"hasOptions":!rows(&c["options"]).is_empty(),"preview":item["preview"].as_str().or(c["preview"].as_str()),"key":key,"pinned":pins[format!("{id}/{cmd}")]==true,"ready":ready}));
            }
        }
        let settings = match vault {
            Some(v) => store.fields(v, &m, "settings", None)?,
            None => store.app_settings(&m,None)?,
        };
        let options = match vault {
            Some(v) => store.fields(v, &m, "options", None)?["values"].clone(),
            None => json!({}),
        };
        let cache = cached(&store)?;
        let entry = rows(&cache["index"]["plugins"])
            .iter()
            .find(|p| p["pluginId"] == id && p["publisher"] == m.publisher)
            .unwrap_or(&V::Null);
        let version = rows(&entry["versions"])
            .iter()
            .find(|v| v["version"] == m.version)
            .unwrap_or(&V::Null);
        let mut pending = V::Null;
        let mut update = V::Null;
        if let Some(next) = latest(&cache["index"], entry).filter(|v| {
            i.source == PluginSource::Catalog
                && semver::Version::parse(v["version"].as_str().unwrap_or("")).ok()
                    > semver::Version::parse(&m.version).ok()
        }) {
            let rights = m.approval();
            let perms = catalog_permissions(entry, next);
            let mut more = vec![];
            for right in rows(&next["permissions"]["approval"])
                .iter()
                .filter_map(V::as_str)
                .filter(|r| !rights.iter().any(|s| s == r))
            {
                let text = rows(&perms["can"])
                    .iter()
                    .find(|p| p["capability"] == right)
                    .map(|p| p["text"].clone())
                    .unwrap_or_else(|| {
                        json!(if let Some(site) = right.strip_prefix("site:") {
                            format!("Go online to {site}")
                        } else if let Some(scope) = right.strip_prefix("input:") {
                            format!("Read {scope} input")
                        } else {
                            "Draw a preview automatically".to_owned()
                        })
                    });
                more.push(json!({"capability":right,"text":text}));
            }
            if !rows(&raw["network"]["hosts"]).is_empty() && perms["hosts"] == json!([]) {
                more.push(json!({"capability":"network.request","text":"Go online to any website"}))
            }
            update = json!({"version":next["version"],"wantsMore":!more.is_empty()});
            pending = json!({"version":next["version"],"more":more,"changes":rows(&next["changes"]),"canSendOut":perms["canSendOut"]});
        }
        let problem = i.last_error.as_ref().map(|_| "failed_to_start");
        let state = if i.trust_state == TrustState::Revoked {
            "revoked"
        } else if problem.is_some() {
            "problem"
        } else if update["wantsMore"] == true {
            "update_needs_permission"
        } else if vault.is_some() && !allowed {
            "needs_permission"
        } else if enabled {
            "on"
        } else {
            "off"
        };
        let size = std::fs::metadata(std::path::Path::new(&i.managed_path).join(&m.entry_point))
            .map_or(0, |m| m.len());
        let mut out = json!({"id":id,"name":name,"publisher":m.publisher,"source":if i.source==PluginSource::Local{"folder"}else{i.source.as_str()},"bundled":i.source==PluginSource::Bundled,"category":raw["category"].as_str().unwrap_or("other"),"version":m.version,"summary":m.description.as_deref().unwrap_or_default(),"icon":"plug","sizeBytes":size,"updatedAt":i.installed_at/1000,"review":review(version),"enabled":enabled,"allowedHere":allowed,"state":state,"problem":problem,"update":update});
        let previews=rows(&raw["previews"]).iter().map(|p|json!({"id":p["id"],"format":p["format"],"shape":p["shape"],"emptyText":p["emptyText"],"paper":p["paper"]==true})).collect::<Vec<_>>();
        let detail = json!({"writeUp":out["summary"],"homepage":m.homepage,"licence":entry["licence"],"permissions":permission_set(&m),"allowances":[],"commands":commands,"places":places,"settings":rows(&raw["settings"]),"settingValues":settings["values"],"settingsReset":settings["reset"],"options":rows(&raw["options"]),"rememberedOptions":options,"previews":previews,"pendingUpdate":pending});
        out.as_object_mut()
            .unwrap()
            .extend(detail.as_object().unwrap().clone());
        Ok(out)
    }
}
