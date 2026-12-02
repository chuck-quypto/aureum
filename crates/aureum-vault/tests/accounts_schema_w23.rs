use aureum_core::Cents;
use aureum_vault::{
    AccountUpdate, Error, IncomeStream, LegacyTrimCutoff, LocalVault, NewAccount, NewTransaction,
    TransactionFilter, Vault,
};
use aureum_vault::{DB_FILE, KEY_FILE, check_backup, restore, restore_set_aside};
use std::fs;

const PASS: &str = "synthetic wave 23 passphrase";
const DAY: &str = "2025-01-01";

fn vault() -> (tempfile::TempDir, Vault) {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), PASS).unwrap();
    (dir, vault)
}

// Replay legacy writes against only the encrypted fixture created by this test.
fn legacy(dir: &tempfile::TempDir, version: u32) -> rusqlite::Connection {
    use argon2::{Algorithm, Argon2, Params, Version};
    let settings: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.path().join(KEY_FILE)).unwrap()).unwrap();
    let salt = u128::from_str_radix(settings["salt"].as_str().unwrap(), 16)
        .unwrap()
        .to_be_bytes();
    let setting = |name: &str| u32::try_from(settings[name].as_u64().unwrap()).unwrap();
    let params = Params::new(
        setting("memory_kib"),
        setting("iterations"),
        setting("lanes"),
        Some(32),
    )
    .unwrap();
    let mut key = [0; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(PASS.as_bytes(), &salt, &mut key)
        .unwrap();
    let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    let conn = rusqlite::Connection::open(dir.path().join(DB_FILE)).unwrap();
    conn.execute_batch(&format!(
        "PRAGMA key = \"x'{hex}'\"; PRAGMA foreign_keys = ON;"
    ))
    .unwrap();
    conn.execute("DELETE FROM meta WHERE key = 'return_history_repaired'", [])
        .unwrap();
    conn.execute_batch(
        "DROP TABLE tracked_recurring_bills;
                        ALTER TABLE income_streams DROP COLUMN biweekly_anchor;",
    )
    .unwrap();
    conn.execute(
        "UPDATE meta SET value = ?1 WHERE key = 'schema_version'",
        [version.to_string()],
    )
    .unwrap();
    if version == 18 {
        return conn;
    }
    conn.execute_batch("DROP TRIGGER keep_merge_choices; DROP TABLE merge_excluded_transactions;")
        .unwrap();
    if version < 17 {
        conn.execute_batch("DROP VIEW posted_transfers").unwrap();
    }
    conn.execute_batch("DROP VIEW current_holdings;").unwrap();
    if version < 16 {
        conn.execute_batch(
            "DROP VIEW accounts_with_investments;
                           ALTER TABLE holdings DROP COLUMN empty_snapshot;",
        )
        .unwrap();
    } else {
        conn.execute_batch(
            "CREATE VIEW current_holdings AS
             SELECT h.*, a.name AS account_name, a.tax_treatment
             FROM accounts a JOIN holdings h ON h.account_id = a.id
                 AND h.as_of = (SELECT max(as_of) FROM holdings WHERE account_id = a.id)
             WHERE a.archived = 0 AND a.kind != 'income_stream'
               AND (h.empty_snapshot = 0 OR a.id IN (SELECT id FROM accounts_with_investments));",
        )
        .unwrap();
    }
    conn
}

fn account(v: &mut Vault, name: &str, kind: &str) -> i64 {
    v.add_account(NewAccount {
        name: name.into(),
        kind: kind.into(),
        institution: None,
        tax_treatment: None,
    })
    .unwrap()
}

fn post(v: &mut Vault, account_id: i64, date: &str, cents: i64, category_id: Option<i64>) -> i64 {
    v.add_transaction(NewTransaction {
        account_id,
        date: date.into(),
        amount: Cents(cents),
        description: "Fixture payment".into(),
        category_id,
        note: None,
    })
    .unwrap()
}

