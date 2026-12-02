use aureum_core::{money_weighted::*, performance};
#[path = "support/performance.rs"]
mod support;
fn transfers(c: &mut performance::Context, rows: &[(&str, &str, &str)]) {
    use aureum_core::{investment_activity as a, movements as m};
    for (i, (date, amount, peer)) in rows.iter().enumerate() {
        let event = format!("transfer-{i}");
        let record = (2 * i + 1).to_string();
        let other = (2 * i + 2).to_string();
        c.activity.state.receipts[0].batch.events.push(a::Event {
            id: event.clone(),
            as_of: (*date).into(),
            native_text: "Synthetic dated external flow".into(),
            details: a::Details::Transfer {
                cash_effect: (*amount).into(),
            },
        });
        c.activity.state.links.push(a::LinkReview {
            id: (i + 1).to_string(),
            receipt_id: "1".into(),
            event_id: event,
            record_id: Some(record.clone()),
        });
        for (id, account, value) in [(&record, "fund", amount), (&other, "bank", peer)] {
            c.activity.cash.activities.push(m::Activity {
                record_id: id.clone(),
                source_key: ["synthetic".into(), account.into(), id.clone()],
                account_id: account.into(),
                amount: (*value).into(),
                active: true,
                posted: true,
            });
            c.activity.dates.push(a::CashDate {
                record_id: id.clone(),
                as_of: Some((*date).into()),
            });
        }
        c.activity.cash.reviews.push(m::MovementReview {
            id: (i + 1).to_string(),
            kind: m::Kind::Transfer,
            record_id: other,
            other_record_id: Some(record),
            voided: false,
        });
    }
}
fn annual() -> performance::Context {
    let mut c = support::context();
    c.activity.start = "2026-01-01".into();
    c.activity.end = "2026-12-31".into();
    c.evidence.start = c.activity.start.clone();
    c.evidence.end = c.activity.end.clone();
    c.activity.state.receipts[0].batch.start = c.activity.start.clone();
    c.activity.state.receipts[0].batch.end = c.activity.end.clone();
    c.activity.state.receipts[0].batch.events.clear();
    c.activity.state.links.clear();
    c.activity.cash.activities.clear();
    c.activity.cash.reviews.clear();
    c.activity.dates.clear();
    c.evidence.flows.clear();
    c.evidence.closing.as_mut().unwrap().amount = "1200.00".into();
    c
}
#[test]
fn exact_one_year_and_two_year_answers_use_actual_365_days_without_float_money() {
    let r = calculate(annual()).unwrap();
    assert_eq!(r.status, "available");
    assert_eq!(r.days, 365);
    assert_eq!(r.estimate.unwrap().annual_percent, "20.000000");
    assert_eq!(r.flows[0].value.cents, "-100000");
    let mut flat = annual();
    flat.evidence.closing.as_mut().unwrap().amount = "1000.00".into();
    assert_eq!(
        calculate(flat).unwrap().estimate.unwrap().annual_percent,
        "0.000000"
    );
    let mut c = annual();
    c.activity.end = "2027-12-31".into();
    c.evidence.end = c.activity.end.clone();
    c.activity.state.receipts[0].batch.end = c.activity.end.clone();
    c.evidence.closing.as_mut().unwrap().amount = "1440.00".into();
    let r = calculate(c).unwrap();
    assert_eq!(r.days, 730);
    assert_eq!(r.estimate.unwrap().annual_percent, "20.000000");
    let mut c = annual();
    c.evidence.closing.as_mut().unwrap().amount = "900.00".into();
    assert_eq!(
        calculate(c).unwrap().estimate.unwrap().annual_percent,
        "-10.000000"
    );
}
#[test]
fn retained_contribution_timing_changes_mwr_without_requiring_twr_flow_values() {
    let mut c = support::context();
    c.evidence =
        performance::parse(include_str!("../../../fixtures/money-weighted-return.json")).unwrap();
    let r = calculate(c.clone()).unwrap();
    assert_eq!(r.status, "available");
    assert_eq!(r.days, 31);
    assert_eq!(r.estimate.as_ref().unwrap().annual_percent, "782.496419");
    assert_eq!(r.flows[1].day, 5);
    assert_eq!(r.flows[1].value.cents, "-10100");
    assert!(!aureum_core::performance::calculate(c).unwrap().available);
}
#[test]
fn independently_supplied_year_end_contribution_and_withdrawal_both_preserve_twenty_percent() {
    let mut c = annual();
    transfers(&mut c, &[("2026-12-31", "100.00", "-100.00")]);
    c.evidence.closing.as_mut().unwrap().amount = "1300.00".into();
    assert_eq!(
        calculate(c).unwrap().estimate.unwrap().annual_percent,
        "20.000000"
    );
    let mut c = annual();
    transfers(&mut c, &[("2026-12-31", "-100.00", "100.00")]);
    c.evidence.closing.as_mut().unwrap().amount = "1100.00".into();
    assert_eq!(
        calculate(c).unwrap().estimate.unwrap().annual_percent,
        "20.000000"
    );
}
#[test]
fn known_two_root_cash_pattern_is_reported_ambiguous_without_selecting_a_root() {
    let mut c = annual();
    c.activity.end = "2027-12-31".into();
    c.evidence.end = c.activity.end.clone();
    c.activity.state.receipts[0].batch.end = c.activity.end.clone();
    c.evidence.opening.as_mut().unwrap().amount = "100.00".into();
    c.evidence.closing.as_mut().unwrap().amount = "0.00".into();
    transfers(
        &mut c,
        &[
            ("2026-12-31", "-230.00", "230.00"),
            ("2027-12-31", "132.00", "-132.00"),
        ],
    );
    // -100 + 230/(1+r) - 132/(1+r)^2 has roots 10% and 20%.
    let r = calculate(c).unwrap();
    assert_eq!(r.status, "ambiguous_roots");
    assert!(r.estimate.is_none());
    assert!(r.gaps.iter().any(|g| g.contains("multiple")));
}
#[test]
fn zero_terminal_has_no_finite_root_and_missing_or_invalid_values_remain_explicit() {
    let mut c = annual();
    c.evidence.closing.as_mut().unwrap().amount = "0.00".into();
    assert_eq!(calculate(c).unwrap().status, "no_root");
    let mut c = annual();
    c.evidence.closing = None;
    assert_eq!(calculate(c).unwrap().status, "invalid_valuation");
    let mut c = annual();
    c.evidence.opening.as_mut().unwrap().amount = "0.00".into();
    assert_eq!(calculate(c).unwrap().status, "invalid_valuation");
    let mut c = annual();
    c.evidence.closing.as_mut().unwrap().amount = "-1.00".into();
    assert_eq!(calculate(c).unwrap().status, "invalid_valuation");
    let mut c = annual();
    c.activity.state.receipts[0].batch.end = "2026-12-30".into();
    assert_eq!(calculate(c).unwrap().status, "coverage_unavailable");
}
#[test]
fn rate_domain_and_numerical_range_limits_do_not_fabricate_estimates() {
    let mut c = annual();
    c.evidence.opening.as_mut().unwrap().amount = "0.01".into();
    c.evidence.closing.as_mut().unwrap().amount = "1000000.00".into();
    assert_eq!(calculate(c).unwrap().status, "no_root_in_domain");
    let mut c = annual();
    c.evidence.opening.as_mut().unwrap().amount = "92233720368547758.07".into();
    c.evidence.closing.as_mut().unwrap().amount = "0.01".into();
    assert_eq!(calculate(c).unwrap().status, "nonconvergence");
    let mut c = annual();
    c.evidence.opening.as_mut().unwrap().amount = "90071992547409.93".into();
    c.evidence.closing.as_mut().unwrap().amount = "108086391056891.92".into();
    let r = calculate(c).unwrap();
    assert_eq!(r.flows[0].value.cents, "-9007199254740993");
    assert_eq!(r.estimate.unwrap().annual_percent, "20.000000");
}
