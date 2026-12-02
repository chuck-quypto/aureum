use crate::{
    MoneyInput, MoneyOutput, accounts::Nature, imports::identifier, money_from_cents, roundtrip_usd,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountScope {
    pub id: String,
    pub nature: Nature,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Activity {
    pub record_id: String,
    pub source_key: [String; 3],
    pub account_id: String,
    pub amount: String,
    pub active: bool,
    pub posted: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Transfer,
    CardPayment,
    Refund,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovementReview {
    pub id: String,
    pub kind: Kind,
    pub record_id: String,
    pub other_record_id: Option<String>,
    pub voided: bool,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    pub accounts: Vec<AccountScope>,
    pub activities: Vec<Activity>,
    pub reviews: Vec<MovementReview>,
    pub scope: Option<Vec<String>>,
    #[serde(default)]
    pub investment_links: Vec<InvestmentCashLink>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvestmentCashLink {
    pub id: String,
    pub record_id: String,
    pub account_id: String,
    pub amount: String,
    pub authoritative: bool,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum MovementChange {
    Create {
        kind: Kind,
        record_id: String,
        other_record_id: Option<String>,
    },
    Void {
        id: String,
    },
}
#[derive(Serialize)]
pub struct ReviewState {
    pub id: String,
    pub state: &'static str,
}
#[derive(Serialize)]
pub struct Line {
    pub record_id: String,
    pub treatment: &'static str,
    pub review_id: Option<String>,
    pub other_record_id: Option<String>,
    pub value: MoneyOutput,
}
#[derive(Serialize)]
pub struct Report {
    pub provisional_income: MoneyOutput,
    pub gross_spending: MoneyOutput,
    pub refunds: MoneyOutput,
    pub net_spending: MoneyOutput,
    pub external_flow: MoneyOutput,
    pub known_net: MoneyOutput,
    pub lines: Vec<Line>,
    pub review_required: Vec<String>,
    pub reviews: Vec<ReviewState>,
}
#[derive(Serialize)]
pub struct Preview {
    pub reviews: Vec<MovementReview>,
    pub report: Report,
}
fn cents(amount: &str) -> Result<i128, &'static str> {
    roundtrip_usd(MoneyInput {
        currency: "USD".into(),
        amount: amount.into(),
    })?
    .cents
    .parse()
    .map_err(|_| "INVALID_MOVEMENT_AMOUNT")
}
pub fn evaluate(
    mut context: Context,
    change: Option<MovementChange>,
) -> Result<Preview, &'static str> {
    if context.accounts.len() > 1000
        || context.activities.len() > 1000
        || context.reviews.len() > 1000
        || context.investment_links.len() > 1000
    {
        return Err("MOVEMENT_CONTEXT_LIMIT");
    }
    let mut accounts = HashMap::new();
    for account in &context.accounts {
        if !identifier(&account.id)
            || accounts
                .insert(account.id.as_str(), account.nature)
                .is_some()
        {
            return Err("INVALID_MOVEMENT_ACCOUNT");
        }
    }
    let mut records = HashMap::new();
    let mut current = HashMap::new();
    let mut active_keys = HashSet::new();
    for row in &context.activities {
        if !identifier(&row.record_id)
            || row.source_key.iter().any(|id| !identifier(id))
            || !accounts.contains_key(row.account_id.as_str())
            || records.insert(row.record_id.as_str(), row).is_some()
        {
            return Err("INVALID_MOVEMENT_ACTIVITY");
        }
        cents(&row.amount)?;
        if row.active && !active_keys.insert(&row.source_key) {
            return Err("INVALID_MOVEMENT_ACTIVITY");
        }
        if row.active && row.posted && current.insert(&row.source_key, row).is_some() {
            return Err("INVALID_MOVEMENT_ACTIVITY");
        }
    }
    let mut scope = HashSet::new();
    if let Some(selected) = &context.scope {
        if selected.is_empty() {
            return Err("SELECT_MOVEMENT_SCOPE");
        }
        for id in selected {
            if !accounts.contains_key(id.as_str()) || !scope.insert(id.as_str()) {
                return Err("INVALID_MOVEMENT_SCOPE");
            }
        }
    } else {
        scope.extend(accounts.keys().copied());
    }
    if let Some(change) = change {
        match change {
            MovementChange::Create {
                kind,
                record_id,
                other_record_id,
            } => {
                if context.reviews.len() >= 1000 {
                    return Err("MOVEMENT_HISTORY_LIMIT");
                }
                for id in std::iter::once(&record_id).chain(other_record_id.iter()) {
                    if !records
                        .get(id.as_str())
                        .is_some_and(|row| row.active && row.posted)
                    {
                        return Err("STALE_MOVEMENT_SOURCE");
                    }
                }
                let next = context
                    .reviews
                    .iter()
                    .map(|r| r.id.parse::<i64>().map_err(|_| "INVALID_MOVEMENT_REVIEW"))
                    .collect::<Result<Vec<_>, _>>()?
                    .into_iter()
                    .max()
                    .unwrap_or(0)
                    .checked_add(1)
                    .ok_or("MOVEMENT_HISTORY_LIMIT")?;
                context.reviews.push(MovementReview {
                    id: next.to_string(),
                    kind,
                    record_id,
                    other_record_id,
                    voided: false,
                });
            }
            MovementChange::Void { id } => {
                let review = context
                    .reviews
                    .iter_mut()
                    .find(|r| r.id == id && !r.voided)
                    .ok_or("INVALID_MOVEMENT_REVIEW")?;
                review.voided = true;
            }
        }
    }
    let mut ids = HashSet::new();
    for review in &context.reviews {
        if !review
            .id
            .parse::<i64>()
            .is_ok_and(|id| id > 0 && id.to_string() == review.id)
            || !ids.insert(review.id.as_str())
        {
            return Err("INVALID_MOVEMENT_REVIEW");
        }
        let row = records
            .get(review.record_id.as_str())
            .ok_or("INVALID_MOVEMENT_SOURCE")?;
        let other = review
            .other_record_id
            .as_ref()
            .map(|id| {
                records
                    .get(id.as_str())
                    .copied()
                    .ok_or("INVALID_MOVEMENT_SOURCE")
            })
            .transpose()?;
        let amount = cents(&row.amount)?;
        if amount == 0 || other.is_some_and(|other| other.source_key == row.source_key) {
            return Err("INVALID_MOVEMENT");
        }
        match review.kind {
            Kind::Transfer | Kind::CardPayment => {
                let other = other.ok_or("MOVEMENT_COUNTERPART_REQUIRED")?;
                if row.account_id == other.account_id || amount + cents(&other.amount)? != 0 {
                    return Err("MOVEMENT_AMOUNT_MISMATCH");
                }
                if review.kind == Kind::CardPayment
                    && !(accounts[row.account_id.as_str()] == Nature::Cash
                        && amount < 0
                        && accounts[other.account_id.as_str()] == Nature::Credit)
                {
                    return Err("INVALID_CARD_PAYMENT");
                }
            }
            Kind::Refund => {
                if amount <= 0
                    || other.is_some_and(|other| {
                        other.account_id != row.account_id
                            || cents(&other.amount).is_ok_and(|amount| amount >= 0)
                    })
                {
                    return Err("INVALID_REFUND");
                }
                if let Some(other) = other
                    && amount > -cents(&other.amount)?
                {
                    return Err("REFUND_EXCEEDS_ORIGINAL");
                }
            }
        }
    }
    let mut transferred = HashSet::new();
    for review in context
        .reviews
        .iter()
        .filter(|r| !r.voided && r.kind != Kind::Refund)
    {
        for id in std::iter::once(&review.record_id).chain(review.other_record_id.iter()) {
            let row = records[id.as_str()];
            if !transferred.insert(&row.source_key) {
                return Err("MOVEMENT_ALREADY_LINKED");
            }
        }
    }
    let mut refund_flows = HashSet::new();
    let mut original_totals: HashMap<&[String; 3], (&str, i128)> = HashMap::new();
    for review in context
        .reviews
        .iter()
        .filter(|r| !r.voided && r.kind == Kind::Refund)
    {
        let row = records[review.record_id.as_str()];
        if transferred.contains(&row.source_key)
            || original_totals.contains_key(&row.source_key)
            || !refund_flows.insert(&row.source_key)
        {
            return Err("MOVEMENT_ALREADY_LINKED");
        }
        if let Some(id) = &review.other_record_id {
            let original = records[id.as_str()];
            if transferred.contains(&original.source_key)
                || refund_flows.contains(&original.source_key)
            {
                return Err("MOVEMENT_ALREADY_LINKED");
            }
            let total = original_totals
                .entry(&original.source_key)
                .or_insert((original.record_id.as_str(), 0));
            if total.0 != original.record_id {
                return Err("MOVEMENT_ALREADY_LINKED");
            }
            total.1 += cents(&row.amount)?;
            if total.1 > -cents(&original.amount)? {
                return Err("REFUND_EXCEEDS_ORIGINAL");
            }
        }
    }
    let mut states = Vec::new();
    let mut held = HashSet::new();
    let mut investment_ids = HashSet::new();
    let mut investment_keys = HashSet::new();
    let mut investment_current = HashSet::new();
    for link in &context.investment_links {
        let row = records
            .get(link.record_id.as_str())
            .ok_or("INVALID_INVESTMENT_CASH_LINK")?;
        if !identifier(&link.id)
            || !investment_ids.insert(&link.id)
            || row.account_id != link.account_id
            || accounts[row.account_id.as_str()] != Nature::Investment
            || cents(&link.amount)? != cents(&row.amount)?
            || !row.posted
        {
            return Err("INVALID_INVESTMENT_CASH_LINK");
        }
        if !investment_keys.insert(&row.source_key)
            || transferred.contains(&row.source_key)
            || refund_flows.contains(&row.source_key)
            || original_totals.contains_key(&row.source_key)
        {
            return Err("MOVEMENT_ALREADY_LINKED");
        }
        if row.active && link.authoritative {
            investment_current.insert(row.record_id.as_str());
        } else if let Some(revision) = current.get(&row.source_key) {
            held.insert(revision.record_id.clone());
        }
    }
    let mut valid = Vec::new();
    for review in &context.reviews {
        let endpoints = std::iter::once(&review.record_id)
            .chain(review.other_record_id.iter())
            .map(|id| records[id.as_str()])
            .collect::<Vec<_>>();
        let state = if review.voided {
            "voided"
        } else if endpoints.iter().all(|r| r.active && r.posted) {
            valid.push(review);
            "active"
        } else {
            for endpoint in &endpoints {
                if let Some(current) = current.get(&endpoint.source_key) {
                    held.insert(current.record_id.clone());
                }
            }
            "source_review_required"
        };
        states.push(ReviewState {
            id: review.id.clone(),
            state,
        });
    }
    let (mut income, mut spending, mut refunds, mut external, mut known) =
        (0i128, 0i128, 0i128, 0i128, 0i128);
    let mut lines = Vec::new();
    let mut review_required = Vec::new();
    for row in context
        .activities
        .iter()
        .filter(|r| r.active && r.posted && scope.contains(r.account_id.as_str()))
    {
        let amount = cents(&row.amount)?;
        let movement = valid.iter().copied().find(|r| {
            r.record_id == row.record_id
                || (r.kind != Kind::Refund && r.other_record_id.as_deref() == Some(&row.record_id))
        });
        let mut review_id = movement.map(|r| r.id.clone());
        let mut other_record_id = None;
        let treatment = if held.contains(&row.record_id) {
            review_required.push(row.record_id.clone());
            "source_review_required"
        } else if investment_current.contains(row.record_id.as_str()) {
            known += amount;
            "investment_activity"
        } else if let Some(movement) = movement {
            other_record_id = if movement.record_id == row.record_id {
                movement.other_record_id.clone()
            } else {
                Some(movement.record_id.clone())
            };
            if movement.kind == Kind::Refund {
                refunds += amount;
                known += amount;
                "refund"
            } else {
                known += amount;
                let other = records[other_record_id.as_deref().ok_or("INVALID_MOVEMENT")?];
                if scope.contains(other.account_id.as_str()) {
                    "internal_movement"
                } else {
                    external += amount;
                    "external_flow"
                }
            }
        } else if accounts[row.account_id.as_str()] == Nature::Investment && amount != 0 {
            review_required.push(row.record_id.clone());
            "investment_review_required"
        } else {
            known += amount;
            if amount > 0 {
                income += amount;
                "unmatched_inflow"
            } else if amount < 0 {
                spending -= amount;
                if let Some(refund) = valid.iter().find(|r| {
                    r.kind == Kind::Refund && r.other_record_id.as_deref() == Some(&row.record_id)
                }) {
                    review_id = Some(refund.id.clone());
                    "purchase_with_refund"
                } else {
                    "unmatched_outflow"
                }
            } else {
                "neutral"
            }
        };
        lines.push(Line {
            record_id: row.record_id.clone(),
            treatment,
            review_id,
            other_record_id,
            value: money_from_cents(amount),
        });
    }
    review_required.sort();
    Ok(Preview {
        reviews: context.reviews,
        report: Report {
            provisional_income: money_from_cents(income),
            gross_spending: money_from_cents(spending),
            refunds: money_from_cents(refunds),
            net_spending: money_from_cents(spending - refunds),
            external_flow: money_from_cents(external),
            known_net: money_from_cents(known),
            lines,
            review_required,
            reviews: states,
        },
    })
}
