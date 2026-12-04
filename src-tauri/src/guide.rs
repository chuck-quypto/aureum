//! The setup guide: sends one step's read-only summary and the conversation
//! to the provider the owner chose for suggestions, and previews the changes
//! it proposes. Applying them is a separate command the owner presses. HTTP
//! runs outside the vault lock.

use crate::suggester::{key_name, model_name, post_json};
use crate::vault::{CommandResult, Worker};
use aureum_core::guide::{self, GuideTurn};
use aureum_core::suggest::Provider;
use aureum_vault::{ClaudeEdits, EditsBy, EditsPreview, GuideSummary};
use serde::Serialize;
use serde_json::Value;

#[derive(Serialize)]
pub struct GuideReply {
    pub message: String,
    /// Identifies the reviewed edits held in this vault session.
    pub preview_id: Option<String>,
    /// What applying them would do, or why some can't be made.
    pub preview: EditsPreview,
    /// The answer as text, kept as the assistant's turn.
    pub raw: String,
}

fn edits(changes: &Value) -> CommandResult<ClaudeEdits> {
    serde_json::from_value(changes.clone())
        .map_err(|e| format!("The proposed changes could not be read: {e}."))
}

impl Worker {
    pub fn guide_ask(&self, step: &str, turns: &[GuideTurn]) -> CommandResult<GuideReply> {
        self.guide_ask_with(step, turns, post_json)
    }

    fn guide_ask_with(
        &self,
        step: &str,
        turns: &[GuideTurn],
        send: impl FnOnce(Provider, &str, &str, &str) -> CommandResult<String>,
    ) -> CommandResult<GuideReply> {
        let session = self.pin_session()?;
        let p = session.chosen_provider()?;
        let (key, model, summary) = session.with(|v| {
            Ok((
                v.meta_get(&key_name(p))?,
                v.meta_get(&model_name(p))?,
                v.guide_summary(step, &aureum_vault::today())?,
            ))
        })?;
        let key = key.ok_or_else(|| {
            format!(
                "Add your {} API key in Settings, AI provider, first.",
                p.label()
            )
        })?;
        let model = model.unwrap_or_else(|| p.default_model().to_owned());
        let body = guide::request_body(p, &model, step, &summary.text, turns).to_string();
        session.with(|_| Ok(()))?;
        let reply = send(p, &key, &model, &body).and_then(|reply| guide::parse_reply(p, &reply));
        let mut guard = session.guard()?;
        guard.active_vault()?;
        let (answer, raw) = reply?;
        let (preview_id, preview) = match edits(&answer.changes)
            .and_then(|edits| guard.preview_edits(edits, EditsBy::Guide))
        {
            Ok((id, preview)) => (Some(id), preview),
            Err(e) => (
                None,
                EditsPreview {
                    problems: vec![e],
                    ..Default::default()
                },
            ),
        };
        Ok(GuideReply {
            message: answer.message,
            preview_id,
            preview,
            raw,
        })
    }
}

type State<'a> = tauri::State<'a, Worker>;

#[tauri::command]
pub fn guide_summary(worker: State<'_>, step: String) -> CommandResult<GuideSummary> {
    worker.with(|v| v.guide_summary(&step, &aureum_vault::today()))
}

#[tauri::command]
pub async fn guide_ask(
    worker: State<'_>,
    step: String,
    turns: Vec<GuideTurn>,
) -> CommandResult<GuideReply> {
    worker.guide_ask(&step, &turns)
}

#[tauri::command]
pub fn guide_apply(worker: State<'_>, preview_id: String) -> CommandResult<EditsPreview> {
    worker.apply_reviewed_edits(&preview_id, EditsBy::Guide)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::SessionPolicy;
    use aureum_vault::Vault;
    use serde_json::json;

    #[test]
    fn a_sync_requires_a_fresh_guide_preview_before_new_matches_can_be_applied() {
        use aureum_core::ingest::simplefin;

        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("synthetic passphrase").unwrap();
        worker
            .with(|v| v.meta_set(&key_name(Provider::Anthropic), "fake key"))
            .unwrap();
        let sync = |id| {
            let body = json!({"accounts":[{"id":"checking","transactions":[{
                "id":id,"posted":1767225600,"amount":"-10.00","description":"Synthetic W23 vendor"
            }]}]});
            let batch = simplefin::parse_account_response(&body.to_string(), "2026-01-01").unwrap();
            worker.with(|v| v.import_simplefin(&batch)).unwrap();
        };
        let ask = || {
            let answer = json!({"message":"Proposed rule","changes":{"rules":[{
                "pattern":"Synthetic W23 vendor","category":"Food / Restaurants"
            }]}})
            .to_string();
            let reply = json!({"content":[{"type":"text","text":answer}]}).to_string();
            worker
                .guide_ask_with("categories", &[], |_, _, _, _| Ok(reply))
                .unwrap()
        };

        sync("original");
        let review = ask();
        assert_eq!(review.preview.rules[0].places, 1);
        sync("new-match");
        let id = review.preview_id.as_deref().unwrap();
        assert!(
            worker
                .apply_reviewed_edits(id, EditsBy::Guide)
                .unwrap_err()
                .contains("vault changed")
        );
        let all = worker
            .with(|v| v.transactions(&Default::default()))
            .unwrap();
        assert_eq!(all.rows.len(), 2);
        assert!(all.rows.iter().all(|row| row.category_id.is_none()));

        let review = ask();
        assert_eq!(review.preview.rules[0].places, 2);
        let id = review.preview_id.as_deref().unwrap();
        assert!(worker.apply_reviewed_edits(id, EditsBy::Claude).is_err());
        let applied = worker.apply_reviewed_edits(id, EditsBy::Guide).unwrap();
        assert_eq!(applied, review.preview);
        assert!(worker.apply_reviewed_edits(id, EditsBy::Guide).is_err());
    }

    #[test]
    fn a_guide_reply_does_not_survive_a_lock_or_vault_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let passphrase = "synthetic passphrase";
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create(passphrase).unwrap();
        worker
            .with(|v| v.meta_set(&key_name(Provider::Anthropic), "fake key"))
            .unwrap();
        let answer = json!({"message":"First household advice", "changes":{"categories":[{"path":"Food / Test category"}]}}).to_string();
        let response = json!({"content":[{"type":"text","text":answer}]}).to_string();
        let valid = worker
            .guide_ask_with("categories", &[], |_, _, _, _| Ok(response.clone()))
            .unwrap();
        assert_eq!(valid.message, "First household advice");
        assert!(valid.preview.problems.is_empty());
        assert_eq!(valid.preview.categories[0].path, "Food / Test category");

        let locked = worker.guide_ask_with("categories", &[], |_, _, _, _| {
            worker.lock("manual").unwrap();
            Ok(response.clone())
        });
        assert!(locked.is_err());
        assert!(
            worker
                .guide_ask_with("categories", &[], |_, _, _, _| panic!("sent while locked"))
                .is_err()
        );

        worker.unlock(passphrase).unwrap();
        let replaced = worker.guide_ask_with("categories", &[], |_, _, _, _| {
            worker.lock("manual").unwrap();
            worker
                .set_open(Vault::create(&dir.path().join("replacement"), passphrase).unwrap())
                .unwrap();
            Ok(response)
        });
        assert!(replaced.is_err());
    }
}
