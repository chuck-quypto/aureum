use aureum_core::{
    Cents,
    ingest::{finance, ofx, simplefin},
};
use aureum_vault::{HoldingInput, TransactionFilter, TransactionUpdate, Vault};
use serde_json::{Value, json};

const JAN_31: &str = "2026-01-31";
const STATEMENT: &str = include_str!("../../aureum-core/tests/fixtures/brokerage-statement.xml");

fn vault() -> (tempfile::TempDir, Vault) {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(&dir.path().join("vault"), "synthetic passphrase").unwrap();
    (dir, vault)
}

fn reply(value: &Value, date: &str) -> simplefin::AccountResponse {
    simplefin::parse_account_response(&value.to_string(), date).unwrap()
}

#[test]
fn backfill_only_checking_relinks_its_legacy_account_despite_a_connection_failure() {
    let (_dir, mut vault) = vault();
    let mut checking = json!({"id":"C","name":"Checking","org":{"name":"Bank"},
        "balance":"100.00","balance-date":1769817600,
        "transactions":[{"id":"T1","posted":1769817600,"amount":"5.00"}]});
    let legacy = reply(&json!({"accounts":[checking]}), JAN_31);
    vault.import_simplefin(&legacy).unwrap();
    let original = vault.accounts().unwrap().pop().unwrap();

    let savings = json!({"conn_id":"X","id":"S","name":"Savings"});
    let recent = reply(
        &json!({"accounts":[savings],"connections":[
            {"conn_id":"X","org_name":"Bank"},{"conn_id":"Y","org_name":"Other Bank"}
        ]}),
        JAN_31,
    );
    checking.as_object_mut().unwrap().remove("org");
    checking["conn_id"] = "X".into();
    checking["balance"] = "125.00".into();
    checking["transactions"][0]["amount"] = "6.00".into();
    let backfill = |body: &Value| {
        simplefin::parse_account_response_with_prior(&body.to_string(), JAN_31, Some(&recent))
            .unwrap()
    };
    let mut body = json!({"accounts":[savings, checking],
        "errlist":[{"conn_id":"Y","msg":"Connection unavailable"}]});
    // The reply's only claim to "C" is connection X, so the link moves at once.
    let partial = vault.import_simplefin(&backfill(&body)).unwrap();
    assert_eq!(partial.new_accounts, ["Savings"]);
    assert!(partial.deferred_accounts.is_empty());
    let updated = vault.account(original.id).unwrap();
    assert_eq!(updated.name, original.name);
    assert_eq!(updated.balance, Some(Cents(12_500)));
    assert_eq!(updated.transaction_count, 1);

    for errors in [
        json!([{"conn_id":"X","msg":"Connection incomplete"}]),
        json!([]),
    ] {
        body["errlist"] = errors;
        let again = vault.import_simplefin(&backfill(&body)).unwrap();
        assert!(again.new_accounts.is_empty());
        assert_eq!(vault.accounts().unwrap().len(), 2);
        assert_eq!(vault.account(original.id).unwrap().transaction_count, 1);
    }

    body["connections"] = json!([{"conn_id":"X","org_name":"Renamed Bank"}]);
    assert_eq!(
        backfill(&body).batch.accounts[1].institution.as_deref(),
        Some("Renamed Bank")
    );
}

