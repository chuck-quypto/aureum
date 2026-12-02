use aureum_core::{corporate_actions as actions, investment_activity, investments, lots};
use serde_json::json;

fn context() -> actions::Context {
    let source = lots::parse(include_str!("../../../fixtures/investment-lots.json")).unwrap();
    let mut target = source.clone();
    target.source_account_id = "other".into();
    target.batch_id = "other-lots".into();
    target.lots = vec![serde_json::from_value(json!({"id":"received-a","security_id":"synthetic:fund-a","acquired":"2026-09-01","quantity":"0.6","basis":"3.00","basis_origin":"source","native_text":"Explicit identified incoming holding","acquisition_event":null})).unwrap()];
    target.source_allocations.clear();
    let events =
        investment_activity::parse(include_str!("../../../fixtures/investment-events.json"))
            .unwrap();
    let mut empty_events = events.clone();
    empty_events.source_account_id = "other".into();
    empty_events.batch_id = "other-events".into();
    empty_events.events.clear();
    let mut snapshot =
        investments::parse(include_str!("../../../fixtures/investment-snapshot.json")).unwrap();
    snapshot.as_of = "2026-10-26".into();
    snapshot.prices[0].as_of = "2026-10-26".into();
    snapshot.prices[0].price = "6.1728".into();
    snapshot.holdings[0].quantity = "4.4".into();
    let mut target_snapshot = snapshot.clone();
    target_snapshot.source_account_id = "other".into();
    target_snapshot.batch_id = "other-holdings".into();
    target_snapshot.holdings[0].quantity = "0.6".into();
    actions::Context {
        lots: lots::State {
            receipts: vec![
                lots::Receipt {
                    id: "1".into(),
                    account_id: "3".into(),
                    authoritative: true,
                    batch: source,
                },
                lots::Receipt {
                    id: "2".into(),
                    account_id: "4".into(),
                    authoritative: true,
                    batch: target,
                },
            ],
            reviews: vec![],
        },
        activity: investment_activity::State {
            receipts: vec![
                investment_activity::Receipt {
                    id: "1".into(),
                    account_id: "3".into(),
                    authoritative: true,
                    batch: events,
                },
                investment_activity::Receipt {
                    id: "2".into(),
                    account_id: "4".into(),
                    authoritative: true,
                    batch: empty_events,
                },
            ],
            links: vec![],
        },
        snapshots: vec![
            investments::Snapshot {
                id: "1".into(),
                account_id: "3".into(),
                authoritative: true,
                batch: snapshot,
            },
            investments::Snapshot {
                id: "2".into(),
                account_id: "4".into(),
                authoritative: true,
                batch: target_snapshot,
            },
        ],
        actions: actions::State::default(),
        as_of: "2026-10-26".into(),
        receipt_id: "1".into(),
    }
}
fn batch(events: serde_json::Value) -> actions::Batch {
    actions::parse(&json!({"schema_version":1,"source_namespace":"synthetic-actions","batch_id":"actions-1","events":events}).to_string()).unwrap()
}
fn split() -> serde_json::Value {
    json!({"id":"split-a","revision":1,"as_of":"2026-10-12","reason":"Synthetic two for one split","details":{"kind":"split","receipt_id":"1","security_id":"synthetic:fund-a","numerator":"2","denominator":"1"}})
}
fn transfer() -> serde_json::Value {
    json!({"id":"transfer-a","revision":1,"as_of":"2026-10-13","reason":"Explicit matched noncash holding transfer","details":{"kind":"transfer","from":{"receipt_id":"1","lot_id":"opening-a"},"to":{"receipt_id":"2","lot_id":"received-a"},"quantity":"0.6"}})
}
fn saved(c: &mut actions::Context, b: actions::Batch) {
    c.actions.batches.push(b);
}

