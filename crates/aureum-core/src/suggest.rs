//! Category suggestions for merchants that neither the owner's rules nor the
//! bundled merchant list could place. A suggester sees merchant text only:
//! no amounts, dates or accounts. The owner picks a hosted provider
//! (Anthropic, OpenAI or OpenRouter); a local model can implement the
//! same trait later.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// What a suggester is asked: merchant texts and the categories it may pick.
#[derive(Debug, Clone, PartialEq)]
pub struct SuggestRequest {
    /// Cleaned merchant text with long digit runs masked.
    pub merchants: Vec<String>,
    /// Category paths such as "Food / Restaurants".
    pub categories: Vec<String>,
}

/// One answer. `category` is None when the suggester would not guess.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Suggestion {
    pub merchant: String,
    pub category: Option<String>,
    /// 0 to 100.
    pub confidence: i64,
}

/// Anything that can suggest categories. Implementations do their own I/O.
pub trait Suggester {
    /// Recorded with each suggestion, such as "openrouter:deepseek/...".
    fn name(&self) -> &str;
    fn suggest(&self, request: &SuggestRequest) -> Result<Vec<Suggestion>, String>;
}

/// Merchants per request.
pub const BATCH: usize = 80;
const MAX_TOKENS: u32 = 16000;

const SYSTEM: &str = "You categorize merchants from one US household's bank and card \
transactions. Each item is the merchant text as the bank shows it, with long numbers \
replaced by ####. For each item pick the single category from the list that a charge from \
that merchant most likely belongs in, or null when the text names a person, a payment app \
transfer, a bank or brokerage, or is too vague to tell. Confidence is 0 to 100: how sure \
you are a charge from this merchant belongs in that category. Use 90 or more only for \
merchants you recognize. Return every item once, with its text exactly as given, as JSON \
of the form {\"results\": [{\"merchant\": ..., \"category\": ..., \"confidence\": ...}]}.";

/// A hosted model service that can be asked for suggestions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Anthropic,
    OpenAi,
    OpenRouter,
    Google,
}

