//! The category suggester. The owner picks a provider (Anthropic, OpenAI,
//! Google or OpenRouter); each provider's API key is kept in the vault's meta table,
//! encrypted with everything else. Only merchant text and category names
//! are sent; HTTP runs outside the vault lock.

use crate::vault::{CommandResult, Worker};
use aureum_core::suggest::{BATCH, Provider, SuggestRequest, Suggester, Suggestion};
use aureum_vault::SuggestRun;
use serde::Serialize;
use std::time::Duration;

const PROVIDER_KEY: &str = "suggester_provider";
/// Merchants asked about in one run (a few requests).
const PER_RUN: usize = 240;

pub(crate) fn key_name(p: Provider) -> String {
    format!("{}_api_key", p.id())
}

pub(crate) fn model_name(p: Provider) -> String {
    format!("suggester_model_{}", p.id())
}

#[derive(Serialize)]
pub struct ProviderStatus {
    pub id: &'static str,
    pub label: &'static str,
    pub default_model: &'static str,
    pub effort: &'static str,
    pub key_prefix: &'static str,
    pub configured: bool,
    /// The owner's model, when it differs from the default.
    pub model: Option<String>,
}

#[derive(Serialize)]
pub struct SuggesterStatus {
    /// The chosen provider has a key.
    pub configured: bool,
    pub provider: &'static str,
    pub label: &'static str,
    pub providers: Vec<ProviderStatus>,
}

/// One provider's HTTP API.
pub struct Hosted {
    provider: Provider,
    key: String,
    model: String,
    name: String,
}

impl Suggester for Hosted {
    fn name(&self) -> &str {
        &self.name
    }

    fn suggest(&self, request: &SuggestRequest) -> Result<Vec<Suggestion>, String> {
        let p = self.provider;
        let body = p.request_body(&self.model, request).to_string();
        let text = post_json(p, &self.key, &self.model, &body)?;
        p.parse_response(&text, request)
    }
}

/// Posts a JSON request to a provider and returns the successful reply's body.
pub(crate) fn post_json(p: Provider, key: &str, model: &str, body: &str) -> Result<String, String> {
    {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(300)))
            .http_status_as_error(false)
            .build()
            .into();
        let mut post = agent
            .post(&p.url(model))
            .header("content-type", "application/json");
        for (name, value) in p.headers(key) {
            post = post.header(name, &value);
        }
        let mut response = post
            .send(body.as_bytes())
            .map_err(|e| format!("Could not reach {}: {e}.", p.label()))?;
        let status = response.status().as_u16();
        let text = response
            .body_mut()
            .with_config()
            .limit(8 * 1024 * 1024)
            .read_to_string()
            .map_err(|e| format!("The reply from {} could not be read: {e}.", p.label()))?;
        if !(200..300).contains(&status) {
            return Err(p.status_error(status, &text));
        }
        Ok(text)
    }
}

fn provider(id: &str) -> CommandResult<Provider> {
    Ok(Provider::from_id(id).ok_or("Pick Anthropic, OpenAI, Google or OpenRouter.")?)
}

impl Worker {
    pub(crate) fn chosen_provider(&self) -> CommandResult<Provider> {
        Ok(self
            .with(|v| v.meta_get(PROVIDER_KEY))?
            .and_then(|id| Provider::from_id(&id))
            .unwrap_or(Provider::Anthropic))
    }

    pub fn suggester_status(&self) -> CommandResult<SuggesterStatus> {
        let chosen = self.chosen_provider()?;
        let mut providers = Vec::new();
        for p in Provider::ALL {
            let (configured, model) =
                self.with(|v| Ok((v.meta_exists(&key_name(p))?, v.meta_get(&model_name(p))?)))?;
            providers.push(ProviderStatus {
                id: p.id(),
                label: p.label(),
                default_model: p.default_model(),
                effort: p.effort(),
                key_prefix: p.key_prefix(),
                configured,
                model,
            });
        }
        Ok(SuggesterStatus {
            configured: providers
                .iter()
                .any(|s| s.id == chosen.id() && s.configured),
            provider: chosen.id(),
            label: chosen.label(),
            providers,
        })
    }

