use aureum_core::{
    Cents,
    ingest::{AccountKind, Batch, HoldingsSnapshot, SourceAccount},
};
use aureum_vault::{
    AccountUpdate, BasisLink, DB_FILE, Error, HoldingInput, IncomeStream, KEY_FILE, NewAccount,
    NewTransaction, RmdFigures, Rule, SplitInput, TransactionFilter, TransactionUpdate, Vault,
    check_backup, restore,
};
use std::fs;

const PASS: &str = "synthetic wave 21 passphrase";

fn vault() -> (tempfile::TempDir, Vault) {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), PASS).unwrap();
    (dir, vault)
}

// Open only the fixture we just created, to replay writes made by an older version of Aureum.
fn fixture_connection(dir: &tempfile::TempDir) -> rusqlite::Connection {
    use argon2::{Algorithm, Argon2, Params, Version};
    let settings: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.path().join(KEY_FILE)).unwrap()).unwrap();
    let salt = u128::from_str_radix(settings["salt"].as_str().unwrap(), 16)
        .unwrap()
        .to_be_bytes();
    let setting = |key: &str| u32::try_from(settings[key].as_u64().unwrap()).unwrap();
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
    conn
}

fn old_schema(dir: &tempfile::TempDir, version: i64) -> rusqlite::Connection {
    let conn = fixture_connection(dir);
    conn.execute_batch(
        "DROP TABLE tracked_recurring_bills;
                        ALTER TABLE income_streams DROP COLUMN biweekly_anchor;
                        DROP VIEW IF EXISTS posted_transfers;",
    )
    .unwrap();
    if version == 15 {
        conn.execute_batch(
            "DROP VIEW current_holdings; DROP VIEW accounts_with_investments;
            ALTER TABLE holdings DROP COLUMN empty_snapshot;",
        )
        .unwrap();
    }
    conn.execute(
        "UPDATE meta SET value = ?1 WHERE key = 'schema_version'",
        [version.to_string()],
    )
    .unwrap();
    conn
}

#[test]
fn upgrading_v15_prunes_deleted_account_basis_before_the_first_id_reuse() {
    let (dir, mut v) = vault();
    let keep = account(&mut v, "Existing brokerage", "brokerage");
    let old = account(&mut v, "Deleted IRA", "retirement");
    for (id, basis) in [(keep, 20_000), (old, 90_000)] {
        v.set_holdings(id, "2025-12-31", vec![holding("FUND", 110_000)])
            .unwrap();
        v.set_cost_basis(id, "FUND", "10", Cents(basis)).unwrap();
    }
    let plan = v.retirement_template().unwrap().plan;
    v.save_retirement_plan(0, &plan).unwrap();
    v.save_rmd_figures(2026, old, figures(Some(15_000), Some(15_000)))
        .unwrap();
    v.close().unwrap();
    let conn = old_schema(&dir, 15);
    conn.execute("DELETE FROM accounts WHERE id = ?1", [old])
        .unwrap();
    drop(conn);
    let mut v = Vault::open(dir.path(), PASS).unwrap();
    let new = account(&mut v, "New IRA", "retirement");
    assert_eq!(new, old);
    v.set_holdings(new, "2025-12-31", vec![holding("FUND", 110_000)])
        .unwrap();
    let holdings = v.investments().unwrap().holdings;
    assert_eq!(
        holdings
            .iter()
            .find(|h| h.account_id == new)
            .unwrap()
            .cost_basis,
        None
    );
    assert_eq!(
        holdings
            .iter()
            .find(|h| h.account_id == keep)
            .unwrap()
            .cost_basis,
        Some(Cents(20_000))
    );
    let saved = v.retirement_plans().unwrap().pop().unwrap();
    assert_eq!(saved.plan.accounts.len(), 1);
    assert_eq!(saved.plan.accounts[0].account_id, keep);
    v.delete_retirement_plan(saved.id).unwrap();
    assert_eq!(
        v.rmd_tracker(2026, "2026-06-01").unwrap().accounts[0].entered,
        RmdFigures::default()
    );
}