#[test]
fn malformed_history_keeps_the_checkpoint_eligible_for_retry_and_the_merged_pending_note() {
    let (_dir, mut vault) = vault();
    let mut pending = json!({"id":"P","posted":0,"transacted_at":1769817600,"amount":"-8.00"});
    let initial = reply(
        &json!({"accounts":[{"id":"A","transactions":[pending]}]}),
        JAN_31,
    );
    vault.import_simplefin(&initial).unwrap();
    let row = vault
        .transactions(&TransactionFilter::default())
        .unwrap()
        .rows
        .pop()
        .unwrap();
    vault
        .update_transaction(
            row.id,
            TransactionUpdate {
                note: Some("Receipt saved".into()),
                ..Default::default()
            },
        )
        .unwrap();
    vault.link_source("simplefin", "B", row.account_id).unwrap();
    let mut body = json!({"accounts":[{"id":"A","transactions":{}},{"id":"B","transactions":[
        {"id":"first","posted":1769731200,"amount":"5.00"},
        {"id":"last","posted":1769904000,"amount":"6.00"}
    ]}]});
    for invalid in [json!({}), Value::Null] {
        body["accounts"][0]["transactions"] = invalid;
        let partial = reply(&body, "2026-02-15");
        let imported = vault.import_simplefin(&partial).unwrap();
        assert_eq!(imported.pending_replaced, 0);
        assert!(!partial.confirms_unlinked("A"));
        assert!(!partial.complete_accounts.contains("A"));
        assert!(partial.complete_accounts.contains("B"));
        let rows = vault
            .transactions(&TransactionFilter::default())
            .unwrap()
            .rows;
        assert_eq!(rows.len(), 3);
        assert!(
            rows.iter()
                .any(|t| t.id == row.id && t.pending && t.note.as_deref() == Some("Receipt saved"))
        );
    }

    pending["posted"] = 1769817600.into();
    body["accounts"][0]["transactions"] = json!([pending]);
    let retry = reply(&body, "2026-02-16");
    assert!(retry.complete_accounts.contains("A"));
    assert_eq!(vault.import_simplefin(&retry).unwrap().updated, 1);
    assert!(
        vault
            .transactions(&TransactionFilter::default())
            .unwrap()
            .rows
            .iter()
            .any(|t| t.id == row.id && !t.pending && t.note.as_deref() == Some("Receipt saved"))
    );
}

#[test]
fn a_failed_or_malformed_holdings_alias_preserves_the_whole_snapshot() {
    let (_dir, mut vault) = vault();
    let original = json!({"id":"A","name":"Brokerage","holdings":[
        {"symbol":"VTI","market_value":"100.00","cost_basis":"80.00"},
        {"symbol":"BND","market_value":"50.00","cost_basis":"45.00"}]});
    vault
        .import_simplefin(&reply(&json!({"accounts":[original]}), JAN_31))
        .unwrap();
    let id = vault.accounts().unwrap()[0].id;
    let positions = vault.investments().unwrap().holdings;
    let mut partial = json!({"id":"A","holdings":[{"symbol":"VTI","market_value":"75.00"}],
        "transactions":[{"id":"T1","posted":1769817600,"amount":"-1.23"}]});
    let failed =
        json!({"accounts":[partial], "errlist":[{"account_id":"A","msg":"Partial account"}]});
    let result = vault.import_simplefin(&reply(&failed, JAN_31)).unwrap();
    assert_eq!((result.added, result.holdings), (1, 0));
    assert_eq!(vault.investments().unwrap().holdings, positions);
    assert_eq!(vault.account(id).unwrap().balance, Some(Cents(15_000)));

    vault.link_source("simplefin", "B", id).unwrap();
    let sibling = json!({"id":"B","holdings":[{"symbol":"BND","market_value":"30.00"}]});
    for unreadable in [
        json!([{"symbol":"VTI","market_value":"?"}]),
        json!([{"symbol":"VTI","market_value":"75.00","shares":"unknown"}]),
        json!([{"symbol":"VTI","market_value":"75.00","price":"unknown"}]),
        json!({}),
        Value::Null,
    ] {
        partial["holdings"] = unreadable;
        partial["balance"] = "149.00".into();
        partial["balance-date"] = 1769817600.into();
        let body = json!({"accounts":[sibling,partial]});
        let result = vault.import_simplefin(&reply(&body, JAN_31)).unwrap();
        assert_eq!((result.balances, result.holdings), (1, 0));
        assert_eq!(vault.account(id).unwrap().balance, Some(Cents(14_900)));
        assert_eq!(vault.investments().unwrap().holdings, positions);
    }
    let missing =
        json!({"accounts":[sibling],"errlist":[{"account_id":"A","msg":"Missing account"}]});
    assert_eq!(
        vault
            .import_simplefin(&reply(&missing, JAN_31))
            .unwrap()
            .holdings,
        0
    );
    assert_eq!(vault.investments().unwrap().holdings, positions);

    partial["holdings"] = json!([{"symbol":"VTI","market_value":"110.00"}]);
    let retry = json!({"accounts":[partial,sibling]});
    vault.import_simplefin(&reply(&retry, JAN_31)).unwrap();
    assert!(
        vault
            .investments()
            .unwrap()
            .holdings
            .iter()
            .any(|h| h.symbol == "BND" && h.value == Cents(3_000))
    );
}

