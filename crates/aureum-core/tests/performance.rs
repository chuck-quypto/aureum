use aureum_core::{investment_activity as activity, movements, performance::*};

#[path = "support/performance.rs"]
mod support;
use support::context;

#[test]
fn contribution_chains_two_independent_ten_percent_periods_and_retains_internal_activity() {
    let r = calculate(context()).unwrap();
    assert!(r.available, "{:?}", r.gaps);
    assert_eq!(r.rate.unwrap().percent, "21.000000");
    assert_eq!(r.periods.len(), 2);
    assert_eq!(r.periods[0].numerator, "110000");
    assert_eq!(r.periods[0].denominator, "100000");
    assert_eq!(r.periods[1].numerator, "132110");
    assert_eq!(r.periods[1].denominator, "120100");
    assert_eq!(r.fees.cents, "99");
    assert_eq!(r.investment_income.cents, "300");
    assert_eq!(r.flows[0].amount.cents, "10100");
}

#[test]
fn withdrawal_is_external_but_dividends_fees_trades_and_reinvestment_are_not() {
    let mut c = context();
    let event = c.activity.state.receipts[0]
        .batch
        .events
        .iter_mut()
        .find(|e| e.id == "transfer-1")
        .unwrap();
    event.details = activity::Details::Transfer {
        cash_effect: "-101.00".into(),
    };
    c.activity.cash.activities[4].amount = "-101.00".into();
    c.activity.cash.activities[5].amount = "101.00".into();
    c.evidence.flows[0].after.as_mut().unwrap().amount = "999.00".into();
    c.evidence.closing.as_mut().unwrap().amount = "1098.90".into();
    let r = calculate(c).unwrap();
    assert!(r.available, "{:?}", r.gaps);
    assert_eq!(r.rate.unwrap().percent, "21.000000");
    assert_eq!(r.flows.len(), 1);
    assert_eq!(r.flows[0].amount.cents, "-10100");
}

#[test]
fn missing_mismatched_stale_unreviewed_or_duplicate_evidence_never_becomes_an_approximation() {
    let mut c = context();
    c.evidence.flows.clear();
    let r = calculate(c).unwrap();
    assert!(!r.available);
    assert!(r.rate.is_none());
    assert!(r.gaps.iter().any(|g| g.contains("flow-time")));
    let mut c = context();
    c.evidence.flows[0].after.as_mut().unwrap().amount = "1200.99".into();
    assert!(!calculate(c).unwrap().available);
    let mut c = context();
    c.activity.state.links.pop();
    assert!(!calculate(c).unwrap().available);
    let mut c = context();
    c.activity.state.receipts[0].batch.end = "2026-10-30".into();
    assert!(!calculate(c).unwrap().available);
    let mut c = context();
    c.evidence.opening = None;
    assert!(!calculate(c).unwrap().available);
    let mut c = context();
    c.evidence.flows.push(c.evidence.flows[0].clone());
    assert!(calculate(c).is_err());
    let mut c = context();
    c.evidence.account_ids.push("bank".into());
    assert!(calculate(c).is_err());
    let mut c = context();
    c.evidence.end = "2026-10-30".into();
    assert!(calculate(c).is_err());
    let mut c = context();
    c.evidence.opening.as_mut().unwrap().amount = "1e3".into();
    assert!(calculate(c).is_err());
    assert!(parse(&" ".repeat(65537)).is_err());
}

#[test]
fn invalid_denominators_total_loss_and_large_exact_values_have_explicit_results() {
    let mut c = context();
    c.evidence.opening.as_mut().unwrap().amount = "0.00".into();
    let r = calculate(c).unwrap();
    assert!(!r.available);
    assert!(r.gaps.iter().any(|g| g.contains("denominator")));
    let mut c = context();
    c.evidence.opening.as_mut().unwrap().amount = "-1.00".into();
    assert!(!calculate(c).unwrap().available);
    let mut c = context();
    c.evidence.closing.as_mut().unwrap().amount = "0.00".into();
    let r = calculate(c).unwrap();
    assert!(r.available);
    assert_eq!(r.rate.unwrap().percent, "-100.000000");
    let mut c = context();
    c.activity.state.receipts[0].batch.events.clear();
    c.activity.state.links.clear();
    c.activity.cash.activities.clear();
    c.activity.cash.reviews.clear();
    c.activity.dates.clear();
    c.evidence.flows.clear();
    c.evidence.opening.as_mut().unwrap().amount = "90071992547409.93".into();
    c.evidence.closing.as_mut().unwrap().amount = "90071992547409.94".into();
    let r = calculate(c).unwrap();
    assert!(r.available);
    assert_eq!(r.periods[0].denominator, "9007199254740993");
    assert_eq!(r.periods[0].numerator, "9007199254740994");
    assert_eq!(r.rate.unwrap().percent, "0.000000");
}

