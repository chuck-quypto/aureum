use crate::{
    MoneyOutput,
    accounts::validate_date,
    imports::identifier,
    investment_activity::{self, Details as InvestmentDetails},
    investments::{self, units},
    lots::{self, Adjustment, LotChange},
    money_from_cents,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LotRef {
    pub receipt_id: String,
    pub lot_id: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Details {
    Split {
        receipt_id: String,
        security_id: String,
        numerator: String,
        denominator: String,
    },
    Transfer {
        from: LotRef,
        to: LotRef,
        quantity: String,
    },
    Alias {
        receipt_id: String,
        security_id: String,
        alias: String,
    },
    Unsupported {
        receipt_ids: Vec<String>,
        native_type: String,
    },
    Void {
        receipt_ids: Vec<String>,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub id: String,
    pub revision: u32,
    pub as_of: String,
    pub reason: String,
    pub details: Details,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub schema_version: u32,
    pub source_namespace: String,
    pub batch_id: String,
    pub events: Vec<Event>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub batches: Vec<Batch>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    pub lots: lots::State,
    pub activity: investment_activity::State,
    pub snapshots: Vec<investments::Snapshot>,
    pub actions: State,
    pub receipt_id: String,
    pub as_of: String,
}
#[derive(Serialize)]
pub struct Effect {
    pub source_namespace: String,
    pub event_id: String,
    pub revision: u32,
    pub as_of: String,
    pub kind: String,
    pub from: LotRef,
    pub to: Option<LotRef>,
    pub before_quantity: String,
    pub after_quantity: String,
    pub before_basis: Option<MoneyOutput>,
    pub after_basis: Option<MoneyOutput>,
    pub moved_quantity: Option<String>,
    pub moved_basis: Option<MoneyOutput>,
}
#[derive(Serialize)]
pub struct Alias {
    pub receipt_id: String,
    pub security_id: String,
    pub label: String,
}
#[derive(Serialize)]
pub struct Report {
    pub lots: lots::Report,
    pub effects: Vec<Effect>,
    pub aliases: Vec<Alias>,
}
fn text(s: &str, max: usize) -> bool {
    !s.is_empty() && s.trim() == s && s.len() <= max && !s.chars().any(char::is_control)
}
fn receipts(d: &Details) -> Vec<String> {
    let mut ids = match d {
        Details::Split { receipt_id, .. } | Details::Alias { receipt_id, .. } => {
            vec![receipt_id.clone()]
        }
        Details::Transfer { from, to, .. } => vec![from.receipt_id.clone(), to.receipt_id.clone()],
        Details::Unsupported { receipt_ids, .. } | Details::Void { receipt_ids } => {
            receipt_ids.clone()
        }
    };
    ids.sort();
    ids.dedup();
    ids
}
fn validate(b: &Batch) -> Result<()> {
    if b.schema_version != 1 || b.source_namespace == "chatgpt-finance" {
        return Err("UNSUPPORTED_ACTION_BATCH");
    }
    if !identifier(&b.source_namespace)
        || !identifier(&b.batch_id)
        || b.events.is_empty()
        || b.events.len() > 100
    {
        return Err("INVALID_ACTION_BATCH");
    }
    let mut ids = HashSet::new();
    for e in &b.events {
        if !identifier(&e.id)
            || !ids.insert((&e.id, e.revision))
            || !(1..=1000).contains(&e.revision)
            || !text(&e.reason, 1024)
        {
            return Err("INVALID_ACTION_EVENT");
        }
        validate_date(Some(&e.as_of))?;
        let refs = receipts(&e.details);
        if refs.is_empty() || refs.len() > 20 || refs.iter().any(|v| !identifier(v)) {
            return Err("INVALID_ACTION_REFERENCE");
        }
        match &e.details {
            Details::Split {
                security_id,
                numerator,
                denominator,
                ..
            } => {
                if !identifier(security_id) || units(numerator)? == 0 || units(denominator)? == 0 {
                    return Err("INVALID_SPLIT_RATIO");
                }
            }
            Details::Transfer { from, to, quantity } => {
                if !identifier(&from.lot_id)
                    || !identifier(&to.lot_id)
                    || from.receipt_id == to.receipt_id
                    || units(quantity)? == 0
                {
                    return Err("INVALID_HOLDING_TRANSFER");
                }
            }
            Details::Alias {
                security_id, alias, ..
            } => {
                if !identifier(security_id) || !text(alias, 120) {
                    return Err("INVALID_SECURITY_ALIAS");
                }
            }
            Details::Unsupported {
                receipt_ids,
                native_type,
            } => {
                if receipt_ids.len() != refs.len() || !text(native_type, 120) {
                    return Err("INVALID_UNSUPPORTED_ACTION");
                }
            }
            Details::Void { receipt_ids } => {
                if receipt_ids.len() != refs.len() {
                    return Err("INVALID_ACTION_REFERENCE");
                }
            }
        }
    }
    Ok(())
}
pub fn parse(payload: &str) -> Result<Batch> {
    if payload.len() > 65536 {
        return Err("BATCH_TOO_LARGE");
    }
    let b = serde_json::from_str(payload).map_err(|_| "MALFORMED_ACTION_BATCH")?;
    validate(&b)?;
    Ok(b)
}
fn lot<'a>(c: &'a Context, r: &LotRef) -> Result<&'a lots::Lot> {
    receipt(c, &r.receipt_id)?
        .batch
        .lots
        .iter()
        .find(|l| l.id == r.lot_id)
        .ok_or("INVALID_ACTION_LOT")
}
fn receipt<'a>(c: &'a Context, id: &str) -> Result<&'a lots::Receipt> {
    c.lots
        .receipts
        .iter()
        .find(|r| r.id == id)
        .ok_or("INVALID_ACTION_RECEIPT")
}
fn base(
    c: &Context,
    id: &str,
    date: &str,
    changes: &HashMap<String, Vec<Adjustment>>,
    incoming: &HashMap<String, HashSet<String>>,
) -> Result<lots::Report> {
    lots::calculate_adjusted(
        lots::Context {
            receipt: receipt(c, id)?.clone(),
            reviews: c.lots.reviews.clone(),
            activity: c.activity.clone(),
            snapshots: c.snapshots.clone(),
            as_of: date.into(),
        },
        changes.get(id).map(Vec::as_slice).unwrap_or(&[]),
        incoming.get(id).unwrap_or(&HashSet::new()),
    )
}
fn position(
    c: &Context,
    r: &LotRef,
    date: &str,
    changes: &HashMap<String, Vec<Adjustment>>,
    incoming: &HashMap<String, HashSet<String>>,
) -> Result<Option<(i128, i128)>> {
    let report = base(c, &r.receipt_id, date, changes, incoming)?;
    if !report.realized_available {
        return Ok(None);
    }
    let p = report
        .positions
        .iter()
        .find(|p| p.lot_id == r.lot_id)
        .ok_or("ACTION_BEFORE_ACQUISITION")?;
    p.quantity
        .as_deref()
        .zip(p.basis.as_ref())
        .map(|(q, b)| Ok((units(q)?, b.cents.parse().map_err(|_| "LOT_RANGE")?)))
        .transpose()
}
fn push(
    changes: &mut HashMap<String, Vec<Adjustment>>,
    id: &str,
    date: &str,
    rows: Vec<LotChange>,
    hold: Option<String>,
) {
    changes.entry(id.into()).or_default().push(Adjustment {
        as_of: date.into(),
        changes: rows,
        hold,
    });
}
pub fn calculate(c: Context) -> Result<Report> {
    validate_date(Some(&c.as_of))?;
    if c.actions.batches.len() > 100 || c.lots.receipts.len() > 100 || c.lots.reviews.len() > 1000 {
        return Err("ACTION_LIMIT");
    }
    let mut unique = HashSet::new();
    for r in &c.lots.receipts {
        if !identifier(&r.id) || !unique.insert(&r.id) {
            return Err("INVALID_ACTION_RECEIPT");
        }
        lots::validate_evidence(&r.batch, &c.activity, &r.account_id)?;
    }
    receipt(&c, &c.receipt_id)?;
    let mut batches = HashSet::new();
    let mut current: BTreeMap<(String, String), &Event> = BTreeMap::new();
    let mut incoming: HashMap<String, HashSet<String>> = HashMap::new();
    let mut destinations = HashMap::new();
    let mut revisions = 0;
    for b in &c.actions.batches {
        validate(b)?;
        if !batches.insert((&b.source_namespace, &b.batch_id)) {
            return Err("ACTION_BATCH_CONFLICT");
        }
        for e in &b.events {
            revisions += 1;
            if revisions > 1000 {
                return Err("ACTION_LIMIT");
            }
            let key = (b.source_namespace.clone(), e.id.clone());
            if let Some(old) = current.get(&key) {
                if e.revision != old.revision + 1 || receipts(&e.details) != receipts(&old.details)
                {
                    return Err("ACTION_REVISION_CONFLICT");
                }
                let same = match (&old.details, &e.details) {
                    (_, Details::Void { .. }) => true,
                    (
                        Details::Split {
                            receipt_id: a,
                            security_id: s,
                            ..
                        },
                        Details::Split {
                            receipt_id: b,
                            security_id: t,
                            ..
                        },
                    ) => a == b && s == t,
                    (
                        Details::Transfer { from: a, to: b, .. },
                        Details::Transfer { from: x, to: y, .. },
                    ) => a == x && b == y,
                    (
                        Details::Alias {
                            receipt_id: a,
                            security_id: s,
                            ..
                        },
                        Details::Alias {
                            receipt_id: b,
                            security_id: t,
                            ..
                        },
                    ) => a == b && s == t,
                    (Details::Unsupported { .. }, Details::Unsupported { .. }) => true,
                    _ => false,
                };
                if !same {
                    return Err("ACTION_REVISION_CONFLICT");
                }
            } else if e.revision != 1 || matches!(e.details, Details::Void { .. }) {
                return Err("ACTION_REVISION_CONFLICT");
            }
            for id in receipts(&e.details) {
                let r = receipt(&c, &id)?;
                if e.as_of < r.batch.start || e.as_of > r.batch.end {
                    return Err("ACTION_OUTSIDE_LOT_INTERVAL");
                }
            }
            if let Details::Transfer { from, to, .. } = &e.details {
                let a = lot(&c, from)?;
                let b = lot(&c, to)?;
                if receipt(&c, &from.receipt_id)?.account_id
                    == receipt(&c, &to.receipt_id)?.account_id
                    || a.security_id != b.security_id
                    || a.acquired != b.acquired
                    || a.basis_origin != b.basis_origin
                    || b.acquisition_event.is_some()
                {
                    return Err("HOLDING_TRANSFER_IDENTITY_MISMATCH");
                }
                if destinations
                    .insert(to.clone(), key.clone())
                    .is_some_and(|old| old != key)
                {
                    return Err("DUPLICATE_TRANSFER_DESTINATION");
                }
                incoming
                    .entry(to.receipt_id.clone())
                    .or_default()
                    .insert(to.lot_id.clone());
            }
            current.insert(key, e);
        }
    }
    let mut active = current
        .into_iter()
        .filter(|(_, e)| e.as_of <= c.as_of && !matches!(e.details, Details::Void { .. }))
        .collect::<Vec<_>>();
    active.sort_by(|(a, ea), (b, eb)| ea.as_of.cmp(&eb.as_of).then(a.cmp(b)));
    let mut days = HashSet::new();
    let mut changes: HashMap<String, Vec<Adjustment>> = HashMap::new();
    let mut effects = Vec::new();
    let mut aliases = Vec::new();
    for ((namespace, _), e) in active {
        let ids = receipts(&e.details);
        for id in &ids {
            if matches!(
                e.details,
                Details::Alias { .. } | Details::Unsupported { .. }
            ) {
                continue;
            }
            if !days.insert((id.clone(), e.as_of.clone())) {
                return Err("ACTION_ORDER_AMBIGUOUS");
            }
            let r = receipt(&c, id)?;
            if c.activity
                .receipts
                .iter()
                .filter(|v| v.authoritative && v.account_id == r.account_id)
                .flat_map(|r| &r.batch.events)
                .any(|v| {
                    v.as_of == e.as_of
                        && matches!(
                            v.details,
                            InvestmentDetails::Buy(_)
                                | InvestmentDetails::Sell(_)
                                | InvestmentDetails::Reinvestment { .. }
                        )
                })
            {
                return Err("ACTION_ORDER_AMBIGUOUS");
            }
        }
        let held = ids
            .iter()
            .any(|id| !receipt(&c, id).is_ok_and(|r| r.authoritative));
        if held || matches!(e.details, Details::Unsupported { .. }) {
            let mut affected = ids.clone();
            if held {
                let accounts = ids
                    .iter()
                    .map(|id| receipt(&c, id).map(|r| r.account_id.clone()))
                    .collect::<Result<HashSet<_>>>()?;
                affected.extend(
                    c.lots
                        .receipts
                        .iter()
                        .filter(|r| r.authoritative && accounts.contains(&r.account_id))
                        .map(|r| r.id.clone()),
                );
                affected.sort();
                affected.dedup();
            }
            for id in &affected {
                push(
                    &mut changes,
                    id,
                    &e.as_of,
                    vec![],
                    Some(format!(
                        "Corporate action {namespace}/{} revision {} needs review: {}",
                        e.id,
                        e.revision,
                        if held {
                            "lot source is no longer authoritative"
                        } else {
                            "unsupported action"
                        }
                    )),
                );
            }
            continue;
        }
        match &e.details {
            Details::Split {
                receipt_id,
                security_id,
                numerator,
                denominator,
            } => {
                let report = base(&c, receipt_id, &e.as_of, &changes, &incoming)?;
                if !report.realized_available {
                    push(
                        &mut changes,
                        receipt_id,
                        &e.as_of,
                        vec![],
                        Some(format!(
                            "Corporate action {}/{} needs complete earlier lot coverage",
                            namespace, e.id
                        )),
                    );
                    continue;
                }
                let mut rows = Vec::new();
                for p in report
                    .positions
                    .iter()
                    .filter(|p| &p.security_id == security_id)
                {
                    let q = units(p.quantity.as_deref().ok_or("ACTION_LOT_COVERAGE")?)?;
                    let b = p
                        .basis
                        .as_ref()
                        .ok_or("ACTION_LOT_COVERAGE")?
                        .cents
                        .parse::<i128>()
                        .map_err(|_| "LOT_RANGE")?;
                    let n = q.checked_mul(units(numerator)?).ok_or("LOT_RANGE")?;
                    let d = units(denominator)?;
                    if n % d != 0 || n / d > i128::from(i64::MAX) {
                        return Err("SPLIT_FRACTION_REQUIRES_REVIEW");
                    }
                    let next = n / d;
                    rows.push(LotChange {
                        lot_id: p.lot_id.clone(),
                        before: (q, Some(b)),
                        after: (next, Some(b)),
                    });
                    effects.push(Effect {
                        source_namespace: namespace.clone(),
                        event_id: e.id.clone(),
                        revision: e.revision,
                        as_of: e.as_of.clone(),
                        kind: "split".into(),
                        from: LotRef {
                            receipt_id: receipt_id.clone(),
                            lot_id: p.lot_id.clone(),
                        },
                        to: None,
                        before_quantity: lots::quantity(q),
                        after_quantity: lots::quantity(next),
                        before_basis: Some(money_from_cents(b)),
                        after_basis: Some(money_from_cents(b)),
                        moved_quantity: None,
                        moved_basis: None,
                    });
                }
                if rows.is_empty() {
                    return Err("INVALID_ACTION_SECURITY");
                }
                push(&mut changes, receipt_id, &e.as_of, rows, None);
            }
            Details::Transfer { from, to, quantity } => {
                let before = position(&c, from, &e.as_of, &changes, &incoming)?;
                let target = position(&c, to, &e.as_of, &changes, &incoming)?;
                let (Some((q, b)), Some((tq, tb))) = (before, target) else {
                    for id in &ids {
                        push(
                            &mut changes,
                            id,
                            &e.as_of,
                            vec![],
                            Some(format!(
                                "Corporate transfer {namespace}/{} needs complete earlier lot coverage",
                                e.id
                            )),
                        );
                    }
                    continue;
                };
                let n = units(quantity)?;
                if n > q || tq != 0 || tb != 0 {
                    return Err("HOLDING_TRANSFER_QUANTITY_MISMATCH");
                }
                let moved = lots::allocate(
                    b,
                    &[
                        (format!("{namespace}/{}", e.id), n),
                        ("~remaining".into(), q - n),
                    ],
                )?[0];
                let target_lot = lot(&c, to)?;
                let declared = crate::roundtrip_usd(crate::MoneyInput {
                    currency: "USD".into(),
                    amount: target_lot.basis.clone().ok_or("ACTION_LOT_COVERAGE")?,
                })?
                .cents;
                if units(&target_lot.quantity)? != n || declared != moved.to_string() {
                    return Err("TRANSFER_BASIS_EVIDENCE_MISMATCH");
                }
                push(
                    &mut changes,
                    &from.receipt_id,
                    &e.as_of,
                    vec![LotChange {
                        lot_id: from.lot_id.clone(),
                        before: (q, Some(b)),
                        after: (q - n, Some(b - moved)),
                    }],
                    None,
                );
                push(
                    &mut changes,
                    &to.receipt_id,
                    &e.as_of,
                    vec![LotChange {
                        lot_id: to.lot_id.clone(),
                        before: (0, Some(0)),
                        after: (n, Some(moved)),
                    }],
                    None,
                );
                effects.push(Effect {
                    source_namespace: namespace.clone(),
                    event_id: e.id.clone(),
                    revision: e.revision,
                    as_of: e.as_of.clone(),
                    kind: "transfer".into(),
                    from: from.clone(),
                    to: Some(to.clone()),
                    before_quantity: lots::quantity(q),
                    after_quantity: lots::quantity(q - n),
                    before_basis: Some(money_from_cents(b)),
                    after_basis: Some(money_from_cents(b - moved)),
                    moved_quantity: Some(quantity.clone()),
                    moved_basis: Some(money_from_cents(moved)),
                });
            }
            Details::Alias {
                receipt_id,
                security_id,
                alias,
            } => {
                if !receipt(&c, receipt_id)?
                    .batch
                    .lots
                    .iter()
                    .any(|l| &l.security_id == security_id)
                {
                    return Err("INVALID_ACTION_SECURITY");
                }
                aliases.push(Alias {
                    receipt_id: receipt_id.clone(),
                    security_id: security_id.clone(),
                    label: alias.clone(),
                });
            }
            _ => {}
        }
    }
    Ok(Report {
        lots: base(&c, &c.receipt_id, &c.as_of, &changes, &incoming)?,
        effects,
        aliases,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{harvest_context, rng};

    fn event(id: &str, date: &str, details: Details) -> Event {
        Event {
            id: id.into(),
            revision: 1,
            as_of: date.into(),
            reason: "Synthetic corporate action".into(),
            details,
        }
    }

    fn with_actions(events: Vec<Event>) -> Context {
        let mut c = harvest_context();
        c.actions.batches.push(Batch {
            schema_version: 1,
            source_namespace: "synthetic".into(),
            batch_id: "actions".into(),
            events,
        });
        c
    }

    #[test]
    fn exact_split_and_inverse_restore_each_fractional_lot_and_every_basis_cent() {
        for seed in 1..=96 {
            let mut draw = rng(seed);
            let n = i128::from(1 + draw(9));
            let d = i128::from(1 + draw(9));
            let split = |numerator: i128, denominator: i128| Details::Split {
                receipt_id: "1".into(),
                security_id: "synthetic:stock-a".into(),
                numerator: numerator.to_string(),
                denominator: denominator.to_string(),
            };
            let mut c = with_actions(vec![
                event("split", "2026-06-01", split(n, d)),
                event("inverse", "2026-06-02", split(d, n)),
            ]);
            let input = ["one", "two"].map(|id| {
                (
                    id,
                    i128::from(1 + draw(500_000_000)),
                    i128::from(draw(1_000_000)),
                )
            });
            let batch = &mut c.lots.receipts[0].batch;
            let template = batch.lots[0].clone();
            batch.lots = input
                .map(|(id, unit, cost)| lots::Lot {
                    id: id.into(),
                    quantity: lots::quantity(unit * d),
                    basis: Some(money_from_cents(cost).amount),
                    ..template.clone()
                })
                .into();

            for (date, multiplier) in [("2026-06-01", n), ("2026-06-02", d)] {
                c.as_of = date.into();
                let report = calculate(c.clone()).unwrap().lots;
                assert!(
                    report.realized_available,
                    "seed {seed}, {date}: {:?}",
                    report.gaps
                );
                assert_eq!(report.positions.len(), input.len(), "seed {seed}, {date}");
                for (id, unit, cost) in input {
                    let lot = report.positions.iter().find(|p| p.lot_id == id).unwrap();
                    assert_eq!(
                        units(lot.quantity.as_deref().unwrap()).unwrap(),
                        unit * multiplier,
                        "seed {seed}, {date}, {id}"
                    );
                    assert_eq!(
                        lot.basis.as_ref().unwrap().cents,
                        cost.to_string(),
                        "seed {seed}, {date}, {id}"
                    );
                }
                assert_eq!(
                    report.remaining_basis.unwrap().cents,
                    (input[0].2 + input[1].2).to_string(),
                    "seed {seed}, {date}"
                );
                assert_eq!(
                    report.realized_gain.unwrap().cents,
                    "0",
                    "seed {seed}, {date}"
                );
            }
            if n % d != 0 {
                // Moving one 10^-8 share keeps the total divisible but makes each lot inexact.
                let lots = &mut c.lots.receipts[0].batch.lots;
                lots[0].quantity = lots::quantity(input[0].1 * d + 1);
                lots[1].quantity = lots::quantity(input[1].1 * d - 1);
                c.as_of = "2026-06-01".into();
                assert!(
                    matches!(calculate(c), Err("SPLIT_FRACTION_REQUIRES_REVIEW")),
                    "seed {seed}"
                );
            }
        }
    }

    #[test]
    fn unsupported_merger_holds_shares_and_basis_until_voided() {
        let merger = event(
            "merger",
            "2026-06-15",
            Details::Unsupported {
                receipt_ids: vec!["1".into()],
                native_type: "merger".into(),
            },
        );
        let mut c = with_actions(vec![merger.clone()]);
        // The account already owns shares in the successor as well as the predecessor.
        let lots = &mut c.lots.receipts[0].batch.lots;
        lots.push(lots::Lot {
            id: "successor-lot".into(),
            security_id: "synthetic:successor".into(),
            quantity: "1.00000001".into(),
            basis: Some("0.01".into()),
            ..lots[0].clone()
        });
        c.as_of = "2026-06-14".into();
        let before = calculate(c.clone()).unwrap().lots;
        assert_eq!(before.positions[0].quantity.as_deref(), Some("400"));
        assert_eq!(before.positions[1].quantity.as_deref(), Some("1.00000001"));
        assert_eq!(before.remaining_basis.as_ref().unwrap().cents, "1000001");

        c.as_of = merger.as_of.clone();
        let held = calculate(c.clone()).unwrap();
        assert!(held.effects.is_empty());
        assert!(
            held.lots
                .gaps
                .iter()
                .any(|gap| gap.contains("merger") && gap.contains("unsupported"))
        );
        assert!(held.lots.realized_gain.is_none() && held.lots.remaining_basis.is_none());
        assert_eq!(held.lots.positions.len(), 2);
        for lot in &held.lots.positions {
            assert!(lot.quantity.is_none() && lot.basis.is_none());
        }

        c.actions.batches[0].events.push(Event {
            revision: 2,
            details: Details::Void {
                receipt_ids: vec!["1".into()],
            },
            ..merger
        });
        let restored = calculate(c).unwrap().lots;
        assert_eq!(restored.positions.len(), before.positions.len());
        for original in &before.positions {
            let lot = restored
                .positions
                .iter()
                .find(|p| p.lot_id == original.lot_id)
                .unwrap();
            assert_eq!(lot.security_id, original.security_id);
            assert_eq!(lot.quantity, original.quantity);
            assert_eq!(lot.basis, original.basis);
        }
        assert_eq!(restored.remaining_basis, before.remaining_basis);
        assert_eq!(restored.realized_gain.unwrap().cents, "0");
    }
}
