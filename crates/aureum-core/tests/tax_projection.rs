use aureum_core::{federal_tax::Assumptions, scenarios::Person, tax_projection::*, virginia_tax};

/// A retired couple, both 70, in Virginia: pension and IRA income plus Social Security.
fn couple(ordinary: &str, social_security: &str) -> (Assumptions, Vec<Person>) {
    let a = serde_json::from_value(serde_json::json!({
        "tax_year": 2026, "rule_version": "us-federal-2026-v1", "filing_status": "married_filing_jointly",
        "residency": "us_resident", "deduction": "standard", "full_year_facts": true, "unsupported_effects": [],
        "taxpayers": [
            {"person_id": "a", "age_65_or_older": true, "blind": false, "senior_ssn_eligible": true},
            {"person_id": "b", "age_65_or_older": true, "blind": false, "senior_ssn_eligible": true}
        ],
        "ordinary_income": ordinary, "qualified_dividends": "0.00", "short_term_gain_loss": "0.00",
        "long_term_gain_loss": "0.00", "short_term_loss_carryin": "0.00", "long_term_loss_carryin": "0.00",
        "social_security_benefits": social_security, "tax_exempt_interest": "0.00", "adjustments": "0.00",
        "medicare_wages": "0.00", "qualified_cash_charity": "0.00"
    }))
    .unwrap();
    let people = ["a", "b"]
        .map(|id| Person {
            id: id.into(),
            name: id.into(),
            age_months: 840,
        })
        .to_vec();
    (a, people)
}

fn pay(fw: &str, fe: &str, prior: &str, prior_agi: &str, vw: &str, prior_va: &str) -> Payments {
    let s = |v: &str| (!v.is_empty()).then(|| v.to_string());
    Payments {
        federal_withholding: s(fw),
        federal_estimates_paid: s(fe),
        prior_year_federal_tax: s(prior),
        prior_year_agi: s(prior_agi),
        virginia_withholding: s(vw),
        virginia_estimates_paid: None,
        prior_year_virginia_tax: s(prior_va),
    }
}

#[test]
fn retired_couple_owes_and_meets_safe_harbor_in_january() {
    let (a, people) = couple("60000.00", "50000.00");
    let p = project(
        &a,
        &people,
        &pay("3000", "1000", "5000", "95000", "", "600"),
        Some("virginia"),
    )
    .unwrap();
    let e = p.federal.estimate.as_ref().unwrap();
    // Provisional income 85,000: 6,000 + 85% of 41,000 is taxable.
    assert_eq!(e.taxable_social_security.amount, "40850.00");
    assert_eq!(e.adjusted_gross_income.amount, "100850.00");
    // 32,200 + 2 × 1,650, then 2 × 6,000 senior deduction.
    assert_eq!(e.standard_deduction.amount, "35500.00");
    assert_eq!(e.enhanced_senior_deduction.amount, "12000.00");
    assert_eq!(e.taxable_income.amount, "53350.00");
    assert_eq!(e.regular_federal_income_tax.amount, "5906.00");

    let f = p.federal_outcome.unwrap();
    assert_eq!(f.balance.amount, "1906.00");
    // Last year's AGI is under 150,000, so 100% of last year's 5,000 beats 90% of 5,906.
    assert_eq!(f.required_annual_payment.amount, "5000.00");
    assert_eq!(f.safe_harbor, "100% of last year's tax");
    assert_eq!(f.january_payment.amount, "1000.00");
    assert_eq!(f.balance_after_january.amount, "906.00");
    assert!(f.notes.iter().any(|n| n.contains("500.00 short")));

    // Virginia: Social Security comes back out, and the full age deduction applies under 75,000.
    let v = p.virginia.unwrap();
    assert_eq!(v.adjusted_gross_income.amount, "60000.00");
    assert_eq!(v.exemptions.amount, "3460.00");
    assert_eq!(v.age_deduction.amount, "24000.00");
    assert_eq!(v.taxable_income.amount, "15040.00");
    assert_eq!(v.tax.amount, "622.00");
    let vo = p.virginia_outcome.unwrap();
    assert_eq!(vo.required_annual_payment.amount, "559.80");
    assert_eq!(vo.january_payment.amount, "559.80");
    assert_eq!(vo.balance_after_january.amount, "62.20");
}

