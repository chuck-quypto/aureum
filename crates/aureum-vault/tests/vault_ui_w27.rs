use aureum_core::{
    Cents,
    ingest::{AccountKind, Batch, Holding, SourceAccount, Transaction},
};
use aureum_vault::{
    DB_FILE, HoldingInput, KEY_FILE, NewAccount, NewTransaction, RmdFigures, TaxYearSettings,
    TransactionFilter, TransactionUpdate, Vault, check_backup, restore,
};
use std::fs;

const PASS: &str = "synthetic wave 27 passphrase";
const DAY: &str = "2025-01-01";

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

fn position(quantity: &str, basis: Option<i64>) -> HoldingInput {
    HoldingInput {
        symbol: "FUND".into(),
        name: None,
        quantity: quantity.into(),
        price: None,
        value: Cents(10_000_000),
        cost_basis: basis.map(Cents),
    }
}

#[test]
fn restore_checks_each_surviving_wal_index_header() {
    let (writer, initial) = vault();
    initial.close().unwrap();
    let mut v = Vault::open(writer.path(), PASS).unwrap();
    let (live, mut outgoing) = vault();
    outgoing.meta_set("note", "outgoing data").unwrap();
    outgoing.close().unwrap();
    let original = fs::read(live.path().join(DB_FILE)).unwrap();
    let id = "20251128-120000-set-aside";
    let backup = live.path().join("backups").join(id);
    fs::create_dir_all(&backup).unwrap();
    let wal = "aureum.db-wal";
    let shm = "aureum.db-shm";
    v.meta_set("note", "first commit").unwrap();
    let prefix = fs::read(writer.path().join(wal)).unwrap();
    let earlier = fs::read(writer.path().join(shm)).unwrap();
    v.meta_set("note", "second commit").unwrap();
    let complete = fs::read(writer.path().join(wal)).unwrap();
    let latest = fs::read(writer.path().join(shm)).unwrap();
    assert_ne!(earlier[..48], latest[..48]);
    assert!(complete.starts_with(&prefix));
    for name in [DB_FILE, KEY_FILE] {
        fs::copy(writer.path().join(name), backup.join(name)).unwrap();
    }
    let mut second_only = latest.clone();
    second_only[..48].fill(0);
    let mut disagreeing = latest.clone();
    disagreeing[48..96].copy_from_slice(&earlier[..48]);
    for index in [&latest[..48], &second_only, &disagreeing] {
        fs::write(backup.join(shm), index).unwrap();
        fs::write(backup.join(wal), &prefix).unwrap();
        assert!(
            check_backup(live.path(), id, PASS)
                .unwrap_err()
                .to_string()
                .contains("missing a commit")
        );
        assert!(restore(live.path(), id, PASS).is_err());
        assert_eq!(fs::read(live.path().join(DB_FILE)).unwrap(), original);
        fs::write(backup.join(wal), &complete).unwrap();
        check_backup(live.path(), id, PASS).unwrap();
    }
}

#[test]
fn csv_aliases_with_the_same_id_and_distinct_payments_stay_unmerged() {
    let (dir, mut v) = vault();
    let batch = |key: &str, date: &str, cents, text: &str| Batch {
        source: "csv".into(),
        accounts: vec![SourceAccount {
            source_account_id: key.into(),
            name: key.into(),
            kind: AccountKind::Checking,
            institution: None,
            mask: None,
        }],
        transactions: vec![Transaction {
            source_account_id: key.into(),
            source_txn_id: "1".into(),
            date: date.into(),
            amount: Cents(cents),
            description: text.into(),
            merchant: None,
            pending: false,
            category_hint: None,
            raw: serde_json::Value::Null,
        }],
        ..Default::default()
    };
    let rent = batch("January CSV", "2025-01-03", -100_000, "Rent");
    let groceries = batch("February CSV", "2025-02-04", -2_500, "Groceries");
    let into = v.import(&rent).unwrap().coverage[0].account_id;
    let from = v.import(&groceries).unwrap().coverage[0].account_id;
    let review = v.account_merge_review(from, into).unwrap();
    assert_eq!(review.rows.len(), 2);
    assert!(
        review
            .conflicts
            .iter()
            .any(|reason| reason.contains("source ID"))
    );
    let shown = serde_json::to_value(&review).unwrap();
    assert_eq!(shown["rows"][0]["conflicting_source_id"], "1");
    assert_eq!(shown["rows"][1]["conflicting_source_id"], "1");
    assert!(v.merge_accounts(from, into).is_err());
    let choices: Vec<_> = review.rows.iter().map(|row| (row.id, None)).collect();
    assert!(
        v.merge_accounts_with_review(from, into, &review.generation, &choices)
            .is_err()
    );
    v.close().unwrap();
    let mut v = Vault::open(dir.path(), PASS).unwrap();
    v.import(&groceries).unwrap();
    v.import(&rent).unwrap();
    let transactions = v.transactions(&TransactionFilter::default()).unwrap();
    assert_eq!(transactions.total, 2);
    assert_eq!(transactions.sum, Cents(-102_500));
    assert_eq!(v.account(from).unwrap().transaction_count, 1);
    assert_eq!(v.account(into).unwrap().transaction_count, 1);
}

