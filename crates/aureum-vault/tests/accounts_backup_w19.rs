use aureum_core::Cents;
use aureum_vault::{
    AccountUpdate, BasisLink, DB_FILE, HoldingInput, KEY_FILE, NewAccount, NewTransaction,
    TransactionUpdate, Vault,
};
use std::fs;

const PASS: &str = "synthetic test passphrase";
const CUTOFF: &str = "2025-01-01";

fn vault() -> (tempfile::TempDir, Vault) {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), PASS).unwrap();
    (dir, vault)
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

fn archive(v: &mut Vault, id: i64, archived: bool) {
    v.update_account(
        id,
        AccountUpdate {
            archived: Some(archived),
            ..Default::default()
        },
    )
    .unwrap();
}

fn holding(symbol: &str) -> HoldingInput {
    HoldingInput {
        symbol: symbol.into(),
        name: None,
        quantity: "10".into(),
        price: None,
        value: Cents(150_000),
        cost_basis: None,
    }
}

fn transaction(v: &mut Vault, id: i64, date: &str, cents: i64, category_id: Option<i64>) -> i64 {
    v.add_transaction(NewTransaction {
        account_id: id,
        date: date.into(),
        amount: Cents(cents),
        description: "Test deposit or withdrawal".into(),
        category_id,
        note: None,
    })
    .unwrap()
}

#[test]
fn trim_keeps_closed_accounts_with_newer_holdings_even_without_a_reported_balance() {
    let (_dir, mut v) = vault();
    let id = account(&mut v, "Closed brokerage", "brokerage");
    v.set_balance(id, "2024-12-31", Cents(100_000)).unwrap();
    v.set_holdings(id, "2025-01-02", vec![holding("ABC")])
        .unwrap();
    v.delete_balance(id, "2025-01-02").unwrap();
    v.set_cost_basis(id, "ABC", "10", Cents(90_000)).unwrap();
    archive(&mut v, id, true);

    let preview = v.trim_history(CUTOFF, false).unwrap();
    assert!(preview.accounts.is_empty());
    assert_eq!(preview.balances, 0);
    assert_eq!(v.trim_history(CUTOFF, true).unwrap(), preview);
    assert!(v.account(id).unwrap().archived);
    assert_eq!(v.balances(id).unwrap()[0].as_of, "2024-12-31");
    archive(&mut v, id, false);
    let report = v.investments().unwrap();
    let h = report.holdings.iter().find(|h| h.symbol == "ABC").unwrap();
    assert_eq!(h.as_of, "2025-01-02");
    assert_eq!(h.cost_basis, Some(Cents(90_000)));
}

#[test]
fn trim_opening_replays_cutoff_day_edits_and_keeps_reported_end_of_day_balances() {
    let (_dir, mut v) = vault();
    let rolled = account(&mut v, "Checking", "checking");
    let reported = account(&mut v, "Savings", "savings");
    for id in [rolled, reported] {
        v.set_balance(id, "2024-12-01", Cents(100_000)).unwrap();
        transaction(&mut v, id, "2024-12-15", 10_000, None);
    }
    let existing = transaction(&mut v, rolled, CUTOFF, 10_000, None);
    let posted = transaction(&mut v, reported, CUTOFF, 10_000, None);
    v.set_balance(reported, CUTOFF, Cents(120_000)).unwrap();
    v.trim_history(CUTOFF, true).unwrap();
    assert_eq!(v.balances(rolled).unwrap()[0].as_of, "2024-12-31");
    assert_eq!(v.balances(reported).unwrap()[0].source, "manual");

    let worth = |v: &Vault| v.net_worth("2025-01", "2025-01").unwrap()[0].net_worth;
    assert_eq!(worth(&v), Cents(240_000));
    for id in [existing, posted] {
        v.update_transaction(
            id,
            TransactionUpdate {
                amount: Some(Cents(20_000)),
                ..Default::default()
            },
        )
        .unwrap();
    }
    assert_eq!(worth(&v), Cents(250_000));
    transaction(&mut v, rolled, CUTOFF, 5_000, None);
    assert_eq!(worth(&v), Cents(255_000));
    v.delete_transaction(existing).unwrap();
    assert_eq!(worth(&v), Cents(235_000));
    assert_eq!(v.trim_history(CUTOFF, false).unwrap().balances, 0);
}