impl Provider {
    pub const ALL: [Provider; 4] = [
        Provider::Anthropic,
        Provider::OpenAi,
        Provider::Google,
        Provider::OpenRouter,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Provider::Anthropic => "anthropic",
            Provider::OpenAi => "openai",
            Provider::OpenRouter => "openrouter",
            Provider::Google => "google",
        }
    }

    pub fn from_id(id: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|p| p.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Provider::Anthropic => "Anthropic (Claude)",
            Provider::OpenAi => "OpenAI",
            Provider::OpenRouter => "OpenRouter",
            Provider::Google => "Google AI (Gemini)",
        }
    }

    /// A capable, inexpensive model for short classification.
    pub fn default_model(self) -> &'static str {
        match self {
            Provider::Anthropic => "claude-opus-5-5",
            Provider::OpenAi => "gpt-6-luna",
            Provider::OpenRouter => "deepseek/deepseek-v4.1-flash-1017",
            Provider::Google => "gemini-3.8-flash",
        }
    }

    /// Reasoning effort: low is plenty for naming a merchant's category.
    pub fn effort(self) -> &'static str {
        "low"
    }

    /// What its API keys start with.
    pub fn key_prefix(self) -> &'static str {
        match self {
            Provider::Anthropic => "sk-ant-",
            Provider::OpenAi => "sk-",
            Provider::OpenRouter => "sk-or-",
            Provider::Google => "AIza",
        }
    }

    /// Where a request for `model` goes. Only Google puts the model in the URL.
    pub fn url(self, model: &str) -> String {
        match self {
            Provider::Anthropic => "https://api.anthropic.com/v1/messages".into(),
            Provider::OpenAi => "https://api.openai.com/v1/responses".into(),
            Provider::OpenRouter => "https://openrouter.ai/api/v1/chat/completions".into(),
            Provider::Google => {
                let model: String = model
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
                    .collect();
                format!(
                    "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
                )
            }
        }
    }

    /// Request headers besides content-type.
    pub fn headers(self, key: &str) -> Vec<(&'static str, String)> {
        match self {
            Provider::Anthropic => vec![
                ("x-api-key", key.to_owned()),
                ("anthropic-version", "2026-10-21".to_owned()),
            ],
            Provider::OpenAi => vec![("authorization", format!("Bearer {key}"))],
            Provider::OpenRouter => vec![
                ("authorization", format!("Bearer {key}")),
                ("x-title", "Aureum".to_owned()),
            ],
            Provider::Google => vec![("x-goog-api-key", key.to_owned())],
        }
    }

    /// The request body for one batch.
    pub fn request_body(self, model: &str, request: &SuggestRequest) -> Value {
        self.json_body(
            model,
            SYSTEM,
            &[("user", user_text(request))],
            "categories",
            schema(&request.categories),
            self.effort(),
            MAX_TOKENS,
        )
    }

    /// A request for a JSON answer that fits `schema`, after a conversation
    /// of ("user" | "assistant", text) turns.
    #[allow(clippy::too_many_arguments)]
    pub fn json_body(
        self,
        model: &str,
        system: &str,
        turns: &[(&str, String)],
        name: &str,
        schema: Value,
        effort: &str,
        max_tokens: u32,
    ) -> Value {
        let messages: Vec<Value> = turns
            .iter()
            .map(|(role, text)| json!({"role": role, "content": text}))
            .collect();
        let single = turns.len() == 1 && turns[0].0 == "user";
        match self {
            Provider::Anthropic => json!({
                "model": model,
                "max_tokens": max_tokens,
                "system": system,
                "output_config": {
                    "effort": effort,
                    "format": {"type": "json_schema", "schema": schema}
                },
                "messages": messages
            }),
            Provider::OpenAi => json!({
                "model": model,
                "max_output_tokens": max_tokens,
                "instructions": system,
                "input": if single { json!(turns[0].1) } else { json!(messages) },
                "reasoning": {"effort": effort},
                "text": {"format": {
                    "type": "json_schema", "name": name, "strict": true, "schema": schema
                }},
                "store": false
            }),
            Provider::OpenRouter => {
                let mut all = vec![json!({"role": "system", "content": system})];
                all.extend(messages);
                json!({
                    "model": model,
                    "max_tokens": max_tokens,
                    "messages": all,
                    "reasoning": {"effort": effort, "exclude": true},
                    "response_format": {"type": "json_schema", "json_schema": {
                        "name": name, "strict": true, "schema": schema
                    }},
                    "provider": {"require_parameters": true}
                })
            }
            Provider::Google => {
                let contents: Vec<Value> = turns
                    .iter()
                    .map(|(role, text)| {
                        let role = if *role == "assistant" {
                            "model"
                        } else {
                            "user"
                        };
                        json!({"role": role, "parts": [{"text": text}]})
                    })
                    .collect();
                json!({
                    "systemInstruction": {"parts": [{"text": system}]},
                    "contents": contents,
                    "generationConfig": {
                        "maxOutputTokens": max_tokens,
                        "thinkingConfig": {"thinkingLevel": effort},
                        "responseMimeType": "application/json",
                        "responseJsonSchema": schema
                    }
                })
            }
        }
    }

    /// Reads a successful reply. Suggestions for texts that were not asked,
    /// or for categories not on the list, are dropped.
    pub fn parse_response(
        self,
        body: &str,
        request: &SuggestRequest,
    ) -> Result<Vec<Suggestion>, String> {
        let text = self.reply_text(body, "categorize these merchants")?;
        parse_results(&text, request)
    }

    /// The answer text of a successful reply; `task` finishes "declined to …".
    pub fn reply_text(self, body: &str, task: &str) -> Result<String, String> {
        let reply: Value =
            serde_json::from_str(body).map_err(|_| "The reply was not JSON.".to_owned())?;
        match self {
            Provider::Anthropic => {
                if reply["stop_reason"] == "refusal" {
                    return Err(format!("Claude declined to {task}."));
                }
                if reply["stop_reason"] == "max_tokens" {
                    return Err("Claude's reply was cut short.".into());
                }
                first_text(&reply["content"], "text", "text")
            }
            Provider::OpenAi => {
                if reply["status"] == "incomplete" {
                    return Err("OpenAI's reply was cut short.".into());
                }
                let content: Vec<Value> = reply["output"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|o| o["type"] == "message")
                    .flat_map(|o| o["content"].as_array().cloned().unwrap_or_default())
                    .collect();
                if content.iter().any(|c| c["type"] == "refusal") {
                    return Err(format!("OpenAI declined to {task}."));
                }
                first_text(&Value::Array(content), "output_text", "text")
            }
            Provider::OpenRouter => {
                let choice = &reply["choices"][0];
                if choice["finish_reason"] == "length" {
                    return Err("The model's reply was cut short.".into());
                }
                choice["message"]["content"].as_str().map(str::to_owned)
            }
            Provider::Google => {
                if reply["promptFeedback"]["blockReason"].is_string() {
                    return Err(format!("Gemini declined to {task}."));
                }
                let candidate = &reply["candidates"][0];
                match candidate["finishReason"].as_str() {
                    Some("MAX_TOKENS") => return Err("Gemini's reply was cut short.".into()),
                    Some("SAFETY" | "RECITATION" | "PROHIBITED_CONTENT" | "BLOCKLIST" | "SPII") => {
                        return Err(format!("Gemini declined to {task}."));
                    }
                    _ => {}
                }
                let text: String = candidate["content"]["parts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|part| part["thought"] != true)
                    .filter_map(|part| part["text"].as_str())
                    .collect();
                (!text.is_empty()).then_some(text)
            }
        }
        .ok_or_else(|| "The reply had no answer in it.".to_owned())
    }

    /// A readable HTTP error without copying provider text that may echo the request.
    pub fn status_error(self, code: u16, body: &str) -> String {
        let name = match self {
            Provider::Anthropic => "Anthropic",
            Provider::OpenAi => "OpenAI",
            Provider::OpenRouter => "OpenRouter",
            Provider::Google => "Google",
        };
        const LOW_CREDIT: &str = "Your credit balance is too low";
        match code {
            400 if self == Provider::Anthropic
                && serde_json::from_str::<Value>(body).is_ok_and(|v| {
                    v["error"]["message"]
                        .as_str()
                        .is_some_and(|m| m.starts_with(LOW_CREDIT))
                }) =>
            {
                format!("{name} answered with HTTP {code}. {name} said: {LOW_CREDIT}")
            }
            401 => format!("{name} did not accept the API key. Check it in Settings."),
            402 => format!("The {name} account is out of credits."),
            403 => format!("That {name} key is not allowed to use this model."),
            429 => format!("{name} is rate limiting requests; try again in a minute."),
            500..=599 => format!("{name}'s service had an error (HTTP {code}); try again later."),
            _ => format!("{name} answered with HTTP {code}."),
        }
    }
}