#[test]
fn removing_a_payment_account_requires_reassigning_its_expected_payments() {
    for trim in [false, true] {
        let (_dir, mut v) = vault();
        let old = account(&mut v, "Old bank", "checking");
        let other = account(&mut v, "Refund account", "checking");
        let new = account(&mut v, "New bank", "checking");
        let income = v.add_category("Pension income", None, "income").unwrap();
        let pension = v
            .save_income_stream(IncomeStream {
                id: 0,
                name: "Pension".into(),
                account_id: Some(old),
                account: None,
                payer: String::new(),
                min: Cents(120_000),
                max: Cents(120_000),
                day: 1,
                biweekly_anchor: None,
                window_days: 0,
                category_id: Some(income),
                category: None,
                start_month: None,
                end_month: None,
            })
            .unwrap();
        v.update_account(
            old,
            AccountUpdate {
                archived: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        post(&mut v, other, DAY, 120_000, None);
        let remove = |v: &mut Vault| {
            if trim {
                v.trim_history(DAY, true).map(|_| ())
            } else {
                v.delete_account(old)
            }
        };
        assert!(
            remove(&mut v)
                .unwrap_err()
                .to_string()
                .contains("expected payment")
        );
        assert!(v.account(old).is_ok());
        assert_eq!(v.match_income_streams().unwrap(), 0);
        assert_eq!(
            v.transactions(&TransactionFilter::default()).unwrap().rows[0].category_id,
            None
        );
        let mut stream = v.income_streams().unwrap().pop().unwrap();
        assert_eq!(stream.id, pension);
        assert_eq!(stream.account_id, Some(old));
        stream.account_id = Some(new);
        v.save_income_stream(stream).unwrap();
        remove(&mut v).unwrap();
        post(&mut v, new, DAY, 120_000, None);
        assert_eq!(v.match_income_streams().unwrap(), 1);
        let january = v.everyday_income("2025-01", DAY).unwrap();
        assert_eq!(january.streams[0].received, Some(Cents(120_000)));
        let mut any_account = v.income_streams().unwrap().pop().unwrap();
        any_account.id = 0;
        any_account.account_id = None;
        any_account.day = 15;
        v.save_income_stream(any_account).unwrap();
        post(&mut v, other, "2025-01-15", 120_000, None);
        assert_eq!(v.match_income_streams().unwrap(), 2);
    }
}

#[test]
fn each_positive_rollover_leg_offsets_only_one_traditional_withdrawal() {
    let (_dir, mut v) = vault();
    let first = account(&mut v, "First IRA", "retirement");
    let second = account(&mut v, "Second IRA", "retirement");
    let receiver = account(&mut v, "Receiving IRA", "retirement");
    let transfer = v.add_category("Rollover", None, "transfer").unwrap();
    let dividend = v.add_category("Dividend", None, "income").unwrap();
    for id in [first, second] {
        v.set_balance(id, "2024-12-31", Cents(2_000_000)).unwrap();
        v.save_rmd_figures(
            2025,
            id,
            aureum_vault::RmdFigures {
                required: Some(Cents(500_000)),
                taken: None,
            },
        )
        .unwrap();
    }
    post(&mut v, first, "2025-06-10", -500_000, Some(transfer));
    let receipt = post(&mut v, receiver, "2025-06-10", 510_000, None);
    v.set_splits(
        receipt,
        vec![
            aureum_vault::SplitInput {
                category_id: Some(transfer),
                amount: Cents(500_000),
                note: None,
            },
            aureum_vault::SplitInput {
                category_id: Some(dividend),
                amount: Cents(10_000),
                note: None,
            },
        ],
    )
    .unwrap();
    post(&mut v, second, "2025-06-12", -500_000, Some(transfer));
    // Neither the dividend nor the whole split deposit is a second rollover.
    post(&mut v, second, "2025-06-13", -510_000, Some(transfer));
    post(&mut v, second, "2025-06-13", -10_000, Some(transfer));
    let tracker = v.rmd_tracker(2025, "2025-12-31").unwrap();
    let ira = |id| {
        tracker
            .accounts
            .iter()
            .find(|a| a.account_id == id)
            .unwrap()
    };
    assert_eq!(
        (ira(first).taken, ira(first).remaining),
        (Cents::ZERO, Cents(500_000))
    );
    assert_eq!(ira(second).taken, Cents(1_020_000));
}

fn holding(symbol: &str, value: i64, basis: Option<i64>) -> aureum_vault::HoldingInput {
    aureum_vault::HoldingInput {
        symbol: symbol.into(),
        name: None,
        quantity: "20".into(),
        price: None,
        value: Cents(value),
        cost_basis: basis.map(Cents),
    }
}

#[test]
fn repeated_fidelity_positions_use_all_shares_and_require_complete_basis() {
    let (_dir, mut v) = vault();
    let id = account(&mut v, "Brokerage", "brokerage");
    v.set_holdings(id, DAY, vec![holding("FUND", 80_000, None)])
        .unwrap();
    let header = "Account Number,Account Name,Symbol,Quantity,Cost Basis Total\n";
    let link = [aureum_vault::BasisLink {
        account_number: "A0001".into(),
        account_id: id,
    }];
    for (left, right, expected) in [
        ("$100", "$300", Some(Cents(40_000))),
        ("$300", "$100", Some(Cents(40_000))),
        ("--", "$300", None),
        ("$300", "--", None),
    ] {
        let csv =
            format!("{header}A0001,Brokerage,FUND,10,{left}\nA0001,Brokerage,fund,10,{right}\n");
        let preview = v.cost_basis_preview(&csv).unwrap();
        assert_eq!(
            preview.accounts[0].partial_symbols,
            if expected.is_none() {
                vec!["FUND"]
            } else {
                vec![]
            }
        );
        v.save_cost_basis(&csv, DAY, &link).unwrap();
        let summary = v.investments().unwrap();
        assert_eq!(summary.holdings[0].cost_basis, expected);
        assert_eq!(
            summary.holdings_without_basis,
            i64::from(expected.is_none())
        );
    }
    // A previous release stored each downloaded row separately.
    let legacy = serde_json::json!({id.to_string(): {"as_of": DAY, "positions": [
        {"symbol":"FUND", "quantity":"10", "cost_basis":"300.00"},
        {"symbol":"FUND", "quantity":"10", "cost_basis":"100.00"},
    ]}});
    v.meta_set("cost_basis_downloads", &legacy.to_string())
        .unwrap();
    assert_eq!(v.investments().unwrap().known_cost_basis, Cents(40_000));
    let mut reduced = holding("FUND", 50_000, None);
    reduced.quantity = "12.5".into();
    v.set_holdings(id, "2025-02-01", vec![reduced]).unwrap();
    assert_eq!(v.investments().unwrap().known_cost_basis, Cents(25_000));
}

#[test]
fn an_aligned_wal_prefix_cannot_replace_the_commit_in_the_saved_index() {
    let (writer, v) = vault();
    v.close().unwrap(); // start with a checkpointed database and a fresh WAL
    let mut v = Vault::open(writer.path(), PASS).unwrap();
    let (live, mut current) = vault();
    current.meta_set("note", "outgoing").unwrap();
    current.close().unwrap();
    let original = fs::read(live.path().join(DB_FILE)).unwrap();
    let empty = tempfile::tempdir().unwrap();
    let id = "20251128-120000-set-aside";
    let wal = "aureum.db-wal";
    let shm = "aureum.db-shm";
    v.meta_set("note", "first").unwrap();
    let earlier_index = fs::read(writer.path().join(shm)).unwrap();
    v.meta_set("note", "second").unwrap();
    let bytes = fs::read(writer.path().join(wal)).unwrap();
    let frame_size = 24 + u32::from_be_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let last = bytes.len() - frame_size;
    assert!(last >= 32 + frame_size);
    assert_ne!(bytes[last + 4..last + 8], [0; 4]);
    for dir in [&live, &empty] {
        let backup = dir.path().join("backups").join(id);
        fs::create_dir_all(&backup).unwrap();
        for name in [DB_FILE, KEY_FILE, shm] {
            fs::copy(writer.path().join(name), backup.join(name)).unwrap();
        }
        fs::write(backup.join(wal), &bytes[..last]).unwrap();
    }
    assert!(
        check_backup(live.path(), id, PASS)
            .unwrap_err()
            .to_string()
            .contains("commit")
    );
    assert!(restore(live.path(), id, PASS).is_err());
    assert_eq!(fs::read(live.path().join(DB_FILE)).unwrap(), original);
    assert!(restore_set_aside(empty.path(), id).is_err());
    assert!(!Vault::exists(empty.path()));
    let pending = live.path().join("aureum.restore-pending");
    fs::write(&pending, id).unwrap();
    assert!(Vault::open(live.path(), PASS).is_err());
    assert_eq!(fs::read(live.path().join(DB_FILE)).unwrap(), original);
    assert_eq!(fs::read_to_string(&pending).unwrap(), id);
    fs::remove_file(&pending).unwrap();

    for dir in [&live, &empty] {
        fs::remove_file(dir.path().join("backups").join(id).join(wal)).unwrap();
    }
    assert!(
        check_backup(live.path(), id, PASS)
            .unwrap_err()
            .to_string()
            .contains("commit")
    );
    assert!(restore(live.path(), id, PASS).is_err());
    assert!(restore_set_aside(empty.path(), id).is_err());
    assert!(!Vault::exists(empty.path()));
    fs::write(&pending, id).unwrap();
    assert!(Vault::open(live.path(), PASS).is_err());
    assert_eq!(fs::read(live.path().join(DB_FILE)).unwrap(), original);
    assert_eq!(fs::read_to_string(&pending).unwrap(), id);
    fs::remove_file(pending).unwrap();
    let backup = live.path().join("backups").join(id);
    fs::write(backup.join(wal), bytes).unwrap();
    check_backup(live.path(), id, PASS).unwrap();
    // A saved index can lag a later complete commit in the same WAL.
    fs::write(backup.join(shm), earlier_index).unwrap();
    let restored = restore(live.path(), id, PASS).unwrap();
    assert_eq!(
        restored.meta_get("note").unwrap().as_deref(),
        Some("second")
    );
}

#[test]
fn merging_a_balance_only_statement_never_pairs_it_with_conflicting_positions() {
    for reverse in [false, true] {
        let (_dir, mut v) = vault();
        let portfolio = account(&mut v, "Portfolio", "brokerage");
        let balance_only = account(&mut v, "Balance feed", "brokerage");
        v.set_holdings(
            portfolio,
            DAY,
            vec![holding("FUND", 9_000_000, Some(6_000_000))],
        )
        .unwrap();
        v.set_balance(portfolio, DAY, Cents(9_000_000)).unwrap();
        v.set_balance(balance_only, DAY, Cents::ZERO).unwrap();
        let (from, into) = if reverse {
            (balance_only, portfolio)
        } else {
            (portfolio, balance_only)
        };
        let error = v.merge_accounts(from, into).unwrap_err().to_string();
        assert!(error.contains(DAY), "{error}");
        assert_eq!(v.account(balance_only).unwrap().balance, Some(Cents::ZERO));
        assert_eq!(v.investments().unwrap().known_cost_basis, Cents(6_000_000));
        v.set_balance(balance_only, DAY, Cents(9_000_000)).unwrap();
        v.merge_accounts(from, into).unwrap();
        assert_eq!(v.account(into).unwrap().balance, Some(Cents(9_000_000)));
        assert_eq!(v.investments().unwrap().total_value, Cents(9_000_000));
    }
}

#[test]
fn a_provider_name_cannot_discard_owner_entered_positions_or_basis_on_upgrade() {
    let (dir, mut v) = vault();
    let id = account(&mut v, "Brokerage", "brokerage");
    v.set_holdings(id, DAY, vec![holding("FUND", 10_000_000, Some(6_000_000))])
        .unwrap();
    v.close().unwrap();
    let conn = legacy(&dir, 16);
    conn.execute(
        "INSERT INTO holdings(account_id,as_of,symbol,quantity,value_cents,source,empty_snapshot)
                  VALUES (?1,?2,'','0',0,'ofx',1)",
        rusqlite::params![id, DAY],
    )
    .unwrap();
    conn.execute("UPDATE balances SET balance_cents=11000000, source='ofx', from_holdings=0 WHERE account_id=?1", [id]).unwrap();
    drop(conn);
    let mut v = Vault::open(dir.path(), PASS).unwrap();
    let report = v.investments().unwrap();
    assert_eq!(report.known_cost_basis, Cents(7_000_000)); // includes $10,000 of cash at par
    assert_eq!(report.total_value, Cents(11_000_000));
    let fund = report.holdings.iter().find(|h| h.symbol == "FUND").unwrap();
    assert_eq!(
        (fund.value, fund.cost_basis),
        (Cents(10_000_000), Some(Cents(6_000_000)))
    );
    assert_eq!(v.account(id).unwrap().holdings_conflicts, [DAY]);
    v.set_holdings(id, DAY, vec![holding("FUND", 10_000_000, Some(6_000_000))])
        .unwrap();
    assert!(v.account(id).unwrap().holdings_conflicts.is_empty());
}

#[test]
fn reconciling_a_zero_legacy_statement_can_recover_the_original_shares_and_entered_basis() {
    let (dir, mut v) = vault();
    let id = account(&mut v, "Brokerage", "brokerage");
    v.set_holdings(id, DAY, vec![holding("FUND", 10_000_000, None)])
        .unwrap();
    v.set_cost_basis(id, "FUND", "20", Cents(6_000_000))
        .unwrap();
    v.set_balance(id, DAY, Cents::ZERO).unwrap();
    v.close().unwrap();
    let conn = legacy(&dir, 16);
    conn.execute(
        "INSERT INTO holdings(account_id,as_of,symbol,quantity,value_cents,source,empty_snapshot)
                  VALUES (?1,?2,'','0',0,'ofx',1)",
        rusqlite::params![id, DAY],
    )
    .unwrap();
    drop(conn);
    let mut v = Vault::open(dir.path(), PASS).unwrap();
    assert_eq!(v.account(id).unwrap().holdings_conflicts, [DAY]);
    assert!(v.investments().unwrap().holdings.is_empty());
    v.set_balance(id, DAY, Cents(10_000_000)).unwrap();
    let report = v.investments().unwrap();
    assert_eq!(report.holdings[0].symbol, "FUND");
    assert_eq!(report.holdings[0].quantity, "20");
    assert_eq!(report.known_cost_basis, Cents(6_000_000));
}

#[test]
fn an_unchanged_legacy_opening_is_independent_of_later_bank_reconciliations() {
    let (dir, mut v) = vault();
    let id = account(&mut v, "Checking", "checking");
    v.set_balance(id, DAY, Cents(100_000)).unwrap();
    post(&mut v, id, "2025-01-15", 10_000, None);
    v.set_balance(id, "2025-02-01", Cents(150_000)).unwrap();
    v.close().unwrap();
    let conn = legacy(&dir, 15);
    conn.execute("UPDATE balances SET source='opening' WHERE as_of=?1", [DAY])
        .unwrap();
    drop(conn);
    let mut v = Vault::open(dir.path(), PASS).unwrap();
    let opening = &v.balances(id).unwrap()[1];
    assert_eq!(
        (opening.as_of.as_str(), opening.balance),
        ("2024-12-31", Cents(100_000))
    );
    post(&mut v, id, DAY, 5_000, None);
    assert_eq!(
        v.balance_on(id, aureum_core::ingest::AccountKind::Checking, "2025-01-15")
            .unwrap(),
        Some(Cents(115_000))
    );
    assert_eq!(v.balances(id).unwrap()[0].balance, Cents(150_000));
}

#[test]
fn an_empty_v16_opening_requires_the_actual_cutoff_if_either_date_is_possible() {
    for (cutoff, expected, after_deposit) in
        [(DAY, "2024-12-31", 105_000), ("2025-01-02", DAY, 100_000)]
    {
        let (dir, mut v) = vault();
        let id = account(&mut v, "Checking", "checking");
        v.set_balance(id, DAY, Cents(100_000)).unwrap();
        v.close().unwrap();
        let conn = legacy(&dir, 16);
        conn.execute("UPDATE balances SET source='opening'", [])
            .unwrap();
        drop(conn);
        let err = Vault::open(dir.path(), PASS)
            .err()
            .expect("ambiguous opening")
            .to_string();
        assert!(err.contains(DAY) && err.contains("cutoff"), "{err}");
        let mut v = Vault::open_with_trim_cutoff(dir.path(), PASS, cutoff).unwrap();
        assert_eq!(v.balances(id).unwrap()[0].as_of, expected);
        let mut deposit = purchases("ofx", &["deposit"]);
        deposit.accounts[0].kind = aureum_core::ingest::AccountKind::Checking;
        deposit.transactions[0].amount = Cents(5_000);
        v.link_source("ofx", "card", id).unwrap();
        v.import(&deposit).unwrap();
        assert_eq!(
            v.balance_on(id, aureum_core::ingest::AccountKind::Checking, DAY)
                .unwrap(),
            Some(Cents(after_deposit))
        );
    }
}

#[test]
fn a_same_day_transaction_in_another_account_cannot_resolve_a_v16_opening() {
    let (dir, mut v) = vault();
    let checking = account(&mut v, "Checking", "checking");
    let savings = account(&mut v, "Savings", "savings");
    v.set_balance(checking, DAY, Cents(100_000)).unwrap();
    post(&mut v, savings, DAY, 5_000, None);
    v.close().unwrap();
    let conn = legacy(&dir, 16);
    conn.execute("UPDATE balances SET source = 'opening'", [])
        .unwrap();
    drop(conn);

    let error = Vault::open(dir.path(), PASS)
        .err()
        .expect("ambiguous opening");
    assert!(error.to_string().contains("cutoff"));
    let v = Vault::open_with_trim_cutoff(dir.path(), PASS, "2025-01-02").unwrap();
    assert_eq!(v.balances(checking).unwrap()[0].as_of, DAY);
}

#[test]
fn v17_with_a_later_removed_flow_upgrades_and_keeps_the_full_valuation_history() {
    let (dir, mut v) = vault();
    let ira = account(&mut v, "IRA", "retirement");
    for (date, value) in [
        ("2024-12-15", 100_000),
        ("2025-03-01", 200_000),
        ("2025-04-01", 220_000),
    ] {
        v.set_balance(ira, date, Cents(value)).unwrap();
    }
    v.close().unwrap();
    let conn = legacy(&dir, 17);
    conn.execute("INSERT INTO meta VALUES ('history_trim_before', ?1)", [DAY])
        .unwrap();
    conn.execute(
        "INSERT INTO meta VALUES (?1, '2025-02-15')",
        [format!("returns_trimmed_through:{ira}")],
    )
    .unwrap();
    drop(conn);

    let mut v = Vault::open(dir.path(), PASS).unwrap();
    assert_eq!(v.meta_get("schema_version").unwrap().as_deref(), Some("19"));
    let p = v.performance().unwrap();
    assert!(p.legacy_trim_warning.is_some());
    assert_eq!(p.history.len(), 3);
    assert_eq!(p.household.start.as_deref(), Some("2025-03-01"));
    assert!(v.confirm_legacy_return_history(Some(DAY)).is_err());
    v.confirm_legacy_return_history(Some("2025-03-01")).unwrap();
    v.close().unwrap();

    let p = Vault::open(dir.path(), PASS)
        .unwrap()
        .performance()
        .unwrap();
    assert!(p.legacy_trim_warning.is_none());
    assert_eq!(p.history.len(), 3);
    assert_eq!(p.household.since_start.as_deref(), Some("10.00"));
}

#[test]
fn distinct_legacy_openings_can_be_resolved_before_confirming_a_later_investment_trim() {
    let (dir, mut v) = vault();
    let checking = account(&mut v, "Checking", "checking");
    let savings = account(&mut v, "Savings", "savings");
    let ira = account(&mut v, "IRA", "retirement");
    for id in [checking, savings] {
        v.set_balance(id, DAY, Cents(100_000)).unwrap();
    }
    for (date, value) in [
        ("2024-12-15", 100_000),
        ("2025-03-01", 200_000),
        ("2025-04-01", 220_000),
    ] {
        v.set_balance(ira, date, Cents(value)).unwrap();
    }
    v.close().unwrap();
    let conn = legacy(&dir, 16);
    conn.execute(
        "UPDATE balances SET source = 'opening' WHERE as_of = ?1",
        [DAY],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO meta VALUES (?1, '2025-02-15')",
        [format!("returns_trimmed_through:{ira}")],
    )
    .unwrap();
    drop(conn);

    let cutoffs = [
        LegacyTrimCutoff {
            account_id: checking,
            opening_date: DAY.into(),
            first_retained: DAY.into(),
        },
        LegacyTrimCutoff {
            account_id: savings,
            opening_date: DAY.into(),
            first_retained: "2025-01-02".into(),
        },
    ];
    let open = |choices: &[LegacyTrimCutoff]| {
        LocalVault::lock(dir.path())
            .unwrap()
            .open_with_trim_cutoff(PASS, choices)
    };
    for (count, expected_id) in [(0, checking), (1, savings)] {
        assert!(
            matches!(open(&cutoffs[..count]), Err(Error::LegacyTrimOpening {
            account_id, ..
        }) if account_id == expected_id)
        );
    }
    let mut v = open(&cutoffs).unwrap();
    assert_eq!(v.balances(checking).unwrap()[0].as_of, "2024-12-31");
    assert_eq!(v.balances(savings).unwrap()[0].as_of, DAY);
    assert!(v.performance().unwrap().legacy_trim_warning.is_some());
    assert!(v.confirm_legacy_return_history(Some("2025-01-02")).is_err());
    v.confirm_legacy_return_history(Some("2025-03-01")).unwrap();
    for date in ["2025-03-01", "2025-03-02"] {
        v.trim_history(date, true).unwrap();
    }
    v.close().unwrap();
    let v = Vault::open(dir.path(), PASS).unwrap();
    let p = v.performance().unwrap();
    assert!(p.legacy_trim_warning.is_none());
    assert_eq!(p.household.start.as_deref(), Some("2025-03-01"));
    assert_eq!(p.household.since_start.as_deref(), Some("10.00"));
}

fn purchases(source: &str, keys: &[&str]) -> aureum_core::ingest::Batch {
    use aureum_core::ingest::{AccountKind, Batch, SourceAccount, Transaction};
    Batch {
        source: source.into(),
        accounts: vec![SourceAccount {
            source_account_id: "card".into(),
            name: source.into(),
            institution: None,
            kind: AccountKind::CreditCard,
            mask: None,
        }],
        transactions: keys
            .iter()
            .map(|&key| Transaction {
                source_account_id: "card".into(),
                source_txn_id: key.into(),
                date: DAY.into(),
                amount: Cents(-12_999),
                description: "Fixture shop".into(),
                merchant: None,
                pending: false,
                category_hint: None,
                raw: serde_json::Value::Null,
            })
            .collect(),
        ..Default::default()
    }
}

#[test]
fn a_reviewed_finance_ofx_overlap_keeps_annotations_and_real_repeated_charges_on_reimport() {
    let (dir, mut v) = vault();
    let finance = purchases("finance", &["F1"]);
    let ofx = purchases("ofx", &["B1"]);
    v.import(&finance).unwrap();
    v.import(&ofx).unwrap();
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let f = rows.iter().find(|t| t.source == "finance").unwrap();
    let b = rows.iter().find(|t| t.source == "ofx").unwrap();
    v.update_transaction(
        f.id,
        aureum_vault::TransactionUpdate {
            note: Some("Keep my receipt".into()),
            merchant: Some("Owner's shop".into()),
            ..Default::default()
        },
    )
    .unwrap();
    // Both copies carry something the owner entered.
    v.update_transaction(
        b.id,
        aureum_vault::TransactionUpdate {
            note: Some("Different receipt".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let cat = v.add_category("Owner's category", None, "expense").unwrap();
    v.set_splits(
        f.id,
        vec![
            aureum_vault::SplitInput {
                category_id: Some(cat),
                amount: Cents(-10_000),
                note: Some("first item".into()),
            },
            aureum_vault::SplitInput {
                category_id: Some(cat),
                amount: Cents(-2_999),
                note: None,
            },
        ],
    )
    .unwrap();
    let error = v
        .merge_accounts(f.account_id, b.account_id)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("finance") && error.contains("ofx") && error.contains(DAY),
        "{error}"
    );
    assert_eq!(v.accounts().unwrap().len(), 2);
    let overlap = v
        .merge_account_overlaps(f.account_id, b.account_id)
        .unwrap();
    assert_eq!(overlap.len(), 2);
    assert!(overlap.iter().find(|t| t.id == f.id).unwrap().annotated);
    assert!(
        v.merge_accounts_reviewed(f.account_id, b.account_id, &[(f.id, Some(b.id))])
            .is_err()
    );
    let choices = [(f.id, Some(b.id)), (b.id, None)];
    let conflict = v
        .merge_accounts_reviewed(f.account_id, b.account_id, &choices)
        .unwrap_err();
    assert!(conflict.to_string().contains("annotations"));
    assert_eq!(
        v.transactions(&TransactionFilter::default()).unwrap().total,
        2
    );
    v.update_transaction(
        b.id,
        aureum_vault::TransactionUpdate {
            note: Some("Keep my receipt".into()),
            ..Default::default()
        },
    )
    .unwrap();
    v.merge_accounts_reviewed(
        f.account_id,
        b.account_id,
        &[(f.id, Some(b.id)), (b.id, None)],
    )
    .unwrap();
    v.close().unwrap();
    let mut v = Vault::open(dir.path(), PASS).unwrap();
    for batch in [&finance, &ofx] {
        assert_eq!(v.preview_import(batch).unwrap().coverage[0].transactions, 1);
        v.import(batch).unwrap();
    }
    let page = v.transactions(&TransactionFilter::default()).unwrap();
    assert_eq!((page.total, page.sum), (1, Cents(-12_999)));
    let kept = &page.rows[0];
    assert_eq!((kept.id, kept.source.as_str()), (b.id, "ofx"));
    assert_eq!(kept.note.as_deref(), Some("Keep my receipt"));
    assert_eq!(kept.merchant.as_deref(), Some("Owner's shop"));
    assert_eq!(kept.splits.len(), 2);
    assert_eq!(
        (kept.splits[0].category_id, kept.splits[0].note.as_deref()),
        (Some(cat), Some("first item"))
    );
    assert_eq!(
        v.cash_flow("2025-01", "2025-01").unwrap()[0].expenses,
        Cents(12_999)
    );
    // A separate purchase has exactly the same date, amount, and merchant.
    let repeated = purchases("finance", &["F1", "F2"]);
    for _ in 0..2 {
        v.import(&repeated).unwrap();
    }
    let page = v.transactions(&TransactionFilter::default()).unwrap();
    assert_eq!((page.total, page.sum), (2, Cents(-25_998)));
}

#[test]
fn legacy_investment_only_trims_accept_the_cutoff_beyond_the_last_recorded_transfer() {
    for version in [15, 16] {
        let (dir, mut v) = vault();
        let id = account(&mut v, "IRA", "retirement");
        let transfer = v.add_category("IRA transfer", None, "transfer").unwrap();
        let income = v.add_category("Investment income", None, "income").unwrap();
        let split = post(&mut v, id, "2024-12-20", 105_000, None);
        v.set_splits(
            split,
            vec![
                aureum_vault::SplitInput {
                    category_id: Some(transfer),
                    amount: Cents(100_000),
                    note: None,
                },
                aureum_vault::SplitInput {
                    category_id: Some(income),
                    amount: Cents(5_000),
                    note: None,
                },
            ],
        )
        .unwrap();
        post(&mut v, id, "2024-12-01", 10_000, Some(transfer));
        for (date, cents) in [
            ("2024-12-10", 100_000),
            (DAY, 200_000),
            ("2025-02-01", 220_000),
        ] {
            v.set_balance(id, date, Cents(cents)).unwrap();
        }
        v.close().unwrap();
        let conn = legacy(&dir, version);
        conn.execute("DELETE FROM transactions WHERE date < ?1", [DAY])
            .unwrap();
        if version == 16 {
            conn.execute(
                "INSERT INTO meta VALUES (?1,'2024-12-01')",
                [format!("returns_trimmed_through:{id}")],
            )
            .unwrap();
        }
        drop(conn);
        let mut v = Vault::open(dir.path(), PASS).unwrap();
        let unconfirmed = v.performance().unwrap();
        assert!(unconfirmed.legacy_trim_warning.is_some());
        if version == 16 {
            assert_eq!(unconfirmed.household.since_start, None);
            assert!(v.confirm_legacy_return_history(Some("2024-11-30")).is_err());
        }
        v.confirm_legacy_return_history(Some(DAY)).unwrap();
        v.close().unwrap();
        let v = Vault::open(dir.path(), PASS).unwrap();
        let report = v.performance().unwrap();
        assert!(report.legacy_trim_warning.is_none());
        assert_eq!(report.history.len(), 3);
        assert_eq!(report.accounts[0].returns.start.as_deref(), Some(DAY));
        assert_eq!(report.household.since_start.as_deref(), Some("10.00"));
    }
}

#[test]
fn restoring_a_missing_flow_allows_the_original_investment_baseline_to_be_confirmed() {
    let (dir, mut v) = vault();
    let id = account(&mut v, "IRA", "retirement");
    let transfer = v.add_category("Contribution", None, "transfer").unwrap();
    v.set_balance(id, "2024-12-01", Cents(100_000)).unwrap();
    v.set_balance(id, DAY, Cents(200_000)).unwrap();
    v.close().unwrap();
    drop(legacy(&dir, 17));
    let mut v = Vault::open(dir.path(), PASS).unwrap();
    assert!(v.performance().unwrap().legacy_trim_warning.is_some());
    post(&mut v, id, "2024-12-15", 100_000, Some(transfer));
    v.confirm_legacy_return_history(None).unwrap();
    let report = v.performance().unwrap();
    assert!(report.legacy_trim_warning.is_none());
    assert_eq!(report.household.start.as_deref(), Some("2024-12-01"));
    assert_eq!(report.household.since_start.as_deref(), Some("0.00"));
}

#[test]
fn a_wave_23_investment_trim_with_only_a_household_cutoff_is_repaired_on_open() {
    let (dir, mut v) = vault();
    let ira = account(&mut v, "IRA", "retirement");
    v.set_balance(ira, "2024-12-31", Cents(10_000)).unwrap();
    v.set_balance(ira, "2025-12-31", Cents(20_000)).unwrap();
    post(&mut v, ira, "2025-02-01", 10_000, None);
    v.close().unwrap();

    // Wave 23 recorded a household cutoff but no per-account floor for this row.
    let conn = legacy(&dir, 18);
    conn.execute_batch(
        "INSERT INTO meta VALUES ('history_trim_before', '2025-03-01');
         DELETE FROM transactions WHERE date < '2025-03-01';",
    )
    .unwrap();
    drop(conn);

    let v = Vault::open(dir.path(), PASS).unwrap();
    let report = v.performance().unwrap();
    assert!(report.legacy_trim_warning.is_none());
    assert_eq!(report.history.len(), 2);
    assert_eq!(report.household.start.as_deref(), Some("2025-12-31"));
    assert_eq!(report.household.since_start, None);
}

#[test]
fn a_wave_23_cutoff_inferred_from_a_bank_opening_needs_return_review() {
    for source in ["opening", "manual"] {
        let (dir, mut v) = vault();
        let bank = account(&mut v, "Checking", "checking");
        let ira = account(&mut v, "IRA", "retirement");
        for (date, value) in [("2025-01-01", 10_000), ("2025-12-31", 20_000)] {
            v.set_balance(ira, date, Cents(value)).unwrap();
        }
        v.close().unwrap();

        // Wave 23 inferred this date even when a reported balance replaced the opening.
        let conn = legacy(&dir, 18);
        conn.execute(
            "INSERT INTO balances (account_id, as_of, balance_cents, source)
             VALUES (?1, '2024-12-31', 2000, ?2)",
            rusqlite::params![bank, source],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO meta VALUES ('history_trim_before', '2025-01-01'),
                                     (?1, '2024-12-31')",
            [format!("returns_trimmed_through:{ira}")],
        )
        .unwrap();
        drop(conn);

        let mut v = Vault::open(dir.path(), PASS).unwrap();
        let report = v.performance().unwrap();
        assert!(report.legacy_trim_warning.is_some());
        assert_eq!(report.household.since_start, None);
        assert_eq!(v.balances(bank).unwrap()[0].balance, Cents(2_000));
        v.confirm_legacy_return_history(Some(DAY)).unwrap();
        v.close().unwrap();
        let report = Vault::open(dir.path(), PASS)
            .unwrap()
            .performance()
            .unwrap();
        assert!(report.legacy_trim_warning.is_none());
        assert_eq!(report.household.since_start.as_deref(), Some("100.00"));
    }
}

#[test]
fn a_reclassified_bank_opening_is_excluded_from_return_valuations() {
    let (_dir, mut v) = vault();
    let id = account(&mut v, "Brokerage marked Other", "other");
    v.set_balance(id, DAY, Cents(10_000_000)).unwrap();
    let purchase = v
        .add_category("Security purchase", None, "expense")
        .unwrap();
    post(&mut v, id, "2025-02-05", -5_000_000, Some(purchase));
    v.trim_history("2025-03-01", true).unwrap();
    assert_eq!(v.balances(id).unwrap()[0].source, "opening");
    assert_eq!(v.balances(id).unwrap()[0].balance, Cents(5_000_000));
    v.set_balance(id, "2025-04-01", Cents(10_000_000)).unwrap();
    v.update_account(
        id,
        AccountUpdate {
            kind: Some("brokerage".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let report = v.performance().unwrap();
    assert_eq!(
        report.accounts[0].returns.start.as_deref(),
        Some("2025-04-01")
    );
    assert_eq!(report.household.since_start, None);
    assert!(report.history.iter().all(|p| p.value == Cents(10_000_000)));
    assert_eq!(v.balances(id).unwrap().len(), 3);
}