#[test]
fn upgrading_trimmed_v15_and_v16_replays_cutoff_edits_and_omits_missing_flows() {
    for version in [15, 16] {
        let (dir, mut v) = vault();
        let rolled = account(&mut v, "Rolled checking", "checking");
        let bank = account(&mut v, "Reported savings", "savings");
        let ira = account(&mut v, "IRA", "retirement");
        let backfilled = account(&mut v, "IRA awaiting statements", "retirement");
        let cutoff = "2025-01-01";
        v.set_balance(rolled, "2024-12-01", Cents(100_000)).unwrap();
        transaction(&mut v, rolled, "2024-12-12", 10_000);
        let deposit = transaction(&mut v, rolled, cutoff, 10_000);
        transaction(&mut v, bank, cutoff, 10_000);
        v.set_balance(rolled, cutoff, Cents(120_000)).unwrap();
        v.set_balance(bank, cutoff, Cents(140_000)).unwrap();
        for (date, amount) in [
            ("2024-12-01", 100_000),
            (cutoff, 200_000),
            ("2025-02-01", 220_000),
        ] {
            v.set_balance(ira, date, Cents(amount)).unwrap();
        }
        let transfer = v
            .add_category("IRA contribution", None, "transfer")
            .unwrap();
        let contribution = transaction(&mut v, ira, "2024-12-20", 100_000);
        v.update_transaction(
            contribution,
            TransactionUpdate {
                category_id: Some(transfer),
                ..Default::default()
            },
        )
        .unwrap();
        v.close().unwrap();
        let conn = old_schema(&dir, version);
        conn.execute("DELETE FROM transactions WHERE date < ?1", [cutoff])
            .unwrap();
        conn.execute(
            "UPDATE balances SET source = 'opening' WHERE account_id = ?1 AND as_of = ?2",
            rusqlite::params![rolled, cutoff],
        )
        .unwrap();
        conn.execute(
            "UPDATE transactions SET source = 'bank', user_edited = 0 WHERE id = ?1",
            [deposit],
        )
        .unwrap();
        // V15 deleted the December contribution. No investment-specific marker survived.
        drop(conn);
        let mut v = if version == 16 {
            assert!(matches!(
                Vault::open(dir.path(), PASS),
                Err(Error::LegacyTrimOpening {
                    account_id,
                    ref opening_date,
                    ref next_day,
                }) if account_id == rolled && opening_date == cutoff && next_day == "2025-01-02"
            ));
            Vault::open_with_trim_cutoff(dir.path(), PASS, cutoff).unwrap()
        } else {
            let mut opened = Vault::open(dir.path(), PASS).unwrap();
            let pending = opened.performance().unwrap();
            assert_eq!(
                pending
                    .accounts
                    .iter()
                    .find(|a| a.account_id == ira)
                    .unwrap()
                    .returns
                    .start,
                None
            );
            opened.confirm_legacy_return_history(Some(cutoff)).unwrap();
            opened
        };
        let opening = v.balances(rolled).unwrap();
        assert_eq!(
            (opening[0].as_of.as_str(), opening[0].balance),
            ("2024-12-31", Cents(110_000))
        );
        assert_eq!(
            (opening[1].as_of.as_str(), opening[1].balance),
            ("2024-12-01", Cents(100_000))
        );
        let january = |v: &Vault| v.net_worth("2025-01", "2025-01").unwrap()[0].net_worth;
        assert_eq!(january(&v), Cents(460_000));
        v.update_transaction(
            deposit,
            TransactionUpdate {
                amount: Some(Cents(12_500)),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(january(&v), Cents(462_500));
        assert_eq!(v.balances(bank).unwrap()[0].as_of, cutoff);
        assert_eq!(v.balances(bank).unwrap()[0].balance, Cents(140_000));
        let p = v.performance().unwrap();
        assert_eq!(p.history[0].value, Cents(100_000));
        assert_eq!(
            p.accounts
                .iter()
                .find(|a| a.account_id == ira)
                .unwrap()
                .returns
                .start
                .as_deref(),
            Some(cutoff)
        );
        assert_eq!(p.household.since_start.as_deref(), Some("10.00"));
        v.close().unwrap();
        let mut v = Vault::open(dir.path(), PASS).unwrap();
        assert_eq!(january(&v), Cents(462_500));
        for (day, value) in [("2024-12-01", 40_000), (cutoff, 80_000)] {
            v.set_balance(backfilled, day, Cents(value)).unwrap();
        }
        let returns = v
            .performance()
            .unwrap()
            .accounts
            .into_iter()
            .find(|a| a.account_id == backfilled)
            .unwrap()
            .returns;
        assert_eq!(returns.start.as_deref(), Some(cutoff));
        assert_eq!(returns.since_start, None);
    }
}

#[test]
fn an_edited_legacy_cutoff_needs_a_bank_valuation_and_a_failed_upgrade_can_retry() {
    let (dir, mut v) = vault();
    let bank = account(&mut v, "Checking", "checking");
    let savings = account(&mut v, "Savings", "savings");
    for id in [bank, savings] {
        let deposit = transaction(&mut v, id, "2025-01-01", 10_000);
        v.set_balance(id, "2025-01-01", Cents(120_000)).unwrap();
        v.update_transaction(
            deposit,
            TransactionUpdate {
                amount: Some(Cents(12_500)),
                ..Default::default()
            },
        )
        .unwrap();
    }
    // The savings statement provides a separate closing figure for the retained ledger.
    v.set_balance(savings, "2025-01-31", Cents(132_500))
        .unwrap();
    transaction(&mut v, savings, "2025-01-12", 10_000);
    v.close().unwrap();
    let conn = old_schema(&dir, 15);
    conn.execute(
        "UPDATE balances SET source = 'opening' WHERE as_of = '2025-01-01'",
        [],
    )
    .unwrap();
    drop(conn);
    let error = Vault::open(dir.path(), PASS).err().unwrap().to_string();
    assert!(
        error.contains("pre-trim backup") && error.contains("2024-12-31"),
        "{error}"
    );
    let conn = fixture_connection(&dir);
    let version: String = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(version, "15");
    // The owner reconciles the day before the cutoff in the original version.
    conn.execute("INSERT INTO balances (account_id, as_of, balance_cents, source) VALUES (?1, '2024-12-31', 110000, 'bank')", [bank]).unwrap();
    drop(conn);
    let v = Vault::open(dir.path(), PASS).unwrap();
    let kept = v.balances(bank).unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        (kept[0].source.as_str(), kept[0].balance),
        ("bank", Cents(110_000))
    );
    assert_eq!(
        v.balance_on(bank, AccountKind::Checking, "2025-01-31")
            .unwrap(),
        Some(Cents(122_500))
    );
    assert_eq!(
        v.balance_on(savings, AccountKind::Savings, "2025-01-01")
            .unwrap(),
        Some(Cents(122_500))
    );
}

#[test]
fn upgrading_trimmed_v15_with_no_cutoff_day_transactions_reconstructs_opening() {
    let (dir, mut v) = vault();
    let checking = account(&mut v, "Checking", "checking");
    v.set_balance(checking, "2025-01-01", Cents(120_000))
        .unwrap();
    v.close().unwrap();
    let conn = old_schema(&dir, 15);
    conn.execute(
        "UPDATE balances SET source = 'opening' WHERE account_id = ?1 AND as_of = '2025-01-01'",
        [checking],
    )
    .unwrap();
    drop(conn);
    let v = Vault::open(dir.path(), PASS).unwrap();
    let kept = v.balances(checking).unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        (
            kept[0].as_of.as_str(),
            kept[0].balance,
            kept[0].source.as_str()
        ),
        ("2024-12-31", Cents(120_000), "opening")
    );
    assert_eq!(
        v.balance_on(checking, AccountKind::Checking, "2025-01-31")
            .unwrap(),
        Some(Cents(120_000))
    );
}

