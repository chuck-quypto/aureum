use aureum_core::{
    MoneyInput,
    splits::{Activity, AllocationInput, Method, Plan, SplitSet, preview, project},
};
fn money(amount: &str) -> MoneyInput {
    MoneyInput {
        currency: "USD".into(),
        amount: amount.into(),
    }
}
fn plan(method: Method, values: &[(&str, &str)]) -> Plan {
    Plan {
        method,
        rows: values
            .iter()
            .map(|(id, value)| AllocationInput {
                id: (*id).into(),
                category_id: Some((*id).into()),
                value: (*value).into(),
            })
            .collect(),
    }
}
#[test]
fn exact_signed_splits_conserve_purchase_refund_and_cashback_without_float_rounding() {
    let result = preview(
        money("-100.01"),
        plan(Method::Exact, &[("food", "-120.01"), ("cash", "20.00")]),
    )
    .unwrap();
    assert_eq!(result.parent.cents, "-10001");
    assert_eq!(result.allocations[0].amount, "-120.01");
    assert_eq!(
        preview(
            money("100.01"),
            plan(Method::Exact, &[("a", "60.00"), ("b", "40.01")])
        )
        .unwrap()
        .allocations[1]
            .amount,
        "40.01"
    );
    for bad in ["40.00", "40.02"] {
        assert_eq!(
            preview(
                money("100.01"),
                plan(Method::Exact, &[("a", "60.00"), ("b", bad)])
            )
            .err(),
            Some("SPLIT_TOTAL_MISMATCH")
        );
    }
    let extreme = preview(
        money("-92233720368547758.08"),
        plan(Method::Exact, &[("a", "-92233720368547758.08"), ("b", "0")]),
    )
    .unwrap();
    assert_eq!(extreme.allocations[0].amount, "-92233720368547758.08");
    assert!(
        preview(
            money("0"),
            plan(Method::Exact, &[("a", "0.001"), ("b", "0")])
        )
        .is_err()
    );
    assert!(preview(money("0"), plan(Method::Exact, &[("a", "0"), ("a", "0")])).is_err());
    assert!(preview(money("0"), plan(Method::Exact, &[("a", "0")])).is_err());
}
#[test]
fn proportional_largest_remainder_uses_stable_identity_and_handles_negative_minimum() {
    let result = preview(
        money("-0.05"),
        plan(Method::Proportional, &[("c", "1"), ("a", "1"), ("b", "1")]),
    )
    .unwrap();
    assert_eq!(
        result
            .allocations
            .iter()
            .map(|a| a.amount.as_str())
            .collect::<Vec<_>>(),
        ["-0.01", "-0.02", "-0.02"]
    );
    let reordered = preview(
        money("0.05"),
        plan(Method::Proportional, &[("b", "1"), ("c", "1"), ("a", "1")]),
    )
    .unwrap();
    assert_eq!(
        reordered
            .allocations
            .iter()
            .map(|a| a.amount.as_str())
            .collect::<Vec<_>>(),
        ["0.02", "0.01", "0.02"]
    );
    let unequal = preview(
        money("10.01"),
        plan(Method::Proportional, &[("a", "1"), ("b", "2"), ("c", "3")]),
    )
    .unwrap();
    assert_eq!(
        unequal
            .allocations
            .iter()
            .map(|a| a.amount.as_str())
            .collect::<Vec<_>>(),
        ["1.67", "3.34", "5.00"]
    );
    let min = preview(
        money("-92233720368547758.08"),
        plan(Method::Proportional, &[("a", "1"), ("b", "1")]),
    )
    .unwrap();
    assert_eq!(
        min.allocations
            .iter()
            .map(|a| a.amount.as_str())
            .collect::<Vec<_>>(),
        ["-46116860184273879.04", "-46116860184273879.04"]
    );
    for bad in ["0", "-1", "1.5", "01", "1000000001"] {
        assert!(
            preview(
                money("1"),
                plan(Method::Proportional, &[("a", bad), ("b", "1")])
            )
            .is_err()
        );
    }
}
fn activity(id: &str, key: &str, amount: &str) -> Activity {
    Activity {
        record_id: id.into(),
        source_key: ["synthetic".into(), "cash".into(), key.into()],
        active: true,
        posted: true,
        category_id: Some("parent".into()),
        amount: amount.into(),
    }
}
#[test]
fn category_projection_counts_children_instead_of_parent_and_holds_invalidated_allocations() {
    let allocations = preview(
        money("-10.01"),
        plan(Method::Proportional, &[("a", "1"), ("b", "1")]),
    )
    .unwrap()
    .allocations;
    let sets = vec![SplitSet {
        id: "1".into(),
        record_id: "1".into(),
        method: Method::Proportional,
        allocations,
    }];
    let mut rows = vec![
        activity("1", "purchase", "-10.01"),
        activity("2", "refund", "2.00"),
    ];
    let result = project(rows.clone(), sets.clone()).unwrap();
    assert_eq!(result.total.cents, "-801");
    assert_eq!(result.lines.len(), 3);
    assert!(result.review_required.is_empty());
    assert_eq!(result.lines[0].record_id, "1");
    assert_eq!(result.lines[0].allocation_id.as_deref(), Some("a"));
    let mut tampered = sets.clone();
    tampered[0].allocations[0].amount = "-5.00".into();
    assert!(project(rows.clone(), tampered).is_err());
    let mut duplicate = rows.clone();
    duplicate.push(rows[0].clone());
    assert!(project(duplicate, sets.clone()).is_err());
    rows[0].active = false;
    rows.push(activity("3", "purchase", "-11.01"));
    let held = project(rows.clone(), sets.clone()).unwrap();
    assert_eq!(held.total.cents, "200");
    assert_eq!(held.review_required, ["3"]);
    assert_eq!(held.lines.len(), 1);
    let mut cleared = sets.clone();
    cleared.push(SplitSet {
        id: "2".into(),
        record_id: "3".into(),
        method: Method::Exact,
        allocations: vec![],
    });
    let result = project(rows, cleared).unwrap();
    assert_eq!(result.total.cents, "-901");
    assert_eq!(result.lines.len(), 2);
    let mut pending = activity("4", "pending", "-3");
    pending.posted = false;
    assert!(project(vec![pending], vec![]).unwrap().lines.is_empty());
}
