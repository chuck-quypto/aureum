use crate::{
    MoneyInput, MoneyOutput,
    accounts::validate_date,
    imports::identifier,
    investment_activity::{self as activity, Details, Event},
    investments::{self, units},
    money_from_cents, roundtrip_usd,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
type Result<T> = std::result::Result<T, &'static str>;
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventRef {
    pub receipt_id: String,
    pub event_id: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BasisOrigin {
    Source,
    Owner,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lot {
    pub id: String,
    pub security_id: String,
    pub acquired: Option<String>,
    pub quantity: String,
    pub basis: Option<String>,
    pub basis_origin: BasisOrigin,
    pub native_text: String,
    pub acquisition_event: Option<EventRef>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceAllocation {
    pub lot_id: String,
    pub quantity: String,
    pub basis: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceDisposal {
    pub event: EventRef,
    pub rows: Vec<SourceAllocation>,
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
    pub acquisitions_complete: bool,
    pub prior_disposals_complete: bool,
    pub transfer_basis_complete: bool,
    pub limitations: String,
    pub lots: Vec<Lot>,
    pub source_allocations: Vec<SourceDisposal>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    Unspecified,
    Source,
    Fifo,
    Specific,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub lot_id: String,
    pub quantity: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub event: EventRef,
    pub method: Method,
    pub rows: Vec<Selection>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub id: String,
    pub receipt_id: String,
    pub choice: Choice,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub id: String,
    pub account_id: String,
    pub authoritative: bool,
    pub batch: Batch,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub receipts: Vec<Receipt>,
    pub reviews: Vec<Review>,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    pub receipt: Receipt,
    pub reviews: Vec<Review>,
    pub activity: activity::State,
    pub snapshots: Vec<investments::Snapshot>,
    pub as_of: String,
}
fn text(s: &str, max: usize) -> bool {
    !s.is_empty() && s.trim() == s && s.len() <= max && !s.chars().any(char::is_control)
}
fn cents(s: &str) -> Result<i128> {
    roundtrip_usd(MoneyInput {
        currency: "USD".into(),
        amount: s.into(),
    })?
    .cents
    .parse()
    .map_err(|_| "INVALID_LOT_BASIS")
}
fn basis(s: &Option<String>) -> Result<Option<i128>> {
    s.as_deref()
        .map(|s| {
            let n = cents(s)?;
            if n < 0 {
                Err("INVALID_LOT_BASIS")
            } else {
                Ok(n)
            }
        })
        .transpose()
}
fn reference(r: &EventRef) -> bool {
    identifier(&r.receipt_id) && identifier(&r.event_id)
}
pub(crate) fn quantity(n: i128) -> String {
    let whole = n / 100000000;
    let fraction = n % 100000000;
    if fraction == 0 {
        whole.to_string()
    } else {
        format!("{whole}.{fraction:08}")
            .trim_end_matches('0')
            .into()
    }
}
pub fn validate(b: &Batch) -> Result<()> {
    if b.schema_version != 1 || b.currency != "USD" || b.source_namespace == "chatgpt-finance" {
        return Err("UNSUPPORTED_LOT_BATCH");
    }
    if !identifier(&b.source_namespace)
        || !identifier(&b.batch_id)
        || !identifier(&b.source_account_id)
        || !text(&b.limitations, 1024)
        || b.lots.len() > 100
        || b.source_allocations.len() > 100
    {
        return Err("INVALID_LOT_BATCH");
    }
    validate_date(Some(&b.start))?;
    validate_date(Some(&b.end))?;
    if b.start > b.end {
        return Err("INVALID_LOT_INTERVAL");
    }
    let mut ids = HashSet::new();
    let mut origins = HashSet::new();
    for l in &b.lots {
        if !identifier(&l.id)
            || !identifier(&l.security_id)
            || !ids.insert(&l.id)
            || units(&l.quantity)? == 0
            || !text(&l.native_text, 1024)
        {
            return Err("INVALID_LOT");
        }
        validate_date(l.acquired.as_deref())?;
        basis(&l.basis)?;
        if l.acquired.as_ref().is_some_and(|d| d > &b.end)
            || l.acquisition_event
                .as_ref()
                .is_some_and(|r| !reference(r) || !origins.insert(r.clone()))
        {
            return Err("INVALID_LOT_ACQUISITION");
        }
    }
    let mut events = HashSet::new();
    for d in &b.source_allocations {
        if !reference(&d.event)
            || !events.insert(&d.event)
            || d.rows.is_empty()
            || d.rows.len() > 100
        {
            return Err("INVALID_SOURCE_DISPOSAL");
        }
        let mut seen = HashSet::new();
        for r in &d.rows {
            if !ids.contains(&r.lot_id) || !seen.insert(&r.lot_id) || units(&r.quantity)? == 0 {
                return Err("INVALID_SOURCE_DISPOSAL");
            }
            basis(&r.basis)?;
        }
    }
    Ok(())
}
pub fn parse(payload: &str) -> Result<Batch> {
    if payload.len() > 65536 {
        return Err("BATCH_TOO_LARGE");
    }
    let b = serde_json::from_str(payload).map_err(|_| "MALFORMED_LOT_BATCH")?;
    validate(&b)?;
    Ok(b)
}
fn event<'a>(
    state: &'a activity::State,
    account: &str,
    r: &EventRef,
) -> Result<(&'a activity::Receipt, &'a Event)> {
    let receipt = state
        .receipts
        .iter()
        .find(|v| v.id == r.receipt_id && v.account_id == account)
        .ok_or("INVALID_LOT_EVENT_REFERENCE")?;
    let e = receipt
        .batch
        .events
        .iter()
        .find(|e| e.id == r.event_id)
        .ok_or("INVALID_LOT_EVENT_REFERENCE")?;
    Ok((receipt, e))
}
fn sale<'a>(
    b: &Batch,
    state: &'a activity::State,
    account: &str,
    r: &EventRef,
) -> Result<&'a activity::Trade> {
    let (_, e) = event(state, account, r)?;
    if e.as_of < b.start || e.as_of > b.end {
        return Err("INVALID_LOT_EVENT_REFERENCE");
    }
    if let Details::Sell(t) = &e.details {
        Ok(t)
    } else {
        Err("INVALID_LOT_DISPOSAL")
    }
}
pub fn validate_evidence(b: &Batch, state: &activity::State, account: &str) -> Result<()> {
    validate(b)?;
    activity::validate_state(state)?;
    if !identifier(account) {
        return Err("INVALID_LOT_ACCOUNT");
    }
    for l in &b.lots {
        if let Some(r) = &l.acquisition_event {
            let (_, e) = event(state, account, r)?;
            let t = match &e.details {
                Details::Buy(t) | Details::Reinvestment { trade: t, .. } => t,
                _ => return Err("INVALID_LOT_ACQUISITION"),
            };
            if l.acquired.as_deref() != Some(e.as_of.as_str())
                || e.as_of < b.start
                || e.as_of > b.end
                || t.security_id != l.security_id
                || units(&t.quantity)? != units(&l.quantity)?
            {
                return Err("LOT_ACQUISITION_MISMATCH");
            }
        }
    }
    for d in &b.source_allocations {
        let t = sale(b, state, account, &d.event)?;
        let mut sum = 0;
        for r in &d.rows {
            let l = b
                .lots
                .iter()
                .find(|l| l.id == r.lot_id)
                .ok_or("INVALID_SOURCE_DISPOSAL")?;
            if l.security_id != t.security_id {
                return Err("INVALID_SOURCE_DISPOSAL");
            }
            sum += units(&r.quantity)?;
        }
        if sum != units(&t.quantity)? {
            return Err("LOT_QUANTITY_MISMATCH");
        }
    }
    Ok(())
}
pub fn validate_choice(
    b: &Batch,
    state: &activity::State,
    account: &str,
    c: &Choice,
) -> Result<()> {
    let t = sale(b, state, account, &c.event)?;
    if c.rows.len() > 100 || (!matches!(c.method, Method::Specific) && !c.rows.is_empty()) {
        return Err("INVALID_LOT_CHOICE");
    }
    let mut ids = HashSet::new();
    let mut sum = 0;
    for r in &c.rows {
        let l = b
            .lots
            .iter()
            .find(|l| l.id == r.lot_id)
            .ok_or("INVALID_LOT_CHOICE")?;
        let n = units(&r.quantity)?;
        if n == 0 || !ids.insert(&r.lot_id) || l.security_id != t.security_id {
            return Err("INVALID_LOT_CHOICE");
        }
        sum += n;
    }
    if matches!(c.method, Method::Specific) && sum != units(&t.quantity)? {
        return Err("LOT_QUANTITY_MISMATCH");
    }
    Ok(())
}
// Partition exact cents once; stable identities break equal fractional remainders.
pub(crate) fn allocate(total: i128, rows: &[(String, i128)]) -> Result<Vec<i128>> {
    let denominator = rows.iter().map(|(_, q)| q).sum::<i128>();
    if denominator <= 0 || rows.iter().any(|(_, q)| *q < 0) {
        return Err("INVALID_LOT_ALLOCATION");
    }
    let mut values = Vec::new();
    let mut remainders = Vec::new();
    for (i, (_, q)) in rows.iter().enumerate() {
        let n = total.checked_mul(*q).ok_or("LOT_RANGE")?;
        values.push(n / denominator);
        remainders.push((i, n % denominator));
    }
    remainders.sort_by(|(a, ra), (b, rb)| rb.cmp(ra).then_with(|| rows[*a].0.cmp(&rows[*b].0)));
    let residual = usize::try_from(total - values.iter().sum::<i128>()).map_err(|_| "LOT_RANGE")?;
    for (i, _) in remainders.iter().take(residual) {
        values[*i] += 1;
    }
    Ok(values)
}
#[derive(Serialize)]
pub struct Allocation {
    pub lot_id: String,
    pub quantity: String,
    pub gross: MoneyOutput,
    pub fees: MoneyOutput,
    pub net_proceeds: MoneyOutput,
    pub basis: Option<MoneyOutput>,
    pub gain: Option<MoneyOutput>,
}
#[derive(Serialize)]
pub struct Disposal {
    pub event: EventRef,
    pub as_of: String,
    pub security_id: String,
    pub quantity: String,
    pub method: Method,
    pub review_id: Option<String>,
    pub gross: MoneyOutput,
    pub fees: MoneyOutput,
    pub net_proceeds: MoneyOutput,
    pub basis: Option<MoneyOutput>,
    pub gain: Option<MoneyOutput>,
    pub allocations: Vec<Allocation>,
    pub gaps: Vec<String>,
}
#[derive(Serialize)]
pub struct Position {
    pub lot_id: String,
    pub security_id: String,
    pub acquired: Option<String>,
    pub basis_origin: BasisOrigin,
    pub quantity: Option<String>,
    pub basis: Option<MoneyOutput>,
    pub market_value: Option<MoneyOutput>,
    pub unrealized_gain: Option<MoneyOutput>,
}
#[derive(Serialize)]
pub struct Report {
    pub as_of: String,
    pub realized_available: bool,
    pub unrealized_available: bool,
    pub gaps: Vec<String>,
    pub valuation_gaps: Vec<String>,
    pub known_realized_gain: MoneyOutput,
    pub realized_gain: Option<MoneyOutput>,
    pub remaining_basis: Option<MoneyOutput>,
    pub unrealized_gain: Option<MoneyOutput>,
    pub disposals: Vec<Disposal>,
    pub positions: Vec<Position>,
}
pub fn calculate(c: Context) -> Result<Report> {
    calculate_adjusted(c, &[], &HashSet::new())
}
pub(crate) struct LotChange {
    pub lot_id: String,
    pub before: (i128, Option<i128>),
    pub after: (i128, Option<i128>),
}
pub(crate) struct Adjustment {
    pub as_of: String,
    pub changes: Vec<LotChange>,
    pub hold: Option<String>,
}
fn apply_adjustments(
    adjustments: &[Adjustment],
    next: &mut usize,
    through: &str,
    b: &Batch,
    left: &mut [(i128, Option<i128>)],
    poisoned: &mut HashSet<String>,
    gaps: &mut Vec<String>,
) -> Result<()> {
    while let Some(a) = adjustments
        .get(*next)
        .filter(|a| a.as_of.as_str() <= through)
    {
        if let Some(reason) = &a.hold {
            gaps.push(reason.clone());
            poisoned.extend(b.lots.iter().map(|l| l.security_id.clone()));
        }
        for change in &a.changes {
            let i = b
                .lots
                .iter()
                .position(|l| l.id == change.lot_id)
                .ok_or("INVALID_ACTION_LOT")?;
            if !poisoned.contains(&b.lots[i].security_id) {
                if left[i] != change.before {
                    return Err("STALE_ACTION_LOT");
                }
                left[i] = change.after;
            }
        }
        *next += 1;
    }
    Ok(())
}
pub(crate) fn calculate_adjusted(
    c: Context,
    adjustments: &[Adjustment],
    incoming: &HashSet<String>,
) -> Result<Report> {
    let b = &c.receipt.batch;
    validate_evidence(b, &c.activity, &c.receipt.account_id)?;
    validate_date(Some(&c.as_of))?;
    if !identifier(&c.receipt.id)
        || c.as_of < b.start
        || c.as_of > b.end
        || c.reviews.len() > 1000
        || c.snapshots.len() > 100
    {
        return Err("INVALID_LOT_CONTEXT");
    }
    let reviews = c
        .reviews
        .iter()
        .filter(|r| r.receipt_id == c.receipt.id)
        .collect::<Vec<_>>();
    let mut review_ids = HashSet::new();
    for r in &reviews {
        if r.id
            .parse::<usize>()
            .ok()
            .is_none_or(|n| !(1..=1000).contains(&n) || n.to_string() != r.id)
            || !review_ids.insert(&r.id)
        {
            return Err("INVALID_LOT_REVIEW");
        }
        validate_choice(b, &c.activity, &c.receipt.account_id, &r.choice)?;
    }
    let mut snapshot_ids = HashSet::new();
    for s in &c.snapshots {
        if !identifier(&s.id) || !identifier(&s.account_id) || !snapshot_ids.insert(&s.id) {
            return Err("INVALID_LOT_VALUATION");
        }
        investments::validate(&s.batch)?;
    }
    let mut gaps = Vec::new();
    if !c.receipt.authoritative {
        gaps.push("The selected lot source is no longer authoritative".into());
    }
    for (known, label) in [
        (b.acquisitions_complete, "Acquisition history"),
        (
            b.prior_disposals_complete,
            "Prior disposal history reflected in opening lots",
        ),
        (b.transfer_basis_complete, "Transferred basis history"),
    ] {
        if !known {
            gaps.push(format!("{label} is incomplete"));
        }
    }
    let relevant = c
        .activity
        .receipts
        .iter()
        .filter(|r| {
            r.authoritative
                && r.account_id == c.receipt.account_id
                && r.batch.start <= c.as_of
                && r.batch.end >= b.start
        })
        .collect::<Vec<_>>();
    let mut intervals = relevant
        .iter()
        .map(|r| (r.batch.start.as_str(), r.batch.end.as_str()))
        .collect::<Vec<_>>();
    intervals.sort();
    let mut covered = false;
    let mut end = "";
    for (start, through) in intervals {
        if end.is_empty() {
            if start > b.start.as_str() {
                break;
            }
        } else if start > end {
            let prior = crate::reports::ordinal(end)?;
            if crate::reports::ordinal(start)? > prior + 1 {
                break;
            }
        }
        end = end.max(through);
        if end >= c.as_of.as_str() {
            covered = true;
            break;
        }
    }
    if !covered {
        gaps.push("Investment-event interval coverage is incomplete".into());
    }
    for l in &b.lots {
        if l.acquired.as_ref().is_none_or(|d| d <= &c.as_of) {
            if l.acquired.is_none() {
                gaps.push(format!("Lot {}: acquisition date is unknown", l.id));
            }
            if l.basis.is_none() {
                gaps.push(format!("Lot {}: basis is unknown", l.id));
            }
            if l.acquired.as_ref().is_some_and(|d| d >= &b.start) && l.acquisition_event.is_none() {
                gaps.push(format!("Lot {}: acquisition event is missing", l.id));
            }
            if let Some(r) = &l.acquisition_event
                && !event(&c.activity, &c.receipt.account_id, r)?
                    .0
                    .authoritative
            {
                gaps.push(format!("Lot {}: acquisition source needs review", l.id));
            }
        }
    }
    let mut sales = Vec::new();
    for r in &relevant {
        for e in r
            .batch
            .events
            .iter()
            .filter(|e| e.as_of >= b.start && e.as_of <= c.as_of)
        {
            let key = EventRef {
                receipt_id: r.id.clone(),
                event_id: e.id.clone(),
            };
            match &e.details {
                Details::Unsupported { .. } => {
                    gaps.push(format!("Event {}/{}: unsupported action", r.id, e.id))
                }
                Details::Buy(_) | Details::Reinvestment { .. } => {
                    if !b
                        .lots
                        .iter()
                        .any(|l| l.acquisition_event.as_ref() == Some(&key))
                    {
                        gaps.push(format!("Event {}/{}: acquisition lot missing", r.id, e.id));
                    }
                }
                Details::Sell(t) => sales.push((key, e, t)),
                _ => {}
            }
        }
    }
    sales.sort_by(|(a, ea, _), (b, eb, _)| {
        ea.as_of
            .cmp(&eb.as_of)
            .then_with(|| a.receipt_id.cmp(&b.receipt_id))
            .then_with(|| a.event_id.cmp(&b.event_id))
    });
    let mut left = b
        .lots
        .iter()
        .map(|l| {
            if incoming.contains(&l.id) {
                Ok((0, Some(0)))
            } else {
                Ok((units(&l.quantity)?, basis(&l.basis)?))
            }
        })
        .collect::<Result<Vec<_>>>()?;
    let mut poisoned = HashSet::new();
    let mut next_adjustment = 0;
    let mut disposals = Vec::new();
    let mut known_gain = 0;
    for (key, e, t) in sales {
        apply_adjustments(
            adjustments,
            &mut next_adjustment,
            &e.as_of,
            b,
            &mut left,
            &mut poisoned,
            &mut gaps,
        )?;
        let base_ok = gaps.is_empty();
        let review = reviews
            .iter()
            .filter(|r| r.choice.event == key)
            .max_by_key(|r| r.id.parse::<u64>().unwrap_or(0));
        let source = b.source_allocations.iter().find(|d| d.event == key);
        let method = review
            .map(|r| r.choice.method.clone())
            .unwrap_or(if source.is_some() {
                Method::Source
            } else {
                Method::Unspecified
            });
        let q = units(&t.quantity)?;
        let gross = cents(&t.gross)?;
        let fees = cents(&t.fees)?;
        let mut issues = Vec::new();
        let mut rows: Vec<(String, i128, Option<i128>)> = match method {
            Method::Source => {
                if let Some(d) = source {
                    d.rows
                        .iter()
                        .map(|r| Ok((r.lot_id.clone(), units(&r.quantity)?, basis(&r.basis)?)))
                        .collect::<Result<_>>()?
                } else {
                    issues.push("Source disposal allocation is missing".into());
                    vec![]
                }
            }
            Method::Specific => review
                .ok_or("INVALID_LOT_REVIEW")?
                .choice
                .rows
                .iter()
                .map(|r| Ok((r.lot_id.clone(), units(&r.quantity)?, None)))
                .collect::<Result<_>>()?,
            Method::Fifo => {
                let mut candidates = b
                    .lots
                    .iter()
                    .enumerate()
                    .filter(|(i, l)| {
                        l.security_id == t.security_id
                            && l.acquired.as_ref().is_some_and(|d| d <= &e.as_of)
                            && left[*i].0 > 0
                    })
                    .collect::<Vec<_>>();
                candidates.sort_by(|(_, a), (_, b)| {
                    a.acquired.cmp(&b.acquired).then_with(|| a.id.cmp(&b.id))
                });
                let mut remaining = q;
                let mut selected = Vec::new();
                for (i, l) in candidates {
                    let n = remaining.min(left[i].0);
                    if n > 0 {
                        selected.push((l.id.clone(), n, None));
                        remaining -= n;
                    }
                }
                if remaining != 0 {
                    issues.push("Known FIFO quantity is insufficient".into());
                }
                selected
            }
            Method::Unspecified => {
                issues.push(
                    "Choose source allocation, explicit FIFO estimate or reviewed specific lots"
                        .into(),
                );
                vec![]
            }
        };
        if poisoned.contains(&t.security_id) {
            issues.push("An earlier disposal has unresolved quantity or basis".into());
        }
        if rows.iter().map(|(_, n, _)| n).sum::<i128>() != q {
            issues.push("Allocated quantity does not cover this disposal".into());
        }
        for (id, n, _) in &rows {
            let i = b
                .lots
                .iter()
                .position(|l| &l.id == id)
                .ok_or("INVALID_LOT_CHOICE")?;
            let l = &b.lots[i];
            if !poisoned.contains(&t.security_id)
                && (l.acquired.as_ref().is_some_and(|d| d > &e.as_of)
                    || l.security_id != t.security_id
                    || *n > left[i].0)
            {
                return Err("LOT_DISPOSAL_EXCEEDS_AVAILABLE_QUANTITY");
            }
        }
        let mut allocations = Vec::new();
        let mut total_basis = Some(0);
        if issues.is_empty() {
            let weights = rows
                .iter()
                .map(|(id, n, _)| (id.clone(), *n))
                .collect::<Vec<_>>();
            let grosses = allocate(gross, &weights)?;
            let fee_parts = allocate(fees, &weights)?;
            for (j, (id, n, supplied)) in rows.iter_mut().enumerate() {
                let i = b
                    .lots
                    .iter()
                    .position(|l| l.id == *id)
                    .ok_or("INVALID_LOT_CHOICE")?;
                let allocated = if method == Method::Source {
                    *supplied
                } else if let Some(basis) = left[i].1 {
                    Some(
                        allocate(
                            basis,
                            &[
                                (format!("{}/{}/{}", key.receipt_id, key.event_id, id), *n),
                                ("~remaining".into(), left[i].0 - *n),
                            ],
                        )?[0],
                    )
                } else {
                    None
                };
                if let (Some(available), Some(used)) = (left[i].1, allocated)
                    && (used > available || *n == left[i].0 && used != available)
                {
                    return Err("LOT_BASIS_CONSERVATION");
                }
                left[i].0 -= *n;
                left[i].1 = left[i].1.zip(allocated).map(|(a, b)| a - b);
                total_basis = total_basis.zip(allocated).map(|(a, b)| a + b);
                let net = grosses[j] - fee_parts[j];
                allocations.push(Allocation {
                    lot_id: id.clone(),
                    quantity: quantity(*n),
                    gross: money_from_cents(grosses[j]),
                    fees: money_from_cents(fee_parts[j]),
                    net_proceeds: money_from_cents(net),
                    basis: allocated.map(money_from_cents),
                    gain: if base_ok {
                        allocated.map(|b| money_from_cents(net - b))
                    } else {
                        None
                    },
                });
            }
            if total_basis.is_none() {
                issues.push("Allocated basis is unknown".into());
            }
        } else {
            total_basis = None;
        }
        if !issues.is_empty() {
            poisoned.insert(t.security_id.clone());
            for issue in &issues {
                gaps.push(format!(
                    "Event {}/{}: {issue}",
                    key.receipt_id, key.event_id
                ));
            }
        }
        let gain = if base_ok && issues.is_empty() {
            total_basis.map(|b| gross - fees - b)
        } else {
            None
        };
        if let Some(g) = gain {
            known_gain += g;
        }
        disposals.push(Disposal {
            event: key,
            as_of: e.as_of.clone(),
            security_id: t.security_id.clone(),
            quantity: t.quantity.clone(),
            method,
            review_id: review.map(|r| r.id.clone()),
            gross: money_from_cents(gross),
            fees: money_from_cents(fees),
            net_proceeds: money_from_cents(gross - fees),
            basis: total_basis.map(money_from_cents),
            gain: gain.map(money_from_cents),
            allocations,
            gaps: issues,
        });
    }
    apply_adjustments(
        adjustments,
        &mut next_adjustment,
        &c.as_of,
        b,
        &mut left,
        &mut poisoned,
        &mut gaps,
    )?;
    let realized_available = gaps.is_empty();
    let mut valuation_gaps = Vec::new();
    let mut markets: BTreeMap<String, i128> = BTreeMap::new();
    let snapshot = c
        .snapshots
        .iter()
        .filter(|s| {
            s.account_id == c.receipt.account_id && s.authoritative && s.batch.as_of <= c.as_of
        })
        .max_by(|a, b| a.batch.as_of.cmp(&b.batch.as_of));
    if let Some(s) = snapshot {
        let v = investments::value(&s.batch)?;
        if s.batch.as_of != c.as_of {
            valuation_gaps.push(format!("Holdings are older than {}", c.as_of));
        }
        let mut securities = b
            .lots
            .iter()
            .filter(|l| l.acquired.as_ref().is_none_or(|d| d <= &c.as_of))
            .map(|l| l.security_id.clone())
            .chain(s.batch.holdings.iter().map(|h| h.security_id.clone()))
            .collect::<Vec<_>>();
        securities.sort();
        securities.dedup();
        for security in securities {
            let held = v.positions.iter().find(|p| p.security_id == security);
            let expected = held.map(|h| units(&h.quantity)).transpose()?.unwrap_or(0);
            let members = b
                .lots
                .iter()
                .enumerate()
                .filter(|(_, l)| {
                    l.security_id == security && l.acquired.as_ref().is_none_or(|d| d <= &c.as_of)
                })
                .collect::<Vec<_>>();
            let actual = members.iter().map(|(i, _)| left[*i].0).sum::<i128>();
            if poisoned.contains(&security) || expected != actual {
                valuation_gaps.push(format!("Security {security}: holding quantity and known remaining lots do not reconcile"));
                continue;
            }
            if actual == 0 {
                for (_, l) in members {
                    markets.insert(l.id.clone(), 0);
                }
                continue;
            }
            if held.is_none_or(|h| {
                h.stale_price
                    || h.price.as_ref().is_none_or(|p| p.as_of != c.as_of)
                    || h.value.is_none()
            }) {
                valuation_gaps.push(format!("Security {security}: same-date price is missing"));
                continue;
            }
            let value = held
                .and_then(|h| h.value.as_ref())
                .ok_or("INVALID_LOT_VALUATION")?
                .cents
                .parse::<i128>()
                .map_err(|_| "LOT_RANGE")?;
            let weights = members
                .iter()
                .map(|(i, l)| (l.id.clone(), left[*i].0))
                .collect::<Vec<_>>();
            let values = allocate(value, &weights)?;
            for ((_, l), value) in members.into_iter().zip(values) {
                markets.insert(l.id.clone(), value);
            }
        }
    } else {
        valuation_gaps.push("Same-date authoritative holdings and prices are missing".into());
    }
    let mut total_basis = 0;
    let mut unrealized = 0;
    let positions = b
        .lots
        .iter()
        .enumerate()
        .filter(|(_, l)| l.acquired.as_ref().is_none_or(|d| d <= &c.as_of))
        .map(|(i, l)| {
            let known = !poisoned.contains(&l.security_id);
            let remaining = known.then_some(left[i].0);
            let basis = if known { left[i].1 } else { None };
            let market = if known {
                markets.get(&l.id).copied()
            } else {
                None
            };
            if let Some(b) = basis {
                total_basis += b;
            }
            let gain = if realized_available && valuation_gaps.is_empty() {
                market.zip(basis).map(|(v, b)| v - b)
            } else {
                None
            };
            if let Some(g) = gain {
                unrealized += g;
            }
            Position {
                lot_id: l.id.clone(),
                security_id: l.security_id.clone(),
                acquired: l.acquired.clone(),
                basis_origin: l.basis_origin.clone(),
                quantity: remaining.map(quantity),
                basis: basis.map(money_from_cents),
                market_value: market.map(money_from_cents),
                unrealized_gain: gain.map(money_from_cents),
            }
        })
        .collect();
    let unrealized_available = realized_available && valuation_gaps.is_empty();
    Ok(Report {
        as_of: c.as_of,
        realized_available,
        unrealized_available,
        gaps,
        valuation_gaps,
        known_realized_gain: money_from_cents(known_gain),
        realized_gain: realized_available.then(|| money_from_cents(known_gain)),
        remaining_basis: realized_available.then(|| money_from_cents(total_basis)),
        unrealized_gain: unrealized_available.then(|| money_from_cents(unrealized)),
        disposals,
        positions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{harvest_context, rng};

    #[test]
    fn cent_apportionment_stays_within_quota_and_follows_ids_on_ties() {
        let tied = ["z", "a", "m"].map(|id| (id.to_owned(), 1));
        assert_eq!(allocate(2, &tied).unwrap(), [0, 1, 1]);

        for seed in 1..=128 {
            let mut draw = rng(seed);
            let total = i128::from(draw(100_000));
            let mut rows = vec![("empty".into(), 0), ("first".into(), 1)];
            for i in 0..2 + draw(6) {
                rows.push((format!("lot-{i}"), i128::from(draw(20))));
            }
            let weight: i128 = rows.iter().map(|(_, q)| q).sum();
            let parts = allocate(total, &rows).unwrap();
            assert_eq!(parts.iter().sum::<i128>(), total, "seed {seed}");
            for (&part, (_, q)) in parts.iter().zip(&rows) {
                assert!((part * weight - total * q).abs() < weight, "seed {seed}");
            }
            rows.reverse();
            let mut reordered = allocate(total, &rows).unwrap();
            reordered.reverse();
            assert_eq!(reordered, parts, "seed {seed}");
        }
    }

    #[test]
    fn fifo_sales_conserve_shares_basis_and_net_proceeds_across_lots() {
        for seed in 1..=96 {
            let mut draw = rng(seed);
            let first = 1 + draw(100);
            let second = 2 + draw(100);
            let taken = if seed % 2 == 0 {
                second
            } else {
                1 + draw(second - 1)
            };
            let first_basis = i128::from(draw(50_000));
            let second_basis = i128::from(draw(50_000));
            let sold = first + taken;
            let gross = i128::from(100 * sold);
            let fees = i128::from(draw(sold));

            let mut fixture = harvest_context();
            let mut receipt = fixture.lots.receipts.remove(0);
            let template = receipt.batch.lots[0].clone();
            // Both lots have the same acquisition date. Their IDs break the FIFO tie.
            receipt.batch.lots = [("b", second, second_basis), ("a", first, first_basis)]
                .map(|(id, shares, cost)| Lot {
                    id: id.into(),
                    quantity: shares.to_string(),
                    basis: Some(money_from_cents(cost).amount),
                    ..template.clone()
                })
                .into();
            let event = EventRef {
                receipt_id: "1".into(),
                event_id: "sale".into(),
            };
            fixture.activity.receipts[0].batch.events.push(Event {
                id: event.event_id.clone(),
                as_of: fixture.as_of.clone(),
                native_text: "Synthetic sale".into(),
                details: Details::Sell(activity::Trade {
                    security_id: template.security_id,
                    quantity: sold.to_string(),
                    price: "1".into(),
                    gross: money_from_cents(gross).amount,
                    fees: money_from_cents(fees).amount,
                    cash_effect: money_from_cents(gross - fees).amount,
                }),
            });
            let report = calculate(Context {
                reviews: vec![Review {
                    id: "1".into(),
                    receipt_id: receipt.id.clone(),
                    choice: Choice {
                        event,
                        method: Method::Fifo,
                        rows: vec![],
                    },
                }],
                receipt,
                activity: fixture.activity,
                snapshots: vec![],
                as_of: fixture.as_of,
            })
            .unwrap();
            assert!(report.realized_available, "seed {seed}: {:?}", report.gaps);
            let sale = &report.disposals[0];
            let rows = &sale.allocations;
            assert_eq!(rows.len(), 2, "seed {seed}");
            // With two recipients, the sold portion rounds to the nearest cent, ties up.
            let used =
                (second_basis * i128::from(taken) + i128::from(second / 2)) / i128::from(second);
            for (row, (id, shares, cost)) in rows
                .iter()
                .zip([("a", first, first_basis), ("b", taken, used)])
            {
                assert_eq!(row.lot_id, id, "seed {seed}");
                assert_eq!(row.quantity, shares.to_string(), "seed {seed}, {id}");
                assert_eq!(
                    row.basis.as_ref().unwrap().cents,
                    cost.to_string(),
                    "seed {seed}, {id}"
                );
            }
            assert_eq!(
                sale.basis.as_ref().unwrap().cents,
                (first_basis + used).to_string(),
                "seed {seed}"
            );
            assert_eq!(
                report.remaining_basis.unwrap().cents,
                (second_basis - used).to_string(),
                "seed {seed}"
            );
            let remaining = report
                .positions
                .iter()
                .map(|p| units(p.quantity.as_deref().unwrap()).unwrap())
                .sum::<i128>();
            assert_eq!(
                remaining,
                i128::from(first + second - sold) * 100_000_000,
                "seed {seed}"
            );
            let net: i128 = rows
                .iter()
                .map(|r| r.net_proceeds.cents.parse::<i128>().unwrap())
                .sum();
            assert_eq!(net, gross - fees, "seed {seed}");
            assert_eq!(
                report.realized_gain.unwrap().cents,
                (net - first_basis - used).to_string(),
                "seed {seed}"
            );
        }
    }
}