#[test]
fn virginia_age_deduction_phases_out_as_one_joint_pool() {
    let filer = virginia_tax::Filer {
        age_65_or_older: true,
        blind: false,
        born_on_or_before_1939_01_01: false,
    };
    // Adjusted federal AGI 90,000 is 15,000 over the threshold: 24,000 − 15,000.
    let v = virginia_tax::estimate(2026, true, &[filer, filer], 13_250_000, 4_250_000);
    assert_eq!(v.age_deduction, 900_000);
    assert_eq!(v.taxable_income, 6_004_000);
    // 60 + 60 + 600 + 5.75% of 43,040.
    assert_eq!(v.tax, 319_480);
    let gone = virginia_tax::estimate(2026, true, &[filer, filer], 9_900_000, 0);
    assert_eq!(gone.age_deduction, 0);
    let old = virginia_tax::Filer {
        born_on_or_before_1939_01_01: true,
        ..filer
    };
    assert_eq!(
        virginia_tax::estimate(2026, true, &[old, filer], 20_000_000, 0).age_deduction,
        1_200_000
    );
    assert_eq!(
        virginia_tax::estimate(2027, true, &[], 0, 0).standard_deduction,
        1_840_000
    );
}

#[test]
fn virginia_tax_uses_marginal_rates_and_rounds_half_cents_to_even() {
    for (taxable, tax) in [
        (-1, 0),
        (25, 0), // 0.5 cent
        (75, 2), // 1.5 cents
        (300_000, 6_000),
        (300_100, 6_003),
        (500_000, 12_000),
        (500_100, 12_005),
        (1_700_000, 72_000),
        (1_710_000, 72_575),
    ] {
        assert_eq!(
            virginia_tax::tax_on(taxable),
            tax,
            "taxable cents {taxable}"
        );
    }
}

#[test]
fn federal_january_payment_threshold_uses_the_balance_after_withholding() {
    let p = Payments {
        federal_withholding: Some("500.00".into()),
        federal_estimates_paid: Some("200.00".into()),
        ..Payments::default()
    };
    // At $1,000 after withholding, the $200 already paid still counts toward the target.
    for (tax, january, balance_after) in
        [(149_999, "0.00", "799.99"), (150_000, "650.00", "150.00")]
    {
        let (federal, _) = payments_outcome(tax, None, &p).unwrap();
        assert_eq!(federal.january_payment.amount, january);
        assert_eq!(federal.balance_after_january.amount, balance_after);
    }
}

#[test]
fn federal_prior_year_safe_harbor_changes_one_cent_above_the_agi_cutoff() {
    for (agi, required) in [("150000.00", "1000.00"), ("150000.01", "1100.00")] {
        let p = Payments {
            prior_year_federal_tax: Some("1000.00".into()),
            prior_year_agi: Some(agi.into()),
            ..Payments::default()
        };
        let (federal, _) = payments_outcome(200_000, None, &p).unwrap();
        assert_eq!(
            federal.required_annual_payment.amount, required,
            "prior AGI {agi}"
        );
    }
}

#[test]
fn small_balances_and_refunds_need_no_january_payment() {
    let (a, people) = couple("60000.00", "50000.00");
    // 5,906 tax with 5,000 withheld leaves 906, under the 1,000 threshold.
    let f = project(&a, &people, &pay("5000", "", "", "", "", ""), None).unwrap();
    assert!(f.virginia.is_none());
    let f = f.federal_outcome.unwrap();
    assert_eq!(f.january_payment.amount, "0.00");
    assert_eq!(f.balance.amount, "906.00");
    // Over-withheld: a refund.
    let r = project(&a, &people, &pay("7000", "", "", "", "", ""), None)
        .unwrap()
        .federal_outcome
        .unwrap();
    assert_eq!(r.balance.amount, "-1094.00");
    assert_eq!(r.january_payment.amount, "0.00");
}

#[test]
fn missing_prior_year_agi_uses_the_stricter_rule_and_bad_amounts_are_named() {
    let (a, people) = couple("60000.00", "50000.00");
    let f = project(&a, &people, &pay("0", "", "4000", "", "", ""), None)
        .unwrap()
        .federal_outcome
        .unwrap();
    // 110% of 4,000 = 4,400, under 90% of 5,906.
    assert_eq!(f.required_annual_payment.amount, "4400.00");
    assert_eq!(f.january_payment.amount, "4400.00");
    let err = project(&a, &people, &pay("lots", "", "", "", "", ""), None).unwrap_err();
    assert!(err.contains("Federal withholding"));
}