#[test]
fn trim_omits_return_intervals_with_removed_contributions_or_withdrawals() {
    let (_dir, mut v) = vault();
    let deposit = account(&mut v, "Brokerage with contribution", "brokerage");
    let withdrawal = account(&mut v, "Brokerage with withdrawal", "brokerage");
    let transfer = v
        .add_category("Portfolio transfer", None, "transfer")
        .unwrap();
    for (id, opening, flow) in [(deposit, 100_000, 100_000), (withdrawal, 200_000, -100_000)] {
        let closing = opening + flow;
        v.set_balance(id, "2024-12-01", Cents(opening)).unwrap();
        transaction(&mut v, id, "2024-12-20", flow, Some(transfer));
        v.set_balance(id, "2025-01-02", Cents(closing)).unwrap();
        v.set_balance(id, "2025-03-02", Cents(closing * 11 / 10))
            .unwrap();
    }
    assert_eq!(
        v.performance().unwrap().household.since_start.as_deref(),
        Some("10.00")
    );
    assert_eq!(v.trim_history(CUTOFF, true).unwrap().transactions, 2);
    let report = v.performance().unwrap();
    assert_eq!(report.history[0].date, "2024-12-01");
    assert_eq!(report.history[0].value, Cents(300_000));
    assert_eq!(report.household.since_start.as_deref(), Some("10.00"));
    for account in report.accounts {
        assert_eq!(account.returns.start.as_deref(), Some("2025-01-02"));
        assert_eq!(account.returns.since_start.as_deref(), Some("10.00"));
    }
    assert_eq!(
        v.net_worth("2024-12", "2024-12").unwrap()[0].net_worth,
        Cents(300_000)
    );
}

#[test]
fn past_balances_reports_ambiguous_accounts_without_writing_any_rows() {
    let (_dir, mut v) = vault();
    let unique = account(&mut v, "Savings", "savings");
    let first = account(&mut v, "Brokerage", "brokerage");
    let second = account(&mut v, "Brokerage", "brokerage");
    let error = v
        .import_balance_history(
            "Date,Account,Balance\n2024-12-01,Savings,1000.00\n\
             2024-12-01,Brokerage,2000.00\n2024-12-01,Brokerage,9000.00\n",
        )
        .unwrap_err();
    assert!(error.to_string().contains("More than one account is named"));
    assert!(error.to_string().contains("Brokerage"));
    for id in [unique, first, second] {
        assert!(v.balances(id).unwrap().is_empty());
    }
}

#[test]
fn merge_preserves_downloaded_and_entered_basis_for_moved_holdings() {
    let (_dir, mut v) = vault();
    let into = account(&mut v, "Brokerage", "brokerage");
    let from = account(&mut v, "Duplicate brokerage", "brokerage");
    v.set_holdings(into, CUTOFF, vec![holding("KEEP"), holding("SHARED")])
        .unwrap();
    v.set_holdings(
        from,
        CUTOFF,
        vec![holding("MOVE"), holding("FUND"), holding("SHARED")],
    )
    .unwrap();
    v.set_cost_basis(into, "KEEP", "10", Cents(50_000)).unwrap();
    v.set_cost_basis(into, "SHARED", "10", Cents(60_000))
        .unwrap();
    v.save_cost_basis(
        "Account Number,Account Name,Symbol,Description,Quantity,Current Value,Cost Basis Total\n\
         Z11112222,Individual,FUND,INDEX FUND,10,$1500.00,$700.00\n",
        CUTOFF,
        &[BasisLink {
            account_number: "Z11112222".into(),
            account_id: from,
        }],
    )
    .unwrap();
    v.set_cost_basis(from, "MOVE", "10", Cents(80_000)).unwrap();
    v.set_cost_basis(from, "SHARED", "10", Cents(90_000))
        .unwrap();

    v.merge_accounts(from, into).unwrap();
    assert!(v.account(from).is_err());
    let report = v.investments().unwrap();
    for (symbol, cents) in [
        ("KEEP", 50_000),
        ("SHARED", 60_000),
        ("FUND", 70_000),
        ("MOVE", 80_000),
    ] {
        let h = report.holdings.iter().find(|h| h.symbol == symbol).unwrap();
        assert_eq!(h.account_id, into);
        assert_eq!(h.cost_basis, Some(Cents(cents)), "{symbol}");
        if symbol == "FUND" {
            assert_eq!(
                h.basis_from.as_deref(),
                Some("Fidelity download, 2025-01-01")
            );
        }
    }
    let reused = account(&mut v, "Unrelated brokerage", "brokerage");
    assert_eq!(reused, from);
    v.set_holdings(reused, CUTOFF, vec![holding("MOVE")])
        .unwrap();
    assert_eq!(
        v.investments()
            .unwrap()
            .holdings
            .iter()
            .find(|h| h.account_id == reused)
            .unwrap()
            .cost_basis,
        None
    );
}

