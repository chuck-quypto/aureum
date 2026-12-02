use aureum_core::{MoneyInput, accounts::*};

fn observation(id: &str, date: Option<&str>, nature: Nature, amount: &str) -> Observation {
    Observation {
        superseded: false,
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
    }
}

#[test]
fn dated_account_totals_count_each_valuation_once_and_expose_missing_coverage() {
    let mut accounts = Vec::new();
    for (id, nature, amount) in [
        ("1", Nature::Cash, "9007199254740993.01"),
        ("2", Nature::Investment, "2.02"),
        ("3", Nature::Credit, "3.03"),
        ("4", Nature::Loan, "4.04"),
        ("5", Nature::Property, "5.05"),
    ] {
        accounts.push(Account {
            id: id.into(),
            name: format!("Account {id}"),
            nature,
            observations: vec![observation(id, Some("2026-10-24"), nature, amount)],
            selected_observation_id: None,
        });
    }
    // An older balance and an undated balance are history, not extra assets.
    accounts[0].observations.push(observation(
        "10",
        Some("2026-01-01"),
        Nature::Cash,
        "999.00",
    ));
    accounts[0]
        .observations
        .push(observation("11", None, Nature::Cash, "888.00"));
    accounts.push(Account {
        id: "6".into(),
        name: "Unvalued".into(),
        nature: Nature::Cash,
        observations: vec![],
        selected_observation_id: None,
    });
    let result = summarize(accounts).unwrap();
    assert_eq!(result.assets.cents, "900719925474100008");
    assert_eq!(result.liabilities.cents, "-707");
    assert_eq!(result.net_worth.amount, "9007199254740993.01");
    assert_eq!(
        result.accounts[0].selected_observation_id.as_deref(),
        Some("1")
    );
    assert_eq!(result.accounts[0].observations.len(), 3);
    assert_eq!(result.missing_accounts, ["6"]);
}

#[test]
fn ambiguous_duplicate_accounts_are_rejected_and_signs_and_calendar_dates_are_explicit() {
    let account = || Account {
        id: "1".into(),
        name: "Credit".into(),
        nature: Nature::Credit,
        observations: vec![observation("1", None, Nature::Credit, "-10.01")],
        selected_observation_id: None,
    };
    assert!(summarize(vec![account(), account()]).is_err());
    let result = summarize(vec![account()]).unwrap();
    assert_eq!(result.assets.cents, "1001");
    assert_eq!(result.liabilities.cents, "0");
    assert_eq!(result.accounts[0].observations[0].as_of, None);
    assert!(
        normalize(
            Nature::Loan,
            MoneyInput {
                currency: "USD".into(),
                amount: "-92233720368547758.08".into()
            }
        )
        .is_err()
    );
    for date in [
        "2026-02-29",
        "1900-02-29",
        "0000-01-01",
        "2026-13-01",
        "2026-01-00",
        "2026-2-01",
        "2026-01-01T00:00:00Z",
        "é2026-01-",
    ] {
        assert!(validate_date(Some(date)).is_err(), "{date}");
    }
    for date in [None, Some("2000-02-29"), Some("2024-02-29")] {
        validate_date(date).unwrap();
    }
}

#[test]
fn aggregate_totals_stay_exact_above_one_account_range_and_ties_select_one_observation() {
    let account = |id: &str| Account {
        id: id.into(),
        name: "Large asset".into(),
        nature: Nature::Cash,
        observations: vec![
            observation("1", Some("2026-10-24"), Nature::Cash, "0"),
            observation(
                "2",
                Some("2026-10-24"),
                Nature::Cash,
                "92233720368547758.07",
            ),
        ],
        selected_observation_id: None,
    };
    let result = summarize(vec![account("1"), account("2")]).unwrap();
    assert_eq!(result.assets.cents, "18446744073709551614");
    assert_eq!(result.net_worth.amount, "184467440737095516.14");
    assert_eq!(
        result.accounts[0].selected_observation_id.as_deref(),
        Some("2")
    );
    assert!(result.missing_accounts.is_empty());
    let mut superseded = account("1");
    superseded.observations[1].superseded = true;
    assert_eq!(summarize(vec![superseded]).unwrap().net_worth.cents, "0");
    let mut removed = account("1");
    for o in &mut removed.observations {
        o.superseded = true;
    }
    let missing = summarize(vec![removed]).unwrap();
    assert_eq!(missing.missing_accounts, ["1"]);
    assert!(missing.accounts[0].selected_observation_id.is_none());
}
