use crate::{
    MoneyInput, MoneyOutput, accounts::Nature, corporate_actions, imports::identifier,
    investment_activity, lots, money_from_cents, roundtrip_usd,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
type Result<T> = std::result::Result<T, &'static str>;
const SCALE: i128 = 1_000_000_000_000;
const MAX_FACTOR: i128 = SCALE * 1_000_000;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Valuation {
    pub source: String,
    pub amount: String,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowValuation {
    pub receipt_id: String,
    pub event_id: String,
    pub before: Option<Valuation>,
    pub after: Option<Valuation>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub schema_version: u32,
    pub start: String,
    pub end: String,
    pub account_ids: Vec<String>,
    pub note: String,
    pub opening: Option<Valuation>,
    pub closing: Option<Valuation>,
    #[serde(default)]
    pub flows: Vec<FlowValuation>,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    pub activity: investment_activity::Context,
    pub evidence: Evidence,
    pub lots: lots::State,
    pub actions: corporate_actions::State,
}
#[derive(Clone, Serialize)]
pub struct Valued {
    pub source: String,
    pub value: MoneyOutput,
}
#[derive(Serialize)]
pub struct Rate {
    pub factor: String,
    pub percent: String,
    pub coordinate: u64,
}
#[derive(Serialize)]
pub struct Period {
    pub from: String,
    pub to: String,
    pub opening: Option<Valued>,
    pub ending: Option<Valued>,
    pub numerator: String,
    pub denominator: String,
    pub rate: Option<Rate>,
    pub chained: Option<Rate>,
}
#[derive(Serialize)]
pub struct Flow {
    pub receipt_id: String,
    pub event_id: String,
    pub as_of: String,
    pub amount: MoneyOutput,
    pub before: Option<Valued>,
    pub after: Option<Valued>,
}
#[derive(Serialize)]
pub struct Report {
    pub start: String,
    pub end: String,
    pub account_ids: Vec<String>,
    pub note: String,
    pub available: bool,
    pub gaps: Vec<String>,
    pub rate: Option<Rate>,
    pub periods: Vec<Period>,
    pub flows: Vec<Flow>,
    pub fees: MoneyOutput,
    pub investment_income: MoneyOutput,
}

pub fn parse(payload: &str) -> Result<Evidence> {
    if payload.len() > 65536 {
        return Err("BATCH_TOO_LARGE");
    }
    serde_json::from_str(payload).map_err(|_| "MALFORMED_PERFORMANCE_VALUATIONS")
}
fn text(s: &str) -> bool {
    !s.is_empty() && s.trim() == s && s.len() <= 1024 && !s.chars().any(char::is_control)
}
pub(crate) fn valued(v: &Option<Valuation>) -> Result<Option<Valued>> {
    v.as_ref()
        .map(|v| {
            if !text(&v.source) {
                return Err("INVALID_PERFORMANCE_SOURCE");
            }
            Ok(Valued {
                source: v.source.clone(),
                value: roundtrip_usd(MoneyInput {
                    currency: "USD".into(),
                    amount: v.amount.clone(),
                })?,
            })
        })
        .transpose()
}
fn amount(v: &Option<Valued>) -> Option<i128> {
    v.as_ref().and_then(|v| v.value.cents.parse().ok())
}
fn rounded(n: i128, d: i128) -> i128 {
    let q = n / d;
    let r = n % d;
    if r * 2 > d || (r * 2 == d && q % 2 != 0) {
        q + 1
    } else {
        q
    }
}
fn ratio(n: i128, d: i128) -> Option<i128> {
    if n < 0 || d <= 0 {
        return None;
    }
    let factor = rounded(n.checked_mul(SCALE)?, d);
    (factor <= MAX_FACTOR).then_some(factor)
}
fn rate(factor: i128) -> Rate {
    let delta = factor - SCALE;
    let pct = rounded(delta.abs(), 10_000);
    Rate {
        factor: format!("{}.{:012}", factor / SCALE, factor % SCALE),
        percent: format!(
            "{}{}.{:06}",
            if delta < 0 && pct > 0 { "-" } else { "" },
            pct / 1_000_000,
            pct % 1_000_000
        ),
        coordinate: (factor * 10_000 / SCALE) as u64,
    }
}
fn period(
    from: String,
    to: String,
    opening: Option<Valued>,
    ending: Option<Valued>,
    chain: &mut Option<i128>,
    gaps: &mut Vec<String>,
) -> Period {
    let numerator = amount(&ending);
    let denominator = amount(&opening);
    let factor = numerator.zip(denominator).and_then(|(n, d)| ratio(n, d));
    if factor.is_none() {
        gaps.push(format!("{from} to {to}: missing valuation, nonpositive denominator, negative value or rate range exceeded"));
    }
    *chain = chain
        .zip(factor)
        .and_then(|(a, b)| a.checked_mul(b))
        .map(|n| rounded(n, SCALE))
        .filter(|n| *n <= MAX_FACTOR);
    if chain.is_none() && factor.is_some() {
        gaps.push(format!(
            "{to}: chained rate unavailable or exceeds supported range"
        ));
    }
    Period {
        from,
        to,
        opening,
        ending,
        numerator: numerator
            .map(|v| v.to_string())
            .unwrap_or_else(|| "Unavailable".into()),
        denominator: denominator
            .map(|v| v.to_string())
            .unwrap_or_else(|| "Unavailable".into()),
        rate: factor.map(rate),
        chained: chain.map(rate),
    }
}
pub fn calculate(c: Context) -> Result<Report> {
    let e = &c.evidence;
    let activity = reviewed_activity(&c)?;
    let mut gaps = activity.gaps;
    let mut seen = HashSet::new();
    for f in &e.flows {
        if !identifier(&f.receipt_id)
            || !identifier(&f.event_id)
            || !seen.insert((&f.receipt_id, &f.event_id))
        {
            return Err("INVALID_FLOW_VALUATION_REFERENCE");
        }
        valued(&f.before)?;
        valued(&f.after)?;
    }
    let opening = valued(&e.opening)?;
    let closing = valued(&e.closing)?;
    let mut events = activity
        .lines
        .iter()
        .filter(|l| l.external_flow.as_ref().is_some_and(|m| m.cents != "0"))
        .collect::<Vec<_>>();
    events.sort_by(|a, b| {
        (&a.as_of, &a.receipt_id, &a.event_id).cmp(&(&b.as_of, &b.receipt_id, &b.event_id))
    });
    if events.len() > 100 {
        return Err("PERFORMANCE_FLOW_LIMIT");
    }
    for f in &e.flows {
        if !events
            .iter()
            .any(|l| l.receipt_id == f.receipt_id && l.event_id == f.event_id)
        {
            gaps.push(format!("{}/{}: valuation reference is not a reconciled external flow in this interval/scope",f.receipt_id,f.event_id));
        }
    }
    let mut dates = HashSet::new();
    for l in &events {
        if !dates.insert(&l.as_of) {
            gaps.push(format!(
                "{}: multiple external flows have no supported intraday order",
                l.as_of
            ));
        }
    }
    let mut periods = Vec::new();
    let mut flows = Vec::new();
    let mut chain = Some(SCALE);
    let mut prior = opening;
    let mut from = format!("{} opening", e.start);
    for l in events {
        let valuation = e
            .flows
            .iter()
            .find(|f| f.receipt_id == l.receipt_id && f.event_id == l.event_id);
        let before = valuation.map(|v| valued(&v.before)).transpose()?.flatten();
        let after = valuation.map(|v| valued(&v.after)).transpose()?.flatten();
        let cash = l
            .external_flow
            .as_ref()
            .ok_or("INVALID_INVESTMENT_CASH")?
            .cents
            .parse::<i128>()
            .map_err(|_| "INVALID_INVESTMENT_CASH")?;
        if !amount(&before)
            .zip(amount(&after))
            .is_some_and(|(b, a)| b >= 0 && a >= 0 && a - b == cash)
        {
            gaps.push(format!("{}/{}: immediate flow-time valuations missing or after minus before differs from exact external cash",l.receipt_id,l.event_id));
        }
        periods.push(period(
            from,
            format!("{} before {}/{}", l.as_of, l.receipt_id, l.event_id),
            prior,
            before.clone(),
            &mut chain,
            &mut gaps,
        ));
        prior = after.clone();
        flows.push(Flow {
            receipt_id: l.receipt_id.clone(),
            event_id: l.event_id.clone(),
            as_of: l.as_of.clone(),
            amount: money_from_cents(cash),
            before,
            after,
        });
        from = format!("{} after {}/{}", l.as_of, l.receipt_id, l.event_id);
    }
    periods.push(period(
        from,
        format!("{} closing", e.end),
        prior,
        closing,
        &mut chain,
        &mut gaps,
    ));
    let available = gaps.is_empty();
    Ok(Report {
        start: e.start.clone(),
        end: e.end.clone(),
        account_ids: e.account_ids.clone(),
        note: e.note.clone(),
        available,
        gaps,
        rate: available.then_some(chain).flatten().map(rate),
        periods,
        flows,
        fees: activity.known_fees,
        investment_income: activity.known_investment_income,
    })
}

pub(crate) fn reviewed_activity(c: &Context) -> Result<investment_activity::Report> {
    let e = &c.evidence;
    let selected = c
        .activity
        .cash
        .scope
        .as_ref()
        .ok_or("PERFORMANCE_REQUIRES_INVESTMENT_SCOPE")?;
    let scope = selected.iter().collect::<HashSet<_>>();
    if e.schema_version != 1
        || e.start != c.activity.start
        || e.end != c.activity.end
        || !text(&e.note)
        || e.flows.len() > 100
        || scope.is_empty()
        || scope.len() != selected.len()
        || e.account_ids.len() != scope.len()
        || e.account_ids.iter().collect::<HashSet<_>>() != scope
        || selected.iter().any(|id| {
            !c.activity
                .cash
                .accounts
                .iter()
                .any(|a| &a.id == id && a.nature == Nature::Investment)
        })
    {
        return Err("INVALID_PERFORMANCE_SCOPE");
    }
    let mut activity = investment_activity::calculate(c.activity.clone())?;
    let mut gaps = std::mem::take(&mut activity.gaps);
    for row in c
        .activity
        .cash
        .activities
        .iter()
        .filter(|a| a.active && a.posted && scope.contains(&a.account_id))
    {
        let date = c
            .activity
            .dates
            .iter()
            .find(|d| d.record_id == row.record_id)
            .and_then(|d| d.as_of.as_ref());
        if date.is_none()
            || date.is_some_and(|d| d >= &e.start && d <= &e.end)
                && !activity.lines.iter().any(|l| {
                    l.cash_record_id.as_ref() == Some(&row.record_id) && l.cash_state == "matched"
                })
        {
            gaps.push(format!(
                "Cash record {}: date or reviewed investment-event coverage missing",
                row.record_id
            ));
        }
    }
    if !c.actions.batches.is_empty() {
        let first = c.lots.receipts.first().ok_or("INVALID_ACTION_RECEIPT")?;
        corporate_actions::calculate(corporate_actions::Context {
            lots: c.lots.clone(),
            activity: c.activity.state.clone(),
            snapshots: vec![],
            actions: c.actions.clone(),
            receipt_id: first.id.clone(),
            as_of: e.end.clone(),
        })?;
        let mut current = BTreeMap::new();
        for b in &c.actions.batches {
            for event in &b.events {
                current.insert((&b.source_namespace, &event.id), event);
            }
        }
        for event in current.values().filter(|v| v.as_of <= e.end) {
            let included = |id: &String| {
                c.lots
                    .receipts
                    .iter()
                    .find(|r| &r.id == id)
                    .is_some_and(|r| scope.contains(&r.account_id))
            };
            match &event.details{
                corporate_actions::Details::Unsupported{receipt_ids,..} if receipt_ids.iter().any(included)=>gaps.push(format!("Corporate event {}: unsupported action requires review",event.id)),
                corporate_actions::Details::Transfer{from,to,..} if event.as_of>=e.start&&included(&from.receipt_id)!=included(&to.receipt_id)=>gaps.push(format!("Corporate event {}: external noncash holding transfer has no supported flow-time market valuation",event.id)),
                _=>{}
            }
        }
    }
    activity.available = gaps.is_empty();
    if !activity.available {
        activity.external_flow = None;
        activity.linked_cash_external = None;
        activity.difference = None;
    }
    activity.gaps = gaps;
    Ok(activity)
}