fn first_text(blocks: &Value, kind: &str, field: &str) -> Option<String> {
    blocks
        .as_array()
        .into_iter()
        .flatten()
        .find(|b| b["type"] == kind)
        .and_then(|b| b[field].as_str())
        .map(str::to_owned)
}

fn user_text(request: &SuggestRequest) -> String {
    let list = request
        .merchants
        .iter()
        .map(|m| format!("- {m}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "Categories:\n{}\n\nMerchants:\n{list}",
        request.categories.join("\n")
    )
}

/// The answer's JSON schema, with the categories as an enum.
fn schema(categories: &[String]) -> Value {
    let mut sorted: Vec<&String> = categories.iter().collect();
    sorted.sort();
    json!({
        "type": "object",
        "properties": {
            "results": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "merchant": {"type": "string"},
                        "category": {"anyOf": [
                            {"type": "string", "enum": sorted},
                            {"type": "null"}
                        ]},
                        "confidence": {"type": "integer"}
                    },
                    "required": ["merchant", "category", "confidence"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["results"],
        "additionalProperties": false
    })
}

/// Reads the answer JSON, tolerating a ```json fence around it.
fn parse_results(text: &str, request: &SuggestRequest) -> Result<Vec<Suggestion>, String> {
    let text = text.trim();
    let text = text
        .strip_prefix("```json")
        .or_else(|| text.strip_prefix("```"))
        .and_then(|t| t.strip_suffix("```"))
        .unwrap_or(text);
    #[derive(Deserialize)]
    struct Results {
        results: Vec<Suggestion>,
    }
    let parsed: Results = serde_json::from_str(text.trim())
        .map_err(|_| "The answer was not in the expected shape.".to_owned())?;
    Ok(parsed
        .results
        .into_iter()
        .filter(|s| request.merchants.contains(&s.merchant))
        .map(|mut s| {
            if s.category
                .as_ref()
                .is_some_and(|c| !request.categories.contains(c))
            {
                s.category = None;
            }
            s.confidence = s.confidence.clamp(0, 100);
            s
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> SuggestRequest {
        SuggestRequest {
            merchants: vec!["carytown burgers".into(), "jane doe".into()],
            categories: vec!["Food / Restaurants".into(), "Food / Groceries".into()],
        }
    }

    fn answer() -> String {
        json!({"results": [
            {"merchant": "carytown burgers", "category": "Food / Restaurants", "confidence": 88},
            {"merchant": "jane doe", "category": null, "confidence": 0},
            {"merchant": "not asked", "category": "Food / Restaurants", "confidence": 99},
            {"merchant": "carytown burgers", "category": "Made Up", "confidence": 140}
        ]})
        .to_string()
    }

    #[test]
    fn requests_hold_merchant_text_and_categories_only() {
        for p in Provider::ALL {
            let body = p.request_body(p.default_model(), &request()).to_string();
            assert!(body.contains("- carytown burgers"), "{p:?}");
            assert!(body.contains("Food / Groceries"), "{p:?}");
            let request_names_model = body.contains(p.default_model())
                || p.url(p.default_model()).contains(p.default_model());
            assert!(request_names_model, "{p:?}");
            assert!(body.contains("\"low\""), "{p:?}");
        }
        let body = Provider::Anthropic.request_body("m", &request());
        let schema = &body["output_config"]["format"]["schema"];
        assert_eq!(
            schema["properties"]["results"]["items"]["properties"]["category"]["anyOf"][0]["enum"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        let body = Provider::OpenRouter.request_body("m", &request());
        assert_eq!(body["response_format"]["json_schema"]["strict"], true);
        assert_eq!(body["reasoning"]["effort"], "low");
        assert_eq!(Provider::from_id("openai"), Some(Provider::OpenAi));
        let body = Provider::Google.request_body("m", &request());
        let config = &body["generationConfig"];
        assert_eq!(config["responseMimeType"], "application/json");
        assert_eq!(config["thinkingConfig"]["thinkingLevel"], "low");
        assert!(config["responseJsonSchema"]["properties"]["results"].is_object());
        assert_eq!(body["contents"][0]["role"], "user");
        assert_eq!(Provider::from_id("google"), Some(Provider::Google));
        assert_eq!(
            Provider::Google.url("gemini-3.8-flash/../x?key=1"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-3.8-flash..xkey1:generateContent"
        );
    }

    #[test]
    fn gemini_turns_use_the_model_role_and_skip_thoughts() {
        let turns = [
            ("user", "a".to_owned()),
            ("assistant", "b".to_owned()),
            ("user", "c".to_owned()),
        ];
        let body = Provider::Google.json_body("m", "sys", &turns, "x", json!({}), "low", 100);
        assert_eq!(body["contents"][1]["role"], "model");
        assert_eq!(body["systemInstruction"]["parts"][0]["text"], "sys");
        assert_eq!(body["generationConfig"]["maxOutputTokens"], 100);
        let reply = json!({"candidates": [{"finishReason": "STOP", "content": {"role": "model",
            "parts": [{"text": "thinking...", "thought": true}, {"text": "{\"ok\":1}"}]}}]});
        assert_eq!(
            Provider::Google
                .reply_text(&reply.to_string(), "x")
                .unwrap(),
            "{\"ok\":1}"
        );
        let cut = json!({"candidates": [{"finishReason": "MAX_TOKENS", "content": {"parts": []}}]});
        assert!(
            Provider::Google
                .reply_text(&cut.to_string(), "x")
                .unwrap_err()
                .contains("cut short")
        );
        let blocked = json!({"promptFeedback": {"blockReason": "SAFETY"}});
        assert!(
            Provider::Google
                .reply_text(&blocked.to_string(), "x")
                .unwrap_err()
                .contains("declined")
        );
        let safety = json!({"candidates": [{"finishReason": "SAFETY"}]});
        assert!(
            Provider::Google
                .reply_text(&safety.to_string(), "x")
                .unwrap_err()
                .contains("declined")
        );
    }

    fn check(got: Vec<Suggestion>) {
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].category.as_deref(), Some("Food / Restaurants"));
        assert_eq!(got[1].category, None);
        assert_eq!(got[2].category, None);
        assert_eq!(got[2].confidence, 100);
    }

    #[test]
    fn parses_each_providers_reply_and_drops_anything_not_asked() {
        let anthropic = json!({
            "stop_reason": "end_turn",
            "content": [{"type": "thinking", "thinking": ""}, {"type": "text", "text": answer()}]
        });
        check(
            Provider::Anthropic
                .parse_response(&anthropic.to_string(), &request())
                .unwrap(),
        );
        let openai = json!({
            "status": "completed",
            "output": [
                {"type": "reasoning", "summary": []},
                {"type": "message", "content": [{"type": "output_text", "text": answer()}]}
            ]
        });
        check(
            Provider::OpenAi
                .parse_response(&openai.to_string(), &request())
                .unwrap(),
        );
        let fenced = format!("```json\n{}\n```", answer());
        let openrouter = json!({
            "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": fenced}}]
        });
        check(
            Provider::OpenRouter
                .parse_response(&openrouter.to_string(), &request())
                .unwrap(),
        );
        let google = json!({
            "candidates": [{"finishReason": "STOP", "content": {"role": "model", "parts": [{"text": answer()}]}}]
        });
        check(
            Provider::Google
                .parse_response(&google.to_string(), &request())
                .unwrap(),
        );
    }

    #[test]
    fn http_errors_keep_provider_reply_details_private() {
        let body = r#"{"error":{"message":"private sample merchant and credential"}}"#;
        for provider in Provider::ALL {
            for status in [400, 401, 429, 503] {
                let message = provider.status_error(status, body);
                assert_eq!(message, provider.status_error(status, ""));
                assert!(!message.contains("private sample"));
            }
        }
        let billing =
            r#"{"error":{"message":"Your credit balance is too low for private sample account"}}"#;
        assert_eq!(
            Provider::Anthropic.status_error(400, billing),
            "Anthropic answered with HTTP 400. Anthropic said: Your credit balance is too low"
        );
    }

    #[test]
    fn refusals_cutoffs_and_errors_are_reported() {
        let refusal = r#"{"stop_reason":"refusal","content":[]}"#;
        assert!(
            Provider::Anthropic
                .parse_response(refusal, &request())
                .is_err()
        );
        assert!(Provider::OpenAi.parse_response("nope", &request()).is_err());
        let cut = r#"{"choices":[{"finish_reason":"length","message":{"content":""}}]}"#;
        assert!(
            Provider::OpenRouter
                .parse_response(cut, &request())
                .is_err()
        );
        assert!(Provider::OpenAi.status_error(401, "").contains("API key"));
        let body = r#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low"}}"#;
        assert_eq!(
            Provider::Anthropic.status_error(400, body),
            "Anthropic answered with HTTP 400. Anthropic said: Your credit balance is too low"
        );
    }
}
