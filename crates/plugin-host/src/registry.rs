//! Vault-scoped plugin preferences and command dispatch.
use crate::{
    declarations::{rows, values},
    preview, PluginManifest, PluginRuntime, PluginState, PluginStore,
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value as V};

impl PluginStore {
    pub fn preferences(&self, vault: &str, id: &str, key: &str) -> Result<V> {
        let raw: Option<String> = self
            .preferences_db(vault)
            .query_row(
                "SELECT value FROM plugin_preferences WHERE vault=? AND plugin=? AND key=?",
                params![vault, id, key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(match raw {
            None => json!({}),
            Some(s) => serde_json::from_str(&s)?,
        })
    }
    pub(crate) fn save(&self, vault: &str, id: &str, key: &str, value: &V) -> Result<()> {
        self.preferences_db(vault).execute(
            "INSERT OR REPLACE INTO plugin_preferences VALUES(?,?,?,?)",
            params![vault, id, key, value.to_string()],
        )?;
        Ok(())
    }
    pub fn pin(&self, m: &PluginManifest, place: &str, command: &str, pin: bool) -> Result<V> {
        ensure!(
            matches!(place, "editorToolbar" | "clipToolbar")
                && rows(&m.raw["contributes"][place])
                    .iter()
                    .any(|r| r["command"] == command),
            "Unknown toolbar action"
        );
        let mut pins = self.preferences("", "", place)?;
        let key = format!("{}/{command}", m.plugin_id);
        let list = pins.as_object_mut().unwrap();
        list.remove(&key);
        if pin {
            ensure!(list.len() < 4, "You can pin four commands");
            list.insert(key, true.into());
        }
        self.save("", "", place, &pins)?;
        Ok(pins)
    }
    pub fn app_settings(&self, m: &PluginManifest, change: Option<&V>) -> Result<V> {
        let schema: Vec<_> = rows(&m.raw["settings"])
            .iter()
            .filter(|f| f["scope"] == "app")
            .cloned()
            .collect();
        let prior = self.preferences("", &m.plugin_id, "settings")?;
        let (mut current, lost) = values(&schema, &prior, true)?;
        if let Some(input) = change {
            values(&schema, input, false)?;
            for (k, v) in input.as_object().unwrap() {
                current[k] = v.clone()
            }
            self.save("", &m.plugin_id, "settings", &current)?;
        }
        Ok(json!({"values":current,"reset":lost}))
    }
    pub fn fields(
        &self,
        vault: &str,
        m: &PluginManifest,
        kind: &str,
        change: Option<&V>,
    ) -> Result<V> {
        ensure!(
            !vault.is_empty() && matches!(kind, "settings" | "options"),
            "Vault unavailable"
        );
        let id = &m.plugin_id;
        let schema = rows(&m.raw[kind]);
        let mut old = self.preferences(vault, id, kind)?;
        if kind == "options" && id == "dev.clipperfeed.clip-to-pdf" && old == json!({}) {
            if let Some(look) = self
                .managed_root()
                .parent()
                .and_then(|dir| std::fs::read(dir.join("pdf.json")).ok())
                .and_then(|bytes| serde_json::from_slice::<V>(&bytes).ok())
                .and_then(|v| v.get("look").cloned())
                .filter(V::is_object)
            {
                old = values(schema, &look, true)?.0;
                self.save(vault, id, kind, &old)?;
            }
        }
        let is_app = |key: &str| {
            schema
                .iter()
                .any(|f| f["scope"] == "app" && f["key"] == key)
        };
        if kind == "settings" {
            for (k, v) in self.preferences("", id, kind)?.as_object().unwrap() {
                if is_app(k) {
                    old[k] = v.clone()
                }
            }
        }
        let (mut current, lost) = values(schema, &old, true)?;
        if let Some(new) = change {
            values(schema, new, false)?;
            for (k, v) in new.as_object().unwrap() {
                current[k] = v.clone()
            }
            let mut app = json!({});
            let mut local = json!({});
            for (k, v) in current.as_object().unwrap() {
                if is_app(k) {
                    app[k] = v.clone()
                } else if kind == "settings"
                    || schema
                        .iter()
                        .any(|f| f["key"] == *k && f["remember"] == true)
                {
                    local[k] = v.clone()
                }
            }
            if kind == "settings" {
                self.save("", id, kind, &app)?
            }
            self.save(vault, id, kind, &local)?;
        }
        Ok(json!({"values":current,"reset":lost}))
    }
    fn identity(&self, m: &PluginManifest) -> Result<V> {
        let i = self.get_instance(&m.plugin_id)?.context("Missing plugin")?;
        let digest = crate::bundled::bundle_hash(std::path::Path::new(&i.managed_path))?;
        let verified: Option<String> = self.conn().query_row(
            "SELECT digest FROM verified_program WHERE plugin=?", [&m.plugin_id], |r| r.get(0)).optional()?;
        let key = if i.source != crate::PluginSource::Local && verified.as_ref() == Some(&digest) {
            // Only the verified installer may advance this publisher's snapshot.
            json!({"source":i.source.as_str(),"installed":i.installed_at})
        } else {
            json!({"sha256":digest})
        };
        Ok(json!({"id":m.plugin_id,"publisher":m.publisher,"package":key}))
    }

    pub(crate) fn grant(&self, vault: &str, m: &PluginManifest) -> Result<()> {
        self.save(vault, &m.plugin_id, "approval", &json!({
            "version":m.version, "rights":m.approval(), "identity":self.identity(m)?,
            "at":chrono::Utc::now().timestamp()
        }))
    }

    fn temporary(&self, vault: &str, id: &str) -> Result<Option<V>> {
        let data: Option<String> = self
            .conn()
            .query_row(
                "SELECT rights FROM once_allowed WHERE vault=? AND plugin=?",
                params![vault, id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(data.map(|s| serde_json::from_str(&s)).transpose()?)
    }
    pub fn clear_session(&self, active: &str) -> Result<()> {
        self.conn()
            .execute("DELETE FROM once_allowed WHERE vault<>?", [active])?;
        Ok(())
    }
    pub fn forget(&self, vault: &str, id: &str, key: &str) -> Result<()> {
        if key == "approval" {
            self.conn().execute(
                "DELETE FROM once_allowed WHERE vault=? AND plugin=?",
                params![vault, id],
            )?;
        }
        self.preferences_db(vault).execute(
            "DELETE FROM plugin_preferences WHERE vault=? AND plugin=? AND key=?",
            params![vault, id, key],
        )?;
        Ok(())
    }
    pub fn allowed(&self, vault: &str, m: &PluginManifest) -> Result<bool> {
        if vault.is_empty() { return Ok(false); }
        let identity = self.identity(m)?;
        if let Some(once) = self.temporary(vault, &m.plugin_id)? {
            if once["identity"] == identity && crate::bundled::covers(&serde_json::from_value::<Vec<String>>(once["rights"].clone())?, m) {
                return Ok(true);
            }
        }
        let approval = self.preferences(vault, &m.plugin_id, "approval")?;
        if approval["identity"] != identity { return Ok(false); }
        let Some(rights) = approval.get("rights") else {
            return Ok(false);
        };
        let rights: Vec<String> = serde_json::from_value(rights.clone())?;
        if !crate::bundled::covers(&rights, m) {
            return Ok(false);
        }
        if approval["version"] != m.version || rights != m.approval() {
            self.save(
                vault,
                &m.plugin_id,
                "approval",
                &json!({"version":m.version,"rights":m.approval(),"at":approval["at"],"identity":identity}),
            )?;
        }
        Ok(true)
    }
}
impl PluginRuntime {
    pub fn approve_once(&self, vault: &str, m: &PluginManifest) -> Result<()> {
        ensure!(
            self.current_vault()?.as_deref() == Some(vault),
            "Vault changed"
        );
        let id = &m.plugin_id;
        let rights = m.approval();
        self.store().enable_with_approval(id, &rights)?;
        let identity = self.store().identity(m)?;
        self.store().conn().execute(
            "INSERT OR REPLACE INTO once_allowed VALUES(?,?,?)",
            params![vault, id, json!({"rights":rights,"identity":identity}).to_string()],
        )?;
        if let Err(err) = self.enable(id) {
            self.store().conn().execute(
                "DELETE FROM once_allowed WHERE vault=? AND plugin=?",
                params![vault, id],
            )?;
            return Err(err.into());
        }
        Ok(())
    }
    pub fn approve(&self, vault: &str, id: &str, version: &str, rights: &[String]) -> Result<()> {
        let m = self.manifest(id)?;
        ensure!(
            !vault.is_empty()
                && self.current_vault()?.as_deref().is_none_or(|v| v == vault)
                && version == m.version
                && rights == m.approval(),
            "Review permissions again"
        );
        self.enable_with_approval(id, rights)?;
        self.store().grant(vault, &m)
    }
    pub fn registry(&self, vault: &str) -> Result<V> {
        ensure!(!vault.is_empty(), "Vault unavailable");
        let instances = self.store().list_instances()?;
        let mut plugins = vec![];
        for i in instances {
            let Ok(m) = self.manifest(&i.plugin_id) else {
                continue;
            };
            let enabled = i.state == PluginState::Enabled
                && self.store().allowed(vault, &m)?
                && self.is_loaded(&i.plugin_id);
            let mut places = if enabled {
                m.raw["contributes"].clone()
            } else {
                json!({"folderMenu":m.raw["contributes"]["folderMenu"]})
            };
            for a in &m.folder_actions {
                for place in ["folderMenu", "export"] {
                    if !enabled && place == "export" {
                        continue;
                    }
                    if places[place].is_null() {
                        places[place] = json!([])
                    }
                    places[place]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"command":a.command,"title":a.label,"format":"pdf"}));
                }
            }
            let words = crate::permissions::describe(&m);
            plugins.push(json!({"pluginId":i.plugin_id,"enabled":enabled,"manifest":m.raw,"places":places,"approval":m.approval(),"can":words.can,"cannot":words.cannot,"source":i.source.as_str(),"trust":i.trust_state.as_str()}));
        }
        let s = self.store();
        Ok(
            json!({"plugins":plugins,"pins":{"editorToolbar":s.preferences("","","editorToolbar")?,"clipToolbar":s.preferences("","","clipToolbar")?}}),
        )
    }
    pub fn execute(&self, vault: &str, id: &str, request: &V) -> Result<V> {
        self.execute_cancellable(vault, id, request, Default::default())
    }
    pub fn execute_cancellable(
        &self,
        vault: &str,
        id: &str,
        request: &V,
        cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<V> {
        let m = self.manifest(id)?;
        ensure!(self.store().allowed(vault, &m)?, "Allow this plugin first");
        let raw = &m.raw;
        let name = request["command"].as_str().context("Missing command")?;
        let preview = request.get("preview").is_some_and(V::is_string);
        let decl = rows(&raw["commands"]).iter().find(|c| c["name"] == name);
        let (input, output, opts) = if let Some(c) = decl {
            if preview {
                ensure!(request["preview"] == c["preview"], "Unknown preview")
            }
            (
                c["input"].as_str().unwrap_or("none"),
                c["output"].as_str().unwrap_or("none"),
                rows(&c["options"]),
            )
        } else {
            ensure!(preview, "Unknown command");
            let places = &raw["contributes"];
            let auto = rows(&places["codeBlocks"])
                .iter()
                .find(|r| r["language"] == name)
                .or_else(|| {
                    rows(&places["sidebarPanel"])
                        .iter()
                        .find(|r| r["id"] == name)
                })
                .context("Unknown panel or code block")?;
            ensure!(auto["preview"] == request["preview"], "Unknown preview");
            (
                auto["input"].as_str().unwrap_or("codeblock"),
                "none",
                &[][..],
            )
        };
        let text = request["text"].as_str().unwrap_or_default();
        ensure!(
            text.len() <= 262144 && (input != "none" || text.is_empty()),
            "Invalid input"
        );
        let schema: Vec<_> = rows(&raw["options"])
            .iter()
            .filter(|f| opts.contains(&f["key"]))
            .cloned()
            .collect();
        let options = request.get("options").cloned().unwrap_or(json!({}));
        values(&schema, &options, false)?;
        let (settings, mut defaults) = {
            let s = self.store();
            (
                s.fields(vault, &m, "settings", None)?["values"].clone(),
                s.fields(vault, &m, "options", None)?["values"].clone(),
            )
        };
        defaults
            .as_object_mut()
            .unwrap()
            .retain(|k, _| opts.iter().any(|o| o == k));
        for (k, v) in options.as_object().unwrap() {
            defaults[k] = v.clone()
        }
        let rtl = request["direction"] == "rtl";
        let dark = request["theme"] == "dark";
        let lang = request["locale"].as_str().unwrap_or("en");
        let req = json!({"api":crate::HOST_API_VERSION,"requestId":uuid::Uuid::new_v4(),"command":name,"input":input,"selection":{"text":text,"block":request["block"].as_str().unwrap_or("paragraph"),"direction":if rtl{"rtl"}else{"ltr"}},"settings":settings,"options":defaults,"preview":request["preview"],"locale":lang,"theme":if dark{"dark"}else{"light"}});
        let result = self.invoke_result(
            vault,
            id,
            name,
            &serde_json::to_vec(&req)?,
            preview,
            cancelled,
        )?;
        ensure!(
            self.is_loaded(id) && self.manifest(id)? == m && self.store().allowed(vault, &m)?,
            "Vault changed"
        );
        if !preview && output == "none" && result.is_null() {
            return Ok(json!({"done":true}));
        }
        ensure!(
            result.as_object().is_some_and(|r| r.len() == 1),
            "Expected one result"
        );
        if ["nothing", "error"]
            .iter()
            .any(|&k| result[k].as_str().is_some_and(|s| s.len() <= 1024))
        {
            return Ok(result);
        }
        if preview {
            let p = rows(&raw["previews"])
                .iter()
                .find(|p| p["id"] == request["preview"])
                .context("Unknown preview")?;
            let frame = preview::frame(
                &result["preview"],
                p["format"].as_str().unwrap(),
                lang,
                rtl,
                dark && p["paper"] != true,
            )
            .context("Cannot display this preview")?;
            return Ok(json!({"preview":frame,"shape":p["shape"],"paper":p["paper"]==true}));
        }
        if output == "file" {
            let format = rows(&raw["contributes"]["export"])
                .iter()
                .find(|p| p["command"] == name)
                .unwrap()["format"]
                .as_str()
                .unwrap();
            let file = preview::clean(
                format,
                result["file"].as_str().context("Expected a file")?,
                name,
            )
            .context("Invalid file")?;
            return Ok(json!({"format":format,"file":file}));
        }
        ensure!(
            output == "edit"
                && result["edit"].as_object().is_some_and(|e| e.len() == 1
                    && (e.get("replace").or_else(|| e.get("insertAfter")))
                        .is_some_and(V::is_string)),
            "Invalid edit"
        );
        Ok(result)
    }
}
pub fn current_edit(
    original: &str,
    current: &str,
    same_document: bool,
    unlocked: bool,
) -> Result<()> {
    ensure!(unlocked, "Vault unavailable");
    ensure!(
        same_document && original == current,
        "The text changed while the plugin was working"
    );
    Ok(())
}
#[test]
fn stale() {
    assert!(current_edit("🙂", "🙂", true, true).is_ok());
    assert!(current_edit("أ", "ا", true, true).is_err());
    assert!(current_edit("", "", true, false).is_err());
}