#[test]
fn equal_decimal_holdings_keep_basis_across_manual_and_finance_snapshots() {
    for imported in [false, true] {
        let (_dir, mut v) = vault();
        let from = account(&mut v, "Owner holding", "brokerage");
        v.set_holdings(from, DAY, vec![position("100", Some(6_000_000))])
            .unwrap();
        let into = if imported {
            let batch = Batch {
                source: "finance".into(),
                accounts: vec![SourceAccount {
                    source_account_id: "brokerage".into(),
                    name: "Finance holding".into(),
                    kind: AccountKind::Brokerage,
                    institution: None,
                    mask: None,
                }],
                holdings: vec![Holding {
                    source_account_id: "brokerage".into(),
                    as_of: DAY.into(),
                    symbol: "FUND".into(),
                    quantity: "100.000".into(),
                    name: None,
                    price: None,
                    value: Cents(10_000_000),
                    cost_basis: None,
                }],
                ..Default::default()
            };
            v.import(&batch).unwrap();
            v.accounts()
                .unwrap()
                .into_iter()
                .find(|account| account.name == "Finance holding")
                .unwrap()
                .id
        } else {
            let id = account(&mut v, "Second manual entry", "brokerage");
            v.set_holdings(id, DAY, vec![position("100.000", None)])
                .unwrap();
            id
        };
        assert!(
            v.account_merge_review(from, into)
                .unwrap()
                .conflicts
                .is_empty()
        );
        v.merge_accounts(from, into).unwrap();
        let report = v.investments().unwrap();
        assert_eq!(report.holdings.len(), 1);
        assert_eq!(report.known_cost_basis, Cents(6_000_000));
        assert_eq!(report.known_gain, Cents(4_000_000));
    }
}

#[test]
fn merging_saved_basis_keeps_the_covered_shares_and_flags_disagreeing_basis() {
    let (_dir, mut v) = vault();
    let from = account(&mut v, "Owner basis", "brokerage");
    let into = account(&mut v, "Fidelity alias", "brokerage");
    for id in [from, into] {
        v.set_holdings(id, DAY, vec![position("100", None)])
            .unwrap();
    }
    v.set_cost_basis(from, "FUND", "100", Cents(6_000_000))
        .unwrap();
    v.set_cost_basis(into, "FUND", "100", Cents(5_000_000))
        .unwrap();
    let review = v.account_merge_review(from, into).unwrap();
    assert!(
        review
            .conflicts
            .iter()
            .any(|why| why.contains("Saved cost basis differs for FUND"))
    );
    assert!(
        v.merge_accounts_with_review(from, into, &review.generation, &[])
            .is_err()
    );
    assert_eq!(v.accounts().unwrap().len(), 2);

    let mut saved: serde_json::Value =
        serde_json::from_str(&v.meta_get("cost_basis_downloads").unwrap().unwrap()).unwrap();
    saved[into.to_string()] = serde_json::json!({"as_of": DAY, "positions": [
        {"symbol":"FUND", "quantity":"20", "cost_basis":"15000.00"},
    ]});
    v.meta_set("cost_basis_downloads", &saved.to_string())
        .unwrap();
    let review = v.account_merge_review(from, into).unwrap();
    assert!(review.conflicts.is_empty());
    v.merge_accounts_with_review(from, into, &review.generation, &[])
        .unwrap();
    let report = v.investments().unwrap();
    assert_eq!(report.known_cost_basis, Cents(6_000_000));
    assert!(
        report.holdings[0]
            .basis_from
            .as_ref()
            .unwrap()
            .starts_with("Entered by you")
    );
}

