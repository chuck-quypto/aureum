use aureum_core::{
    allocation::*,
    investments::{Batch, Holding, Price, Security, Snapshot},
};
fn policy() -> Policy {
    serde_json::from_str(include_str!("../../../fixtures/asset-policy.json")).unwrap()
}
fn snapshots() -> Vec<Snapshot> {
    let mut b: Batch =
        serde_json::from_str(include_str!("../../../fixtures/investment-snapshot.json")).unwrap();
    b.as_of = "2026-10-26".into();
    b.prices[0].as_of = b.as_of.clone();
    b.securities.push(Security {
        id: "synthetic:fund-b".into(),
        name: "Other instrument with same ticker".into(),
        ticker: Some("SYN".into()),
    });
    b.holdings.push(Holding {
        security_id: "synthetic:fund-b".into(),
        quantity: "1".into(),
    });
    b.prices.push(Price {
        security_id: "synthetic:fund-b".into(),
        as_of: b.as_of.clone(),
        price: "10".into(),
    });
    vec![Snapshot {
        id: "1".into(),
        account_id: "fund".into(),
        authoritative: true,
        batch: b,
    }]
}
fn run(p: Policy, s: Vec<Snapshot>, date: &str) -> Report {
    calculate(s, vec!["fund".into()], Some(p), date.into()).unwrap()
}
#[test]
fn exact_allocation_targets_overrides_and_unclassified_keep_security_identity() {
    let mut p = policy();
    p.mappings.push(Classification {
        security_id: "synthetic:fund-b".into(),
        class_id: Some("bonds".into()),
        reason: "Independent instrument".into(),
    });
    let r = run(p.clone(), snapshots(), "2026-10-26");
    assert!(r.complete);
    assert_eq!(r.known_total.cents, "5100");
    let row = |r: &Report, id: &str| {
        r.rows
            .iter()
            .find(|x| x.class_id == id)
            .map(|x| {
                (
                    x.known_value.cents.clone(),
                    x.target_value.as_ref().map(|m| m.cents.clone()),
                    x.drift_value.as_ref().map(|m| m.cents.clone()),
                )
            })
            .unwrap()
    };
    assert_eq!(
        row(&r, "equity"),
        ("3086".into(), Some("3060".into()), Some("26".into()))
    );
    assert_eq!(
        row(&r, "bonds"),
        ("1000".into(), Some("1530".into()), Some("-530".into()))
    );
    assert_eq!(
        row(&r, "cash"),
        ("1014".into(), Some("510".into()), Some("504".into()))
    );
    assert_eq!(
        r.rows
            .iter()
            .map(|x| x
                .target_value
                .as_ref()
                .unwrap()
                .cents
                .parse::<i128>()
                .unwrap())
            .sum::<i128>(),
        5100
    );
    p.overrides.push(Classification {
        security_id: "synthetic:fund-a".into(),
        class_id: Some("bonds".into()),
        reason: "Owner reviewed actual exposure".into(),
    });
    let r = run(p.clone(), snapshots(), "2026-10-26");
    assert_eq!(row(&r, "bonds").0, "4086");
    assert_eq!(r.components[0].method, "override");
    assert_eq!(r.components[0].reason, "Owner reviewed actual exposure");
    p.overrides[0].class_id = None;
    let r = run(p.clone(), snapshots(), "2026-10-26");
    assert_eq!(row(&r, "unclassified").0, "3086");
    assert_eq!(r.components[0].method, "override");
    p.overrides.clear();
    p.mappings.pop();
    let r = run(p, snapshots(), "2026-10-26");
    assert_eq!(row(&r, "unclassified").0, "1000");
}
#[test]
fn partial_stale_absent_zero_and_large_values_have_explicit_denominators() {
    let mut s = snapshots();
    s[0].batch.prices.clear();
    s[0].batch.cash = None;
    let r = run(policy(), s, "2026-10-26");
    assert!(!r.complete);
    assert_eq!(r.known_total.cents, "0");
    assert!(
        r.rows
            .iter()
            .all(|x| x.drift_value.is_none() && x.actual_percent.is_none())
    );
    assert_eq!(r.components.iter().filter(|c| c.value.is_none()).count(), 3);
    let r = run(policy(), snapshots(), "2026-10-27");
    assert!(!r.complete);
    assert!(r.gaps.iter().any(|g| g.contains("Older holdings")));
    let mut s = snapshots();
    s[0].batch.prices[0].as_of = "2026-10-25".into();
    assert!(!run(policy(), s, "2026-10-26").complete);
    let r = calculate(
        snapshots(),
        vec!["fund".into(), "missing".into()],
        Some(policy()),
        "2026-10-26".into(),
    )
    .unwrap();
    assert!(!r.complete);
    assert!(r.rows.iter().all(|x| x.target_value.is_none()));
    let mut s = snapshots();
    s[0].batch
        .holdings
        .iter_mut()
        .for_each(|h| h.quantity = "0".into());
    s[0].batch.cash = Some("0".into());
    let r = run(policy(), s, "2026-10-26");
    assert!(r.complete);
    assert!(
        r.rows
            .iter()
            .all(|x| x.actual_percent.is_none() && x.drift_value.is_none())
    );
    let mut s = snapshots();
    s[0].batch.holdings.truncate(1);
    s[0].batch.prices.truncate(1);
    s[0].batch.holdings[0].quantity = "90071992547.40993007".into();
    s[0].batch.prices[0].price = "1000000".into();
    s[0].batch.cash = Some("0".into());
    let r = run(policy(), s, "2026-10-26");
    assert_eq!(r.known_total.cents, "9007199254740993007");
    assert_eq!(
        r.rows
            .iter()
            .find(|x| x.class_id == "equity")
            .unwrap()
            .actual_percent
            .as_deref(),
        Some("100.00")
    );
}
#[test]
fn policy_validation_and_target_rounding_preserve_meaning_and_total() {
    let ids = vec!["synthetic:fund-a".into(), "synthetic:fund-b".into()];
    validate(&policy(), &ids).unwrap();
    for percent in ["60.001", "NaN", "1e2", "-1", "101", "060", "60."] {
        let mut p = policy();
        p.targets[0].percent = percent.into();
        assert!(validate(&p, &ids).is_err(), "{percent}");
    }
    let mut p = policy();
    p.targets[0].percent = "59.99".into();
    assert_eq!(
        validate(&p, &ids).unwrap_err(),
        "TARGET_TOTAL_MUST_BE_100_PERCENT"
    );
    let mut p = policy();
    p.classes.push(p.classes[0].clone());
    assert!(validate(&p, &ids).is_err());
    let mut p = policy();
    p.mappings[0].security_id = "SYN".into();
    assert!(validate(&p, &ids).is_err());
    let mut p = policy();
    p.mappings[0].reason = "".into();
    assert!(validate(&p, &ids).is_err());
    let mut p = policy();
    p.overrides.push(Classification {
        security_id: ids[0].clone(),
        class_id: Some("unknown".into()),
        reason: "No such class".into(),
    });
    assert!(validate(&p, &ids).is_err());
    let mut p = policy();
    p.targets[0].percent = "33.33".into();
    p.targets[1].percent = "33.33".into();
    p.targets[2].percent = "33.34".into();
    let mut s = snapshots();
    s[0].batch.holdings.clear();
    s[0].batch.cash = Some("0.01".into());
    let r = run(p, s, "2026-10-26");
    assert_eq!(
        r.rows
            .iter()
            .find(|r| r.class_id == "cash")
            .unwrap()
            .target_value
            .as_ref()
            .unwrap()
            .cents,
        "1"
    );
    assert_eq!(
        r.rows
            .iter()
            .map(|r| r
                .drift_value
                .as_ref()
                .unwrap()
                .cents
                .parse::<i128>()
                .unwrap())
            .sum::<i128>(),
        0
    );
    let mut p = policy();
    p.targets.clear();
    let r = run(p, snapshots(), "2026-10-26");
    assert!(r.complete);
    assert!(
        r.rows
            .iter()
            .all(|r| r.target_percent.is_none() && r.drift_value.is_none())
    );
    let r = calculate(snapshots(), vec!["fund".into()], None, "2026-10-26".into()).unwrap();
    assert_eq!(
        r.rows
            .iter()
            .find(|r| r.class_id == "unclassified")
            .unwrap()
            .known_value
            .cents,
        "4086"
    );
    let mut p = policy();
    p.targets = vec![
        Target {
            class_id: "equity".into(),
            percent: "50".into(),
        },
        Target {
            class_id: "bonds".into(),
            percent: "50".into(),
        },
    ];
    let mut s = snapshots();
    s[0].batch.holdings.clear();
    s[0].batch.cash = Some("0.01".into());
    let r = run(p, s, "2026-10-26");
    assert_eq!(
        r.rows
            .iter()
            .find(|r| r.class_id == "bonds")
            .unwrap()
            .target_value
            .as_ref()
            .unwrap()
            .cents,
        "1"
    );
    let mut s = snapshots();
    s[0].batch.holdings[0].quantity = "1".into();
    s[0].batch.prices[0].price = "0.01".into();
    s[0].batch.prices[1].price = "0.03".into();
    s[0].batch.cash = Some("199.96".into());
    let r = run(policy(), s, "2026-10-26");
    assert_eq!(r.known_total.cents, "20000");
    let equity = r.rows.iter().find(|r| r.class_id == "equity").unwrap();
    let unclassified = r
        .rows
        .iter()
        .find(|r| r.class_id == "unclassified")
        .unwrap();
    // 0.005% ties down to even 0.00%; 0.015% ties up to even 0.02%.
    assert_eq!(equity.actual_percent.as_deref(), Some("0.00"));
    assert_eq!(unclassified.actual_percent.as_deref(), Some("0.02"));
    assert_eq!(equity.known_value.cents, "1");
    assert_eq!(unclassified.known_value.cents, "3");
    assert_eq!(equity.coordinate, 0);
    assert_eq!(unclassified.coordinate, 1);
}
