use aureum_core::investment_activity::*;
#[test]
fn exact_events_keep_supplied_settlement_and_reinvestment_cash_without_float_conversion() {
    let payload = include_str!("../../../fixtures/investment-events.json");
    let b = parse(payload).unwrap();
    assert_eq!(b.events.len(), 6);
    let buy = amounts(&b.events[0]).unwrap();
    assert_eq!(buy.cash.unwrap().cents, "-3100");
    assert_eq!(buy.fees.unwrap().cents, "14");
    assert!(!buy.external);
    let sell = amounts(&b.events[1]).unwrap();
    assert_eq!(sell.cash.unwrap().cents, "1475");
    let dividend = amounts(&b.events[2]).unwrap();
    assert_eq!(dividend.income.unwrap().cents, "200");
    assert_eq!(dividend.cash.unwrap().cents, "190");
    let reinvestment = amounts(&b.events[3]).unwrap();
    assert_eq!(reinvestment.cash.unwrap().cents, "0");
    assert_eq!(reinvestment.income.unwrap().cents, "100");
    assert!(!reinvestment.external);
    assert!(amounts(&b.events[5]).unwrap().external);
    let mut bad: serde_json::Value = serde_json::from_str(payload).unwrap();
    bad["events"][0]["details"]["cash_effect"] = "-30.99".into();
    assert!(parse(&bad.to_string()).is_err());
    bad["events"][0]["details"]["cash_effect"] = "-31.00".into();
    bad["events"][0]["details"]["quantity"] = "0.000000001".into();
    assert!(parse(&bad.to_string()).is_err());
}

fn context() -> Context {
    use aureum_core::{
        accounts::Nature,
        movements::{self, AccountScope, Kind, MovementReview},
    };
    let batch = parse(include_str!("../../../fixtures/investment-events.json")).unwrap();
    let activities = [
        ("1", "fund", "-31.00"),
        ("2", "fund", "14.75"),
        ("3", "fund", "1.90"),
        ("4", "fund", "-0.50"),
        ("5", "fund", "101.00"),
        ("6", "bank", "-101.00"),
    ]
    .into_iter()
    .map(|(id, account, amount)| movements::Activity {
        record_id: id.into(),
        source_key: ["synthetic-cash".into(), account.into(), id.into()],
        account_id: account.into(),
        amount: amount.into(),
        active: true,
        posted: true,
    })
    .collect();
    Context {
        start: "2026-10-01".into(),
        end: "2026-10-31".into(),
        state: State {
            receipts: vec![Receipt {
                id: "1".into(),
                account_id: "fund".into(),
                authoritative: true,
                batch,
            }],
            links: [
                ("buy-1", "1"),
                ("sell-1", "2"),
                ("dividend-1", "3"),
                ("fee-1", "4"),
                ("transfer-1", "5"),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, (event, record))| LinkReview {
                id: (i + 1).to_string(),
                receipt_id: "1".into(),
                event_id: event.into(),
                record_id: Some(record.into()),
            })
            .collect(),
        },
        cash: movements::Context {
            accounts: vec![
                AccountScope {
                    id: "fund".into(),
                    nature: Nature::Investment,
                },
                AccountScope {
                    id: "bank".into(),
                    nature: Nature::Cash,
                },
            ],
            activities,
            reviews: vec![MovementReview {
                id: "1".into(),
                kind: Kind::Transfer,
                record_id: "6".into(),
                other_record_id: Some("5".into()),
                voided: false,
            }],
            scope: Some(vec!["fund".into()]),
            investment_links: vec![],
        },
        dates: [
            ("1", "2026-10-06"),
            ("2", "2026-10-07"),
            ("3", "2026-10-08"),
            ("4", "2026-10-10"),
            ("5", "2026-10-05"),
            ("6", "2026-10-05"),
        ]
        .into_iter()
        .map(|(id, date)| CashDate {
            record_id: id.into(),
            as_of: Some(date.into()),
        })
        .collect(),
    }
}
#[test]
fn reviewed_event_cash_reconciles_by_scope_without_becoming_consumption_and_holds_revisions() {
    use aureum_core::{budgets, movements};
    let c = context();
    let r = calculate(c.clone()).unwrap();
    assert!(r.available);
    assert_eq!(r.known_cash.cents, "8615");
    assert_eq!(r.known_fees.cents, "99");
    assert_eq!(r.known_investment_income.cents, "300");
    assert_eq!(r.external_flow.as_ref().unwrap().cents, "10100");
    assert_eq!(r.linked_cash_external.as_ref().unwrap().cents, "10100");
    assert_eq!(r.difference.as_ref().unwrap().cents, "0");
    let mut household = c.clone();
    household.cash.scope = None;
    assert_eq!(
        calculate(household).unwrap().external_flow.unwrap().cents,
        "0"
    );
    let mut cash = c.cash.clone();
    cash.scope = None;
    cash.investment_links = cash_links(&c.state).unwrap();
    let result = movements::evaluate(cash.clone(), None).unwrap().report;
    assert_eq!(result.provisional_income.cents, "0");
    assert_eq!(result.gross_spending.cents, "0");
    assert_eq!(result.external_flow.cents, "0");
    assert_eq!(
        result
            .lines
            .iter()
            .filter(|l| l.treatment == "investment_activity")
            .count(),
        4
    );
    let budget = budgets::calculate(budgets::Context {
        month: "2026-10".into(),
        accounts: cash.accounts,
        activities: cash
            .activities
            .into_iter()
            .map(|a| budgets::Activity {
                record_id: a.record_id,
                source_key: a.source_key,
                account_id: a.account_id,
                amount: a.amount,
                active: a.active,
                posted: a.posted,
                posted_date: None,
                effective_date: Some("2026-10-06".into()),
                category_id: None,
                category_review_required: false,
            })
            .collect(),
        categories: vec![],
        splits: vec![],
        movements: cash.reviews,
        allocations: vec![],
        coverage: ["fund", "bank"]
            .into_iter()
            .map(|id| budgets::Coverage {
                account_id: id.into(),
                start: "2026-10-01".into(),
                end: "2026-10-31".into(),
                receipt_id: "1".into(),
            })
            .collect(),
        investment_links: cash.investment_links,
    })
    .unwrap();
    assert!(budget.available);
    assert_eq!(budget.actual.cents, "0");
    assert_eq!(budget.income.cents, "0");
    let mut stale = c;
    stale.cash.activities[0].active = false;
    let mut next = stale.cash.activities[0].clone();
    next.record_id = "7".into();
    next.active = true;
    next.amount = "-32".into();
    stale.cash.activities.push(next);
    stale.dates.push(CashDate {
        record_id: "7".into(),
        as_of: Some("2026-10-06".into()),
    });
    let r = calculate(stale.clone()).unwrap();
    assert!(!r.available);
    assert!(r.external_flow.is_none());
    stale.cash.investment_links = cash_links(&stale.state).unwrap();
    assert_eq!(
        movements::evaluate(stale.cash, None)
            .unwrap()
            .report
            .review_required,
        ["7"]
    );
}