fn rmd_accounts(v: &mut Vault) -> [i64; 3] {
    account(v, "Cash", "checking");
    let ids = ["First 401(k)", "Second 401(k)", "Receiving IRA"].map(|name| {
        let id = account(v, name, "retirement");
        v.set_balance(id, "2024-12-31", Cents(10_000_000)).unwrap();
        id
    });
    let mut plan = v.retirement_template().unwrap().plan;
    plan.people[0].birth_year = 1950;
    v.save_retirement_plan(0, &plan).unwrap();
    for id in ids {
        v.save_rmd_figures(
            2025,
            id,
            RmdFigures {
                required: Some(Cents(if id == ids[2] { 0 } else { 500_000 })),
                taken: None,
            },
        )
        .unwrap();
    }
    ids
}

fn post(v: &mut Vault, account_id: i64, date: &str, cents: i64, category_id: Option<i64>) -> i64 {
    v.add_transaction(NewTransaction {
        account_id,
        date: date.into(),
        amount: Cents(cents),
        description: "Synthetic transaction".into(),
        category_id,
        note: None,
    })
    .unwrap()
}

#[test]
fn same_owner_rollover_ambiguity_hides_the_affected_plans_remaining_amount() {
    let (_dir, mut v) = vault();
    let [first, second, receiver] = rmd_accounts(&mut v);
    let transfer = Some(v.add_category("Rollover", None, "transfer").unwrap());
    post(&mut v, first, "2025-05-18", -500_000, transfer);
    post(&mut v, first, "2025-06-01", -500_000, transfer);
    post(&mut v, second, "2025-06-01", -500_000, transfer);
    post(&mut v, receiver, "2025-06-02", 500_000, transfer);
    let tracker = v.rmd_tracker(2025, "2025-06-03").unwrap();
    let a = tracker
        .accounts
        .iter()
        .find(|a| a.account_id == first)
        .unwrap();
    let b = tracker
        .accounts
        .iter()
        .find(|a| a.account_id == second)
        .unwrap();
    assert_eq!(a.confirmed_remaining, Some(Cents::ZERO));
    assert_eq!(b.confirmed_remaining, None);
    assert!(b.rollover_warning.is_some());
    let owner = tracker.people.iter().find(|p| p.id == b.owner).unwrap();
    assert_eq!(owner.confirmed_remaining, None);
    let wire = serde_json::to_value(b).unwrap();
    assert!(wire["remaining"].is_null());
    assert!(wire["taken"].is_null());

    v.save_rmd_figures(
        2025,
        second,
        RmdFigures {
            required: Some(Cents(500_000)),
            taken: Some(Cents::ZERO),
        },
    )
    .unwrap();
    let tracker = v.rmd_tracker(2025, "2025-06-03").unwrap();
    let b = tracker
        .accounts
        .iter()
        .find(|a| a.account_id == second)
        .unwrap();
    assert_eq!(b.confirmed_remaining, Some(Cents(500_000)));
    assert!(b.rollover_warning.is_none());
    assert_eq!(
        tracker
            .people
            .iter()
            .find(|p| p.id == b.owner)
            .unwrap()
            .confirmed_remaining,
        Some(Cents(500_000))
    );
}

