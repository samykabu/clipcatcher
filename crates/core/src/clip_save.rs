//! Hub-side clip saving and the durable bridge operation ledger.

use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::vault::{to_iso8601, validate_bridge_destination_segments, ClipRemoval};
use crate::{Error, Result, VaultService, WriteClipInput};

pub use crate::vault::clip_tree::{
    ClipFolder, ClipFolderTree, ClipPageIndex, ClipsReader, PageMatches, SavedClip, MAX_FOLDERS,
};
pub use crate::vault::list_destinations;

pub const HUB_PIPE_NAME: &str = r"\\.\pipe\clipperfeed-hub";

const CLIP_SAVE: &str = "clip.save";
const MAX_MARKDOWN_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BridgeClipMode {
    Page,
    Article,
    Selection,
}

/// Fields of the schema-validated `clip.save` payload.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeClipSaveInput {
    #[serde(flatten)]
    pub metadata: crate::web_page::PageMetadata,
    pub request_id: String,
    pub mode: BridgeClipMode,
    pub title: String,
    pub url: String,
    pub captured_at: String,
    pub markdown: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub category: Option<String>,
    pub feed_source: Option<String>,
    pub target_folder: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeClipError {
    pub code: String,
    pub message: String,
}

/// Wire-ready `clip.result` payload, including the nested result discriminator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "clip.result", rename_all = "camelCase")]
pub struct BridgeClipSaveOutcome {
    pub request_id: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<BridgeClipError>,
}

impl BridgeClipSaveOutcome {
    fn failed(request_id: String, code: &str, message: &str) -> Self {
        Self {
            request_id,
            ok: false,
            file_path: None,
            item_id: None,
            error: Some(BridgeClipError {
                code: code.into(),
                message: message.into(),
            }),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename = "clip.saved", rename_all = "camelCase")]
pub struct ClipSavedEvent {
    pub event_id: String,
    pub occurred_at: String,
    pub payload: ClipSavedPayload,
    /// Local index hint only. Never send a filesystem path to a plugin.
    #[serde(skip)]
    pub saved: crate::vault::WriteClipResult,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipSavedPayload {
    pub vault_id: String,
    pub item_id: String,
    pub title: String,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feed_source: Option<String>,
    pub tags: Vec<String>,
    pub capture_mode: BridgeClipMode,
}

/// An admitted operation. A NULL result is pending and an absent row is unknown.
pub struct BridgeOperation {
    pub op_kind: String,
    pub request_json: String,
    pub result_json: Option<String>,
}

type ClipSavedHandler = dyn Fn(&ClipSavedEvent) + Send + Sync;

pub struct BridgeOperationStore {
    conn: Connection,
    on_clip_saved: Option<Box<ClipSavedHandler>>,
}

impl BridgeOperationStore {
    /// Use the same `db_path` passed to `SubscriptionService::open` by the hub.
    pub fn open(db_path: &Path) -> Result<Self> {
        let conn = crate::storage::open(db_path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            conn.execute_batch("PRAGMA journal_mode = WAL;")?;
        }
        conn.execute_batch(
            "PRAGMA synchronous = FULL; PRAGMA secure_delete = ON;
             CREATE TABLE IF NOT EXISTS bridge_operations (
                 request_id TEXT PRIMARY KEY,
                 op_kind TEXT NOT NULL,
                 request_json TEXT NOT NULL,
                 result_json TEXT,
                 created_at TEXT NOT NULL
             );",
        )?;
        compact_receipts(&conn)?;
        Ok(Self {
            conn,
            on_clip_saved: None,
        })
    }

    /// Register an in-process consumer of newly completed `clip.saved` events.
    pub fn set_clip_saved_handler(
        &mut self,
        handler: impl Fn(&ClipSavedEvent) + Send + Sync + 'static,
    ) {
        self.on_clip_saved = Some(Box::new(handler));
    }

