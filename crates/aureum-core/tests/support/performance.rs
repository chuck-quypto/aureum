use aureum_core::{investment_activity as activity, movements, performance::*};

pub fn context() -> Context {
    let events =
        activity::parse(include_str!("../../../../fixtures/investment-events.json")).unwrap();
    let values = [
        ("1", "fund", "-31.00", "2026-10-06"),
        ("2", "fund", "14.75", "2026-10-07"),
        ("3", "fund", "1.90", "2026-10-08"),
        ("4", "fund", "-0.50", "2026-10-10"),
        ("5", "fund", "101.00", "2026-10-05"),
        ("6", "bank", "-101.00", "2026-10-05"),
    ];
    Context {
        activity: activity::Context {
            start: "2026-10-01".into(),
            end: "2026-10-31".into(),
            state: activity::State {
                receipts: vec![activity::Receipt {
                    id: "1".into(),
                    account_id: "fund".into(),
                    authoritative: true,
                    batch: events,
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
                .map(|(i, (event, record))| activity::LinkReview {
                    id: (i + 1).to_string(),
                    receipt_id: "1".into(),
                    event_id: event.into(),
                    record_id: Some(record.into()),
                })
                .collect(),
            },
            cash: movements::Context {
                accounts: vec![
                    movements::AccountScope {
                        id: "fund".into(),
                        nature: aureum_core::accounts::Nature::Investment,
                    },
                    movements::AccountScope {
                        id: "bank".into(),
                        nature: aureum_core::accounts::Nature::Cash,
                    },
                ],
                activities: values
                    .iter()
                    .map(|(id, account, amount, _)| movements::Activity {
                        record_id: (*id).into(),
                        source_key: ["synthetic".into(), (*account).into(), (*id).into()],
                        account_id: (*account).into(),
                        amount: (*amount).into(),
                        active: true,
                        posted: true,
                    })
                    .collect(),
                reviews: vec![movements::MovementReview {
                    id: "1".into(),
                    kind: movements::Kind::Transfer,
                    record_id: "6".into(),
                    other_record_id: Some("5".into()),
                    voided: false,
                }],
                scope: Some(vec!["fund".into()]),
                investment_links: vec![],
            },
            dates: values
                .iter()
                .map(|(id, _, _, date)| activity::CashDate {
                    record_id: (*id).into(),
                    as_of: Some((*date).into()),
                })
                .collect(),
        },
        evidence: parse(include_str!(
            "../../../../fixtures/time-weighted-return.json"
        ))
        .unwrap(),
        lots: Default::default(),
        actions: Default::default(),
    }
}
