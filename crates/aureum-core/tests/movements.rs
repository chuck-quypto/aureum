use aureum_core::{
    accounts::Nature,
    movements::{AccountScope, Activity, Context, Kind, MovementChange, MovementReview, evaluate},
};
fn activity(id: &str, account: &str, amount: &str) -> Activity {
    Activity {
        record_id: id.into(),
        source_key: ["synthetic".into(), account.into(), id.into()],
        account_id: account.into(),
        amount: amount.into(),
        active: true,
        posted: true,
    }
}
fn context() -> Context {
    Context {
        investment_links: vec![],
        accounts: vec![
            AccountScope {
                id: "cash".into(),
                nature: Nature::Cash,
            },
            AccountScope {
                id: "fund".into(),
                nature: Nature::Investment,
            },
            AccountScope {
                id: "card".into(),
                nature: Nature::Credit,
            },
        ],
        activities: vec![
            activity("out", "cash", "-100"),
            activity("in", "fund", "100"),
            activity("payment", "cash", "-50"),
            activity("debt", "card", "50"),
            activity("purchase", "cash", "-12.34"),
            activity("refund", "cash", "2.34"),
            activity("ambiguous", "cash", "100"),
        ],
        reviews: vec![
            MovementReview {
                id: "1".into(),
                kind: Kind::Transfer,
                record_id: "out".into(),
                other_record_id: Some("in".into()),
                voided: false,
            },
            MovementReview {
                id: "2".into(),
                kind: Kind::CardPayment,
                record_id: "payment".into(),
                other_record_id: Some("debt".into()),
                voided: false,
            },
            MovementReview {
                id: "3".into(),
                kind: Kind::Refund,
                record_id: "refund".into(),
                other_record_id: Some("purchase".into()),
                voided: false,
            },
        ],
        scope: None,
    }
}
#[test]
fn household_neutrality_refunds_and_portfolio_external_flows_have_independent_exact_results() {
    assert_eq!(
        aureum_core::imports::parse(include_str!(
            "../../../fixtures/import-household-movements.json"
        ))
        .unwrap()
        .rows
        .len(),
        8
    );
    let report = evaluate(context(), None).unwrap().report;
    assert_eq!(report.provisional_income.cents, "10000");
    assert_eq!(report.gross_spending.cents, "1234");
    assert_eq!(report.refunds.cents, "234");
    assert_eq!(report.net_spending.cents, "1000");
    assert_eq!(report.external_flow.cents, "0");
    assert_eq!(report.known_net.cents, "9000");
    assert!(report.review_required.is_empty());
    assert_eq!(report.lines.len(), 7);
    let mut selected = context();
    selected.scope = Some(vec!["fund".into()]);
    let report = evaluate(selected, None).unwrap().report;
    assert_eq!(report.external_flow.cents, "10000");
    assert_eq!(report.provisional_income.cents, "0");
    assert_eq!(report.gross_spending.cents, "0");
    assert_eq!(report.known_net.cents, "10000");
    assert_eq!(report.lines[0].treatment, "external_flow");
    let mut cash = context();
    cash.scope = Some(vec!["cash".into()]);
    let report = evaluate(cash, None).unwrap().report;
    assert_eq!(report.external_flow.cents, "-15000");
    assert_eq!(report.known_net.cents, "-6000");
    let mut unlinked = context();
    unlinked.activities.push(activity("unlinked", "cash", "3"));
    let value = evaluate(
        unlinked,
        Some(MovementChange::Create {
            kind: Kind::Refund,
            record_id: "unlinked".into(),
            other_record_id: None,
        }),
    )
    .unwrap();
    assert_eq!(value.report.refunds.cents, "534");
    assert_eq!(value.report.provisional_income.cents, "10000");
    assert_eq!(value.reviews.len(), 4);
}
#[test]
fn mismatched_duplicate_pending_card_and_excess_refund_links_are_rejected() {
    let new = |kind, record: &str, other: Option<&str>| {
        Some(MovementChange::Create {
            kind,
            record_id: record.into(),
            other_record_id: other.map(str::to_owned),
        })
    };
    assert!(evaluate(context(), new(Kind::Transfer, "out", Some("in"))).is_err());
    let mut wrong = context();
    wrong.reviews.clear();
    wrong.activities[1].amount = "99.99".into();
    assert!(evaluate(wrong, new(Kind::Transfer, "out", Some("in"))).is_err());
    let mut card = context();
    card.reviews.clear();
    assert!(evaluate(card, new(Kind::CardPayment, "out", Some("in"))).is_err());
    let mut pending = context();
    pending.reviews.clear();
    pending.activities[0].posted = false;
    assert!(evaluate(pending, new(Kind::Transfer, "out", Some("in"))).is_err());
    let mut excess = context();
    excess.activities.push(activity("extra", "cash", "11.00"));
    assert_eq!(
        evaluate(excess, new(Kind::Refund, "extra", Some("purchase"))).err(),
        Some("REFUND_EXCEEDS_ORIGINAL")
    );
    let mut cross = context();
    cross.reviews.clear();
    cross.activities[5].account_id = "fund".into();
    assert!(evaluate(cross, new(Kind::Refund, "refund", Some("purchase"))).is_err());
    let mut scope = context();
    scope.scope = Some(vec![]);
    assert!(evaluate(scope, None).is_err());
    let mut duplicate = context();
    let mut pending = activity("next", "cash", "-100");
    pending.posted = false;
    pending.source_key = duplicate.activities[0].source_key.clone();
    duplicate.activities.push(pending);
    assert!(evaluate(duplicate, None).is_err());
}
#[test]
fn corrections_hold_current_endpoints_until_explicit_void_without_erasing_history() {
    let mut revised = context();
    revised.activities[0].active = false;
    let mut row = activity("out-2", "cash", "-101");
    row.source_key = revised.activities[0].source_key.clone();
    revised.activities.push(row);
    let held = evaluate(revised.clone(), None).unwrap();
    assert_eq!(held.report.review_required, ["in", "out-2"]);
    assert_eq!(held.report.known_net.cents, "9000");
    assert_eq!(held.report.reviews[0].state, "source_review_required");
    assert!(
        evaluate(
            revised.clone(),
            Some(MovementChange::Create {
                kind: Kind::Transfer,
                record_id: "out-2".into(),
                other_record_id: Some("in".into())
            })
        )
        .is_err()
    );
    let cleared = evaluate(revised, Some(MovementChange::Void { id: "1".into() })).unwrap();
    assert!(cleared.reviews[0].voided);
    assert_eq!(cleared.reviews[0].record_id, "out");
    assert_eq!(cleared.reviews.len(), 3);
    assert_eq!(cleared.report.review_required, ["in"]);
    assert_eq!(cleared.report.known_net.cents, "-1100");
    assert_eq!(
        cleared
            .report
            .lines
            .iter()
            .find(|l| l.record_id == "in")
            .unwrap()
            .treatment,
        "investment_review_required"
    );
    let mut refunded = context();
    refunded.activities[4].active = false;
    let mut smaller = activity("purchase-2", "cash", "-1.00");
    smaller.source_key = refunded.activities[4].source_key.clone();
    refunded.activities.push(smaller);
    let held = evaluate(refunded.clone(), None).unwrap();
    assert_eq!(held.report.review_required, ["purchase-2", "refund"]);
    assert_eq!(held.report.refunds.cents, "0");
    let voided = evaluate(refunded, Some(MovementChange::Void { id: "3".into() })).unwrap();
    assert!(voided.reviews[2].voided);
}