#[test]
fn extra_cash_and_ambiguous_same_day_external_events_hold_the_report() {
    let mut c = context();
    let mut extra = c.activity.cash.activities[0].clone();
    extra.record_id = "7".into();
    extra.source_key[2] = "extra".into();
    c.activity.cash.activities.push(extra);
    c.activity.dates.push(activity::CashDate {
        record_id: "7".into(),
        as_of: Some("2026-10-11".into()),
    });
    assert!(!calculate(c).unwrap().available);
    let mut c = context();
    c.activity.dates[0].as_of = None;
    assert!(!calculate(c).unwrap().available);
    let mut c = context();
    c.activity.state.receipts[0]
        .batch
        .events
        .push(activity::Event {
            id: "unsupported".into(),
            as_of: "2026-10-20".into(),
            native_text: "Unknown action".into(),
            details: activity::Details::Unsupported {
                native_type: "spin_off".into(),
                raw: "unsupported".into(),
            },
        });
    assert!(!calculate(c).unwrap().available);
    let mut c = context();
    let mut event = c.activity.state.receipts[0]
        .batch
        .events
        .iter()
        .find(|e| e.id == "transfer-1")
        .unwrap()
        .clone();
    event.id = "transfer-2".into();
    c.activity.state.receipts[0].batch.events.push(event);
    for (index, id) in [(4, "7"), (5, "8")] {
        let mut row = c.activity.cash.activities[index].clone();
        row.record_id = id.into();
        row.source_key[2] = id.into();
        c.activity.cash.activities.push(row);
        c.activity.dates.push(activity::CashDate {
            record_id: id.into(),
            as_of: Some("2026-10-05".into()),
        });
    }
    c.activity.cash.reviews.push(movements::MovementReview {
        id: "2".into(),
        kind: movements::Kind::Transfer,
        record_id: "8".into(),
        other_record_id: Some("7".into()),
        voided: false,
    });
    c.activity.state.links.push(activity::LinkReview {
        id: "6".into(),
        receipt_id: "1".into(),
        event_id: "transfer-2".into(),
        record_id: Some("7".into()),
    });
    let mut value = c.evidence.flows[0].clone();
    value.event_id = "transfer-2".into();
    c.evidence.flows.push(value);
    let r = calculate(c).unwrap();
    assert!(!r.available);
    assert!(r.gaps.iter().any(|g| g.contains("intraday order")));
}

#[test]
fn wider_investment_boundary_neutralizes_internal_cash_but_non_cash_boundary_movements_hold() {
    let mut c = context();
    c.activity.cash.accounts[1].nature = aureum_core::accounts::Nature::Investment;
    let mut empty = c.activity.state.receipts[0].clone();
    empty.id = "2".into();
    empty.account_id = "bank".into();
    empty.batch.source_account_id = "receiving".into();
    empty.batch.batch_id = "receiving-events".into();
    empty.batch.events.clear();
    c.activity.state.receipts.push(empty);
    c.activity.state.receipts[1]
        .batch
        .events
        .push(activity::Event {
            id: "transfer-out".into(),
            as_of: "2026-10-05".into(),
            native_text: "Synthetic receiving boundary counterpart".into(),
            details: activity::Details::Transfer {
                cash_effect: "-101.00".into(),
            },
        });
    c.activity.state.links.push(activity::LinkReview {
        id: "6".into(),
        receipt_id: "2".into(),
        event_id: "transfer-out".into(),
        record_id: Some("6".into()),
    });
    c.lots.receipts = vec![
        aureum_core::lots::Receipt {
            id: "1".into(),
            account_id: "fund".into(),
            authoritative: true,
            batch: aureum_core::lots::parse(include_str!("../../../fixtures/investment-lots.json"))
                .unwrap(),
        },
        aureum_core::lots::Receipt {
            id: "2".into(),
            account_id: "bank".into(),
            authoritative: true,
            batch: aureum_core::lots::parse(include_str!(
                "../../../fixtures/corporate-received-lots.json"
            ))
            .unwrap(),
        },
    ];
    c.actions.batches.push(
        aureum_core::corporate_actions::parse(include_str!(
            "../../../fixtures/corporate-actions.json"
        ))
        .unwrap(),
    );
    let r = calculate(c.clone()).unwrap();
    assert!(!r.available);
    assert!(
        r.gaps
            .iter()
            .any(|g| g.contains("noncash holding transfer"))
    );
    c.activity.cash.scope = Some(vec!["fund".into(), "bank".into()]);
    c.evidence.account_ids = vec!["bank".into(), "fund".into()];
    c.evidence.flows.clear();
    c.evidence.closing.as_mut().unwrap().amount = "1210.00".into();
    let r = calculate(c).unwrap();
    assert!(r.available, "{:?}", r.gaps);
    assert!(r.flows.is_empty());
    assert_eq!(r.rate.unwrap().percent, "21.000000");
}