#[test]
fn ofx_investments_use_the_whole_statement_and_preserve_it_on_a_partial_reimport() {
    let (_dir, mut vault) = vault();
    let batch = ofx::parse_ofx(STATEMENT, None).unwrap();
    vault.import(&batch).unwrap();
    let id = vault.accounts().unwrap()[0].id;
    let summary = vault.investments().unwrap();
    assert_eq!(summary.total_value, Cents(253_698));
    assert_eq!(summary.holdings.len(), 2);
    assert!(summary.holdings.iter().all(|h| h.as_of == JAN_31));
    assert_eq!(vault.account(id).unwrap().balance, Some(Cents(253_698)));
    vault
        .set_cost_basis(id, "VTI", "10.12345679", Cents(210_000))
        .unwrap();
    let original = vault.investments().unwrap();

    let partial = STATEMENT
        .replace(">2531.98<", ">invalid<")
        .replace(">12.34<", ">10.50<");
    let summary = vault
        .import(&ofx::parse_ofx(&partial, None).unwrap())
        .unwrap();
    assert_eq!((summary.updated, summary.holdings), (1, 0));
    assert_eq!(vault.investments().unwrap(), original);
    assert_eq!(vault.account(id).unwrap().balance, Some(Cents(253_698)));
}

#[test]
fn finance_dates_positions_together_and_defers_only_incomplete_snapshots() {
    let (_dir, mut vault) = vault();
    let parse =
        |doc: &Value| finance::parse_conversations(&[&doc.to_string()], "2026-02-10").unwrap();
    let mut page = json!({"as_of":JAN_31, "holdings":[
        {"account_id":"broker","symbol":"VTI","quantity":"1","value":"100.00","cost_basis":"80.00",
         "institution_price_as_of":"2026-01-30"},
        {"account_id":"broker","symbol":"BND","quantity":"1","value":"5.00","price_as_of":"2026-01-29"},
        {"account_id":"ira","symbol":"VXUS","quantity":"2","value":"50.00"}]});
    vault.import(&parse(&page)).unwrap();
    let before = vault.investments().unwrap();
    assert_eq!(before.total_value, Cents(15_500));
    assert!(before.holdings.iter().all(|h| h.as_of == JAN_31));

    let mut unfinished = page.clone();
    unfinished["next_cursor"] = json!("more-holdings");
    assert_eq!(vault.import(&parse(&unfinished)).unwrap().holdings, 0);
    assert_eq!(vault.investments().unwrap(), before);

    page["holdings"][0]["value"] = json!("unknown");
    page["holdings"][1]["value"] = json!("1.00");
    page["holdings"][2]["value"] = json!("60.00");
    page["transactions"] = json!([{"account_id":"broker","id":"T1","date":JAN_31,"amount":"2.00"}]);
    let result = vault.import(&parse(&page)).unwrap();
    assert_eq!((result.holdings, result.added), (1, 1));
    let after = vault.investments().unwrap();
    assert_eq!(after.total_value, Cents(16_500));
    for h in before.holdings.iter().filter(|h| h.symbol != "VXUS") {
        assert!(after.holdings.contains(h));
        assert_eq!(
            vault.account(h.account_id).unwrap().balance,
            Some(Cents(10_500))
        );
    }

    // With no account on the bad row, either account in this result could be partial.
    page["holdings"][0]
        .as_object_mut()
        .unwrap()
        .remove("account_id");
    assert_eq!(vault.import(&parse(&page)).unwrap().holdings, 0);
    assert_eq!(vault.investments().unwrap(), after);
    let separate_pages = json!([
        {"as_of":JAN_31,"holdings":[{"symbol":"VTI","quantity":"?"}]},
        {"as_of":JAN_31,"holdings":[{"account_id":"broker","symbol":"BND","quantity":"1","value":"1.00"}]}
    ]);
    assert_eq!(vault.import(&parse(&separate_pages)).unwrap().holdings, 0);
    assert_eq!(vault.investments().unwrap(), after);
}