#[test]
fn upgrading_untrimmed_v15_and_v16_preserves_investment_return_baselines() {
    for version in [15, 16] {
        let (dir, mut v) = vault();
        let ira = account(&mut v, "IRA", "retirement");
        let solo = account(&mut v, "Solo Brokerage", "brokerage");
        v.set_balance(ira, "2024-12-01", Cents(100_000)).unwrap();
        v.set_balance(ira, "2025-01-15", Cents(110_000)).unwrap();
        v.set_balance(solo, "2024-12-01", Cents(50_000)).unwrap();
        v.close().unwrap();
        drop(old_schema(&dir, version));
        let mut v = Vault::open(dir.path(), PASS).unwrap();
        let ira_returns = v
            .performance()
            .unwrap()
            .accounts
            .into_iter()
            .find(|a| a.account_id == ira)
            .unwrap()
            .returns;
        assert_eq!(ira_returns.start.as_deref(), Some("2024-12-01"));
        assert_eq!(ira_returns.since_start.as_deref(), Some("10.00"));
        v.set_balance(solo, "2025-01-15", Cents(55_000)).unwrap();
        let solo_returns = v
            .performance()
            .unwrap()
            .accounts
            .into_iter()
            .find(|a| a.account_id == solo)
            .unwrap()
            .returns;
        assert_eq!(solo_returns.start.as_deref(), Some("2024-12-01"));
        assert_eq!(solo_returns.since_start.as_deref(), Some("10.00"));
    }
}

