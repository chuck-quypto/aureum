//! The setup guide's conversation with a hosted model. Each step sends a
//! read-only summary of the vault and the conversation so far, and gets back
//! a short message plus proposed changes in the same shape as edits Claude
//! saves to Downloads. Nothing changes until the owner applies them, and
//! Aureum, not the model, does every calculation.

use crate::suggest::Provider;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const MAX_TOKENS: u32 = 16000;
/// More thought than naming a merchant, still quick.
const EFFORT: &str = "medium";

/// One turn: `user` (the owner, or the step's summary) or `assistant`
/// (an earlier answer, as the JSON it came back as).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuideTurn {
    pub role: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuideAnswer {
    /// Plain words for the owner: what it found, what it proposes, and any
    /// question it needs answered.
    pub message: String,
    /// Proposed edits: categories, rules, expected_payments, budgets.
    pub changes: Value,
}

const SYSTEM: &str = "You are the setup guide inside Aureum, a private desktop app where one \
US household looks at its own spending, budgets, investments, retirement and taxes. You help \
the owner set it up one step at a time. Each step you get a JSON summary that Aureum made from \
the owner's data, then the conversation so far. Rules: use only facts in the summary or what \
the owner tells you, never invent accounts, payers, amounts or dates; do no arithmetic beyond \
reading the summary, because Aureum computes every total; write plain, warm, short English \
(under 150 words) for someone who is not an accountant; when you are unsure, ask one clear \
question instead of guessing; propose at most 25 changes per answer, the most valuable first; \
money is a string of dollars and cents such as \"1250.00\"; category paths must be copied \
exactly from the summary's lists, or added under categories first as \"Parent / Child\" with \
an existing parent; leave every list you are not using empty. The owner reviews every change \
before it is applied.";

fn step_brief(step: &str) -> &'static str {
    match step {
        "history" => {
            "Step: bringing in history. Look at each account's coverage: first and \
last dates, row counts and gaps. Say which accounts look complete, which are missing months, \
and what to import to fill gaps (a bank CSV or OFX download, or an older-history file from \
another app on the Import page). Propose no changes."
        }
        "categories" => {
            "Step: categories and rules. The summary lists the largest groups \
of uncategorized transactions by bank text. For groups you recognize, propose rules: a short \
lowercase pattern the bank text contains, and a category. Propose a new category only when \
none fits. Ask about groups you can't place, such as payments to a person."
        }
        "income" => {
            "Step: expected income. From the repeating deposits, find retirement and \
other regular income: Social Security, pensions, annuities and deferred-comp payouts, \
paychecks. For each, propose an expected payment: a name, the payer text the bank uses \
(lowercase words), the account it lands in (copy its account_id, or null for any), the amount or a \
range for one that changes, the usual day of the month (31 for the last day), a window of \
days either side, and an income category from the list. Two different amounts from one payer \
are two payments. Leave out transfers, refunds and interest. Ask whose each payment is if \
that matters for the plan."
        }
        "budgets" => {
            "Step: budgets. Propose a monthly budget for this month for categories \
with steady spending, starting from each one's average_month, rounded to a sensible figure. \
Skip categories with lumpy one-off spending and say why."
        }
        "plan" => {
            "Step: a first retirement plan. Aureum filled in a draft plan from the data; \
explain it in plain words: who is in it, the income streams and when they start and stop, \
the accounts, and the monthly spending. Point out anything that looks wrong or that the owner \
should check, using Aureum's notes. Propose no changes; the owner edits the plan on the \
Retirement page."
        }
        _ => "",
    }
}

fn money() -> Value {
    json!({"type": "string"})
}

fn nullable(t: &str) -> Value {
    json!({"type": [t, "null"]})
}

fn list(props: Value, required: &[&str]) -> Value {
    json!({"type": "array", "items": {
        "type": "object", "additionalProperties": false,
        "properties": props, "required": required
    }})
}

