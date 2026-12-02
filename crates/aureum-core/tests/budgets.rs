use aureum_core::{
    accounts::Nature,
    budgets::*,
    movements::{AccountScope, Kind, MovementReview},
    splits::{Allocation, Method, SplitSet},
};
fn activity(id: &str, amount: &str) -> Activity {
    Activity {
        record_id: id.into(),
        source_key: ["synthetic".into(), "bank".into(), id.into()],
        account_id: "bank".into(),
        amount: amount.into(),
        active: true,
        posted: true,
        posted_date: None,
        effective_date: Some("2026-10-05".into()),
        category_id: Some("food".into()),
        category_review_required: false,
    }
}
fn context() -> Context {
    let mut incoming = activity("in", "100");
    incoming.account_id = "fund".into();
    Context {
        investment_links: vec![],
        month: "2026-10".into(),
        accounts: vec![
            AccountScope {
                id: "bank".into(),
                nature: Nature::Cash,
            },
            AccountScope {
                id: "fund".into(),
                nature: Nature::Investment,
            },
        ],
        categories: vec!["food".into(), "other".into()],
        activities: vec![
            activity("income", "1000.01"),
            activity("purchase", "-10.01"),
            activity("refund", "2"),
            activity("out", "-100"),
            incoming,
        ],
        splits: vec![SplitSet {
            id: "1".into(),
            record_id: "purchase".into(),
            method: Method::Exact,
            allocations: vec![
                Allocation {
                    id: "a".into(),
                    category_id: Some("food".into()),
                    amount: "-6.01".into(),
                    weight: None,
                },
                Allocation {
                    id: "b".into(),
                    category_id: Some("other".into()),
                    amount: "-4.00".into(),
                    weight: None,
                },
            ],
        }],
        movements: vec![
            MovementReview {
                id: "1".into(),
                kind: Kind::Transfer,
                record_id: "out".into(),
                other_record_id: Some("in".into()),
                voided: false,
            },
            MovementReview {
                id: "2".into(),
                kind: Kind::Refund,
                record_id: "refund".into(),
                other_record_id: Some("purchase".into()),
                voided: false,
            },
        ],
        allocations: vec![PeriodAllocation {
            month: "2026-10".into(),
            category_id: "food".into(),
            amount: "10.00".into(),
            policy: "no_rollover".into(),
        }],
        coverage: vec![
            Coverage {
                account_id: "bank".into(),
                start: "2026-10-01".into(),
                end: "2026-10-31".into(),
                receipt_id: "1".into(),
            },
            Coverage {
                account_id: "fund".into(),
                start: "2026-10-01".into(),
                end: "2026-10-31".into(),
                receipt_id: "2".into(),
            },
        ],
    }
}
#[test]
fn budget_period_ends_on_the_last_calendar_day() {
    for (month, last) in [
        ("1900-02", "28"),
        ("2000-02", "29"),
        ("2028-02", "29"),
        ("2026-04", "30"),
        ("2026-12", "31"),
    ] {
        assert_eq!(
            period(month).unwrap(),
            (format!("{month}-01"), format!("{month}-{last}"))
        );
    }
}

#[test]
fn february_budget_counts_both_endpoints_and_excludes_adjacent_months() {
    let mut c = context();
    c.month = "2024-02".into();
    c.allocations[0].month = c.month.clone();
    c.splits.clear();
    c.movements.clear();
    for coverage in &mut c.coverage {
        coverage.start = "2024-02-01".into();
        coverage.end = "2024-02-29".into();
    }
    c.activities = [
        ("jan", "2024-01-31", "-100.00"),
        ("first", "2024-02-01", "-3.01"),
        ("last", "2024-02-29", "-7.00"),
        ("mar", "2024-03-01", "-200.00"),
    ]
    .into_iter()
    .map(|(id, date, amount)| {
        let mut row = activity(id, amount);
        row.effective_date = Some(date.into());
        row
    })
    .collect();
    let report = calculate(c).unwrap();
    assert!(report.available);
    assert_eq!(report.lines.len(), 2);
    assert_eq!(report.actual.cents, "1001");
    assert_eq!(report.remaining.cents, "-1");
}

#[test]
fn budget_interval_accepts_a_full_leap_year_and_rejects_invalid_spans() {
    assert!(calculate_interval(context(), "2024-01-01", "2024-12-31").is_ok());
    for (start, end) in [("2024-01-01", "2025-01-01"), ("2024-03-01", "2024-02-29")] {
        assert_eq!(
            calculate_interval(context(), start, end).err(),
            Some("INVALID_BUDGET_INTERVAL")
        );
    }
}

