use crate::{
    MoneyInput, MoneyOutput,
    accounts::validate_date,
    imports::identifier,
    investments::{Security, units, validate_security},
    money_from_cents, roundtrip_usd,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trade {
    pub security_id: String,
    pub quantity: String,
    pub price: String,
    pub gross: String,
    pub fees: String,
    pub cash_effect: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Details {
    Buy(Trade),
    Sell(Trade),
    Reinvestment {
        trade: Trade,
        dividend: String,
    },
    Dividend {
        security_id: Option<String>,
        gross: String,
        fees: String,
        cash_effect: String,
    },
    Fee {
        fees: String,
        cash_effect: String,
    },
    Transfer {
        cash_effect: String,
    },
    Unsupported {
        native_type: String,
        raw: String,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub id: String,
    pub as_of: String,
    pub native_text: String,
    pub details: Details,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub schema_version: u32,
    pub source_namespace: String,
    pub batch_id: String,
    pub source_account_id: String,
    pub start: String,
    pub end: String,
    pub currency: String,
    pub complete: bool,
    pub limitations: String,
    pub securities: Vec<Security>,
    pub events: Vec<Event>,
}
#[derive(Serialize)]
pub struct Amounts {
    pub cash: Option<MoneyOutput>,
    pub fees: Option<MoneyOutput>,
    pub income: Option<MoneyOutput>,
    pub external: bool,
    pub supported: bool,
}
fn text(s: &str, max: usize) -> bool {
    !s.is_empty() && s.trim() == s && s.len() <= max && !s.chars().any(char::is_control)
}
fn cents(s: &str) -> Result<i128, &'static str> {
    roundtrip_usd(MoneyInput {
        currency: "USD".into(),
        amount: s.into(),
    })?
    .cents
    .parse()
    .map_err(|_| "INVALID_INVESTMENT_CASH")
}
fn nonnegative(s: &str) -> Result<i128, &'static str> {
    let n = cents(s)?;
    if n < 0 {
        return Err("INVALID_INVESTMENT_CASH");
    }
    Ok(n)
}
impl Details {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Buy(_) => "buy",
            Self::Sell(_) => "sell",
            Self::Reinvestment { .. } => "reinvestment",
            Self::Dividend { .. } => "dividend",
            Self::Fee { .. } => "fee",
            Self::Transfer { .. } => "transfer",
            Self::Unsupported { .. } => "unsupported",
        }
    }
    pub fn security_id(&self) -> Option<&str> {
        match self {
            Self::Buy(t) | Self::Sell(t) | Self::Reinvestment { trade: t, .. } => {
                Some(&t.security_id)
            }
            Self::Dividend { security_id, .. } => security_id.as_deref(),
            _ => None,
        }
    }

    pub fn acquisition_security_id(&self) -> Option<&str> {
        match self {
            Self::Buy(t) | Self::Reinvestment { trade: t, .. } => Some(&t.security_id),
            _ => None,
        }
    }
}

