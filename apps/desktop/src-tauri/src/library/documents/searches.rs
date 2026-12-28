//! Saved searches of a vault. Each is one JSON record of kind "search" in the vault's own database,
//! beside its saved views, so it is encrypted with the vault and never leaves it. The table is made
//! on first use, so a database from before saved searches needs no step of its own.
use super::*;

/// How many searches a vault keeps.
const MOST: usize = 50;
const LONGEST: usize = 400;

pub(super) fn run(s: &AppState, cmd: &str, r: &Value) -> Reply<Value> {
    let _lock = s.library.settings.lock().map_err(failure)?;
    let mut all = list(s, "search")?;
    match cmd {
        "search_save" => {
            let text = key(r, "text")?.trim().to_owned();
            let scope = r["scope"]
                .as_str()
                .filter(|scope| matches!(*scope, "everything" | "clips" | "articles"))
                .ok_or_else(invalid)?;
            if text.chars().count() > LONGEST {
                return Err(invalid());
            }
            let lower = text.to_lowercase();
            let kept = all.iter().any(|v| {
                v["scope"] == scope && v["text"].as_str().is_some_and(|t| t.to_lowercase() == lower)
            });
            if !kept {
                if all.len() >= MOST {
                    return Err(ClipError::new(
                        "conflict",
                        "50 searches are kept already. Remove one first.",
                    ));
                }
                // `n` keeps the order of searches saved within the same second.
                let n = all.iter().filter_map(|v| v["n"].as_i64()).max().unwrap_or(0) + 1;
                let saved = json!({"text":text,"scope":scope,"savedAt":chrono::Utc::now().timestamp(),"n":n});
                all.push(put(s, "search", saved)?);
            }
        }
        "search_delete" => {
            let id = key(r, "id")?;
            if !all.iter().any(|v| v["id"] == id) {
                return Err(missing());
            }
            remove(s, "search", id)?;
            all.retain(|v| v["id"] != id);
        }
        "searches_list" => {}
        _ => return Err(invalid()),
    }
    all.sort_by_key(|v| {
        std::cmp::Reverse((v["savedAt"].as_i64().unwrap_or(0), v["n"].as_i64().unwrap_or(0)))
    });
    Ok(json!(all
        .iter()
        .map(|v| json!({"id":v["id"],"text":v["text"],"scope":v["scope"],"savedAt":v["savedAt"]}))
        .collect::<Vec<_>>()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(dir: &Path) -> AppState {
        crate::build_state(dir.join("vault.db"), Some(dir.join("config.json"))).unwrap()
    }
    fn save(s: &AppState, text: &str, scope: &str) -> Reply<Value> {
        run(s, "search_save", &json!({"vaultId":"one","text":text,"scope":scope}))
    }
    /// The code a refused command answers with.
    fn code(answer: Reply<Value>) -> String {
        serde_json::to_value(answer.unwrap_err()).unwrap()["code"].as_str().unwrap().to_owned()
    }
    fn texts(list: &Value) -> Vec<&str> {
        list.as_array().unwrap().iter().map(|v| v["text"].as_str().unwrap()).collect()
    }

    #[test]
    fn saved_searches_are_kept_newest_first_without_doubles() {
        let dir = tempfile::tempdir().unwrap();
        let s = state(dir.path());
        assert_eq!(run(&s, "searches_list", &json!({})).unwrap(), json!([]));
        save(&s, "  tag:rust file ", "clips").unwrap();
        save(&s, "ملفات \"plain text\"", "everything").unwrap();
        let list = save(&s, "TAG:RUST FILE", "clips").unwrap();
        assert_eq!(texts(&list), ["ملفات \"plain text\"", "tag:rust file"], "trimmed, newest first, no second copy");
        let list = save(&s, "tag:rust file", "articles").unwrap();
        assert_eq!(list.as_array().unwrap().len(), 3, "the same words in another place are another search");
        let first = &list[0];
        assert_eq!(first["scope"], "articles");
        assert!(first["id"].as_str().is_some_and(|id| !id.is_empty()));
        assert!(first["savedAt"].as_i64().unwrap() > 1_700_000_000);
        assert!(first.get("n").is_none(), "only the fields of the contract go out");
    }

    #[test]
    fn saved_searches_stay_in_the_vault_database_and_can_be_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let id = {
            let s = state(dir.path());
            save(&s, "is:unread borrow", "articles").unwrap()[0]["id"].clone()
        };
        // A second start reads them from the same database file.
        let s = state(dir.path());
        let list = run(&s, "searches_list", &json!({})).unwrap();
        assert_eq!(texts(&list), ["is:unread borrow"]);
        assert_eq!(list[0]["id"], id);
        let db = clipperfeed_core::storage::open(&s.feed.db_path).unwrap();
        let rows: i64 = db
            .query_row("SELECT count(*) FROM library_documents WHERE kind='search'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 1, "one record in the vault's own database");
        assert_eq!(run(&s, "search_delete", &json!({"id":id})).unwrap(), json!([]));
        assert_eq!(code(run(&s, "search_delete", &json!({"id":id}))), "not_found");
        assert_eq!(run(&state(dir.path()), "searches_list", &json!({})).unwrap(), json!([]));
    }

    #[test]
    fn a_database_from_before_saved_searches_gains_them_on_first_use() {
        let dir = tempfile::tempdir().unwrap();
        let s = state(dir.path());
        // An older database: the documents table is not there yet, or holds only other kinds.
        let db = clipperfeed_core::storage::open(&s.feed.db_path).unwrap();
        db.execute_batch("DROP TABLE IF EXISTS library_documents;").unwrap();
        drop(db);
        assert_eq!(run(&s, "searches_list", &json!({})).unwrap(), json!([]));
        put(&s, "view", json!({"id":"v1","kind":"clips","name":"Cards","order":0})).unwrap();
        assert_eq!(texts(&save(&s, "file", "everything").unwrap()), ["file"]);
        assert_eq!(list(&s, "view").unwrap().len(), 1, "what was there stays");
    }

    #[test]
    fn saved_searches_refuse_what_does_not_fit() {
        let dir = tempfile::tempdir().unwrap();
        let s = state(dir.path());
        assert_eq!(code(save(&s, "   ", "clips")), "invalid_input");
        assert_eq!(code(save(&s, "file", "nowhere")), "invalid_input");
        assert_eq!(code(save(&s, &"x".repeat(401), "clips")), "invalid_input");
        assert!(save(&s, &"ي".repeat(400), "clips").is_ok(), "400 letters, whatever their bytes");
        assert_eq!(code(run(&s, "search_delete", &json!({}))), "invalid_input");
        for n in 1..MOST {
            save(&s, &format!("search {n}"), "everything").unwrap();
        }
        assert_eq!(code(save(&s, "one too many", "everything")), "conflict");
        assert_eq!(save(&s, "SEARCH 7", "everything").unwrap().as_array().unwrap().len(), MOST, "one that is kept already is still answered");
    }
}