#[test]
fn upgrading_v16_investment_trim_with_existing_marker_propagates_to_split_transfer_account() {
    let (dir, mut v) = vault();
    let ira1 = account(&mut v, "IRA One", "retirement");
    let ira2 = account(&mut v, "IRA Two", "retirement");
    for (date, amount) in [
        ("2024-12-01", 100_000),
        ("2025-01-15", 200_000),
        ("2025-02-28", 220_000),
    ] {
        v.set_balance(ira2, date, Cents(amount)).unwrap();
    }
    v.close().unwrap();
    let conn = old_schema(&dir, 16);
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, '2024-12-20')
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        [format!("returns_trimmed_through:{ira1}")],
    )
    .unwrap();
    drop(conn);
    let v = Vault::open(dir.path(), PASS).unwrap();
    let p = v.performance().unwrap();
    let ira2_returns = p
        .accounts
        .iter()
        .find(|a| a.account_id == ira2)
        .unwrap()
        .returns
        .clone();
    assert_eq!(ira2_returns.start.as_deref(), Some("2025-01-15"));
    assert_eq!(ira2_returns.since_start.as_deref(), Some("10.00"));
    assert_eq!(p.history.len(), 3);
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

fn holding(symbol: &str, value: i64) -> HoldingInput {
    HoldingInput {
        symbol: symbol.into(),
        name: None,
        quantity: "10".into(),
        price: None,
        value: Cents(value),
        cost_basis: None,
    }
}

fn transaction(v: &mut Vault, account_id: i64, date: &str, amount: i64) -> i64 {
    v.add_transaction(NewTransaction {
        account_id,
        date: date.into(),
        amount: Cents(amount),
        description: "Deposit".into(),
        category_id: None,
        note: None,
    })
    .unwrap()
}