/// The answer's JSON schema: every field required, empty lists for unused kinds.
pub fn schema() -> Value {
    let categories = list(
        json!({"path": {"type": "string"}, "tier": {"type": ["string", "null"], "enum": ["everyday", "big_ticket", null]}}),
        &["path", "tier"],
    );
    let rules = list(
        json!({"pattern": {"type": "string"}, "category": {"type": "string"}, "merchant": nullable("string")}),
        &["pattern", "category", "merchant"],
    );
    let payments = list(
        json!({
            "name": {"type": "string"}, "payer": {"type": "string"}, "account_id": nullable("integer"),
            "min": money(), "max": money(), "day": {"type": "integer"}, "window_days": {"type": "integer"},
            "category": nullable("string"), "start_month": nullable("string"), "end_month": nullable("string")
        }),
        &[
            "name",
            "payer",
            "account_id",
            "min",
            "max",
            "day",
            "window_days",
            "category",
            "start_month",
            "end_month",
        ],
    );
    let budgets = list(
        json!({"category": {"type": "string"}, "month": {"type": "string"}, "amount": money()}),
        &["category", "month", "amount"],
    );
    json!({
        "type": "object", "additionalProperties": false,
        "properties": {
            "message": {"type": "string"},
            "changes": {
                "type": "object", "additionalProperties": false,
                "properties": {"categories": categories, "rules": rules, "expected_payments": payments, "budgets": budgets},
                "required": ["categories", "rules", "expected_payments", "budgets"]
            }
        },
        "required": ["message", "changes"]
    })
}

/// The request for one step: the summary first, then the conversation.
pub fn request_body(
    provider: Provider,
    model: &str,
    step: &str,
    summary: &str,
    turns: &[GuideTurn],
) -> Value {
    let system = format!("{SYSTEM}\n\n{}", step_brief(step));
    let mut all: Vec<(&str, String)> = vec![(
        "user",
        format!("Summary from Aureum for this step:\n{summary}"),
    )];
    for t in turns {
        let role = if t.role == "assistant" {
            "assistant"
        } else {
            "user"
        };
        // Two user turns in a row are joined, which every provider accepts.
        if let Some(last) = all.last_mut()
            && last.0 == role
        {
            last.1.push_str("\n\n");
            last.1.push_str(&t.text);
            continue;
        }
        all.push((role, t.text.clone()));
    }
    if all.last().is_some_and(|t| t.0 == "assistant") {
        all.push(("user", "Go on.".into()));
    }
    provider.json_body(model, &system, &all, "guide", schema(), EFFORT, MAX_TOKENS)
}

/// Reads a successful reply into an answer.
pub fn parse_reply(provider: Provider, body: &str) -> Result<(GuideAnswer, String), String> {
    let text = provider.reply_text(body, "answer this")?;
    let answer: GuideAnswer = serde_json::from_str(&text)
        .map_err(|_| "The guide's answer was not in the expected form; ask again.".to_owned())?;
    Ok((answer, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_comes_first_and_turns_alternate() {
        let turns = vec![
            GuideTurn {
                role: "user".into(),
                text: "Start".into(),
            },
            GuideTurn {
                role: "assistant".into(),
                text: "{\"message\":\"Hi\"}".into(),
            },
            GuideTurn {
                role: "user".into(),
                text: "The 418.20 one is mine".into(),
            },
        ];
        let body = request_body(Provider::Anthropic, "m", "income", "{\"x\":1}", &turns);
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert!(
            messages[0]["content"]
                .as_str()
                .unwrap()
                .starts_with("Summary from Aureum")
        );
        assert!(messages[0]["content"].as_str().unwrap().ends_with("Start"));
        assert_eq!(messages[1]["role"], "assistant");
        assert!(body["system"].as_str().unwrap().contains("expected income"));
        assert_eq!(body["output_config"]["effort"], "medium");
        let schema = &body["output_config"]["format"]["schema"];
        assert_eq!(schema["required"], json!(["message", "changes"]));

        let open = request_body(Provider::OpenRouter, "m", "budgets", "{}", &turns[..2]);
        let all = open["messages"].as_array().unwrap();
        assert_eq!(all[0]["role"], "system");
        assert_eq!(all.last().unwrap()["role"], "user");
    }

    #[test]
    fn a_reply_is_read_into_message_and_changes() {
        let answer = json!({"message": "Two pensions found.", "changes": {
            "categories": [], "rules": [], "budgets": [],
            "expected_payments": [{"name": "Pension", "payer": "acme", "account_id": null,
                "min": "900.00", "max": "900.00", "day": 1, "window_days": 3,
                "category": null, "start_month": null, "end_month": null}]
        }});
        let reply = json!({"stop_reason": "end_turn", "content": [{"type": "text", "text": answer.to_string()}]});
        let (a, raw) = parse_reply(Provider::Anthropic, &reply.to_string()).unwrap();
        assert_eq!(a.message, "Two pensions found.");
        assert_eq!(a.changes["expected_payments"][0]["min"], "900.00");
        assert_eq!(raw, answer.to_string());
        let bad =
            json!({"stop_reason": "end_turn", "content": [{"type": "text", "text": "hello"}]});
        assert!(parse_reply(Provider::Anthropic, &bad.to_string()).is_err());
    }
}
