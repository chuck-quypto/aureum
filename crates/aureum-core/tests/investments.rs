use aureum_core::investments::*;
fn batch() -> Batch {
    serde_json::from_str(include_str!("../../../fixtures/investment-snapshot.json")).unwrap()
}
#[test]
fn exact_quantity_price_rounding_and_missing_stale_coverage_never_add_to_account_net_worth() {
    let mut b = batch();
    validate(&b).unwrap();
    let r = value(&b).unwrap();
    assert_eq!(r.positions[0].value.as_ref().unwrap().cents, "3086");
    assert_eq!(r.known_total.cents, "4100");
    assert!(r.complete);
    assert!(r.positions[0].stale_price);
    assert!(!r.lots_available);
    b.prices.clear();
    let r = value(&b).unwrap();
    assert!(r.positions[0].value.is_none());
    assert_eq!(r.known_total.cents, "1014");
    assert!(!r.complete);
    b.cash = None;
    assert_eq!(value(&b).unwrap().known_total.cents, "0");
    b.prices = batch().prices;
    b.holdings[0].quantity = "1".into();
    b.prices[0].price = "0.005".into();
    assert_eq!(
        value(&b).unwrap().positions[0]
            .value
            .as_ref()
            .unwrap()
            .cents,
        "0"
    );
    b.prices[0].price = "0.015".into();
    assert_eq!(
        value(&b).unwrap().positions[0]
            .value
            .as_ref()
            .unwrap()
            .cents,
        "2"
    );
}
#[test]
fn investment_contract_rejects_bad_precision_identity_scope_and_non_usd_without_float_conversion() {
    let good = serde_json::to_string(&batch()).unwrap();
    assert!(parse(&good).is_ok());
    for q in [
        "-1",
        "NaN",
        "1e2",
        "01",
        "0.000000001",
        "92233720368.54775808",
    ] {
        let mut b = batch();
        b.holdings[0].quantity = q.into();
        assert!(validate(&b).is_err(), "{q}");
    }
    let mut b = batch();
    b.prices[0].as_of = "2026-10-26".into();
    assert!(validate(&b).is_err());
    let mut b = batch();
    b.holdings[0].security_id = "missing".into();
    assert!(validate(&b).is_err());
    let mut b = batch();
    b.currency = "EUR".into();
    assert!(validate(&b).is_err());
    let mut b = batch();
    b.securities.push(b.securities[0].clone());
    assert!(validate(&b).is_err());
    let mut b = batch();
    b.complete = false;
    assert!(validate(&b).is_err());
    let mut b = batch();
    b.source_namespace = "chatgpt-finance".into();
    assert!(parse(&serde_json::to_string(&b).unwrap()).is_err());
    let mut b = batch();
    b.securities.push(Security {
        id: "synthetic:fund-b".into(),
        name: "Different instrument".into(),
        ticker: Some("SYN".into()),
    });
    b.holdings.push(Holding {
        security_id: "synthetic:fund-b".into(),
        quantity: "1".into(),
    });
    b.prices.push(Price {
        security_id: "synthetic:fund-b".into(),
        as_of: "2026-10-24".into(),
        price: "12.3456".into(),
    });
    let r = value(&b).unwrap();
    assert_eq!(r.positions.len(), 2);
    assert_eq!(r.known_total.cents, "5335");
    b.holdings[1].quantity = "2.5".into();
    // Rounding each position gives 7186; rounding only the raw grand total would give 7187.
    assert_eq!(value(&b).unwrap().known_total.cents, "7186");
}
#[test]
fn latest_authority_dated_components_reconcile_only_with_comparable_account_total() {
    let mut b = batch();
    let snapshot = |b: Batch| Snapshot {
        id: "1".into(),
        account_id: "fund".into(),
        authoritative: true,
        batch: b,
    };
    let accounts = || {
        vec![AccountValue {
            id: "fund".into(),
            amount: Some("42.00".into()),
            as_of: Some("2026-10-25".into()),
        }]
    };
    let r = report(vec![snapshot(b.clone())], accounts(), "2026-10-26".into()).unwrap();
    assert!(r[0].stale_holdings);
    assert!(r[0].difference.is_none());
    assert_eq!(r[0].account_value.as_ref().unwrap().cents, "4200");
    b.prices[0].as_of = b.as_of.clone();
    let r = report(vec![snapshot(b.clone())], accounts(), b.as_of.clone()).unwrap();
    assert_eq!(r[0].difference.as_ref().unwrap().cents, "100");
    assert_eq!(r[0].valuation.as_ref().unwrap().known_total.cents, "4100");
    let mut old = snapshot(b.clone());
    old.authoritative = false;
    assert!(
        report(vec![old], accounts(), b.as_of).unwrap()[0]
            .snapshot
            .is_none()
    );
}
