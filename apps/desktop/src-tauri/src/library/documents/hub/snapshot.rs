//! Keep a short-lived, in-memory copy of rows that cascade on removal.
//! The connection owns its TEMP schema. Dropping it also drops the snapshot.
use super::*;
use std::sync::LazyLock;

struct Snapshot {
    connection: Connection,
    tables: Vec<&'static str>,
}
static SAVED: LazyLock<Mutex<HashMap<String, Arc<Mutex<Snapshot>>>>> = LazyLock::new(Default::default);

pub(crate) fn clear() {
    SAVED.lock().unwrap().clear();
}
pub(super) fn save(
    s: &AppState,
    r: &Value,
    cmd: &'static str,
    id: Option<&str>,
    reset: bool,
) -> Reply<Value> {
    let connection = db(s)?;
    connection
        .execute_batch("PRAGMA temp_store=MEMORY; PRAGMA foreign_keys=ON")
        .map_err(failure)?;
    let tx = connection.unchecked_transaction().map_err(failure)?;
    let mut tables = vec![];
    let mut capture = |name: &'static str, field: &str| -> Reply<()> {
        let sql=format!("CREATE TEMP TABLE saved_{name} AS SELECT * FROM main.{name} WHERE ?1 IS NULL OR {field}=?1");
        tx.execute(&sql, [id]).map_err(failure)?;
        tables.push(name);
        Ok(())
    };
    if id.is_some() {
        capture("subscriptions", "id")?;
        capture("feed_entries", "subscription_id")?;
        capture("feed_fetch_state", "subscription_id")?;
        capture("feed_addresses", "subscription_id")?;
    } else {
        capture("classifier_activity", "NULL")?;
        if reset {
            capture("clip_labels", "NULL")?
        }
    }
    if reset || id.is_some() {
        capture("feed_topics", "subscription_id")?;
        capture("classifier_training_records", "source_ref")?;
    }
    tx.commit().map_err(failure)?;
    let undo = token(r, cmd, json!(id))?;
    let k = key(&undo, "token")?.to_owned();
    SAVED
        .lock()
        .map_err(failure)?
        .insert(k.clone(), Arc::new(Mutex::new(Snapshot { connection, tables })));
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(30)).await;
        if let Ok(mut map) = SAVED.lock() {
            map.remove(&k);
        }
    });
    Ok(undo)
}
pub(super) fn restore(r: &Value, cmd: &str) -> Reply<Value> {
    let token = key(r, "token")?;
    restore_token(r, cmd, |id| {
        let saved = SAVED.lock().map_err(failure)?.get(token).cloned().ok_or_else(missing)?;
        let saved = saved.lock().map_err(failure)?;
        let tx = saved.connection.unchecked_transaction().map_err(failure)?;
        for table in &saved.tables {
            tx.execute(
                &format!("INSERT INTO main.{table} SELECT * FROM temp.saved_{table}"),
                [],
            )
            .map_err(|_| conflict())?;
        }
        tx.commit().map_err(failure)?;
        SAVED.lock().map_err(failure)?.remove(token);
        Ok(id.take())
    })
}
pub(super) fn learning(s: &AppState, cmd: &str, r: &Value) -> Reply<Value> {
    let classifier = s.classifier.lock().map_err(failure)?;
    let answer = if cmd == "learning_undo" {
        restore(r, cmd)?;
        Value::Null
    } else {
        let reset = cmd == "learning_reset";
        let undo = save(s, r, "learning_undo", None, reset)?;
        if reset {
            classifier.reset_evidence().map_err(failure)?
        } else {
            classifier.clear_activity().map_err(failure)?;
        }
        json!({"undo":undo})
    };
    Ok(answer)
}