    pub fn set_suggester_provider(&self, id: &str) -> CommandResult<SuggesterStatus> {
        let p = provider(id)?;
        self.with(|v| v.meta_set(PROVIDER_KEY, p.id()))?;
        self.suggester_status()
    }

    /// Saves a provider's API key; an empty key removes it.
    pub fn save_provider_key(&self, id: &str, key: &str) -> CommandResult<SuggesterStatus> {
        let p = provider(id)?;
        let key = key.trim();
        if key.is_empty() {
            self.with(|v| v.meta_delete(&key_name(p)))?;
        } else if !key.starts_with(p.key_prefix()) || key.len() < 20 {
            return Err(format!(
                "That does not look like an {} API key (they start {}).",
                p.label(),
                p.key_prefix()
            ));
        } else {
            self.with(|v| v.meta_set(&key_name(p), key))?;
        }
        self.suggester_status()
    }

    /// Sets the model a provider uses; empty goes back to the default.
    pub fn set_provider_model(&self, id: &str, model: &str) -> CommandResult<SuggesterStatus> {
        let p = provider(id)?;
        let model = model.trim();
        if model.is_empty() || model == p.default_model() {
            self.with(|v| v.meta_delete(&model_name(p)))?;
        } else {
            self.with(|v| v.meta_set(&model_name(p), model))?;
        }
        self.suggester_status()
    }

    /// Asks the chosen provider about uncategorized merchants not asked before.
    pub fn suggest_categories(&self) -> CommandResult<SuggestRun> {
        let session = self.pin_session()?;
        let p = session.chosen_provider()?;
        let (key, model) =
            session.with(|v| Ok((v.meta_get(&key_name(p))?, v.meta_get(&model_name(p))?)))?;
        let key = key.ok_or_else(|| {
            format!(
                "Add your {} API key in Settings, AI provider, first.",
                p.label()
            )
        })?;
        let model = model.unwrap_or_else(|| p.default_model().to_owned());
        let name = if p == Provider::Anthropic && model == p.default_model() {
            "claude".to_owned()
        } else {
            format!("{}:{model}", p.id())
        };
        session.suggest_with(&Hosted {
            provider: p,
            key,
            model,
            name,
        })
    }

    pub(crate) fn suggest_with(&self, suggester: &dyn Suggester) -> CommandResult<SuggestRun> {
        let session = self.pin_session()?;
        let (todo, categories) =
            session.with(|v| Ok((v.merchants_to_suggest(PER_RUN)?, v.suggestion_categories()?)))?;
        let mut total = SuggestRun::default();
        for chunk in todo.chunks(BATCH) {
            let request = SuggestRequest {
                merchants: chunk.iter().map(|m| m.text.clone()).collect(),
                categories: categories.clone(),
            };
            session.with(|_| Ok(()))?;
            let answers = suggester.suggest(&request)?;
            let run = session.with(|v| v.record_suggestions(suggester.name(), chunk, &answers))?;
            total.asked += run.asked;
            total.suggested += run.suggested;
            total.placed += run.placed;
            total.rules_added += run.rules_added;
        }
        Ok(total)
    }
}

type State<'a> = tauri::State<'a, Worker>;

#[tauri::command]
pub fn suggester_status(worker: State<'_>) -> CommandResult<SuggesterStatus> {
    worker.suggester_status()
}

#[tauri::command]
pub fn set_suggester_provider(
    worker: State<'_>,
    provider: String,
) -> CommandResult<SuggesterStatus> {
    worker.set_suggester_provider(&provider)
}

#[tauri::command]
pub fn save_provider_key(
    worker: State<'_>,
    provider: String,
    key: String,
) -> CommandResult<SuggesterStatus> {
    worker.save_provider_key(&provider, &key)
}

#[tauri::command]
pub fn set_provider_model(
    worker: State<'_>,
    provider: String,
    model: String,
) -> CommandResult<SuggesterStatus> {
    worker.set_provider_model(&provider, &model)
}