#[test]
fn both_direct_deletion_and_trim_clear_basis_before_an_account_id_is_reused() {
    let (_dir, mut v) = vault();
    for trim in [false, true] {
        let old = account(&mut v, "Old brokerage", "brokerage");
        v.set_holdings(old, "2024-12-01", vec![holding("ABC")])
            .unwrap();
        v.set_cost_basis(old, "ABC", "10", Cents(90_000)).unwrap();
        if trim {
            archive(&mut v, old, true);
            assert_eq!(
                v.trim_history(CUTOFF, true).unwrap().accounts,
                ["Old brokerage"]
            );
        } else {
            v.delete_account(old).unwrap();
        }
        let new = account(&mut v, "Unrelated brokerage", "brokerage");
        assert_eq!(new, old);
        v.set_holdings(new, CUTOFF, vec![holding("ABC")]).unwrap();
        assert_eq!(v.investments().unwrap().holdings[0].cost_basis, None);
        v.delete_account(new).unwrap();
    }
}

#[test]
fn restore_rejects_corruption_in_a_complete_commit_frame_before_replacing_the_vault() {
    let (live, mut v) = vault();
    v.meta_set("note", "keep live note").unwrap();
    v.close().unwrap();
    let live_db = fs::read(live.path().join(DB_FILE)).unwrap();
    let live_key = fs::read(live.path().join(KEY_FILE)).unwrap();

    let (writer, v) = vault();
    v.close().unwrap();
    let mut v = Vault::open(writer.path(), PASS).unwrap();
    let id = "20261125-120000-set-aside";
    let backup = live.path().join("backups").join(id);
    fs::create_dir_all(&backup).unwrap();
    for name in [DB_FILE, KEY_FILE] {
        fs::copy(writer.path().join(name), backup.join(name)).unwrap();
    }
    v.meta_set("note", "older committed note").unwrap();
    v.meta_set("note", "latest committed note").unwrap();
    let mut bytes = fs::read(writer.path().join("aureum.db-wal")).unwrap();
    let page_size = u32::from_be_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let frame_size = 24 + page_size;
    assert_eq!((bytes.len() - 32) % frame_size, 0);
    let last = bytes.len() - frame_size;
    assert!(last >= 32 + frame_size);
    assert_ne!(
        &bytes[last + 4..last + 8],
        &[0; 4],
        "expected a commit frame"
    );
    let wal = backup.join("aureum.db-wal");
    fs::write(&wal, &bytes).unwrap();
    aureum_vault::check_backup(live.path(), id, PASS).unwrap();

    // Damage the page and the salt in separate copies of the complete commit.
    for offset in [last + 24 + 100, last + 8] {
        bytes[offset] ^= 1;
        fs::write(&wal, &bytes).unwrap();
        bytes[offset] ^= 1;
        let result = aureum_vault::restore(live.path(), id, PASS);
        assert!(
            matches!(result, Err(ref e) if e.to_string().contains("damaged write-ahead log frame"))
        );
        assert_eq!(fs::read(live.path().join(DB_FILE)).unwrap(), live_db);
        assert_eq!(fs::read(live.path().join(KEY_FILE)).unwrap(), live_key);
    }
    assert_eq!(
        fs::read_dir(live.path().join("backups")).unwrap().count(),
        1
    );
    assert_eq!(
        Vault::open(live.path(), PASS)
            .unwrap()
            .meta_get("note")
            .unwrap()
            .as_deref(),
        Some("keep live note")
    );
}