#[test]
fn exact_month_envelopes_use_splits_refunds_and_internal_movement_once() {
    assert!(
        aureum_core::imports::parse(include_str!("../../../fixtures/import-budget-empty.json"))
            .unwrap()
            .rows
            .is_empty()
    );
    let report = calculate(context()).unwrap();
    assert!(report.available);
    assert_eq!(report.income.cents, "100001");
    assert_eq!(report.assigned.cents, "1000");
    assert_eq!(report.actual.cents, "801");
    assert_eq!(report.remaining.cents, "199");
    assert_eq!(report.unassigned_income.cents, "99001");
    assert_eq!(report.after_spending.cents, "99200");
    let food = report
        .envelopes
        .iter()
        .find(|e| e.category_id.as_deref() == Some("food"))
        .unwrap();
    assert_eq!(food.actual.cents, "401");
    assert_eq!(food.remaining.cents, "599");
    assert_eq!(report.lines.len(), 4);
    assert!(report.lines.iter().all(|l| l.effective_date_fallback));
    let mut next = context();
    next.month = "2026-11".into();
    next.coverage.clear();
    let report = calculate(next).unwrap();
    assert!(!report.available);
    assert_eq!(report.assigned.cents, "0");
    assert_eq!(report.actual.cents, "0");
    assert_eq!(report.coverage_missing.len(), 2);
}
#[test]
fn explicit_dates_empty_coverage_revision_holds_and_input_failures_stay_visible() {
    let mut c = context();
    c.activities[1].posted_date = Some("2026-11-01".into());
    let r = calculate(c).unwrap();
    assert_eq!(r.actual.cents, "-200");
    assert_eq!(r.lines.len(), 2);
    let mut c = context();
    c.activities.clear();
    c.splits.clear();
    c.movements.clear();
    let r = calculate(c).unwrap();
    assert!(r.available);
    assert_eq!(r.actual.cents, "0");
    assert!(r.lines.is_empty());
    let mut c = context();
    c.activities[1].active = false;
    let mut revision = c.activities[1].clone();
    revision.record_id = "revised".into();
    revision.active = true;
    revision.amount = "-11.01".into();
    c.activities.push(revision);
    let r = calculate(c).unwrap();
    assert!(!r.available);
    assert!(r.held_record_ids.contains(&"revised".into()));
    let mut c = context();
    c.activities[0].effective_date = None;
    let r = calculate(c).unwrap();
    assert!(!r.available);
    assert_eq!(r.undated_record_ids, vec!["income"]);
    assert_eq!(r.income.cents, "0");
    for month in ["2026-13", "0000-01", "2026-2", "💰-10"] {
        let mut c = context();
        c.month = month.into();
        assert!(calculate(c).is_err());
    }
    let mut c = context();
    c.allocations[0].amount = "-0.01".into();
    assert!(calculate(c).is_err());
    let mut c = context();
    c.allocations[0].policy = "carry_full".into();
    assert!(calculate(c).is_err());
    let mut c = context();
    c.allocations.push(c.allocations[0].clone());
    assert!(calculate(c).is_err());
    let mut c = context();
    c.month = "2024-02".into();
    c.coverage[0].start = "2024-02-01".into();
    c.coverage[0].end = "2024-02-28".into();
    assert!(!calculate(c).unwrap().available);
}

#[test]
fn card_payment_neutrality_mixed_cashback_minimum_cents_and_coverage_gaps_are_exact() {
    let mut c = context();
    c.accounts[1].nature = Nature::Credit;
    c.movements[0].kind = Kind::CardPayment;
    let r = calculate(c).unwrap();
    assert_eq!(r.actual.cents, "801");
    assert_eq!(r.income.cents, "100001");
    let mut c = context();
    c.activities = vec![activity("expense", "-92233720368547758.08")];
    c.splits.clear();
    c.movements.clear();
    let r = calculate(c).unwrap();
    assert_eq!(r.actual.cents, "9223372036854775808");
    assert_eq!(r.remaining.cents, "-9223372036854774808");
    let mut c = context();
    c.activities[0].posted = false;
    let r = calculate(c).unwrap();
    assert!(!r.available);
    assert_eq!(r.pending_record_ids, vec!["income"]);
    assert_eq!(r.income.cents, "0");
    let mut c = context();
    c.coverage[0].end = "2026-10-15".into();
    c.coverage.push(Coverage {
        account_id: "bank".into(),
        start: "2026-10-16".into(),
        end: "2026-10-31".into(),
        receipt_id: "3".into(),
    });
    assert!(calculate(c).unwrap().available);
    let mut c = context();
    c.coverage[0].end = "2026-10-30".into();
    assert!(!calculate(c).unwrap().available);
    let mut c = context();
    c.activities[1].category_review_required = true;
    assert!(calculate(c).unwrap().available);
    let mut c = context();
    c.splits.clear();
    c.activities[1].category_review_required = true;
    assert_eq!(calculate(c).unwrap().held_record_ids, vec!["purchase"]);
    let mut c = context();
    c.splits[0].allocations[0].amount = "-15.01".into();
    c.splits[0].allocations[1].amount = "5.00".into();
    let r = calculate(c).unwrap();
    assert_eq!(r.actual.cents, "801");
    assert_eq!(
        r.envelopes
            .iter()
            .find(|e| e.category_id.as_deref() == Some("other"))
            .unwrap()
            .actual
            .cents,
        "-500"
    );
}
