//! What a plugin can and can't do, in plain words, taken from its manifest.

use crate::host_api::{CAP_ITEM_READ, CAP_NETWORK, CAP_VAULT_READ, CAP_WRITE_PROPOSE};
use crate::jobs::{CAP_FOLDER_ACTION, CAP_JOB_DOCUMENT, CAP_JOB_READ};
use crate::manifest::PluginManifest;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Permissions {
    pub can: Vec<String>,
    pub cannot: Vec<String>,
}

pub fn describe(manifest: &PluginManifest) -> Permissions {
    let has = |cap: &str| manifest.capabilities.iter().any(|c| c == cap);
    // Reading comes first, as in the approval screen, whatever the manifest's order.
    let rank = |cap: &str| match cap {
        CAP_JOB_READ => 0,
        CAP_FOLDER_ACTION => 1,
        CAP_JOB_DOCUMENT => 2,
        _ => 3,
    };
    let mut capabilities: Vec<&str> = manifest.capabilities.iter().map(String::as_str).collect();
    capabilities.sort_by_key(|cap| rank(cap));
    let mut can: Vec<String> = capabilities
        .iter()
        .map(|cap| sentence(cap, manifest))
        .collect();

    // No plugin can: a manifest that asks for `vault.write` is refused.
    if has(CAP_NETWORK)
        && capabilities
            .iter()
            .any(|c| c.ends_with(".read") || c.starts_with("events."))
    {
        can.push(format!("It can send what it reads to {}", sites(manifest)));
    }
    let mut cannot = vec![if has("editor.selection.replace") {
        "Save, move or delete clips"
    } else {
        "Change or delete clips"
    }];
    if !has(CAP_VAULT_READ) && !has("clip.current.read") && !has("editor.codeblock.read") {
        cannot.push(if has(CAP_JOB_READ) {
            "Read other folders"
        } else {
            "Read your clips"
        });
    }
    if !has(CAP_NETWORK) {
        cannot.push("Go online");
    }
    if !manifest
        .approval()
        .iter()
        .any(|c| c.starts_with("events.") || c.starts_with("auto:"))
    {
        cannot.push("Run by itself");
    }
    Permissions {
        can,
        cannot: cannot.into_iter().map(String::from).collect(),
    }
}

pub(crate) fn sentence(capability: &str, manifest: &PluginManifest) -> String {
    match capability {
        CAP_JOB_READ => "Read the clips in a folder when you ask it to".into(),
        CAP_FOLDER_ACTION => {
            let labels: Vec<String> = manifest
                .folder_actions
                .iter()
                .map(|action| format!("“{}”", action.label))
                .collect();
            if labels.is_empty() {
                "Add an action to folders".into()
            } else {
                format!("Add {} to folders", labels.join(" and "))
            }
        }
        CAP_JOB_DOCUMENT => "Give ClipCatcher a finished document to save".into(),
        "events.clip.saved" => "Notice when you save a clip, and see its title and address".into(),
        "events.clip.classified" => {
            "Notice when you give a clip a category, and see which one".into()
        }
        "events.feed.item.upserted" => {
            "Notice when a feed has a new article, and see its title and address".into()
        }
        CAP_ITEM_READ => "See the titles and addresses of all your clips".into(),
        CAP_VAULT_READ => "Read the text of all your clips".into(),
        CAP_WRITE_PROPOSE => "Keep notes of its own in ClipCatcher".into(),
        CAP_NETWORK => format!("Go online to {}", sites(manifest)),
        "editor.selection.read" => "Read the text you select when you run it".into(),
        "editor.selection.replace" => {
            "Change the text you select when you run it. You can undo it.".into()
        }
        "editor.block.read" => "Read the current block when you run it".into(),
        "editor.document.read" => "Read the whole note you are editing when you run it".into(),
        "editor.codeblock.read" => format!(
            "Read {} code blocks in what you open",
            crate::declarations::rows(&manifest.raw["contributes"]["codeBlocks"])
                .iter()
                .map(|b| b["language"].as_str().unwrap())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        "clip.current.read" => "Read the open clip, including while its panel is showing".into(),
        "jobs.file.write" => "Give ClipCatcher a finished file to save where you choose".into(),
        other => format!("Use “{other}”"),
    }
}

fn sites(m: &PluginManifest) -> String {
    let hosts = crate::declarations::rows(&m.raw["network"]["hosts"]);
    if hosts.is_empty() {
        "any website".into()
    } else {
        hosts
            .iter()
            .filter_map(|h| h.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}
