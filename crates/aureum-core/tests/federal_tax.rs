use aureum_core::{federal_tax::*, scenarios::Person};
fn facts() -> Assumptions {
    serde_json::from_str(include_str!("../../../fixtures/federal-tax-2026.json")).unwrap()
}
fn people() -> Vec<Person> {
    vec![Person {
        id: "owner".into(),
        name: "Synthetic adult".into(),
        age_months: 720,
    }]
}
#[test]
fn supplied_single_income_ss_and_stacking_match_independent_2026_answer() {
    let f = facts();
    let original = f.clone();
    let r = estimate(&f, &people()).unwrap();
    assert!(r.available, "{:?}", r.gaps);
    assert_eq!(f, original);
    let e = r.estimate.unwrap();
    assert_eq!(e.taxable_social_security.cents, "1020000");
    assert_eq!(e.adjusted_gross_income.cents, "7520000");
    assert_eq!(e.standard_deduction.cents, "1610000");
    assert_eq!(e.taxable_income.cents, "5910000");
    assert_eq!(e.preferential_zero.cents, "535000");
    assert_eq!(e.preferential_fifteen.cents, "965000");
    assert_eq!(e.regular_federal_income_tax.cents, "649150");
}
#[test]
fn loss_character_and_unused_loss_follow_negative_taxable_income_not_zero_floor() {
    let mut f = facts();
    f.qualified_dividends = Some("0.00".into());
    f.social_security_benefits = Some("0.00".into());
    f.short_term_gain_loss = Some("-5000.00".into());
    f.long_term_gain_loss = Some("-4000.00".into());
    f.ordinary_income = Some("17600.00".into());
    let e = estimate(&f, &people()).unwrap().estimate.unwrap();
    assert_eq!(e.capital_loss_deduction.cents, "300000");
    assert_eq!(e.loss_used_for_carryforward.cents, "150000");
    assert_eq!(e.short_term_loss_carryforward.cents, "350000");
    assert_eq!(e.long_term_loss_carryforward.cents, "400000");
    f.ordinary_income = Some("50000.00".into());
    let e = estimate(&f, &people()).unwrap().estimate.unwrap();
    assert_eq!(e.short_term_loss_carryforward.cents, "200000");
    assert_eq!(e.long_term_loss_carryforward.cents, "400000");
    f.long_term_gain_loss = Some("4000.00".into());
    let e = estimate(&f, &people()).unwrap().estimate.unwrap();
    assert_eq!(e.capital_loss_deduction.cents, "100000");
    assert_eq!(e.short_term_loss_carryforward.cents, "0");
}
#[test]
fn missing_rules_household_and_unsupported_effects_hold_estimates() {
    for (key, value) in [
        ("ordinary_income", serde_json::Value::Null),
        ("full_year_facts", serde_json::json!(false)),
        ("unsupported_effects", serde_json::Value::Null),
        ("unsupported_effects", serde_json::json!(["foreign_income"])),
        ("filing_status", serde_json::json!("head_of_household")),
        ("rule_version", serde_json::json!("unknown")),
        ("tax_year", serde_json::json!(2027)),
        ("deduction", serde_json::json!("itemized")),
    ] {
        let mut v = serde_json::to_value(facts()).unwrap();
        v[key] = value;
        let r = estimate(&serde_json::from_value(v).unwrap(), &people()).unwrap();
        assert!(!r.available, "{key}");
        assert!(r.estimate.is_none());
        assert!(!r.gaps.is_empty());
    }
}
#[test]
fn ordinary_minimum_beats_naive_preferential_stacking_near_zero_rate_threshold() {
    let mut f = facts();
    f.ordinary_income = Some("65550.00".into());
    f.qualified_dividends = Some("550.00".into());
    f.long_term_gain_loss = Some("0.00".into());
    f.social_security_benefits = Some("0.00".into());
    let e = estimate(&f, &people()).unwrap().estimate.unwrap();
    assert_eq!(e.regular_federal_income_tax.cents, "575200");
    assert_eq!(e.method, "all_ordinary_minimum");
}
fn no_gains_or_benefits(f: &mut Assumptions) {
    f.qualified_dividends = Some("0.00".into());
    f.long_term_gain_loss = Some("0.00".into());
    f.social_security_benefits = Some("0.00".into());
}
#[test]
fn supplied_short_and_long_carryins_keep_character_after_netting() {
    let mut f = facts();
    no_gains_or_benefits(&mut f);
    f.short_term_gain_loss = Some("2000.00".into());
    f.short_term_loss_carryin = Some("5000.00".into());
    f.long_term_gain_loss = Some("1000.00".into());
    f.long_term_loss_carryin = Some("1000.00".into());
    let e = estimate(&f, &people()).unwrap().estimate.unwrap();
    assert_eq!(e.net_short_term.cents, "-300000");
    assert_eq!(e.net_long_term.cents, "0");
    assert_eq!(e.capital_loss_deduction.cents, "300000");
    assert_eq!(e.short_term_loss_carryforward.cents, "0");
    assert_eq!(e.long_term_loss_carryforward.cents, "0");
    assert_eq!(e.regular_federal_income_tax.cents, "346000");
}
#[test]
fn contradictory_tax_age_does_not_override_the_scenario_age() {
    let mut f = facts();
    f.taxpayers[0].age_65_or_older = Some(true);
    f.taxpayers[0].senior_ssn_eligible = Some(true);
    assert!(!estimate(&f, &people()).unwrap().available);
}
#[test]
fn mfj_stacking_and_per_person_senior_phaseout_have_independent_answers() {
    let mut f = facts();
    f.filing_status = Some("married_filing_jointly".into());
    let mut p = people();
    p.push(Person {
        id: "spouse".into(),
        name: "Synthetic spouse".into(),
        age_months: 720,
    });
    let mut spouse = f.taxpayers[0].clone();
    spouse.person_id = "spouse".into();
    f.taxpayers.push(spouse);
    f.ordinary_income = Some("80000.00".into());
    f.qualified_dividends = Some("20000.00".into());
    f.long_term_gain_loss = Some("10000.00".into());
    f.social_security_benefits = Some("20000.00".into());
    let e = estimate(&f, &p).unwrap().estimate.unwrap();
    assert_eq!(e.taxable_social_security.cents, "1700000");
    assert_eq!(e.preferential_zero.cents, "3000000");
    assert_eq!(e.regular_federal_income_tax.cents, "728000");
    no_gains_or_benefits(&mut f);
    f.ordinary_income = Some("200000.00".into());
    for person in &mut p {
        person.age_months = 840;
    }
    for t in &mut f.taxpayers {
        t.age_65_or_older = Some(true);
        t.senior_ssn_eligible = Some(true);
    }
    let e = estimate(&f, &p).unwrap().estimate.unwrap();
    assert_eq!(e.standard_deduction.cents, "3550000");
    assert_eq!(e.enhanced_senior_deduction.cents, "600000");
    assert_eq!(e.regular_federal_income_tax.cents, "2429400");
    f.taxpayers[1].senior_ssn_eligible = Some(false);
    assert_eq!(
        estimate(&f, &p)
            .unwrap()
            .estimate
            .unwrap()
            .enhanced_senior_deduction
            .cents,
        "300000"
    );
}
#[test]
fn social_security_thresholds_and_caps_do_not_round_income_to_whole_dollars() {
    let mut f = facts();
    no_gains_or_benefits(&mut f);
    f.social_security_benefits = Some("10000.00".into());
    f.tax_exempt_interest = Some("0.00".into());
    for (income, expected) in [
        ("20000.00", "0"),
        ("20000.02", "1"),
        ("29000.00", "450000"),
        ("29000.02", "450002"),
        ("39000.00", "850000"),
    ] {
        f.ordinary_income = Some(income.into());
        assert_eq!(
            estimate(&f, &people())
                .unwrap()
                .estimate
                .unwrap()
                .taxable_social_security
                .cents,
            expected
        );
    }
}
#[test]
fn age_blind_charity_and_senior_deductions_are_separate_from_social_security_taxability() {
    let mut f = facts();
    no_gains_or_benefits(&mut f);
    f.ordinary_income = Some("100000.00".into());
    f.qualified_cash_charity = Some("10000.00".into());
    f.taxpayers[0].age_65_or_older = Some(true);
    f.taxpayers[0].blind = Some(true);
    f.taxpayers[0].senior_ssn_eligible = Some(true);
    let mut p = people();
    p[0].age_months = 840;
    let e = estimate(&f, &p).unwrap().estimate.unwrap();
    assert_eq!(e.standard_deduction.cents, "2020000");
    assert_eq!(e.enhanced_senior_deduction.cents, "450000");
    assert_eq!(e.charitable_deduction.cents, "100000");
    assert_eq!(e.regular_federal_income_tax.cents, "1105800");
    f.taxpayers[0].senior_ssn_eligible = None;
    assert!(!estimate(&f, &people()).unwrap().available);
}
#[test]
fn surtax_amt_and_material_unknown_effects_gate_the_entire_estimate() {
    let mut f = facts();
    no_gains_or_benefits(&mut f);
    f.ordinary_income = Some("200000.00".into());
    assert!(estimate(&f, &people()).unwrap().available);
    f.ordinary_income = Some("200000.01".into());
    f.medicare_wages = Some("200000.01".into());
    let r = estimate(&f, &people()).unwrap();
    assert!(r.estimate.is_none());
    assert!(r.gaps.iter().any(|g| g.contains("NIIT")));
    assert!(r.gaps.iter().any(|g| g.contains("Additional Medicare")));
    f.ordinary_income = Some("0.00".into());
    f.medicare_wages = Some("0.00".into());
    f.qualified_dividends = Some("200000.00".into());
    let r = estimate(&f, &people()).unwrap();
    assert!(r.estimate.is_none());
    assert!(r.gaps.iter().any(|g| g.contains("AMT")));
    f.qualified_dividends = Some("0.00".into());
    f.short_term_gain_loss = Some("-92233720368547758.08".into());
    let r = estimate(&f, &people()).unwrap();
    assert!(!r.available);
    assert!(r.estimate.is_none());
}