/// Acquisitions retained in imported transaction rows. The mapped date on a
/// brokerage CSV is the trade date when the source supplies no structured date.
pub fn imported_acquisition<'a>(
    raw: &'a serde_json::Value,
    transaction_date: &'a str,
) -> Option<(String, &'a str)> {
    let fields = raw.as_object()?;
    let field = |names: &[&str]| {
        names.iter().find_map(|name| {
            fields
                .iter()
                .find(|(key, _)| key.trim().eq_ignore_ascii_case(name))
                .and_then(|(_, value)| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
        })
    };
    let ticker = field(&["symbol", "ticker", "ticker_symbol", "ticker symbol"]);
    if let Some(details) = raw
        .get("details")
        .filter(|details| details.get("kind").is_some())
    {
        let details = Details::deserialize(details).ok()?;
        let security_id = details.acquisition_security_id()?;
        let as_of = raw.get("as_of")?.as_str()?;
        validate_date(Some(as_of)).ok()?;
        return Some((ticker.unwrap_or(security_id).to_owned(), as_of));
    }
    let action = field(&[
        "action",
        "transaction type",
        "transaction_type",
        "subtype",
        "type",
    ])?
    .to_ascii_lowercase();
    if matches!(
        action.as_str(),
        "buy" | "bought" | "reinvest" | "reinvestment" | "dividend reinvestment"
    ) || action.starts_with("you bought ")
        || action.starts_with("reinvestment ")
    {
        let symbol = ticker.or_else(|| field(&["security_id"]))?;
        let as_of = field(&["trade_date"]).unwrap_or(transaction_date);
        validate_date(Some(as_of)).ok()?;
        return Some((symbol.to_owned(), as_of));
    }
    None
}

pub fn amounts(e: &Event) -> Result<Amounts, &'static str> {
    let (cash, fees, income, external) = match &e.details {
        Details::Buy(t) | Details::Sell(t) | Details::Reinvestment { trade: t, .. } => {
            if !identifier(&t.security_id) || units(&t.quantity)? == 0 || units(&t.price)? == 0 {
                return Err("INVALID_INVESTMENT_TRADE");
            }
            let gross = nonnegative(&t.gross)?;
            let fees = nonnegative(&t.fees)?;
            let cash = cents(&t.cash_effect)?;
            if gross == 0 {
                return Err("INVALID_INVESTMENT_TRADE");
            }
            let income = if let Details::Reinvestment { dividend, .. } = &e.details {
                nonnegative(dividend)?
            } else {
                0
            };
            let expected = match &e.details {
                Details::Buy(_) => -gross - fees,
                Details::Sell(_) => gross - fees,
                _ => income - gross - fees,
            };
            if cash != expected {
                return Err("INVESTMENT_CASH_MISMATCH");
            }
            (cash, fees, income, false)
        }
        Details::Dividend {
            gross,
            fees,
            cash_effect,
            ..
        } => {
            let income = nonnegative(gross)?;
            let fees = nonnegative(fees)?;
            let cash = cents(cash_effect)?;
            if income == 0 || cash != income - fees {
                return Err("INVESTMENT_CASH_MISMATCH");
            }
            (cash, fees, income, false)
        }
        Details::Fee { fees, cash_effect } => {
            let fees = nonnegative(fees)?;
            let cash = cents(cash_effect)?;
            if fees == 0 || cash != -fees {
                return Err("INVESTMENT_CASH_MISMATCH");
            }
            (cash, fees, 0, false)
        }
        Details::Transfer { cash_effect } => {
            let cash = cents(cash_effect)?;
            if cash == 0 {
                return Err("INVALID_INVESTMENT_TRANSFER");
            }
            (cash, 0, 0, true)
        }
        Details::Unsupported { native_type, raw } => {
            if !text(native_type, 120) || raw.is_empty() || raw.len() > 4096 {
                return Err("INVALID_UNSUPPORTED_EVENT");
            }
            return Ok(Amounts {
                cash: None,
                fees: None,
                income: None,
                external: false,
                supported: false,
            });
        }
    };
    Ok(Amounts {
        cash: Some(money_from_cents(cash)),
        fees: Some(money_from_cents(fees)),
        income: Some(money_from_cents(income)),
        external,
        supported: true,
    })
}
pub fn validate(b: &Batch) -> Result<(), &'static str> {
    if b.schema_version != 1
        || b.currency != "USD"
        || !b.complete
        || b.source_namespace == "chatgpt-finance"
    {
        return Err("UNSUPPORTED_INVESTMENT_ACTIVITY");
    }
    if !identifier(&b.source_namespace)
        || !identifier(&b.batch_id)
        || !identifier(&b.source_account_id)
        || !text(&b.limitations, 1024)
        || b.securities.len() > 100
        || b.events.len() > 100
    {
        return Err("INVALID_INVESTMENT_ACTIVITY");
    }
    validate_date(Some(&b.start))?;
    validate_date(Some(&b.end))?;
    if b.start > b.end {
        return Err("INVALID_INVESTMENT_INTERVAL");
    }
    let mut ids = HashSet::new();
    for s in &b.securities {
        validate_security(s)?;
        if !ids.insert(&s.id) {
            return Err("INVALID_SECURITY_IDENTITY");
        }
    }
    let mut events = HashSet::new();
    for e in &b.events {
        validate_date(Some(&e.as_of))?;
        if !identifier(&e.id)
            || !events.insert(&e.id)
            || !text(&e.native_text, 1024)
            || e.as_of < b.start
            || e.as_of > b.end
            || e.details
                .security_id()
                .is_some_and(|id| !ids.iter().any(|s| s.as_str() == id))
        {
            return Err("INVALID_INVESTMENT_EVENT");
        }
        amounts(e)?;
    }
    Ok(())
}
pub fn parse(payload: &str) -> Result<Batch, &'static str> {
    if payload.len() > 65536 {
        return Err("BATCH_TOO_LARGE");
    }
    let b = serde_json::from_str(payload).map_err(|_| "MALFORMED_INVESTMENT_ACTIVITY")?;
    validate(&b)?;
    Ok(b)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub id: String,
    pub account_id: String,
    pub authoritative: bool,
    pub batch: Batch,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkReview {
    pub id: String,
    pub receipt_id: String,
    pub event_id: String,
    pub record_id: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkChange {
    pub receipt_id: String,
    pub event_id: String,
    pub record_id: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub receipts: Vec<Receipt>,
    pub links: Vec<LinkReview>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CashDate {
    pub record_id: String,
    pub as_of: Option<String>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    pub start: String,
    pub end: String,
    pub state: State,
    pub cash: crate::movements::Context,
    pub dates: Vec<CashDate>,
}
fn positive_id(s: &str) -> bool {
    s.parse::<u64>().is_ok_and(|n| n > 0 && n.to_string() == s)
}
pub fn validate_state(s: &State) -> Result<(), &'static str> {
    use std::collections::HashMap;
    if s.receipts.len() > 100
        || s.links.len() > 1000
        || s.receipts
            .iter()
            .map(|r| r.batch.events.len())
            .sum::<usize>()
            > 1000
    {
        return Err("INVESTMENT_ACTIVITY_LIMIT");
    }
    let mut ids = HashSet::new();
    let mut batches = HashSet::new();
    let mut events = HashSet::new();
    let mut authorities = HashMap::new();
    for r in &s.receipts {
        validate(&r.batch)?;
        if s.receipts.iter().any(|other| {
            other.id != r.id
                && other.batch.source_namespace == r.batch.source_namespace
                && other.batch.source_account_id == r.batch.source_account_id
                && other.batch.start <= r.batch.end
                && other.batch.end >= r.batch.start
        }) {
            return Err("INVESTMENT_INTERVAL_OVERLAP");
        }
        if !positive_id(&r.id)
            || !identifier(&r.account_id)
            || !ids.insert(&r.id)
            || !batches.insert((&r.batch.source_namespace, &r.batch.batch_id))
        {
            return Err("INVALID_INVESTMENT_RECEIPT");
        }
        if r.authoritative
            && authorities
                .insert(
                    &r.account_id,
                    (&r.batch.source_namespace, &r.batch.source_account_id),
                )
                .is_some_and(|old| old != (&r.batch.source_namespace, &r.batch.source_account_id))
        {
            return Err("INVALID_INVESTMENT_AUTHORITY");
        }
        for e in &r.batch.events {
            if !events.insert((&r.batch.source_namespace, &r.batch.source_account_id, &e.id)) {
                return Err("INVESTMENT_EVENT_IDENTITY_CONFLICT");
            }
        }
    }
    let mut ids = HashSet::new();
    for link in &s.links {
        if !positive_id(&link.id)
            || !ids.insert(&link.id)
            || link.record_id.as_ref().is_some_and(|id| !identifier(id))
            || !s.receipts.iter().any(|r| {
                r.id == link.receipt_id && r.batch.events.iter().any(|e| e.id == link.event_id)
            })
        {
            return Err("INVALID_INVESTMENT_CASH_LINK");
        }
    }
    Ok(())
}
pub fn current_link<'a>(s: &'a State, receipt: &str, event: &str) -> Option<&'a LinkReview> {
    s.links
        .iter()
        .filter(|l| l.receipt_id == receipt && l.event_id == event)
        .max_by_key(|l| l.id.parse::<u64>().unwrap_or(0))
}
pub fn cash_links(s: &State) -> Result<Vec<crate::movements::InvestmentCashLink>, &'static str> {
    validate_state(s)?;
    let mut result = Vec::new();
    for r in &s.receipts {
        for e in &r.batch.events {
            let a = amounts(e)?;
            if !a.supported || a.external {
                continue;
            }
            if let Some(link) = current_link(s, &r.id, &e.id)
                && let Some(record_id) = &link.record_id
            {
                result.push(crate::movements::InvestmentCashLink {
                    id: link.id.clone(),
                    record_id: record_id.clone(),
                    account_id: r.account_id.clone(),
                    amount: a.cash.ok_or("INVALID_INVESTMENT_CASH")?.amount,
                    authoritative: r.authoritative,
                });
            }
        }
    }
    Ok(result)
}
#[derive(Serialize)]
pub struct Line {
    pub receipt_id: String,
    pub event_id: String,
    pub account_id: String,
    pub as_of: String,
    pub event: Event,
    pub amounts: Amounts,
    pub cash_record_id: Option<String>,
    pub cash_state: &'static str,
    pub treatment: &'static str,
    pub external_flow: Option<MoneyOutput>,
}
#[derive(Serialize)]
pub struct Report {
    pub start: String,
    pub end: String,
    pub available: bool,
    pub gaps: Vec<String>,
    pub known_cash: MoneyOutput,
    pub known_fees: MoneyOutput,
    pub known_investment_income: MoneyOutput,
    pub known_external_flow: MoneyOutput,
    pub external_flow: Option<MoneyOutput>,
    pub linked_cash_external: Option<MoneyOutput>,
    pub difference: Option<MoneyOutput>,
    pub lines: Vec<Line>,
}
pub fn calculate(mut c: Context) -> Result<Report, &'static str> {
    use crate::{accounts::Nature, movements, reports::ordinal};
    use std::collections::{HashMap, HashSet};
    validate_state(&c.state)?;
    validate_date(Some(&c.start))?;
    validate_date(Some(&c.end))?;
    if c.start > c.end || c.dates.len() > 1000 {
        return Err("INVALID_INVESTMENT_INTERVAL");
    }
    c.cash.investment_links = cash_links(&c.state)?;
    let cash = movements::evaluate(c.cash.clone(), None)?.report;
    let mut dates = HashMap::new();
    for d in &c.dates {
        validate_date(d.as_of.as_deref())?;
        if !c.cash.activities.iter().any(|a| a.record_id == d.record_id)
            || dates.insert(&d.record_id, &d.as_of).is_some()
        {
            return Err("INVALID_INVESTMENT_CASH_DATE");
        }
    }
    for r in &c.state.receipts {
        if !c
            .cash
            .accounts
            .iter()
            .any(|a| a.id == r.account_id && a.nature == Nature::Investment)
        {
            return Err("INVALID_INVESTMENT_ACCOUNT");
        }
    }
    let scope = c
        .cash
        .scope
        .as_ref()
        .map(|ids| ids.iter().collect::<HashSet<_>>())
        .unwrap_or_else(|| c.cash.accounts.iter().map(|a| &a.id).collect());
    let accounts = c
        .cash
        .accounts
        .iter()
        .filter(|a| a.nature == Nature::Investment && scope.contains(&a.id))
        .collect::<Vec<_>>();
    let mut gaps = Vec::new();
    if accounts.is_empty() {
        gaps.push("Select at least one investment account".into());
    }
    for a in accounts {
        let mut intervals = c
            .state
            .receipts
            .iter()
            .filter(|r| {
                r.authoritative
                    && r.account_id == a.id
                    && r.batch.start <= c.end
                    && r.batch.end >= c.start
            })
            .map(|r| Ok((ordinal(&r.batch.start)?, ordinal(&r.batch.end)?)))
            .collect::<Result<Vec<_>, &'static str>>()?;
        intervals.sort();
        let mut cursor = ordinal(&c.start)?;
        for (start, end) in intervals {
            if start > cursor {
                break;
            }
            cursor = cursor.max(end + 1);
        }
        if cursor <= ordinal(&c.end)? {
            gaps.push(format!(
                "Account {}: incomplete investment-event interval coverage",
                a.id
            ));
        }
    }
    let (mut known_cash, mut fees, mut income, mut external, mut cash_external) =
        (0i128, 0i128, 0i128, 0i128, 0i128);
    let mut lines = Vec::new();
    for r in c
        .state
        .receipts
        .iter()
        .filter(|r| r.authoritative && scope.contains(&r.account_id))
    {
        for e in r
            .batch
            .events
            .iter()
            .filter(|e| e.as_of >= c.start && e.as_of <= c.end)
        {
            let a = amounts(e)?;
            let linked = current_link(&c.state, &r.id, &e.id).and_then(|l| l.record_id.clone());
            let amount = a.cash.as_ref().map(|m| cents(&m.amount)).transpose()?;
            let row = linked
                .as_ref()
                .and_then(|id| c.cash.activities.iter().find(|row| &row.record_id == id));
            let valid = row.is_some_and(|row| {
                row.account_id == r.account_id
                    && row.active
                    && row.posted
                    && amount.is_some_and(|expected| {
                        cents(&row.amount).is_ok_and(|value| value == expected)
                    })
                    && dates
                        .get(&row.record_id)
                        .is_some_and(|d| d.as_deref() == Some(e.as_of.as_str()))
            });
            let mut state = if !a.supported {
                "unsupported"
            } else if amount == Some(0) && linked.is_none() {
                "not_needed"
            } else if linked.is_none() {
                "unlinked"
            } else if valid {
                "matched"
            } else {
                "source_review_required"
            };
            let mut treatment = if a.external {
                "unresolved_transfer"
            } else {
                "internal_investment"
            };
            let mut flow = None;
            if a.supported {
                known_cash += amount.ok_or("INVALID_INVESTMENT_CASH")?;
                fees += cents(&a.fees.as_ref().ok_or("INVALID_INVESTMENT_CASH")?.amount)?;
                income += cents(&a.income.as_ref().ok_or("INVALID_INVESTMENT_CASH")?.amount)?;
            }
            if a.external && valid {
                let line = cash
                    .lines
                    .iter()
                    .find(|l| Some(&l.record_id) == linked.as_ref());
                if let Some(line) = line
                    && let Some(review) = line
                        .review_id
                        .as_ref()
                        .and_then(|id| c.cash.reviews.iter().find(|r| &r.id == id))
                    && review.kind == movements::Kind::Transfer
                    && let Some(peer) = line
                        .other_record_id
                        .as_ref()
                        .and_then(|id| c.cash.activities.iter().find(|a| &a.record_id == id))
                    && matches!(line.treatment, "internal_movement" | "external_flow")
                {
                    let n = if scope.contains(&peer.account_id) {
                        0
                    } else {
                        amount.ok_or("INVALID_INVESTMENT_CASH")?
                    };
                    let source = if line.treatment == "external_flow" {
                        cents(&line.value.amount)?
                    } else {
                        0
                    };
                    if n != source {
                        state = "cash_mismatch";
                    } else {
                        external += n;
                        cash_external += source;
                        flow = Some(money_from_cents(n));
                        treatment = line.treatment;
                    }
                } else {
                    state = "transfer_match_required";
                }
            }
            if !matches!(state, "matched" | "not_needed") {
                gaps.push(format!("Receipt {} / {}: {}", r.id, e.id, state));
            }
            if !a.external
                && state == "matched"
                && linked.as_ref().is_some_and(|id| {
                    !cash
                        .lines
                        .iter()
                        .any(|l| &l.record_id == id && l.treatment == "investment_activity")
                })
            {
                gaps.push(format!(
                    "Receipt {} / {}: investment cash treatment needs review",
                    r.id, e.id
                ));
            }
            lines.push(Line {
                receipt_id: r.id.clone(),
                event_id: e.id.clone(),
                account_id: r.account_id.clone(),
                as_of: e.as_of.clone(),
                event: e.clone(),
                amounts: a,
                cash_record_id: linked,
                cash_state: state,
                treatment,
                external_flow: flow,
            });
        }
    }
    let available = gaps.is_empty();
    Ok(Report {
        start: c.start,
        end: c.end,
        available,
        gaps,
        known_cash: money_from_cents(known_cash),
        known_fees: money_from_cents(fees),
        known_investment_income: money_from_cents(income),
        known_external_flow: money_from_cents(external),
        external_flow: available.then(|| money_from_cents(external)),
        linked_cash_external: available.then(|| money_from_cents(cash_external)),
        difference: available.then(|| money_from_cents(external - cash_external)),
        lines,
    })
}