#[tauri::command]
pub async fn suggest_categories(worker: State<'_>) -> CommandResult<SuggestRun> {
    worker.suggest_categories()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::SessionPolicy;
    use aureum_core::ingest::{AccountKind, Batch, SourceAccount, Transaction};

    struct Fake<F>(F);
    impl<F: Fn()> Suggester for Fake<F> {
        fn name(&self) -> &str {
            "fake"
        }
        fn suggest(&self, request: &SuggestRequest) -> Result<Vec<Suggestion>, String> {
            assert!(request.merchants.iter().all(|m| !m.contains("1234567")));
            (self.0)();
            Ok(request
                .merchants
                .iter()
                .map(|m| Suggestion {
                    merchant: m.clone(),
                    category: Some("Food / Restaurants".into()),
                    confidence: 90,
                })
                .collect())
        }
    }

    fn diner_import() -> Batch {
        Batch {
            source: "test".into(),
            accounts: vec![SourceAccount {
                source_account_id: "chk".into(),
                name: "Checking".into(),
                institution: None,
                kind: AccountKind::Checking,
                mask: None,
            }],
            transactions: vec![Transaction {
                source_account_id: "chk".into(),
                source_txn_id: "1".into(),
                date: "2026-01-02".into(),
                amount: aureum_core::Cents(-1500),
                description: "LOCAL DINER 1234567".into(),
                merchant: None,
                pending: false,
                category_hint: None,
                raw: serde_json::json!({}),
            }],
            ..Default::default()
        }
    }

    #[test]
    fn a_manual_reply_cannot_categorize_the_same_merchant_in_a_restored_vault() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        let passphrase = "synthetic passphrase";
        worker.create(passphrase).unwrap();
        worker.with(|v| v.import(&diner_import())).unwrap();
        let backup = worker.with(|v| v.backup("manual")).unwrap();
        worker
            .with(|v| v.meta_set("sample_note", "before restore"))
            .unwrap();

        let run = worker.suggest_with(&Fake(|| {
            worker.restore(&backup.id, passphrase).unwrap();
        }));
        assert!(run.unwrap_err().contains("vault session changed"));
        assert!(
            worker
                .with(|v| v.meta_get("sample_note"))
                .unwrap()
                .is_none()
        );
        assert_eq!(
            worker
                .with(|v| v.merchants_to_suggest(PER_RUN))
                .unwrap()
                .len(),
            1
        );
        let rows = worker
            .with(|v| v.transactions(&Default::default()))
            .unwrap()
            .rows;
        assert!(rows[0].category_id.is_none());
    }

    #[test]
    fn a_run_asks_once_and_places_confident_answers() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("correct horse battery").unwrap();
        assert!(!worker.suggester_status().unwrap().configured);
        assert!(worker.save_provider_key("anthropic", "nope").is_err());
        assert!(
            worker
                .save_provider_key("anthropic", "sk-ant-api03-abcdefghijklmnop")
                .unwrap()
                .configured
        );
        let status = worker.set_suggester_provider("openrouter").unwrap();
        assert!(!status.configured);
        assert!(
            worker
                .save_provider_key("openrouter", "sk-ant-api03-abcdefghijklmnop")
                .is_err()
        );
        assert!(
            worker
                .save_provider_key("openrouter", "sk-or-v1-abcdefghijklmnop")
                .unwrap()
                .configured
        );
        let status = worker
            .set_provider_model("openrouter", "some/model")
            .unwrap();
        let or = status
            .providers
            .iter()
            .find(|p| p.id == "openrouter")
            .unwrap();
        assert_eq!(or.model.as_deref(), Some("some/model"));
        assert!(worker.set_suggester_provider("nobody").is_err());
        worker.with(|v| v.import(&diner_import())).unwrap();
        let run = worker.suggest_with(&Fake(|| {})).unwrap();
        assert_eq!((run.asked, run.placed), (1, 1));
        assert_eq!(worker.suggest_with(&Fake(|| {})).unwrap().asked, 0);
        assert!(
            !worker
                .save_provider_key("openrouter", "")
                .unwrap()
                .configured
        );
    }
}