#[test]
fn a_complete_later_statement_preserves_the_derived_balance_of_a_partial_earlier_one() {
    let (_dir, mut vault) = vault();
    let parse = |doc: &Value| finance::parse_conversations(&[&doc.to_string()], JAN_31).unwrap();
    let mut statement = json!({"as_of":JAN_31,"holdings":[
        {"account_id":"A","symbol":"VTI","quantity":"1","value":"80.00"}]});
    vault.import(&parse(&statement)).unwrap();
    let id = vault.accounts().unwrap()[0].id;
    let mut next = statement.clone();
    next["as_of"] = json!("2026-02-01");
    statement["holdings"][0]["value"] = json!("?");
    let statements = json!([statement, next, {"accounts":[{"account_id":"A",
        "balances":{"current":"90.00","as_of":"2026-01-30"}}]}]);
    let summary = vault.import(&parse(&statements)).unwrap();
    assert_eq!((summary.balances, summary.holdings), (1, 1));
    assert!(
        vault
            .balances(id)
            .unwrap()
            .iter()
            .any(|b| b.as_of == JAN_31 && b.balance == Cents(8_000))
    );

    statement["holdings"][0]["value"] = json!("85.00");
    statement["accounts"] =
        json!([{"account_id":"A","balances":{"current":"92.00","as_of":"2026-02-01"}}]);
    vault.import(&parse(&statement)).unwrap();
    assert!(
        vault
            .balances(id)
            .unwrap()
            .iter()
            .any(|b| b.as_of == JAN_31 && b.balance == Cents(8_500))
    );
    assert_eq!(vault.account(id).unwrap().balance, Some(Cents(9_200)));
}

#[test]
fn confirmed_empty_holdings_survive_reopen_and_backfill_while_omissions_preserve_positions() {
    let (dir, mut vault) = vault();
    let invested = json!({"id":"broker","name":"Brokerage","holdings":[
        {"symbol":"VTI","market_value":"100000.00","cost_basis":"80000.00"}]});
    let import = |v: &mut Vault, account: &Value, date: &str| {
        v.import_simplefin(&reply(&json!({"accounts":[account]}), date))
            .unwrap()
    };
    import(&mut vault, &invested, JAN_31);
    let id = vault.accounts().unwrap()[0].id;
    let original = vault.investments().unwrap();
    let mut liquidated = json!({"id":"broker","balance":"0.00","balance-date":1769904000});
    import(&mut vault, &liquidated, "2026-02-01");
    assert_eq!(vault.investments().unwrap(), original);
    liquidated["holdings"] = json!([]);
    let failed =
        json!({"accounts":[liquidated],"errlist":[{"account_id":"broker","msg":"Unavailable"}]});
    vault
        .import_simplefin(&reply(&failed, "2026-02-01"))
        .unwrap();
    assert_eq!(vault.investments().unwrap(), original);

    import(&mut vault, &liquidated, "2026-02-01");
    drop(vault);
    let mut vault = Vault::open(&dir.path().join("vault"), "synthetic passphrase").unwrap();
    import(&mut vault, &invested, JAN_31);
    assert!(vault.investments().unwrap().holdings.is_empty());
    assert_eq!(vault.investments().unwrap().total_value, Cents::ZERO);
    assert_eq!(vault.allocation().unwrap().total, Cents::ZERO);
    let history = vault.balances(id).unwrap();
    assert_eq!(history.len(), 2);
    assert!(
        history
            .iter()
            .any(|b| b.as_of == JAN_31 && b.balance == Cents(10_000_000))
    );
    assert_eq!(vault.account(id).unwrap().balance, Some(Cents::ZERO));

    // A same-day correction can repopulate the portfolio or confirm it is entirely cash.
    import(&mut vault, &invested, "2026-02-01");
    assert_eq!(vault.investments().unwrap().total_value, Cents(10_000_000));
    liquidated["balance"] = json!("250.00");
    import(&mut vault, &liquidated, "2026-02-01");
    let cash = vault.investments().unwrap();
    assert_eq!(cash.holdings.len(), 1);
    assert_eq!(
        (cash.holdings[0].symbol.as_str(), cash.total_value),
        ("Cash", Cents(25_000))
    );

    let empty = json!({"id":"broker","holdings":[]});
    import(&mut vault, &empty, "2026-03-01");
    assert_eq!(vault.account(id).unwrap().balance, Some(Cents::ZERO));
    assert!(vault.investments().unwrap().holdings.is_empty());
}