#[test]
fn split_and_identified_transfer_conserve_basis_without_realizing_gains() {
    let mut c = context();
    saved(&mut c, batch(json!([split(), transfer()])));
    let r = actions::calculate(c.clone()).unwrap();
    assert!(r.lots.realized_available);
    assert!(r.lots.unrealized_available);
    assert_eq!(r.lots.realized_gain.unwrap().cents, "235");
    assert_eq!(r.lots.remaining_basis.unwrap().cents, "2561");
    assert_eq!(r.lots.unrealized_gain.unwrap().cents, "155");
    assert_eq!(
        r.lots
            .positions
            .iter()
            .map(|p| p.quantity.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["1.2", "3", "0.2"]
    );
    assert_eq!(r.effects.len(), 4); // Three split lots and one paired transfer.
    c.receipt_id = "2".into();
    let r = actions::calculate(c.clone()).unwrap();
    assert_eq!(r.lots.realized_gain.unwrap().cents, "0");
    assert_eq!(r.lots.remaining_basis.unwrap().cents, "300");
    assert_eq!(r.lots.unrealized_gain.unwrap().cents, "70");
    assert_eq!(r.lots.positions[0].quantity.as_deref(), Some("0.6"));
    c.as_of = "2026-10-11".into();
    let r = actions::calculate(c).unwrap();
    assert_eq!(r.lots.positions[0].quantity.as_deref(), Some("0"));
    assert_eq!(r.lots.remaining_basis.unwrap().cents, "0");
}

#[test]
fn later_disposal_uses_split_quantity_and_retains_exact_transferred_basis() {
    let mut c = context();
    saved(&mut c, batch(json!([split(), transfer()])));
    c.activity.receipts[0].batch.events.push(serde_json::from_value(json!({"id":"later-sale","as_of":"2026-10-20","native_text":"Sell the split residual B lot","details":{"kind":"sell","security_id":"synthetic:fund-a","quantity":"3","price":"10","gross":"30.00","fees":"0.01","cash_effect":"29.99"}})).unwrap());
    c.lots.receipts[0].batch.source_allocations.push(serde_json::from_value(json!({"event":{"receipt_id":"1","event_id":"later-sale"},"rows":[{"lot_id":"buy-b","quantity":"3","basis":"18.60"}]})).unwrap());
    let r = actions::calculate(c).unwrap();
    assert_eq!(r.lots.realized_gain.unwrap().cents, "1374");
    assert_eq!(r.lots.remaining_basis.unwrap().cents, "701");
    assert_eq!(r.lots.positions[1].quantity.as_deref(), Some("0"));
    assert_eq!(r.lots.positions[1].basis.as_ref().unwrap().cents, "0");
}

#[test]
fn corrected_actions_replace_effects_once_and_retain_revision_identity() {
    let mut c = context();
    saved(&mut c, batch(json!([split()])));
    let mut correction = split();
    correction["revision"] = 2.into();
    correction["details"]["numerator"] = "3".into();
    let mut b = batch(json!([correction]));
    b.batch_id = "correction-2".into();
    saved(&mut c, b);
    let r = actions::calculate(c.clone()).unwrap();
    assert_eq!(r.lots.positions[0].quantity.as_deref(), Some("2.7"));
    assert_eq!(r.lots.positions[1].quantity.as_deref(), Some("4.5"));
    assert_eq!(r.lots.remaining_basis.unwrap().cents, "2861");
    assert!(r.effects.iter().all(|e| e.revision == 2));
    assert_eq!(r.lots.realized_gain.unwrap().cents, "235");
    c.actions.batches[1].events[0].revision = 4;
    assert!(actions::calculate(c).is_err());
}

#[test]
fn aliases_never_merge_ids_and_unsupported_actions_hold_affected_lots() {
    let mut c = context();
    let alias = json!({"id":"alias-a","revision":1,"as_of":"2026-10-14","reason":"Display alias only","details":{"kind":"alias","receipt_id":"1","security_id":"synthetic:fund-a","alias":"SYN"}});
    saved(&mut c, batch(json!([split(), transfer(), alias])));
    let r = actions::calculate(c.clone()).unwrap();
    assert_eq!(r.aliases[0].security_id, "synthetic:fund-a");
    assert_eq!(r.lots.remaining_basis.unwrap().cents, "2561");
    c.lots.receipts[1].batch.lots[0].security_id = "unrelated:same-ticker".into();
    assert!(actions::calculate(c).is_err());
    let mut c = context();
    let unsupported = json!({"id":"spin-off","revision":1,"as_of":"2026-10-15","reason":"Unknown allocation requires review","details":{"kind":"unsupported","receipt_ids":["1"],"native_type":"spin_off"}});
    saved(&mut c, batch(json!([split(), unsupported])));
    let r = actions::calculate(c.clone()).unwrap();
    assert!(!r.lots.realized_available);
    assert!(r.lots.remaining_basis.is_none());
    assert!(
        r.lots
            .positions
            .iter()
            .all(|p| p.quantity.is_none() && p.basis.is_none())
    );
    assert!(r.lots.gaps.iter().any(|s| s.contains("unsupported action")));
    c.receipt_id = "2".into();
    assert!(actions::calculate(c).unwrap().lots.realized_available);
}

#[test]
fn ambiguous_dates_fractional_units_and_transfer_evidence_mismatches_reject() {
    for defect in [
        "same_day",
        "fraction",
        "basis",
        "date",
        "duplicate",
        "source",
        "alias",
    ] {
        let mut c = context();
        let mut s = split();
        let t = transfer();
        match defect {
            "same_day" => s["as_of"] = "2026-10-07".into(),
            "fraction" => {
                s["details"]["numerator"] = "1".into();
                s["details"]["denominator"] = "7".into();
            }
            "basis" => c.lots.receipts[1].batch.lots[0].basis = Some("3.01".into()),
            "date" => c.lots.receipts[1].batch.lots[0].acquired = Some("2026-09-02".into()),
            "duplicate" => c.lots.receipts[1].id = "1".into(),
            "source" => s["details"]["receipt_id"] = "missing".into(),
            _ => s["details"]["security_id"] = "unknown:same-ticker".into(),
        }
        saved(&mut c, batch(json!([s, t])));
        assert!(actions::calculate(c).is_err(), "{defect}");
    }
}

#[test]
fn display_aliases_need_no_trade_order_and_stale_action_sources_hold_replacements() {
    let mut c = context();
    let alias = json!({"id":"alias","revision":1,"as_of":"2026-10-07","reason":"Display label on a trade date","details":{"kind":"alias","receipt_id":"1","security_id":"synthetic:fund-a","alias":"Same ticker remains separate"}});
    saved(&mut c, batch(json!([alias])));
    assert!(actions::calculate(c).unwrap().lots.realized_available);
    let mut c = context();
    saved(&mut c, batch(json!([split()])));
    let mut replacement = c.lots.receipts[0].clone();
    replacement.id = "3".into();
    replacement.batch.source_namespace = "replacement-lots".into();
    c.lots.receipts[0].authoritative = false;
    c.lots.receipts.push(replacement);
    c.receipt_id = "3".into();
    let r = actions::calculate(c).unwrap();
    assert!(!r.lots.realized_available);
    assert!(
        r.lots
            .gaps
            .iter()
            .any(|s| s.contains("no longer authoritative"))
    );
}

#[test]
fn unsupported_actions_on_trade_dates_hold_instead_of_leaving_old_gains_available() {
    let mut c = context();
    saved(
        &mut c,
        batch(
            json!([{"id":"unknown","revision":1,"as_of":"2026-10-07","reason":"Unknown corporate effect on sale date","details":{"kind":"unsupported","receipt_ids":["1"],"native_type":"spin_off"}}]),
        ),
    );
    let r = actions::calculate(c).unwrap();
    assert!(!r.lots.realized_available);
    assert!(r.lots.realized_gain.is_none());
    assert!(r.lots.positions.iter().all(|p| p.quantity.is_none()));
}

#[test]
fn voided_transfer_restores_source_and_keeps_receiving_lot_reserved_without_duplication() {
    let mut c = context();
    saved(&mut c, batch(json!([split(), transfer()])));
    let mut correction = batch(
        json!([{"id":"transfer-a","revision":2,"as_of":"2026-10-13","reason":"Explicitly void the matched transfer","details":{"kind":"void","receipt_ids":["1","2"]}}]),
    );
    correction.batch_id = "void-transfer-2".into();
    saved(&mut c, correction);
    let source = actions::calculate(c.clone()).unwrap();
    assert_eq!(source.lots.remaining_basis.unwrap().cents, "2861");
    assert_eq!(source.lots.positions[0].quantity.as_deref(), Some("1.8"));
    assert_eq!(source.effects.len(), 3);
    c.receipt_id = "2".into();
    let target = actions::calculate(c).unwrap();
    assert_eq!(target.lots.remaining_basis.unwrap().cents, "0");
    assert_eq!(target.lots.positions[0].quantity.as_deref(), Some("0"));
}

#[test]
fn exact_reverse_splits_and_basis_above_safe_javascript_cents_remain_exact() {
    let mut c = context();
    let mut s = split();
    s["details"]["numerator"] = "1".into();
    s["details"]["denominator"] = "2".into();
    saved(&mut c, batch(json!([s])));
    let r = actions::calculate(c).unwrap();
    assert_eq!(
        r.lots
            .positions
            .iter()
            .map(|p| p.quantity.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["0.45", "0.75", "0.05"]
    );
    assert_eq!(r.lots.remaining_basis.unwrap().cents, "2861");
    let mut c = context();
    c.lots.receipts[0].batch.lots.truncate(1);
    c.lots.receipts[0].batch.source_allocations.clear();
    c.lots.receipts[0].batch.lots[0].quantity = "90071992.54740993".into();
    c.lots.receipts[0].batch.lots[0].basis = Some("90071992547409.93".into());
    c.activity.receipts[0].batch.events.clear();
    saved(&mut c, batch(json!([split()])));
    let r = actions::calculate(c).unwrap();
    assert_eq!(
        r.lots.positions[0].quantity.as_deref(),
        Some("180143985.09481986")
    );
    assert_eq!(r.lots.remaining_basis.unwrap().cents, "9007199254740993");
}
