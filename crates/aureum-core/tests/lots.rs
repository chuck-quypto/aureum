use aureum_core::{investment_activity, investments, lots};
fn context() -> lots::Context {
    let batch = lots::parse(include_str!("../../../fixtures/investment-lots.json")).unwrap();
    let events =
        investment_activity::parse(include_str!("../../../fixtures/investment-events.json"))
            .unwrap();
    let mut snapshot =
        investments::parse(include_str!("../../../fixtures/investment-snapshot.json")).unwrap();
    snapshot.as_of = "2026-10-26".into();
    snapshot.prices[0].as_of = "2026-10-26".into();
    lots::Context {
        receipt: lots::Receipt {
            id: "1".into(),
            account_id: "3".into(),
            authoritative: true,
            batch,
        },
        reviews: vec![],
        activity: investment_activity::State {
            receipts: vec![investment_activity::Receipt {
                id: "1".into(),
                account_id: "3".into(),
                authoritative: true,
                batch: events,
            }],
            links: vec![],
        },
        snapshots: vec![investments::Snapshot {
            id: "1".into(),
            account_id: "3".into(),
            authoritative: true,
            batch: snapshot,
        }],
        as_of: "2026-10-26".into(),
    }
}
#[test]
fn source_fifo_and_specific_disposals_preserve_exact_basis_fees_and_gains() {
    let c = context();
    let r = lots::calculate(c.clone()).unwrap();
    assert!(r.realized_available);
    assert!(r.unrealized_available);
    assert_eq!(r.disposals[0].method, lots::Method::Source);
    assert_eq!(r.realized_gain.unwrap().cents, "235");
    assert_eq!(r.remaining_basis.unwrap().cents, "2861");
    assert_eq!(r.unrealized_gain.unwrap().cents, "225");
    assert_eq!(r.disposals[0].fees.cents, "25");
    let mut fifo = c.clone();
    fifo.reviews.push(lots::Review {
        id: "1".into(),
        receipt_id: "1".into(),
        choice: lots::Choice {
            event: lots::EventRef {
                receipt_id: "1".into(),
                event_id: "sell-1".into(),
            },
            method: lots::Method::Fifo,
            rows: vec![],
        },
    });
    let r = lots::calculate(fifo).unwrap();
    assert_eq!(r.realized_gain.unwrap().cents, "450");
    assert_eq!(r.remaining_basis.unwrap().cents, "3076");
    assert_eq!(r.unrealized_gain.unwrap().cents, "10");
    assert_eq!(r.disposals[0].allocations[0].lot_id, "opening-a");
    assert_eq!(
        r.disposals[0].allocations[0].basis.as_ref().unwrap().cents,
        "901"
    );
    assert_eq!(r.disposals[0].allocations[0].fees.cents, "22");
    assert_eq!(
        r.disposals[0].allocations[1].basis.as_ref().unwrap().cents,
        "124"
    );
    assert_eq!(r.disposals[0].allocations[1].fees.cents, "3");
    let mut specific = c;
    specific.reviews.push(lots::Review {
        id: "1".into(),
        receipt_id: "1".into(),
        choice: lots::Choice {
            event: lots::EventRef {
                receipt_id: "1".into(),
                event_id: "sell-1".into(),
            },
            method: lots::Method::Specific,
            rows: vec![
                lots::Selection {
                    lot_id: "opening-a".into(),
                    quantity: "0.5".into(),
                },
                lots::Selection {
                    lot_id: "buy-b".into(),
                    quantity: "0.5".into(),
                },
            ],
        },
    });
    let r = lots::calculate(specific).unwrap();
    assert_eq!(r.realized_gain.unwrap().cents, "354");
    assert_eq!(r.remaining_basis.unwrap().cents, "2980");
    assert_eq!(r.unrealized_gain.unwrap().cents, "106");
    assert_eq!(
        r.positions
            .iter()
            .map(|p| p.quantity.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["0.4", "2", "0.1"]
    );
}

#[test]
fn missing_basis_dates_and_history_hold_gains_without_inventing_zero() {
    for missing in [
        "basis",
        "date",
        "acquisitions",
        "prior",
        "transfer",
        "allocation",
    ] {
        let mut c = context();
        match missing {
            "basis" => c.receipt.batch.lots[1].basis = None,
            "date" => {
                c.receipt.batch.lots[1].acquired = None;
                c.receipt.batch.lots[1].acquisition_event = None;
            }
            "acquisitions" => c.receipt.batch.acquisitions_complete = false,
            "prior" => c.receipt.batch.prior_disposals_complete = false,
            "transfer" => c.receipt.batch.transfer_basis_complete = false,
            _ => c.receipt.batch.source_allocations.clear(),
        }
        let r = lots::calculate(c).unwrap();
        assert!(!r.realized_available, "{missing}");
        assert!(r.realized_gain.is_none());
        assert!(r.unrealized_gain.is_none());
        assert!(!r.gaps.is_empty());
        if missing == "allocation" {
            assert!(
                r.positions
                    .iter()
                    .all(|p| p.quantity.is_none() && p.basis.is_none())
            );
        }
    }
    let mut c = context();
    c.snapshots[0].batch.prices[0].as_of = "2026-10-25".into();
    let r = lots::calculate(c).unwrap();
    assert!(r.realized_available);
    assert!(!r.unrealized_available);
    assert!(r.unrealized_gain.is_none());
}

#[test]
fn partial_and_final_disposals_conserve_residual_basis_and_quantity() {
    let mut c = context();
    let mut l = c.receipt.batch.lots[0].clone();
    l.quantity = "3".into();
    l.basis = Some("0.01".into());
    c.receipt.batch.lots = vec![l];
    c.receipt.batch.source_allocations.clear();
    c.activity.receipts[0].batch.events=serde_json::from_value(serde_json::json!([
      {"id":"first","as_of":"2026-10-02","native_text":"Synthetic partial sale","details":{"kind":"sell","security_id":"synthetic:fund-a","quantity":"1","price":"1","gross":"1.00","fees":"0.00","cash_effect":"1.00"}},
      {"id":"final","as_of":"2026-10-03","native_text":"Synthetic final sale","details":{"kind":"sell","security_id":"synthetic:fund-a","quantity":"2","price":"1","gross":"2.00","fees":"0.00","cash_effect":"2.00"}}
    ])).unwrap();
    for (id, event) in [("1", "first"), ("2", "final")] {
        c.reviews.push(lots::Review {
            id: id.into(),
            receipt_id: "1".into(),
            choice: lots::Choice {
                event: lots::EventRef {
                    receipt_id: "1".into(),
                    event_id: event.into(),
                },
                method: lots::Method::Fifo,
                rows: vec![],
            },
        });
    }
    c.snapshots[0].batch.holdings.clear();
    c.snapshots[0].batch.prices.clear();
    let r = lots::calculate(c).unwrap();
    assert!(r.realized_available && r.unrealized_available);
    assert_eq!(r.disposals[0].basis.as_ref().unwrap().cents, "0");
    assert_eq!(r.disposals[1].basis.as_ref().unwrap().cents, "1");
    assert_eq!(r.realized_gain.unwrap().cents, "299");
    assert_eq!(r.remaining_basis.unwrap().cents, "0");
    assert_eq!(r.positions[0].quantity.as_deref(), Some("0"));
    assert_eq!(r.unrealized_gain.unwrap().cents, "0");
}

#[test]
fn exact_large_losses_zero_basis_and_unsupported_coverage_are_distinct() {
    let mut c = context();
    if let investment_activity::Details::Sell(t) =
        &mut c.activity.receipts[0].batch.events[1].details
    {
        t.gross = "90071992547409.93".into();
        t.fees = "0.00".into();
        t.cash_effect = t.gross.clone();
    }
    assert_eq!(
        lots::calculate(c).unwrap().realized_gain.unwrap().cents,
        "9007199254739753"
    );
    let mut c = context();
    if let investment_activity::Details::Sell(t) =
        &mut c.activity.receipts[0].batch.events[1].details
    {
        t.gross = "0.10".into();
        t.fees = "0.25".into();
        t.cash_effect = "-0.15".into();
    }
    assert_eq!(
        lots::calculate(c).unwrap().realized_gain.unwrap().cents,
        "-1255"
    );
    let mut c = context();
    c.receipt.batch.lots[1].basis = Some("0.00".into());
    c.receipt.batch.source_allocations[0].rows[0].basis = Some("0.00".into());
    assert_eq!(
        lots::calculate(c).unwrap().realized_gain.unwrap().cents,
        "1475"
    );
    let mut c = context();
    c.activity.receipts[0].batch.events.push(serde_json::from_value(serde_json::json!({"id":"unsupported","as_of":"2026-10-12","native_text":"Unmodeled split","details":{"kind":"unsupported","native_type":"split","raw":"unqualified"}})).unwrap());
    assert!(lots::calculate(c).unwrap().realized_gain.is_none());
    let mut c = context();
    c.activity.receipts[0].batch.end = "2026-10-20".into();
    assert!(lots::calculate(c).unwrap().realized_gain.is_none());
    let mut c = context();
    c.receipt.batch.lots[1].quantity = "2.500000001".into();
    assert!(lots::calculate(c).is_err());
    let mut c = context();
    c.receipt.batch.source_allocations[0].rows[0].quantity = "1.1".into();
    assert!(lots::calculate(c).is_err());
    let mut c = context();
    c.receipt.batch.source_allocations[0].rows[0].basis = Some("32.00".into());
    assert!(lots::calculate(c).is_err());
}

#[test]
fn malformed_review_order_and_duplicate_valuation_identity_reject() {
    let mut c = context();
    c.reviews.push(lots::Review {
        id: "ambiguous".into(),
        receipt_id: "1".into(),
        choice: lots::Choice {
            event: lots::EventRef {
                receipt_id: "1".into(),
                event_id: "sell-1".into(),
            },
            method: lots::Method::Fifo,
            rows: vec![],
        },
    });
    assert!(lots::calculate(c).is_err());
    let mut c = context();
    c.snapshots.push(c.snapshots[0].clone());
    assert!(lots::calculate(c).is_err());
}
