//! API 1.3 declarations and the value checks shared by settings and options.
use crate::manifest::{ManifestError, PluginManifest};
use serde_json::{json, Value as V};
use std::sync::LazyLock;
static SCHEMA: LazyLock<V> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../packages/contracts/schemas/plugin-manifest/v1.json"
    ))
    .unwrap()
});
pub fn rows(v: &V) -> &[V] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn require(ok: bool, msg: &str) -> Result<(), ManifestError> {
    if ok {
        Ok(())
    } else {
        Err(ManifestError::Invalid(msg.into()))
    }
}
// Only the vocabulary used by the contribution declarations. Base manifest
// fields, command names and API ranges have their own parsers in manifest.rs.
fn matches_schema(v: &V, s: &V) -> bool {
    if s.get("$ref").is_some() {
        return matches_schema(v, &SCHEMA["$defs"]["field"]);
    }
    if let Some(values) = s["enum"].as_array() {
        return values.contains(v);
    }
    let max = |k: &str| s[k].as_u64().unwrap_or(u64::MAX) as usize;
    match s["type"].as_str() {
        Some("object") => v.as_object().is_some_and(|o| {
            o.len() >= s["minProperties"].as_u64().unwrap_or(0) as usize
                && o.len() <= max("maxProperties")
                && rows(&s["required"])
                    .iter()
                    .all(|k| o.contains_key(k.as_str().unwrap()))
                && o.iter().all(|(k, val)| {
                    let rule = s["properties"].get(k).unwrap_or(&s["additionalProperties"]);
                    rule != false && matches_schema(val, rule)
                })
        }),
        Some("array") => v.as_array().is_some_and(|a| {
            a.len() >= s["minItems"].as_u64().unwrap_or(0) as usize
                && a.len() <= max("maxItems")
                && a.iter()
                    .enumerate()
                    .all(|(i, item)| !a[..i].contains(item) && matches_schema(item, &s["items"]))
        }),
        Some("string") => v.as_str().is_some_and(|t| {
            t.chars().count() <= max("maxLength")
                && t.chars().count() >= s["minLength"].as_u64().unwrap_or(0) as usize
                && match s["pattern"].as_str() {
                    Some(p) if p.contains("A-Z") => {
                        t.starts_with(|c: char| c.is_ascii_alphabetic())
                            && t.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                    }
                    Some(p) if p.contains("[.-]") => t.split(['.', '-']).all(|part| {
                        !part.is_empty()
                            && part
                                .bytes()
                                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                    }),
                    _ => true,
                }
        }),
        Some("integer") => v
            .as_u64()
            .is_some_and(|n| n >= 1 && n <= max("maximum") as u64),
        Some("number") => v.is_number(),
        Some("boolean") => v.is_boolean(),
        None => true,
        _ => false,
    }
}
pub fn valid(f: &V, v: &V) -> bool {
    let text = || {
        v.as_str()
            .filter(|t| t.chars().count() <= f["maxLength"].as_u64().unwrap_or(4096) as usize)
    };
    match f["type"].as_str().unwrap_or("") {
        "toggle" => v.is_boolean(),
        "choice" => rows(&f["choices"]).iter().any(|c| c["value"] == *v),
        "number" => v.as_f64().is_some_and(|n| {
            let min = f["min"].as_f64();
            n >= min.unwrap_or(f64::MIN)
                && n <= f["max"].as_f64().unwrap_or(f64::MAX)
                && f["step"].as_f64().is_none_or(|step| {
                    let q = (n - min.unwrap_or(0.)) / step;
                    (q - q.round()).abs() < 1e-8
                })
        }),
        "text" | "longText" => text().is_some(),
        "colour" => text().is_some_and(|t| {
            t.len() == 7 && t.starts_with('#') && t[1..].bytes().all(|b| b.is_ascii_hexdigit())
        }),
        "folder" => text().is_some_and(|t| {
            !t.contains(['\\', ':', '\0'])
                && t.split('/')
                    .all(|p| !p.is_empty() && p != "." && !p.ends_with(['.', ' ']))
        }),
        _ => false,
    }
}
pub fn values(fields: &[V], supplied: &V, repair: bool) -> Result<(V, Vec<String>), ManifestError> {
    let mut result = json!({});
    let mut lost = vec![];
    for (k, v) in supplied
        .as_object()
        .ok_or_else(|| ManifestError::Invalid("Expected field values".into()))?
    {
        if fields.iter().any(|f| f["key"] == *k && valid(f, v)) {
            result[k] = v.clone()
        } else {
            require(repair, "Invalid field value")?;
            lost.push(k.clone())
        }
    }
    for f in fields {
        let k = f["key"].as_str().unwrap();
        if result[k].is_null() && !f["default"].is_null() {
            result[k] = f["default"].clone()
        }
    }
    Ok((result, lost))
}
pub fn validate(m: &V) -> Result<(), ManifestError> {
    for k in [
        "commands",
        "network",
        "category",
        "previews",
        "settings",
        "options",
        "contributes",
        "locales",
    ] {
        if let Some(v) = m.get(k) {
            require(matches_schema(v, &SCHEMA["properties"][k]), k)?
        }
    }
    let has = |c: &str| rows(&m["capabilities"]).iter().any(|v| v == c);
    let old = semver::VersionReq::parse(&super::manifest::normalize_semver_range(
        m["apiRange"].as_str().unwrap(),
    ))
    .is_ok_and(|r| r.matches(&semver::Version::new(1, 2, 0)));
    require(
        if m.get("network").is_some() {
            has("network.request")
        } else {
            old || !has("network.request")
        },
        "network.hosts",
    )?;
    require(
        rows(&m["settings"]).len() + rows(&m["options"]).len() <= 40,
        "Too many fields",
    )?;
    for (list, key) in [("settings", "key"), ("options", "key"), ("previews", "id")] {
        let a = rows(&m[list]);
        for (i, f) in a.iter().enumerate() {
            require(!a[..i].iter().any(|g| g[key] == f[key]), "Duplicate key")?;
            if list == "previews" {
                continue;
            }
            require(
                if list == "settings" {
                    f.get("remember").is_none()
                } else {
                    f.get("scope").is_none()
                },
                "Invalid field scope",
            )?;
            require(
                f["scope"] != "app"
                    || matches!(
                        f["type"].as_str(),
                        Some("toggle" | "choice" | "number" | "colour")
                    ),
                "Private setting",
            )?;
            require(
                f["step"].as_f64().is_none_or(|n| n > 0.)
                    && f["min"]
                        .as_f64()
                        .zip(f["max"].as_f64())
                        .is_none_or(|(a, b)| a <= b),
                "Invalid bounds",
            )?;
            require(
                f["type"] != "choice" || !rows(&f["choices"]).is_empty(),
                "Missing choices",
            )?;
            require(
                f.get("default").is_none_or(|v| valid(f, v)),
                "Invalid default",
            )?;
            if let Some(cond) = f["showWhen"].as_object() {
                for (k, v) in cond {
                    require(
                        a.iter().any(|g| g != f && g["key"] == *k && valid(g, v)),
                        "Invalid condition",
                    )?
                }
            }
        }
    }
    let preview = |x: &V| rows(&m["previews"]).iter().any(|p| p["id"] == *x);
    let commands = rows(&m["commands"]);
    for c in commands {
        require(
            c.get("preview").is_none_or(preview)
                && rows(&c["options"])
                    .iter()
                    .all(|k| rows(&m["options"]).iter().any(|f| f["key"] == *k)),
            "Unknown preview or option",
        )?;
        require(
            match c["input"].as_str() {
                Some("selection") => has("editor.selection.read"),
                Some("block") => has("editor.block.read"),
                Some("document") => has("editor.document.read"),
                Some("clip") => has("clip.current.read"),
                Some("clips") => has("jobs.clips.read"),
                _ => true,
            },
            "Missing reading permission",
        )?;
        require(
            match c["output"].as_str() {
                Some("edit") => has("editor.selection.replace"),
                Some("file") => {
                    has("jobs.file.write")
                        && rows(&m["contributes"]["export"])
                            .iter()
                            .any(|e| e["command"] == c["name"])
                }
                Some("pdf") => has("jobs.document.write"),
                _ => true,
            },
            "Missing output permission or format",
        )?;
    }
    if let Some(places) = m["contributes"].as_object() {
        for (place, items) in places {
            for item in rows(items) {
                require(
                    match place.as_str() {
                        "codeBlocks" => has("editor.codeblock.read") && preview(&item["preview"]),
                        "sidebarPanel" => {
                            (item["input"] != "clip" || has("clip.current.read"))
                                && preview(&item["preview"])
                        }
                        _ => {
                            commands.iter().any(|c| c["name"] == item["command"])
                                && (place != "folderMenu"
                                    || !rows(&m["folderActions"])
                                        .iter()
                                        .any(|a| a["command"] == item["command"]))
                        }
                    },
                    "Invalid contribution",
                )?;
            }
        }
    }
    Ok(())
}
impl PluginManifest {
    pub fn approval(&self) -> Vec<String> {
        let mut set = self.capabilities.clone();
        for host in rows(&self.raw["network"]["hosts"]) {
            set.push(format!("site:{}", host.as_str().unwrap()))
        }
        for c in rows(&self.raw["commands"]) {
            if let Some(input) = c["input"].as_str().filter(|i| *i != "none") {
                // Legacy folder jobs already grant exactly the chosen clips.
                if input != "clips" || !self.folder_actions.iter().any(|a| c["name"] == a.command) {
                    set.push(format!("input:{input}"))
                }
            }
        }
        for (place, key) in [("codeBlocks", "language"), ("sidebarPanel", "id")] {
            for item in rows(&self.raw["contributes"][place]) {
                set.push(format!(
                    "auto:{place}:{}:{}:{}",
                    item[key], item["input"], item["preview"]
                ))
            }
        }
        set.sort();
        set.dedup();
        set
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bundled::covers, validate_manifest_full};
    #[test]
    fn one_field_schema_checks_and_repairs_values() {
        let fields = json!([
         {"key":"size","type":"number","min":1,"step":2,"max":5,"default":3},
         {"key":"text","type":"longText","maxLength":2},
         {"key":"title","type":"text","maxLength":1},
         {"key":"folder","type":"folder"},
         {"key":"shade","type":"colour"},
         {"key":"flag","type":"toggle"},
         {"key":"pick","type":"choice","choices":[{"value":"a"}]},
         {"key":"hint","type":"info"}
        ]);
        let good = json!({"size":5,"text":"🙂أ","title":"ب","folder":"مجلد/one","shade":"#10BfFF","flag":false,"pick":"a"});
        assert_eq!(values(rows(&fields), &good, false).unwrap().0, good);
        let bad = json!({"size":4,"text":"abc","title":"ab","folder":"../one","shade":"red","flag":1,"pick":"b","hint":"x","gone":0});
        assert!(values(rows(&fields), &bad, false).is_err());
        let (fixed, removed) = values(rows(&fields), &bad, true).unwrap();
        assert_eq!(fixed, json!({"size":3}));
        assert_eq!(removed.len(), 9);
    }
    #[test]
    fn site_and_automatic_preview_changes_require_approval() {
        let mut v: V =
            serde_json::from_str(include_str!("../../../plugins/diagrams/manifest.json")).unwrap();
        v["capabilities"]
            .as_array_mut()
            .unwrap()
            .push(json!("network.request"));
        let parse = |v: &V| validate_manifest_full(&v.to_string());
        assert!(parse(&v).is_err());
        v["network"] = json!({"hosts":["one.example"]});
        let first = parse(&v).unwrap();
        v["network"]["hosts"] = json!(["two.example", "one.example"]);
        let more = parse(&v).unwrap();
        assert!(!covers(&first.approval(), &more));
        assert!(covers(&more.approval(), &first));
        v["contributes"]["codeBlocks"][0]["language"] = json!("other");
        assert!(!covers(&more.approval(), &parse(&v).unwrap()));
    }
}