#[test]
fn an_empty_observation_before_the_first_backfill_does_not_revive_old_positions() {
    let (_dir, mut vault) = vault();
    let empty = json!({"accounts":[
        {"id":"A","balance":"0.00","balance-date":1769904000,"holdings":[]},
        {"id":"B","name":"Checking","balance":"350.00","balance-date":1769904000,"holdings":[]}]});
    vault
        .import_simplefin(&reply(&empty, "2026-02-01"))
        .unwrap();
    assert!(vault.investments().unwrap().holdings.is_empty());
    let past =
        json!({"accounts":[{"id":"A","holdings":[{"symbol":"VTI","market_value":"100.00"}]}]});
    vault.import_simplefin(&reply(&past, JAN_31)).unwrap();
    assert!(vault.investments().unwrap().holdings.is_empty());
    let checking = vault
        .accounts()
        .unwrap()
        .into_iter()
        .find(|a| a.name == "Checking")
        .unwrap();
    assert_eq!(checking.balance, Some(Cents(35_000)));
}

#[test]
fn duplicate_trimmed_manual_symbols_preserve_balance_positions_and_basis() {
    let (_dir, mut vault) = vault();
    let seed = json!({"accounts":[{"id":"A","name":"Brokerage","holdings":[
        {"symbol":"VTI","market_value":"90.00","cost_basis":"70.00"},
        {"symbol":"BND","market_value":"10.00","cost_basis":"8.00"}]}]});
    vault.import_simplefin(&reply(&seed, JAN_31)).unwrap();
    let account = vault.accounts().unwrap().pop().unwrap();
    let before = vault.investments().unwrap();
    let holding = |symbol: &str, value| HoldingInput {
        symbol: symbol.into(),
        quantity: "1".into(),
        price: None,
        name: None,
        value: Cents(value),
        cost_basis: None,
    };
    let error = vault
        .set_holdings(
            account.id,
            JAN_31,
            vec![holding(" VTI ", 10_000), holding("VTI", 20_000)],
        )
        .unwrap_err();
    assert!(error.to_string().to_lowercase().contains("symbol"));
    assert_eq!(vault.investments().unwrap(), before);
    assert_eq!(vault.account(account.id).unwrap(), account);
}

#[test]
fn cash_requires_balance_and_positions_within_seven_days_in_either_direction() {
    let (_dir, mut vault) = vault();
    let account = json!({"id":"A","name":"Brokerage","balance":"120000.00","balance-date":1769126400,
        "holdings":[{"symbol":"VTI","market_value":"100000.00"}]});
    vault
        .import_simplefin(&reply(&json!({"accounts":[account]}), JAN_31))
        .unwrap();
    let id = vault.accounts().unwrap()[0].id;
    let balance_at =
        |vault: &mut Vault, date: &str| vault.set_balance(id, date, Cents(12_000_000)).unwrap();
    for date in ["2026-01-23", "2026-01-24", "2026-02-07", "2026-07-31"] {
        balance_at(&mut vault, date);
        let summary = vault.investments().unwrap();
        let cash = summary
            .holdings
            .iter()
            .find(|h| h.symbol == "Cash")
            .map(|h| h.value);
        if ["2026-01-24", "2026-02-07"].contains(&date) {
            assert_eq!(cash, Some(Cents(2_000_000)));
            assert_eq!(summary.total_value, Cents(12_000_000));
            assert!(summary.valuation_warnings.is_empty());
        } else {
            assert_eq!(cash, None, "cash inferred from {date}");
            assert_eq!(summary.total_value, Cents(10_000_000));
            assert_eq!(vault.allocation().unwrap().total, Cents(10_000_000));
            assert_eq!(summary.valuation_warnings.len(), 1);
            let warning = &summary.valuation_warnings[0];
            assert!(
                warning.contains("Brokerage") && warning.contains(date) && warning.contains(JAN_31)
            );
        }
    }
}
