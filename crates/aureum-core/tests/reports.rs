use aureum_core::{
    MoneyInput,
    accounts::{Account, Nature, Observation, ObservationKind, normalize},
    reports,
};

fn observation(id: &str, date: Option<&str>, nature: Nature, amount: &str) -> Observation {
    Observation {
        id: id.into(),
        as_of: date.map(str::to_owned),
        kind: ObservationKind::Manual,
        entered: aureum_core::roundtrip_usd(MoneyInput {
            currency: "USD".into(),
            amount: amount.into(),
        })
        .unwrap(),
        value: normalize(
            nature,
            MoneyInput {
                currency: "USD".into(),
                amount: amount.into(),
            },
        )
        .unwrap(),
        superseded: false,
    }
}
fn account(id: &str, nature: Nature, observations: Vec<Observation>) -> Account {
    Account {
        id: id.into(),
        name: format!("Synthetic {id}"),
        nature,
        observations,
        selected_observation_id: None,
    }
}

#[test]
fn dated_history_carries_each_account_once_and_keeps_unknown_dates_out_of_historical_totals() {
    let accounts = vec![
        account(
            "cash",
            Nature::Cash,
            vec![
                observation("1", Some("2026-10-01"), Nature::Cash, "100"),
                observation("2", Some("2026-10-31"), Nature::Cash, "181.02"),
            ],
        ),
        account(
            "card",
            Nature::Credit,
            vec![
                observation("3", Some("2026-10-01"), Nature::Credit, "50"),
                observation("4", Some("2026-10-31"), Nature::Credit, "65.50"),
            ],
        ),
        account(
            "investment",
            Nature::Investment,
            vec![observation(
                "5",
                Some("2026-10-05"),
                Nature::Investment,
                "1000",
            )],
        ),
        account(
            "undated",
            Nature::Property,
            vec![observation("6", None, Nature::Property, "2000")],
        ),
    ];
    let history = reports::history(&accounts).unwrap();
    assert_eq!(
        history
            .iter()
            .map(|h| (
                h.as_of.as_str(),
                h.assets.cents.as_str(),
                h.liabilities.cents.as_str(),
                h.net_worth.cents.as_str(),
                h.missing_accounts
            ))
            .collect::<Vec<_>>(),
        vec![
            ("2026-10-01", "10000", "-5000", "5000", 2),
            ("2026-10-05", "110000", "-5000", "105000", 1),
            ("2026-10-31", "118102", "-6550", "111552", 1),
        ]
    );
    assert_eq!(accounts[3].observations[0].as_of, None);
}

#[test]
fn reconciliation_compares_signed_posted_activity_only_with_complete_account_date_coverage() {
    let accounts = vec![
        account(
            "cash",
            Nature::Cash,
            vec![
                observation("open-cash", Some("2026-10-01"), Nature::Cash, "100"),
                observation("close-cash", Some("2026-10-31"), Nature::Cash, "181.02"),
            ],
        ),
        account(
            "card",
            Nature::Credit,
            vec![
                observation("open-card", Some("2026-10-01"), Nature::Credit, "50"),
                observation("close-card", Some("2026-10-31"), Nature::Credit, "65.50"),
            ],
        ),
    ];
    let activity = vec![
        reports::Activity {
            id: "income",
            account_id: "cash",
            as_of: Some("2026-10-02"),
            cents: "10001",
            pending: false,
        },
        reports::Activity {
            id: "purchase",
            account_id: "cash",
            as_of: Some("2026-10-03"),
            cents: "-1999",
            pending: false,
        },
        reports::Activity {
            id: "card-purchase",
            account_id: "card",
            as_of: Some("2026-10-04"),
            cents: "-2550",
            pending: false,
        },
        reports::Activity {
            id: "card-payment",
            account_id: "card",
            as_of: Some("2026-10-05"),
            cents: "1000",
            pending: false,
        },
    ];
    let coverage = vec![
        reports::Coverage {
            account_id: "cash",
            start: "2026-10-02",
            end: "2026-10-15",
            receipt_id: "r1",
        },
        reports::Coverage {
            account_id: "cash",
            start: "2026-10-16",
            end: "2026-10-31",
            receipt_id: "r2",
        },
        reports::Coverage {
            account_id: "card",
            start: "2026-10-01",
            end: "2026-10-31",
            receipt_id: "r3",
        },
    ];
    let result = reports::reconcile(&accounts, &activity, &coverage).unwrap();
    assert_eq!(result[0].known_activity.cents, "8002");
    assert_eq!(result[0].expected.as_ref().unwrap().cents, "18002");
    assert_eq!(result[0].difference.as_ref().unwrap().cents, "100");
    assert_eq!(result[0].receipt_ids, vec!["r1", "r2"]);
    assert_eq!(result[0].activity_ids, vec!["income", "purchase"]);
    assert_eq!(result[1].known_activity.cents, "-1550");
    assert_eq!(result[1].expected.as_ref().unwrap().cents, "-6550");
    assert_eq!(result[1].difference.as_ref().unwrap().cents, "0");
    assert_eq!(result[1].opening_id.as_deref(), Some("open-card"));
    assert_eq!(result[1].closing_id.as_deref(), Some("close-card"));
}

