use aureum_core::{corporate_actions, harvesting};
use serde_json::{Value, json};
fn case() -> Value {
    serde_json::from_str(include_str!("../../../fixtures/harvest-case.json")).unwrap()
}
fn context() -> Value {
    serde_json::from_str(include_str!("../../../fixtures/harvest-context.json")).unwrap()
}
fn run(c: Value, lot: Value) -> harvesting::Report {
    harvesting::calculate(
        serde_json::from_value::<corporate_actions::Context>(lot).unwrap(),
        harvesting::parse(&c.to_string()).unwrap(),
        739915,
    )
    .unwrap()
}
#[test]
fn supported_full_lot_loss_compares_independent_tax_and_character_preserving_carryforward() {
    let c = case();
    let source = context();
    let before = source.clone();
    let r = run(c, source.clone());
    assert_eq!(source, before);
    assert!(r.eligible, "{:?}", r.gaps);
    assert_eq!(r.loss.as_ref().unwrap().cents, "-601000");
    assert_eq!(r.support.as_ref().unwrap().basis.cents, "1000000");
    assert_eq!(r.support.as_ref().unwrap().holding_period, "long_term");
    assert_eq!(
        r.baseline
            .estimate
            .as_ref()
            .unwrap()
            .regular_federal_income_tax
            .cents,
        "394000"
    );
    let e = r.harvested.as_ref().unwrap().estimate.as_ref().unwrap();
    assert_eq!(e.regular_federal_income_tax.cents, "346000");
    assert_eq!(e.capital_loss_deduction.cents, "300000");
    assert_eq!(e.long_term_loss_carryforward.cents, "1000");
    assert_eq!(e.short_term_loss_carryforward.cents, "0");
    assert_eq!(r.tax_difference.as_ref().unwrap().cents, "-48000");
}
#[test]
fn missing_household_or_replacement_evidence_keeps_raw_arithmetic_but_suppresses_tax_comparison() {
    for (path, value) in [
        ("/coverage/all_taxable_accounts", json!(null)),
        ("/coverage/all_retirement_accounts", json!(false)),
        ("/coverage/spouse_and_controlled_entities", json!(null)),
        (
            "/coverage/automatic_reinvestments_and_options",
            json!(false),
        ),
        (
            "/coverage/substantially_identical_review_complete",
            json!(null),
        ),
        ("/coverage/source_id", json!(null)),
        ("/coverage/evidence", json!(null)),
        ("/replacement/evidence", json!(null)),
        ("/coverage/start", json!("2026-05-18")),
        ("/coverage/end", json!("2026-07-15")),
        ("/coverage/reviewed_on", json!("2026-07-16")),
    ] {
        let mut c = case();
        *c.pointer_mut(path).unwrap() = value;
        let r = run(c, context());
        assert!(!r.eligible, "{path}");
        assert!(r.loss.is_some(), "{path}");
        assert!(r.harvested.is_none(), "{path}");
        assert!(r.tax_difference.is_none(), "{path}");
    }
}
#[test]
fn known_or_unknown_substantially_identical_acquisitions_inside_both_thirty_day_boundaries_hold_eligibility()
 {
    for day in ["2026-05-17", "2026-06-16", "2026-07-16"] {
        for identity in [json!(true), json!(null), json!(false)] {
            let mut c = case();
            c["coverage"]["acquisitions"] = json!([{"id":"replacement","account_id":"ira","as_of":day,"security_id":"synthetic:stock-a","substantially_identical":identity,"evidence":"Synthetic reviewed transaction"}]);
            assert!(!run(c, context()).eligible);
        }
    }
    let mut c = case();
    c["coverage"]["acquisitions"] = json!([{"id":"outside","account_id":"ira","as_of":"2026-07-17","security_id":"synthetic:stock-a","substantially_identical":true,"evidence":"Outside the61-day interval"}]);
    assert!(run(c, context()).eligible);
}
#[test]
fn ticker_difference_is_not_a_substantially_identical_determination() {
    let mut c = case();
    c["coverage"]["acquisitions"] = json!([{"id":"other","account_id":"spouse-taxable","as_of":"2026-06-01","security_id":"synthetic:other","substantially_identical":null,"evidence":"Unknown relationship"}]);
    assert!(!run(c.clone(), context()).eligible);
    c["coverage"]["acquisitions"][0]["substantially_identical"] = json!(false);
    assert!(run(c, context()).eligible);
    let mut c = case();
    c["replacement"] = json!({"kind":"other_security","security_id":"synthetic:other","not_substantially_identical":null,"evidence":"Different ticker alone"});
    assert!(!run(c.clone(), context()).eligible);
    c["replacement"]["not_substantially_identical"] = json!(true);
    assert!(run(c, context()).eligible);
}
#[test]
fn basis_quantity_account_and_material_effect_gaps_are_not_zero_or_an_actionable_recommendation() {
    for (path, value) in [
        ("/tax_basis_reviewed", json!(null)),
        ("/tax_basis_evidence", json!(null)),
        ("/ordinary_purchase_lot", json!(false)),
        ("/taxable_investment_account", json!(false)),
        ("/tax_facts_exclude_hypothetical_sale", json!(null)),
        ("/quantity", json!("399")),
        ("/account_id", json!("ira")),
        ("/unsupported_effects", json!(["state_tax"])),
        ("/unsupported_effects", json!(null)),
        ("/annual_federal/short_term_loss_carryin", json!(null)),
    ] {
        let mut c = case();
        *c.pointer_mut(path).unwrap() = value;
        let r = run(c, context());
        assert!(!r.eligible, "{path}");
        assert!(r.tax_difference.is_none());
    }
    let mut source = context();
    source["lots"]["receipts"][0]["batch"]["lots"][0]["basis"] = json!(null);
    let r = run(case(), source);
    assert!(r.loss.is_none());
    assert!(!r.eligible);
}
#[test]
fn only_more_than_one_calendar_year_is_long_term_and_special_leap_day_context_is_held() {
    for (acquired, period) in [("2025-06-16", "short_term"), ("2025-06-15", "long_term")] {
        let mut source = context();
        source["lots"]["receipts"][0]["batch"]["lots"][0]["acquired"] = json!(acquired);
        let r = run(case(), source);
        assert!(r.eligible, "{:?}", r.gaps);
        assert_eq!(r.support.unwrap().holding_period, period);
        if period == "short_term" {
            assert_eq!(
                r.harvested
                    .unwrap()
                    .estimate
                    .unwrap()
                    .short_term_loss_carryforward
                    .cents,
                "1000"
            );
        }
    }
    let mut source = context();
    source["lots"]["receipts"][0]["batch"]["lots"][0]["acquired"] = json!("2024-02-29");
    assert!(!run(case(), source).eligible);
}
#[test]
fn a_future_unclosed_window_and_future_dated_evidence_cannot_establish_eligibility() {
    let c = harvesting::parse(&case().to_string()).unwrap();
    let source = serde_json::from_value(context()).unwrap();
    let r = harvesting::calculate(source, c, 739813).unwrap();
    assert!(!r.eligible);
    let mut c = case();
    c["coverage"]["reviewed_on"] = json!("2026-12-31");
    assert!(!run(c, context()).eligible);
}
#[test]
fn gains_and_incomplete_retained_lot_coverage_are_held_without_fabricating_a_deductible_loss() {
    let mut c = case();
    c["gross_proceeds"] = json!("12000.00");
    assert!(!run(c, context()).eligible);
    let mut source = context();
    source["lots"]["receipts"][0]["batch"]["prior_disposals_complete"] = json!(false);
    assert!(!run(case(), source).eligible);
    let mut source = context();
    source["lots"]["receipts"][0]["authoritative"] = json!(false);
    assert!(!run(case(), source).eligible);
}
#[test]
fn malformed_limits_and_unknown_contract_fields_are_rejected() {
    let mut c = case();
    c["fees"] = json!("5000.00");
    assert!(harvesting::parse(&c.to_string()).is_err());
    let mut c = case();
    c["gross_proceeds"] = json!("92233720368547758.08");
    assert!(harvesting::parse(&c.to_string()).is_err());
    let mut c = case();
    c["unrecognized"] = json!(true);
    assert!(harvesting::parse(&c.to_string()).is_err());
}
#[test]
fn a_retained_same_security_purchase_overrides_an_empty_household_acquisition_declaration() {
    let mut source = context();
    let mut other = source["activity"]["receipts"][0].clone();
    other["id"] = json!("2");
    other["account_id"] = json!("ira");
    other["batch"]["batch_id"] = json!("ira-purchase");
    other["batch"]["source_account_id"] = json!("ira-stock-account");
    other["batch"]["events"] = json!([{"id":"ira-buy","as_of":"2026-06-01","native_text":"Synthetic retained IRA purchase","details":{"kind":"buy","security_id":"synthetic:stock-a","quantity":"1","price":"1","gross":"1.00","fees":"0.00","cash_effect":"-1.00"}}]);
    source["activity"]["receipts"]
        .as_array_mut()
        .unwrap()
        .push(other);
    let r = run(case(), source);
    assert!(!r.eligible);
    assert!(
        r.gaps
            .iter()
            .any(|g| g.contains("Retained acquisition 2/ira-buy"))
    );
    assert!(r.harvested.is_none());
}