#[test]
fn unreviewed_investment_cash_is_held_instead_of_inventing_income_or_consumption() {
    let mut c = context();
    c.state.links.clear();
    let r = calculate(c.clone()).unwrap();
    assert!(!r.available);
    assert!(r.external_flow.is_none());
    c.cash.scope = None;
    let r = aureum_core::movements::evaluate(c.cash, None)
        .unwrap()
        .report;
    assert_eq!(r.review_required, ["1", "2", "3", "4"]);
    assert_eq!(r.provisional_income.cents, "0");
    assert_eq!(r.gross_spending.cents, "0");
    assert_eq!(
        r.lines
            .iter()
            .filter(|l| l.treatment == "investment_review_required")
            .count(),
        4
    );
}

#[test]
fn unsupported_incomplete_dates_scope_and_conflicting_cash_links_block_metrics() {
    let mut c = context();
    c.state.receipts[0].batch.events.push(Event {
        id: "unsupported-1".into(),
        as_of: "2026-10-11".into(),
        native_text: "Synthetic corporate action with unavailable basis".into(),
        details: Details::Unsupported {
            native_type: "spin_off".into(),
            raw: "{\"ratio\":\"1:3\"}".into(),
        },
    });
    let r = calculate(c).unwrap();
    assert!(!r.available);
    assert!(r.external_flow.is_none());
    assert_eq!(r.known_cash.cents, "8615");
    assert!(r.lines.last().unwrap().amounts.cash.is_none());
    let mut c = context();
    c.end = "2026-11-01".into();
    assert!(!calculate(c).unwrap().available);
    let mut c = context();
    c.cash.scope = Some(vec![]);
    assert!(calculate(c).is_err());
    let mut c = context();
    c.dates[0].as_of = None;
    assert!(!calculate(c).unwrap().available);
    let mut c = context();
    c.cash.reviews[0].voided = true;
    assert!(!calculate(c).unwrap().available);
    let mut c = context();
    c.state.links.push(LinkReview {
        id: "6".into(),
        receipt_id: "1".into(),
        event_id: "buy-1".into(),
        record_id: None,
    });
    assert!(!calculate(c).unwrap().available);
    let mut c = context();
    c.cash.investment_links = cash_links(&c.state).unwrap();
    c.cash.activities.push(aureum_core::movements::Activity {
        record_id: "9".into(),
        source_key: ["synthetic-cash".into(), "bank".into(), "buy-peer".into()],
        account_id: "bank".into(),
        amount: "31.00".into(),
        active: true,
        posted: true,
    });
    assert_eq!(
        aureum_core::movements::evaluate(
            c.cash,
            Some(aureum_core::movements::MovementChange::Create {
                kind: aureum_core::movements::Kind::Transfer,
                record_id: "1".into(),
                other_record_id: Some("9".into())
            })
        )
        .err(),
        Some("MOVEMENT_ALREADY_LINKED")
    );
    let payload = include_str!("../../../fixtures/investment-events.json");
    let mut b = parse(payload).unwrap();
    b.complete = false;
    assert!(validate(&b).is_err());
    b.complete = true;
    b.source_namespace = "chatgpt-finance".into();
    assert!(validate(&b).is_err());
    let mut b = parse(payload).unwrap();
    b.events[0].as_of = "2026-11-01".into();
    assert!(validate(&b).is_err());
    let mut b = parse(payload).unwrap();
    b.events.push(b.events[0].clone());
    assert!(validate(&b).is_err());
    let mut b = parse(payload).unwrap();
    if let Details::Buy(t) = &mut b.events[0].details {
        t.gross = "90071992547409.93".into();
        t.fees = "0.00".into();
        t.cash_effect = "-90071992547409.93".into();
    }
    validate(&b).unwrap();
    assert_eq!(
        amounts(&b.events[0]).unwrap().cash.unwrap().cents,
        "-9007199254740993"
    );
}