#[test]
fn gaps_pending_unknown_dates_and_unqualified_valuations_never_become_a_balanced_zero() {
    let mut accounts = vec![account(
        "cash",
        Nature::Cash,
        vec![
            observation("1", Some("2024-02-28"), Nature::Cash, "100"),
            observation("2", Some("2024-03-01"), Nature::Cash, "100"),
        ],
    )];
    let partial = [reports::Coverage {
        account_id: "cash",
        start: "2024-03-01",
        end: "2024-03-01",
        receipt_id: "partial",
    }];
    let missing = reports::reconcile(&accounts, &[], &partial).unwrap();
    assert_eq!(missing[0].reason, Some("INCOMPLETE_ACTIVITY_COVERAGE"));
    assert!(missing[0].difference.is_none());
    let covered = [reports::Coverage {
        account_id: "cash",
        start: "2024-02-29",
        end: "2024-03-01",
        receipt_id: "complete",
    }];
    let zero = reports::reconcile(&accounts, &[], &covered).unwrap();
    assert_eq!(zero[0].difference.as_ref().unwrap().cents, "0");
    for as_of in [None, Some("2024-02-29")] {
        let activity = [reports::Activity {
            id: "uncertain",
            account_id: "cash",
            as_of,
            cents: "-100",
            pending: true,
        }];
        let blocked = reports::reconcile(&accounts, &activity, &covered).unwrap();
        assert_eq!(blocked[0].reason, Some("UNDATED_OR_PENDING_ACTIVITY"));
        assert!(blocked[0].expected.is_none());
        assert_eq!(blocked[0].excluded_activity_ids, vec!["uncertain"]);
    }
    accounts[0].nature = Nature::Investment;
    assert_eq!(
        reports::reconcile(&accounts, &[], &covered).unwrap()[0].reason,
        Some("VALUATION_ACTIVITY_UNQUALIFIED")
    );
    accounts[0].observations.pop();
    assert_eq!(
        reports::reconcile(&accounts, &[], &covered).unwrap()[0].reason,
        Some("MISSING_DATED_BALANCES")
    );
}

#[test]
fn history_uses_last_same_date_revision_excludes_superseded_and_rejects_invalid_values() {
    let mut old = observation("retired", Some("2030-01-01"), Nature::Cash, "99");
    old.superseded = true;
    let mut accounts = vec![
        account(
            "cash",
            Nature::Cash,
            vec![
                observation("1", Some("2026-01-01"), Nature::Cash, "10"),
                observation("2", Some("2026-01-01"), Nature::Cash, "12.34"),
                old,
            ],
        ),
        account(
            "card",
            Nature::Credit,
            vec![observation("3", Some("2026-01-01"), Nature::Credit, "-2")],
        ),
    ];
    let result = reports::history(&accounts).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].assets.cents, "1434");
    assert_eq!(result[0].liabilities.cents, "0");
    accounts[0].observations[0].as_of = Some("2026-02-30".into());
    assert!(reports::history(&accounts).is_err());
    accounts[0].observations[0].as_of = None;
    accounts[0].observations[0].value.cents = "1".into();
    assert!(reports::history(&accounts).is_err());
}

#[test]
fn historical_subtotals_preserve_cents_beyond_javascript_number_precision() {
    let accounts = vec![
        account(
            "large",
            Nature::Cash,
            vec![observation(
                "1",
                Some("2026-01-01"),
                Nature::Cash,
                "9007199254740993.01",
            )],
        ),
        account(
            "cent",
            Nature::Investment,
            vec![observation(
                "2",
                Some("2026-01-01"),
                Nature::Investment,
                "0.01",
            )],
        ),
    ];
    assert_eq!(
        reports::history(&accounts).unwrap()[0].net_worth.cents,
        "900719925474099302"
    );
}

#[test]
fn coverage_respects_nonleap_century_and_year_boundaries() {
    for (start, end, complete) in [
        ("2023-02-28", "2023-03-01", true),
        ("1900-02-28", "1900-03-01", true),
        ("2000-02-28", "2000-03-01", false),
        ("2026-12-31", "2027-01-01", true),
    ] {
        let accounts = vec![account(
            "cash",
            Nature::Cash,
            vec![
                observation("open", Some(start), Nature::Cash, "1"),
                observation("close", Some(end), Nature::Cash, "1"),
            ],
        )];
        let coverage = [reports::Coverage {
            account_id: "cash",
            start: end,
            end,
            receipt_id: "one-day",
        }];
        let result = reports::reconcile(&accounts, &[], &coverage).unwrap();
        assert_eq!(result[0].difference.is_some(), complete, "{start}");
    }
}