    pub fn get(&self, request_id: &str) -> Result<Option<BridgeOperation>> {
        Ok(self.conn.query_row(
            "SELECT op_kind, request_json, result_json FROM bridge_operations WHERE request_id = ?1",
            [request_id],
            |row| Ok(BridgeOperation {
                op_kind: row.get(0)?,
                request_json: row.get(1)?,
                result_json: row.get(2)?,
            }),
        ).optional()?)
    }

    fn get_dated(&self, request_id: &str) -> Result<Option<(BridgeOperation, String)>> {
        let created_at = self
            .conn
            .query_row(
                "SELECT created_at FROM bridge_operations WHERE request_id = ?1",
                [request_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(self.get(request_id)?.zip(created_at))
    }

    /// Persist the original request, or return the existing receipt for this ID.
    pub fn admit(
        &self,
        request_id: &str,
        op_kind: &str,
        request_json: &str,
    ) -> Result<BridgeOperation> {
        self.conn.execute(
            "INSERT INTO bridge_operations (request_id, op_kind, request_json, created_at)
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT(request_id) DO NOTHING",
            params![request_id, op_kind, request_json, to_iso8601(&Utc::now())],
        )?;
        Ok(self
            .get(request_id)?
            .ok_or(rusqlite::Error::QueryReturnedNoRows)?)
    }

    /// Record a final wire payload once. If false, read the existing receipt with `get`.
    pub fn complete(&self, request_id: &str, op_kind: &str, result_json: &str) -> Result<bool> {
        let compact = match op_kind {
            CLIP_SAVE | "rss.clip.save" => self.get(request_id)?
                .map(|r| compact_request(op_kind, &r.request_json)).transpose()?,
            _ => None,
        };
        let completed = self.conn.execute(
            "UPDATE bridge_operations SET result_json = ?3, request_json = coalesce(?4, request_json)
             WHERE request_id = ?1 AND op_kind = ?2 AND result_json IS NULL",
            params![request_id, op_kind, result_json, compact],
        )? == 1;
        if completed && self.conn.is_autocommit() && op_kind == "rss.clip.save" {
            self.trim_receipt_wal();
        }
        Ok(completed)
    }

    /// Advance Undo only across the hub's own picture rewrite. An intervening
    /// user edit must never become eligible for browser Undo.
    pub fn pictures_saved(&self, id: &str, before: &str, after: &str) -> Result<()> {
        self.conn.execute("UPDATE bridge_operations SET request_json=json_set(request_json,'$.sha256',?3)
            WHERE op_kind='clip.save' AND json_extract(result_json,'$.itemId')=?1
            AND json_extract(request_json,'$.sha256')=?2", params![id, before, after])?;
        Ok(())
    }

    // A busy reader can defer checkpointing. A completed save must still
    // return its durable outcome and emit the event exactly once.
    fn trim_receipt_wal(&self) {
        let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AdmittedClip {
    #[serde(default,skip_serializing_if="Option::is_none")]
    encrypted_id: Option<Uuid>,
    #[serde(default)]
    resumed: bool,
    vault_id: Option<String>,
    #[serde(flatten)]
    input: BridgeClipSaveInput,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UndoProof {
    vault_id: Option<String>,
    sha256: String,
}

// Pending operations keep the original admission until publication succeeds.
// Compact in the same statement as completion so retry always sees one form.
fn compact_request(kind: &str, raw: &str) -> Result<String> {
    if kind == CLIP_SAVE {
        if serde_json::from_str::<UndoProof>(raw).is_ok() {return Ok(raw.to_owned())}
        if let Ok(admitted) = serde_json::from_str::<AdmittedClip>(raw) {
            let input = admitted.input;
            let sha256 = DateTime::parse_from_rfc3339(&input.captured_at).ok()
                .map(|date| {
                    let write = vault_input(&input, date.with_timezone(&Utc));
                    let bytes = crate::vault::new_clip_document(
                        &write, write.id.as_deref().unwrap(), date.with_timezone(&Utc), Some(&input.captured_at));
                    format!("{:x}", Sha256::digest(bytes.as_bytes()))
                }).unwrap_or_default();
            return serde_json::to_string(&UndoProof { vault_id: admitted.vault_id, sha256 }).map_err(json_error);
        }
    } else if let Ok(mut value) = serde_json::from_str::<serde_json::Value>(raw) {
        if let Some(obj) = value.as_object_mut() {
            obj.remove("clip");
            obj.insert("sha256".into(), format!("{:x}", Sha256::digest(raw.as_bytes())).into());
            return serde_json::to_string(&value).map_err(json_error);
        }
    }
    Ok("{}".into())
}

fn compact_receipts(conn: &Connection) -> Result<()> {
    // Reads, then writes: the write lock is taken first.
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let mut count = 0;
    {
        let mut select = tx.prepare("SELECT request_id, op_kind, request_json FROM bridge_operations
            WHERE result_json IS NOT NULL AND op_kind IN ('clip.save','rss.clip.save')
            AND (json_type(request_json,'$.markdown') IS NOT NULL OR json_type(request_json,'$.clip') IS NOT NULL)")?;
        let mut rows = select.query([])?;
        while let Some(row) = rows.next()? {
            let compact = compact_request(&row.get::<_,String>(1)?, &row.get::<_,String>(2)?)?;
            count += tx.execute("UPDATE bridge_operations SET request_json=?1 WHERE request_id=?2",
                params![compact, row.get::<_, String>(0)?])?;
        }
    }
    tx.commit()?;
    if count > 0 {
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
    }
    Ok(())
}

/// L5 entry point: `write_clip_for_bridge(vault: &VaultService, store: &BridgeOperationStore,
/// input: BridgeClipSaveInput) -> Result<BridgeClipSaveOutcome>`.
/// Deserialize the validated `clip.save` payload as `BridgeClipSaveInput` and serialize
/// the returned outcome as the `clip.result` payload. An outer `Err` indicates a ledger
/// or serialization failure and should map to `internal` with a generic message.
pub fn write_clip_for_bridge(
    vault: &VaultService,
    store: &BridgeOperationStore,
    input: BridgeClipSaveInput,
) -> Result<BridgeClipSaveOutcome> {
    let request_id = input.request_id.clone();
    let mut proposed=None;
    let receipt = match store.get(&request_id)? {
        Some(receipt) => receipt,
        None => {
            // A save into a folder with its own key has no row here, ever: the
            // row would hold the whole request in a database the folder's key
            // does not protect. Its journal is the folder's own inbox.
            if matches!(vault.keyed_folder_of(input.target_folder.as_deref()), Ok(Some(_))) {
                return Ok(BridgeClipSaveOutcome::failed(
                    request_id,
                    "internal",
                    "This folder has its own key.",
                ));
            }
            if vault.vault_path().is_some_and(crate::storage::vault_encrypted) {
                proposed=Some(Uuid::new_v4());
            }
            let request_json = serde_json::to_string(&AdmittedClip {
                encrypted_id:proposed,
                resumed:false,
                vault_id: vault.configured_vault_id().map(str::to_owned),
                input,
            })
            .map_err(json_error)?;
            store.admit(&request_id, CLIP_SAVE, &request_json)?
        }
    };
    if receipt.op_kind != CLIP_SAVE {
        return Ok(BridgeClipSaveOutcome::failed(
            request_id,
            "duplicate_request",
            "Request ID belongs to another operation.",
        ));
    }
    if let Some(result) = receipt.result_json {
        return serde_json::from_str(&result).map_err(json_error);
    }

    // A second executor invalidates the first one's fast path durably before
    // it can publish. A crash then forces a lookup of the persisted random id.
    let original:AdmittedClip=serde_json::from_str(&receipt.request_json).map_err(json_error)?;
    if original.encrypted_id.is_some() && proposed!=original.encrypted_id {
        store.conn.execute("UPDATE bridge_operations SET request_json=json_set(request_json,'$.resumed',json('true')) WHERE request_id=? AND result_json IS NULL",[&request_id])?;
    }
    // Admission is committed separately. This transaction serializes pending clip
    // execution across connections and is rolled back if the hub exits mid-save.
    let tx = Transaction::new_unchecked(&store.conn, TransactionBehavior::Immediate)?;
    let receipt = store
        .get(&request_id)?
        .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    if let Some(result) = receipt.result_json {
        return serde_json::from_str(&result).map_err(json_error);
    }
    let admitted: AdmittedClip = serde_json::from_str(&receipt.request_json).map_err(json_error)?;
    let scope = admitted.vault_id.clone();
    let fresh=proposed.is_some() && proposed==admitted.encrypted_id && !admitted.resumed;
    let (outcome, event, proof) = save_admitted_clip(vault, admitted,fresh);
    if let Some(sha256) = proof {
        let proof = serde_json::to_string(&UndoProof { vault_id:scope, sha256 }).map_err(json_error)?;
        store.conn.execute("UPDATE bridge_operations SET request_json=?1 WHERE request_id=?2", params![proof,request_id])?;
    }
    let result_json = serde_json::to_string(&outcome).map_err(json_error)?;
    if !store.complete(&request_id, CLIP_SAVE, &result_json)? {
        return Err(rusqlite::Error::QueryReturnedNoRows.into());
    }
    tx.commit()?;
    store.trim_receipt_wal();
    if let (Some(handler), Some(event)) = (&store.on_clip_saved, event) {
        handler(&event);
    }
    Ok(outcome)
}

fn save_admitted_clip(
    vault: &VaultService,
    admitted: AdmittedClip,
    fresh:bool,
) -> (BridgeClipSaveOutcome, Option<ClipSavedEvent>, Option<String>) {
    let AdmittedClip { vault_id, input,encrypted_id,.. } = admitted;
    let fail = |code, message| {
        (
            BridgeClipSaveOutcome::failed(input.request_id.clone(), code, message), None,
            None,
        )
    };
    let Ok(date) = DateTime::parse_from_rfc3339(&input.captured_at) else {
        return fail(
            "invalid_request",
            "Capture time must be an RFC 3339 timestamp with an offset.",
        );
    };
    if validate_bridge_destination_segments(input.target_folder.as_deref()).is_err() {
        return fail("invalid_request", "Clip destination is invalid.");
    }
    if input.markdown.is_empty() || input.markdown.len() > MAX_MARKDOWN_BYTES {
        return fail(
            "unsupported_content",
            "Clip content is empty or exceeds the size limit.",
        );
    }
    let Some(vault_id) = vault_id else {
        return fail("vault_unavailable", "Select a vault before saving clips.");
    };

    let mut write = vault_input(&input, date.with_timezone(&Utc));
    if let Some(id)=encrypted_id{write.id=Some(format!("bridge-{id}"));}
    let saved = match vault.create_or_resume_bridge_clip(&write, &input.captured_at, &vault_id,fresh) {
        Ok(saved) => saved,
        Err(error) => {
            let (code, message) = match error {
                Error::VaultNotFound { .. } | Error::VaultIdentityMismatch { .. } => {
                    ("vault_unavailable", "The selected vault is unavailable.")
                }
                Error::VaultReadOnly { .. } | Error::VaultDestinationReadOnly { .. } => {
                    ("vault_read_only", "The clip destination is not writable.")
                }
                Error::Io { source, .. }
                    if source.kind() == std::io::ErrorKind::PermissionDenied =>
                {
                    ("vault_read_only", "The clip destination is not writable.")
                }
                Error::InvalidFeedUrl(_) => ("unsupported_content", "Clip title is empty."),
                Error::VaultPathOutside(_) | Error::VaultReparsePoint(_) => {
                    ("invalid_request", "Clip destination is invalid.")
                }
                _ => ("internal", "The clip could not be saved."),
            };
            return fail(code, message);
        }
    };
    let outcome = BridgeClipSaveOutcome {
        request_id: input.request_id,
        ok: true,
        file_path: Some(saved.relative_path.clone()),
        item_id: Some(saved.id.clone()),
        error: None,
    };
    let event = ClipSavedEvent {
        saved: saved.clone(),
        event_id: Uuid::new_v4().to_string(),
        occurred_at: to_iso8601(&Utc::now()),
        payload: ClipSavedPayload {
            vault_id,
            item_id: saved.id,
            title: input.title,
            url: input.url,
            category: input.category.filter(|value| !value.is_empty()),
            feed_source: input.feed_source.filter(|value| !value.is_empty()),
            tags: input.tags,
            capture_mode: input.mode,
        },
    };
    (outcome, Some(event), crate::storage::sealed_at(&saved.path).then_some(saved.revision.content_hash))
}

fn vault_input(input: &BridgeClipSaveInput, date: DateTime<Utc>) -> WriteClipInput {
    WriteClipInput {
        // The logical ID survives a crash between file publication and the SQLite commit.
        id: Some(inbox_clip_id(&input.request_id)),
        title: input.title.clone(),
        url: input.url.clone(),
        date: Some(date),
        metadata: input.metadata.clone(),
        tags: input.tags.clone(),
        category: Some(input.category.clone().unwrap_or_default()),
        feed_source: Some(input.feed_source.clone().unwrap_or_default()),
        body: input.markdown.clone(),
        subdir: input.target_folder.clone(),
        ..WriteClipInput::default()
    }
}

/// The id of the clip that the `clip.save` with this request id makes when it
/// is filed without a ledger row. The request id decides it, so filing the
/// same request twice makes one clip.
pub fn inbox_clip_id(request_id: &str) -> String {
    format!("bridge-{:x}", Sha256::digest(request_id.as_bytes()))
}

/// A clip filed from the inbox of a folder with its own key.
pub struct FiledClip {
    pub outcome: BridgeClipSaveOutcome,
    /// SHA-256 of the file as stored, for a later undo. `None` on a failure.
    pub sha256: Option<String>,
}

/// File a `clip.save` that waited in the inbox of a folder with its own key.
/// No row is written to `bridge_operations`: the inbox file is the journal,
/// and the caller removes it once this has answered `ok`.
///
/// Calling it again for the same request finds the clip it made and writes
/// nothing; if that clip was edited meanwhile, it fails and the clip stays.
pub fn file_inbox_clip(vault: &VaultService, input: BridgeClipSaveInput) -> FiledClip {
    let admitted = AdmittedClip {
        encrypted_id: None,
        resumed: false,
        vault_id: vault.configured_vault_id().map(str::to_owned),
        input,
    };
    // No `clip.saved` event: plugins get nothing from such a folder.
    let (outcome, _event, sha256) = save_admitted_clip(vault, admitted, false);
    FiledClip { outcome, sha256 }
}

/// Take back a clip that [`file_inbox_clip`] made, while its bytes are still
/// the ones it wrote and the save is no older than [`UNDO_WINDOW`]. The clip
/// is found by its id: no receipt holds the path of a clip in such a folder.
pub fn undo_inbox_clip(
    vault: &VaultService,
    request_id: &str,
    sha256: &str,
    saved_at: &str,
    now: DateTime<Utc>,
    remove: impl FnMut(&Path) -> std::io::Result<()>,
) -> Result<ClipUndo> {
    let recent = DateTime::parse_from_rfc3339(saved_at).is_ok_and(|saved| {
        let age = now.signed_duration_since(saved);
        age >= chrono::TimeDelta::seconds(-2) && age <= UNDO_WINDOW
    });
    if !recent {
        return Ok(ClipUndo::Expired);
    }
    Ok(match vault.remove_unchanged_clip_by_id(&inbox_clip_id(request_id), sha256, remove)? {
        ClipRemoval::Removed => ClipUndo::Removed,
        ClipRemoval::Changed => ClipUndo::Changed,
        ClipRemoval::Missing => ClipUndo::Missing,
    })
}

/// How long after a save the popup may take it back.
pub const UNDO_WINDOW: chrono::TimeDelta = chrono::TimeDelta::hours(1);

/// Wire states of `clip.undo.result`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ClipUndo {
    Removed,
    Changed,
    Missing,
    Expired,
    Unknown,
}

/// Take back one recent `clip.save`. The receipt written by that save is the only
/// source of the path and of the expected bytes, so a caller can name nothing the
/// bridge did not create, and an edited file is always kept.
pub fn undo_clip_for_bridge(
    vault: &VaultService,
    store: &BridgeOperationStore,
    op_id: &str,
    remove: impl FnMut(&Path) -> std::io::Result<()>,
) -> Result<ClipUndo> {
    undo_clip_at(vault, store, op_id, Utc::now(), remove)
}

/// [`undo_clip_for_bridge`] at a given time.
pub fn undo_clip_at(
    vault: &VaultService,
    store: &BridgeOperationStore,
    op_id: &str,
    now: DateTime<Utc>,
    remove: impl FnMut(&Path) -> std::io::Result<()>,
) -> Result<ClipUndo> {
    let Some((receipt, created_at)) = store.get_dated(op_id)? else {
        return Ok(ClipUndo::Unknown);
    };
    let (CLIP_SAVE, Some(result)) = (receipt.op_kind.as_str(), receipt.result_json) else {
        return Ok(ClipUndo::Unknown);
    };
    let saved: BridgeClipSaveOutcome = serde_json::from_str(&result).map_err(json_error)?;
    let UndoProof { vault_id, sha256 } =
        serde_json::from_str(&receipt.request_json).map_err(json_error)?;
    let (true, Some(relative), Some(vault_id)) = (saved.ok, saved.file_path, vault_id) else {
        return Ok(ClipUndo::Unknown);
    };
    if vault.configured_vault_id() != Some(vault_id.as_str()) {
        return Ok(ClipUndo::Unknown);
    }
    // Receipts keep whole seconds, so allow the clock that much slack.
    let recent = DateTime::parse_from_rfc3339(&created_at).is_ok_and(|created| {
        let age = now.signed_duration_since(created);
        age >= chrono::TimeDelta::seconds(-2) && age <= UNDO_WINDOW
    });
    if !recent {
        return Ok(ClipUndo::Expired);
    }
    let removal = vault.remove_unchanged_bridge_clip(
        &sha256,
        &vault_id,
        &relative,
        remove,
    )?;
    Ok(match removal {
        ClipRemoval::Removed => ClipUndo::Removed,
        ClipRemoval::Changed => ClipUndo::Changed,
        ClipRemoval::Missing => ClipUndo::Missing,
    })
}

/// Move a file to the Windows recycle bin. Where a drive has no recycle bin,
/// Windows deletes the file instead.
pub fn move_to_recycle_bin(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    return crate::winfs::recycle_file(path);
    #[cfg(not(windows))]
    std::fs::remove_file(path)
}

fn json_error(error: serde_json::Error) -> Error {
    Error::SerializeError(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::HUB_PIPE_NAME;

    #[test]
    fn compacting_receipts_survives_a_commit_between_its_read_and_its_write() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("clipperfeed.db");
        let store = super::BridgeOperationStore::open(&db).unwrap();
        store.conn.execute(
            "INSERT INTO bridge_operations VALUES('r','rss.clip.save','{\"clip\":{\"title\":\"t\"}}','{}','now')", []).unwrap();
        let outcome = crate::feed::interleave::writer_before_next_write(&store.conn, &db);
        super::compact_receipts(&store.conn).unwrap();
        crate::feed::interleave::assert_turned_away(&outcome);
        let kept: String = store.conn
            .query_row("SELECT request_json FROM bridge_operations", [], |r| r.get(0)).unwrap();
        assert!(!kept.contains("clip"), "{kept}");
    }

    #[test]
    fn hub_pipe_name_matches_typescript_contract() {
        let source = include_str!("../../../packages/contracts/src/index.ts");
        let literal = source
            .lines()
            .find_map(|line| line.strip_prefix("export const HUB_PIPE_NAME = "))
            .unwrap()
            .trim_end_matches(';');
        assert_eq!(
            serde_json::from_str::<String>(literal).unwrap(),
            HUB_PIPE_NAME
        );
    }
}