#[test]
fn dividends_cannot_offset_distributions_and_unclassified_receipts_require_review() {
    let (_dir, mut v) = vault();
    let [payor, _, receiver] = rmd_accounts(&mut v);
    let transfer = Some(v.add_category("Rollover", None, "transfer").unwrap());
    let dividend = Some(v.add_category("Dividend", None, "income").unwrap());
    post(&mut v, payor, "2025-06-01", -500_000, transfer);
    post(&mut v, receiver, "2025-06-02", 500_000, dividend);
    let payout = |v: &Vault| {
        v.rmd_tracker(2025, "2025-06-03")
            .unwrap()
            .accounts
            .into_iter()
            .find(|a| a.account_id == payor)
            .unwrap()
    };
    let known = payout(&v);
    assert_eq!(known.confirmed_taken, Some(Cents(500_000)));
    assert_eq!(known.confirmed_remaining, Some(Cents::ZERO));
    assert!(known.rollover_warning.is_none());

    let receipt = post(&mut v, receiver, "2025-06-02", 500_000, None);
    let unclear = payout(&v);
    assert_eq!(unclear.confirmed_taken, None);
    assert_eq!(unclear.confirmed_remaining, None);
    assert!(
        unclear
            .rollover_warning
            .as_deref()
            .unwrap()
            .contains("uncategorized")
    );
    v.update_transaction(
        receipt,
        TransactionUpdate {
            category_id: transfer,
            ..Default::default()
        },
    )
    .unwrap();
    let confirmed = payout(&v);
    assert_eq!(confirmed.confirmed_taken, Some(Cents::ZERO));
    assert_eq!(confirmed.confirmed_remaining, Some(Cents(500_000)));
    assert!(confirmed.rollover_warning.is_none());
}

#[test]
fn changed_shares_offer_an_estimate_until_the_owner_confirms_total_basis() {
    let (_dir, mut v) = vault();
    let id = account(&mut v, "Brokerage", "brokerage");
    v.set_holdings(id, DAY, vec![position("100", None)])
        .unwrap();
    v.set_cost_basis(id, "FUND", "100", Cents(5_000_000))
        .unwrap();
    v.set_holdings(id, "2025-02-01", vec![position("200", None)])
        .unwrap();
    v.save_tax_year_settings(&TaxYearSettings {
        focus_symbol: Some("FUND".into()),
        custom_sale: Some(Cents(1_000_000)),
        ..Default::default()
    })
    .unwrap();
    let report = v.investment_report().unwrap();
    assert_eq!(report.basis_estimates[0].cost_basis, Cents(10_000_000));
    let wire = serde_json::to_value(&report).unwrap();
    assert_eq!(wire["known_cost_basis"], "0.00");
    assert_eq!(wire["basis_estimates"][0]["cost_basis"], "100000.00");
    assert_eq!(report.summary.holdings[0].cost_basis, None);
    assert_eq!(report.summary.holdings[0].gain, None);
    assert_eq!(report.summary.holdings_without_basis, 1);
    assert_eq!(report.summary.known_cost_basis, Cents::ZERO);
    let tax = v.tax_year().unwrap();
    assert_eq!(tax.focus.as_ref().unwrap().basis, None);
    assert_eq!(
        tax.choices
            .iter()
            .find(|c| c.choice.key == "custom")
            .unwrap()
            .choice
            .sale
            .as_ref()
            .unwrap()
            .gain,
        Cents(1_000_000)
    );
    assert!(tax.notes.iter().any(|n| n.contains("share count changed")));
    assert_eq!(
        v.retirement_draft().unwrap().plan.accounts[0].gain_percent,
        None
    );

    v.set_cost_basis(id, "FUND", "200", Cents(5_000_000))
        .unwrap();
    let report = v.investment_report().unwrap();
    assert!(report.basis_estimates.is_empty());
    assert_eq!(report.summary.known_cost_basis, Cents(5_000_000));
    assert_eq!(report.summary.known_gain, Cents(5_000_000));
    let tax = v.tax_year().unwrap();
    assert_eq!(tax.focus.as_ref().unwrap().basis, Some(Cents(5_000_000)));
    assert_eq!(
        tax.choices
            .iter()
            .find(|c| c.choice.key == "custom")
            .unwrap()
            .choice
            .sale
            .as_ref()
            .unwrap()
            .gain,
        Cents(500_000)
    );
}