fn archive(v: &mut Vault, id: i64) {
    v.update_account(
        id,
        AccountUpdate {
            archived: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
}

#[test]
fn expected_payments_only_match_the_surviving_account_after_merge() {
    let (_dir, mut v) = vault();
    let from = account(&mut v, "Former feed", "checking");
    let into = account(&mut v, "Current feed", "checking");
    let other = account(&mut v, "Other bank", "checking");
    let income = v.add_category("Pension", None, "income").unwrap();
    let amount = Cents(120_000);
    v.save_income_stream(IncomeStream {
        id: 0,
        name: "Monthly pension".into(),
        account_id: Some(from),
        account: None,
        min: amount,
        max: amount,
        payer: String::new(),
        day: 8,
        biweekly_anchor: None,
        window_days: 1,
        category_id: Some(income),
        category: None,
        start_month: None,
        end_month: None,
    })
    .unwrap();
    v.merge_accounts(from, into).unwrap();
    transaction(&mut v, other, "2026-03-08", amount.0);
    assert_eq!(v.match_income_streams().unwrap(), 0);
    transaction(&mut v, into, "2026-03-09", amount.0);
    assert_eq!(v.match_income_streams().unwrap(), 1);
    assert_eq!(v.income_streams().unwrap()[0].account_id, Some(into));
    for row in v.transactions(&TransactionFilter::default()).unwrap().rows {
        assert_eq!(row.category_id, (row.account_id == into).then_some(income));
    }
}

#[test]
fn direct_delete_and_trim_remove_the_account_from_every_saved_plan() {
    for trim in [false, true] {
        let (_dir, mut v) = vault();
        account(&mut v, "Cash", "checking");
        let keep = account(&mut v, "Keep IRA", "retirement");
        let old = account(&mut v, "Former IRA", "retirement");
        v.set_balance(keep, "2025-12-31", Cents(30_000)).unwrap();
        v.set_balance(old, "2024-12-31", Cents(50_000)).unwrap();
        let mut plan = v.retirement_template().unwrap().plan;
        let retained: Vec<_> = plan
            .accounts
            .iter()
            .filter(|a| a.account_id != old)
            .cloned()
            .collect();
        for name in ["Active", "Second scenario"] {
            plan.name = name.into();
            v.save_retirement_plan(0, &plan).unwrap();
        }
        if trim {
            archive(&mut v, old);
            assert_eq!(
                v.trim_history("2025-01-01", true).unwrap().accounts,
                ["Former IRA"]
            );
        } else {
            v.delete_account(old).unwrap();
        }
        assert_eq!(v.rmd_tracker(2026, "2026-03-01").unwrap().accounts.len(), 1);
        let new = account(&mut v, "Unrelated account", "checking");
        assert_eq!(new, old);
        v.set_balance(new, "2025-12-31", Cents(1_000_000)).unwrap();
        let plans = v.retirement_plans().unwrap();
        assert_eq!(plans.len(), 2);
        for p in plans {
            assert_eq!(p.plan.accounts, retained);
            assert_eq!(
                v.retirement_projection(&p.plan).unwrap().starting_total,
                Cents(30_000)
            );
        }
    }
}

fn figures(required: Option<i64>, taken: Option<i64>) -> RmdFigures {
    RmdFigures {
        required: required.map(Cents),
        taken: taken.map(Cents),
    }
}

#[test]
fn rmd_figures_merge_by_year_and_field_and_clear_on_deletion_or_trim() {
    let (_dir, mut v) = vault();
    let into = account(&mut v, "Keep IRA", "retirement");
    let from = account(&mut v, "Former IRA", "retirement");
    for id in [from, into] {
        v.set_balance(id, "2024-12-31", Cents(200_000)).unwrap();
    }
    for (year, id, entries) in [
        (2025, from, figures(Some(10_000), Some(0))),
        (2026, from, figures(None, Some(20_000))),
        (2026, into, figures(Some(40_000), None)),
        (2027, from, figures(Some(50_000), None)),
        (2027, into, figures(Some(60_000), None)),
    ] {
        v.save_rmd_figures(year, id, entries).unwrap();
    }
    let error = v.merge_accounts(from, into).unwrap_err().to_string();
    assert!(
        error.contains("2027") && error.contains("required"),
        "{error}"
    );
    let entered = |v: &Vault, year, id| {
        v.rmd_tracker(year, &format!("{year}-06-01"))
            .unwrap()
            .accounts
            .into_iter()
            .find(|a| a.account_id == id)
            .unwrap()
            .entered
    };
    assert_eq!(entered(&v, 2025, from), figures(Some(10_000), Some(0)));
    assert_eq!(entered(&v, 2026, into), figures(Some(40_000), None));
    v.save_rmd_figures(2027, from, figures(Some(60_000), None))
        .unwrap();
    v.merge_accounts(from, into).unwrap();
    let reused = account(&mut v, "Unrelated IRA", "retirement");
    assert_eq!(reused, from);
    v.set_balance(reused, "2024-12-31", Cents(200_000)).unwrap();
    for (year, expected) in [
        (2025, figures(Some(10_000), Some(0))),
        (2026, figures(Some(40_000), Some(20_000))),
        (2027, figures(Some(60_000), None)),
    ] {
        assert_eq!(entered(&v, year, into), expected);
        assert_eq!(entered(&v, year, reused), RmdFigures::default());
    }
    for trim in [false, true] {
        v.save_rmd_figures(2026, reused, figures(Some(90_000), Some(90_000)))
            .unwrap();
        if trim {
            archive(&mut v, reused);
            assert_eq!(
                v.trim_history("2025-01-01", true).unwrap().accounts.len(),
                1
            );
        } else {
            v.delete_account(reused).unwrap();
        }
        assert_eq!(account(&mut v, "Unrelated IRA", "retirement"), reused);
        v.set_balance(reused, "2024-12-31", Cents(200_000)).unwrap();
        assert_eq!(entered(&v, 2026, reused), RmdFigures::default());
    }
}

#[test]
fn returns_and_trim_use_the_transfer_part_on_its_posting_date() {
    let (_dir, mut v) = vault();
    let id = account(&mut v, "IRA", "retirement");
    let transfer = v.add_category("Contribution", None, "transfer").unwrap();
    let income = v.add_category("Fund income", None, "income").unwrap();
    let deposit = transaction(&mut v, id, "2025-12-30", 1_000_000);
    v.set_splits(
        deposit,
        vec![
            SplitInput {
                category_id: Some(transfer),
                amount: Cents(900_000),
                note: None,
            },
            SplitInput {
                category_id: Some(income),
                amount: Cents(100_000),
                note: None,
            },
        ],
    )
    .unwrap();
    v.save_rule(Rule {
        id: 0,
        priority: 1,
        field: "description".into(),
        pattern: "Deposit".into(),
        account_id: Some(id),
        category_id: None,
        merchant: None,
        month_day: Some(1),
    })
    .unwrap();
    let row = v
        .transactions(&TransactionFilter::default())
        .unwrap()
        .rows
        .pop()
        .unwrap();
    assert_eq!(row.budget_date.as_deref(), Some("2026-01-01"));
    for (date, balance) in [
        ("2025-12-01", 1_000_000),
        ("2025-12-31", 2_000_000),
        ("2026-01-15", 2_200_000),
    ] {
        v.set_balance(id, date, Cents(balance)).unwrap();
    }
    let performance = v.performance().unwrap();
    assert_eq!(performance.household.since_start.as_deref(), Some("21.00"));
    assert_eq!(performance.uncategorized, 0);
    v.trim_history("2025-12-31", true).unwrap();
    let after = v.performance().unwrap();
    assert_eq!(after.history.len(), 3);
    assert_eq!(
        after.accounts[0].returns.start.as_deref(),
        Some("2025-12-31")
    );
    assert_eq!(after.household.since_start.as_deref(), Some("10.00"));
}

fn observe_empty(v: &mut Vault, id: i64, date: &str) {
    v.link_source("test", "empty", id).unwrap();
    v.import(&Batch {
        source: "test".into(),
        accounts: vec![SourceAccount {
            source_account_id: "empty".into(),
            name: "Brokerage".into(),
            institution: None,
            kind: AccountKind::Brokerage,
            mask: None,
        }],
        holdings_snapshots: vec![HoldingsSnapshot {
            source_account_id: "empty".into(),
            as_of: date.into(),
            complete: true,
        }],
        ..Default::default()
    })
    .unwrap();
}

#[test]
fn merge_keeps_positions_and_their_derived_or_reported_valuation_together() {
    let (_dir, mut v) = vault();
    let into = account(&mut v, "Keep", "brokerage");
    let from = account(&mut v, "Move", "brokerage");
    let jan = "2026-01-31";
    let feb = "2026-02-28";
    let mar = "2026-03-31";
    let apr = "2026-04-30";
    let may = "2026-05-31";
    v.set_holdings(
        into,
        jan,
        vec![holding("A", 150_000), holding("B", 150_000)],
    )
    .unwrap();
    v.set_holdings(
        from,
        jan,
        vec![holding("B", 150_000), holding("C", 300_000)],
    )
    .unwrap();
    v.set_holdings(from, feb, vec![holding("OLD", 9_000_000)])
        .unwrap();
    observe_empty(&mut v, into, feb);
    v.set_balance(into, feb, Cents::ZERO).unwrap();
    v.set_holdings(into, mar, vec![holding("KEEP", 125_000)])
        .unwrap();
    observe_empty(&mut v, from, mar);
    v.set_holdings(into, apr, vec![holding("STALE", 250_000)])
        .unwrap();
    v.set_holdings(from, apr, vec![holding("FUND", 180_000)])
        .unwrap();
    v.set_balance(from, apr, Cents(200_000)).unwrap(); // includes cash
    v.set_holdings(from, may, vec![holding("OLD", 900_000)])
        .unwrap();
    observe_empty(&mut v, into, may);
    v.set_balance(into, may, Cents::ZERO).unwrap();

    v.merge_accounts(from, into).unwrap();
    for (date, balance) in [
        (jan, 600_000),
        (feb, 0),
        (mar, 125_000),
        (apr, 200_000),
        (may, 0),
    ] {
        assert_eq!(
            v.balance_on(into, AccountKind::Brokerage, date).unwrap(),
            Some(Cents(balance)),
            "{date}"
        );
    }
    assert!(v.investments().unwrap().holdings.is_empty());
    assert_eq!(
        v.net_worth("2026-05", "2026-05").unwrap()[0].net_worth,
        Cents::ZERO
    );
}

#[test]
fn a_conflicting_position_selects_one_entire_dated_snapshot() {
    let (_dir, mut v) = vault();
    let from = account(&mut v, "Former brokerage", "brokerage");
    let into = account(&mut v, "Surviving brokerage", "brokerage");
    let date = "2026-04-30";
    v.set_holdings(
        from,
        date,
        vec![holding("SHARED", 130_000), holding("OLD", 80_000)],
    )
    .unwrap();
    v.set_holdings(
        into,
        date,
        vec![holding("SHARED", 150_000), holding("KEEP", 50_000)],
    )
    .unwrap();
    v.merge_accounts(from, into).unwrap();
    let report = v.investments().unwrap();
    assert_eq!(report.holdings.len(), 2);
    assert_eq!(report.total_value, Cents(200_000));
    assert_eq!(v.account(into).unwrap().balance, Some(Cents(200_000)));
}

#[test]
fn v17_repairs_a_merge_already_saved_by_v16() {
    let (dir, mut v) = vault();
    let into = account(&mut v, "Keep", "brokerage");
    let from = account(&mut v, "Old feed", "brokerage");
    let jan = "2025-01-31";
    let feb = "2025-02-28";
    v.set_holdings(into, jan, vec![holding("KEEP", 300_000)])
        .unwrap();
    v.set_holdings(from, jan, vec![holding("MOVE", 300_000)])
        .unwrap();
    observe_empty(&mut v, into, feb);
    v.set_balance(into, feb, Cents::ZERO).unwrap();
    v.set_holdings(from, feb, vec![holding("STALE", 9_000_000)])
        .unwrap();
    v.close().unwrap();
    let conn = old_schema(&dir, 16);
    for table in ["balances", "holdings"] {
        conn.execute(
            &format!("UPDATE OR IGNORE {table} SET account_id = ?2 WHERE account_id = ?1"),
            rusqlite::params![from, into],
        )
        .unwrap();
    }
    conn.execute("DELETE FROM accounts WHERE id = ?1", [from])
        .unwrap();
    drop(conn);
    let v = Vault::open(dir.path(), PASS).unwrap();
    assert_eq!(
        v.balance_on(into, AccountKind::Brokerage, jan).unwrap(),
        Some(Cents(600_000))
    );
    assert_eq!(v.account(into).unwrap().balance, Some(Cents::ZERO));
    assert!(v.investments().unwrap().holdings.is_empty());
}

#[test]
fn fidelity_basis_needs_distinct_choices_for_identical_accounts() {
    let (_dir, mut v) = vault();
    let first = account(&mut v, "Individual", "brokerage");
    let second = account(&mut v, "Individual", "brokerage");
    let date = "2026-01-31";
    for id in [first, second] {
        v.set_holdings(id, date, vec![holding("FUND", 150_000)])
            .unwrap();
    }
    v.set_cost_basis(first, "FUND", "10", Cents(30_000))
        .unwrap();
    let csv = "Account Number,Account Name,Symbol,Description,Quantity,Current Value,Cost Basis Total\n\
               A11110001,Individual,FUND,Index Fund,10,$1500,$800\n\
               A11110002,Individual,FUND,Index Fund,10,$1500,$900\n";
    let preview = v.cost_basis_preview(csv).unwrap();
    assert_eq!(preview.accounts.len(), 2);
    assert!(
        preview
            .accounts
            .iter()
            .all(|row| row.suggested_account_id.is_none())
    );
    let mut links = [
        BasisLink {
            account_number: "A11110001".into(),
            account_id: first,
        },
        BasisLink {
            account_number: "A11110002".into(),
            account_id: first,
        },
    ];
    let before = v.investments().unwrap();
    assert!(v.save_cost_basis(csv, date, &links).is_err());
    assert_eq!(v.investments().unwrap(), before);
    links[1].account_id = second;
    assert_eq!(v.save_cost_basis(csv, date, &links).unwrap(), 2);
    let holdings = v.investments().unwrap().holdings;
    for (id, basis) in [(first, 80_000), (second, 90_000)] {
        assert_eq!(
            holdings
                .iter()
                .find(|h| h.account_id == id)
                .unwrap()
                .cost_basis,
            Some(Cents(basis))
        );
    }
}

#[test]
fn restore_refuses_a_short_or_zeroed_last_commit_and_keeps_the_live_vault() {
    let (live, mut current) = vault();
    current.meta_set("note", "live vault").unwrap();
    current.close().unwrap();
    let live_db = fs::read(live.path().join(DB_FILE)).unwrap();
    let live_key = fs::read(live.path().join(KEY_FILE)).unwrap();

    let (writer, v) = vault();
    v.close().unwrap();
    let mut v = Vault::open(writer.path(), PASS).unwrap();
    let id = "20261128-120000-set-aside";
    let backup = live.path().join("backups").join(id);
    fs::create_dir_all(&backup).unwrap();
    for name in [DB_FILE, KEY_FILE] {
        fs::copy(writer.path().join(name), backup.join(name)).unwrap();
    }
    v.meta_set("note", "first commit").unwrap();
    v.meta_set("note", "final commit").unwrap();
    let bytes = fs::read(writer.path().join("aureum.db-wal")).unwrap();
    let page_size = u32::from_be_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let last = bytes.len() - (24 + page_size);
    assert!(last >= 32 + 24 + page_size);
    assert_ne!(&bytes[last + 4..last + 8], &[0; 4]);
    let wal = backup.join("aureum.db-wal");
    let mut zeroed = bytes.clone();
    zeroed[last..].fill(0);
    let mut torn = bytes.clone();
    torn[last + 12] ^= 1; // same generation counter, damaged salt and checksum
    torn[last + 20] ^= 1;
    for damaged in [
        &bytes[..last + 1],
        &bytes[..bytes.len() - 1],
        &zeroed,
        &torn,
    ] {
        fs::write(&wal, damaged).unwrap();
        let message = check_backup(live.path(), id, PASS).unwrap_err().to_string();
        assert!(message.contains("commit"), "{message}");
        assert!(restore(live.path(), id, PASS).is_err());
        assert_eq!(fs::read(live.path().join(DB_FILE)).unwrap(), live_db);
        assert_eq!(fs::read(live.path().join(KEY_FILE)).unwrap(), live_key);
        assert_eq!(fs::read(&wal).unwrap(), damaged);
        assert_eq!(fs::read_dir(backup.parent().unwrap()).unwrap().count(), 1);
    }
    let empty = tempfile::tempdir().unwrap();
    let set_aside = empty.path().join("backups").join(id);
    fs::create_dir_all(&set_aside).unwrap();
    for name in [DB_FILE, KEY_FILE, "aureum.db-wal"] {
        fs::copy(backup.join(name), set_aside.join(name)).unwrap();
    }
    assert!(aureum_vault::restore_set_aside(empty.path(), id).is_err());
    assert!(!Vault::exists(empty.path()));
    fs::write(&wal, bytes).unwrap();
    let restored = restore(live.path(), id, PASS).unwrap();
    assert_eq!(
        restored.meta_get("note").unwrap().as_deref(),
        Some("final commit")
    );
}

#[test]
fn restore_accepts_the_current_commit_before_an_actual_previous_wal_generation() {
    let live = tempfile::tempdir().unwrap();
    let (writer, v) = vault();
    v.close().unwrap();
    let mut v = Vault::open(writer.path(), PASS).unwrap();
    for i in 0..5 {
        v.meta_set("generation", &i.to_string()).unwrap();
    }
    let conn = fixture_connection(&writer);
    let busy: bool = conn
        .query_row("PRAGMA wal_checkpoint(RESTART)", [], |r| r.get(0))
        .unwrap();
    assert!(!busy);
    v.meta_set("generation", "current commit").unwrap();
    let id = "20261128-120000-set-aside";
    let backup = live.path().join("backups").join(id);
    fs::create_dir_all(&backup).unwrap();
    for name in [DB_FILE, KEY_FILE, "aureum.db-wal"] {
        fs::copy(writer.path().join(name), backup.join(name)).unwrap();
    }
    let bytes = fs::read(backup.join("aureum.db-wal")).unwrap();
    let page_size = u32::from_be_bytes(bytes[8..12].try_into().unwrap()) as usize;
    assert!(
        bytes[32..]
            .chunks_exact(24 + page_size)
            .any(|f| f[8..16] != bytes[16..24])
    );
    let restored = restore(live.path(), id, PASS).unwrap();
    assert_eq!(
        restored.meta_get("generation").unwrap().as_deref(),
        Some("current commit")
    );
}
