use aureum_core::{
    Cents,
    ingest::{AccountKind, Batch, SourceAccount, Transaction, TransactionWindow},
};
use aureum_vault::{
    DB_FILE, Error, HoldingInput, KEY_FILE, LegacyTrimCutoff, LocalVault, NewAccount,
    NewTransaction, PreparedRestore, SplitInput, TransactionFilter, TransactionUpdate, Vault,
};
use std::{fs, path::Path};

const PASS: &str = "synthetic wave 25 passphrase";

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

// Replays V16 writes on an encrypted test fixture.
fn legacy(dir: &Path, version: i64) -> rusqlite::Connection {
    use argon2::{Algorithm, Argon2, Params, Version};
    let settings: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join(KEY_FILE)).unwrap()).unwrap();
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
    let conn = rusqlite::Connection::open(dir.join(DB_FILE)).unwrap();
    conn.execute_batch(&format!(
        "PRAGMA key = \"x'{hex}'\"; PRAGMA foreign_keys = ON;"
    ))
    .unwrap();
    conn.execute_batch(
        "DROP TABLE tracked_recurring_bills;
                        ALTER TABLE income_streams DROP COLUMN biweekly_anchor;",
    )
    .unwrap();
    if version < 17 {
        conn.execute_batch("DROP VIEW posted_transfers;").unwrap();
    }
    conn.execute(
        "UPDATE meta SET value = ?1 WHERE key = 'schema_version'",
        [version.to_string()],
    )
    .unwrap();
    conn
}

fn cutoff(account_id: i64, opening_date: &str, first_retained: &str) -> LegacyTrimCutoff {
    LegacyTrimCutoff {
        account_id,
        opening_date: opening_date.into(),
        first_retained: first_retained.into(),
    }
}

#[test]
fn a_partial_reimport_on_a_v16_opening_date_does_not_choose_the_cutoff() {
    let (dir, mut v) = vault();
    let id = account(&mut v, "Checking", "checking");
    v.set_balance(id, "2024-12-30", Cents(10_000)).unwrap();
    v.set_balance(id, "2024-12-31", Cents(14_000)).unwrap();
    post(&mut v, id, "2024-12-31", 1_000, None);
    v.close().unwrap();
    let conn = legacy(dir.path(), 16);
    conn.execute_batch("UPDATE balances SET source = 'opening' WHERE as_of = '2024-12-31';")
        .unwrap();
    drop(conn);

    assert!(matches!(
        Vault::open(dir.path(), PASS),
        Err(Error::LegacyTrimOpening { account_id, .. }) if account_id == id
    ));
    let v = LocalVault::lock(dir.path())
        .unwrap()
        .open_with_trim_cutoff(PASS, &[cutoff(id, "2024-12-31", "2025-01-01")])
        .unwrap();
    assert_eq!(
        v.balance_on(id, AccountKind::Checking, "2025-01-01")
            .unwrap(),
        Some(Cents(14_000))
    );
}

#[test]
fn staged_restore_accepts_each_opening_choice_before_replacing_the_live_vault() {
    let (old, mut v) = vault();
    let checking = account(&mut v, "Checking", "checking");
    let savings = account(&mut v, "Savings", "savings");
    for id in [checking, savings] {
        v.set_balance(id, "2024-12-31", Cents(14_000)).unwrap();
    }
    v.close().unwrap();
    let conn = legacy(old.path(), 16);
    conn.execute_batch("UPDATE balances SET source = 'opening';")
        .unwrap();
    drop(conn);

    let (live, mut current) = vault();
    current.meta_set("note", "live").unwrap();
    let id = "20251128-120000-set-aside";
    let backup = live.path().join("backups").join(id);
    fs::create_dir_all(&backup).unwrap();
    for name in [DB_FILE, KEY_FILE] {
        fs::copy(old.path().join(name), backup.join(name)).unwrap();
    }
    let choices = [
        cutoff(checking, "2024-12-31", "2025-01-01"),
        cutoff(savings, "2024-12-31", "2024-12-31"),
    ];
    for (count, expected) in [checking, savings].into_iter().enumerate() {
        assert!(matches!(
            PreparedRestore::with_trim_cutoffs(live.path(), id, PASS, &choices[..count]),
            Err(Error::LegacyTrimOpening { account_id, .. }) if account_id == expected
        ));
        assert_eq!(current.meta_get("note").unwrap().as_deref(), Some("live"));
    }
    let prepared = PreparedRestore::with_trim_cutoffs(live.path(), id, PASS, &choices).unwrap();
    assert_eq!(current.meta_get("note").unwrap().as_deref(), Some("live"));
    current.close().unwrap();
    let restored = prepared.install().unwrap();
    assert_eq!(restored.balances(checking).unwrap()[0].as_of, "2024-12-31");
    assert_eq!(restored.balances(savings).unwrap()[0].as_of, "2024-12-30");
    assert!(
        restored
            .backups()
            .unwrap()
            .iter()
            .any(|b| b.kind == "before-restore")
    );
}

#[test]
fn a_restore_undo_copy_keeps_evidence_of_the_outgoing_wal_commit() {
    use aureum_vault::{check_backup, restore};

    let (writer, original) = vault();
    original.close().unwrap();
    let mut original = Vault::open(writer.path(), PASS).unwrap();
    let (live, v) = vault();
    let replacement = v.backup("manual").unwrap();
    v.close().unwrap();

    original.meta_set("note", "Last outgoing edit").unwrap();
    let wal = "aureum.db-wal";
    let shm = "aureum.db-shm";
    for name in [DB_FILE, KEY_FILE, wal, shm] {
        fs::copy(writer.path().join(name), live.path().join(name)).unwrap();
    }
    let v = restore(live.path(), &replacement.id, PASS).unwrap();
    let undo = v
        .backups()
        .unwrap()
        .into_iter()
        .find(|b| b.kind == "before-restore")
        .unwrap();
    let saved = live.path().join("backups").join(&undo.id);
    assert_eq!(
        fs::read(saved.join(shm)).unwrap(),
        fs::read(writer.path().join(shm)).unwrap()
    );
    check_backup(live.path(), &undo.id, PASS).unwrap();
    fs::remove_file(saved.join(wal)).unwrap();
    assert!(
        check_backup(live.path(), &undo.id, PASS)
            .unwrap_err()
            .to_string()
            .contains("commit")
    );
}

#[test]
fn choosing_a_bank_opening_leaves_a_later_investment_trim_unconfirmed() {
    let (dir, mut v) = vault();
    let bank = account(&mut v, "Checking", "checking");
    let ira = account(&mut v, "IRA", "retirement");
    v.set_balance(bank, "2024-12-31", Cents(14_000)).unwrap();
    for (date, cents) in [
        ("2025-01-15", 10_000),
        ("2025-03-01", 20_000),
        ("2025-04-01", 20_000),
    ] {
        v.set_balance(ira, date, Cents(cents)).unwrap();
    }
    let contribution = post(&mut v, ira, "2025-02-01", 10_000, None);
    let transfer = v.add_category("Contribution", None, "transfer").unwrap();
    v.set_splits(
        contribution,
        [5_000, 5_000]
            .map(|amount| aureum_vault::SplitInput {
                category_id: Some(transfer),
                amount: Cents(amount),
                note: None,
            })
            .to_vec(),
    )
    .unwrap();
    v.close().unwrap();
    let conn = legacy(dir.path(), 16);
    conn.execute("DELETE FROM transactions WHERE id = ?1", [contribution])
        .unwrap();
    conn.execute_batch("UPDATE balances SET source = 'opening' WHERE as_of = '2024-12-31';")
        .unwrap();
    drop(conn);

    let mut v = LocalVault::lock(dir.path())
        .unwrap()
        .open_with_trim_cutoff(PASS, &[cutoff(bank, "2024-12-31", "2025-01-01")])
        .unwrap();
    assert_eq!(v.balances(bank).unwrap()[0].as_of, "2024-12-31");
    let report = v.performance().unwrap();
    assert!(report.legacy_trim_warning.is_some());
    assert_eq!(report.household.since_start, None);
    v.confirm_legacy_return_history(Some("2025-03-01")).unwrap();
    let report = v.performance().unwrap();
    assert!(report.legacy_trim_warning.is_none());
    assert_eq!(report.household.since_start.as_deref(), Some("0.00"));
}

fn feed(source: &str, key: &str, sid: &str, cents: i64, pending: bool) -> Batch {
    Batch {
        source: source.into(),
        accounts: vec![SourceAccount {
            source_account_id: key.into(),
            name: key.into(),
            kind: AccountKind::Retirement,
            institution: None,
            mask: None,
        }],
        transactions: vec![Transaction {
            source_account_id: key.into(),
            source_txn_id: sid.into(),
            date: "2025-01-15".into(),
            amount: Cents(cents),
            description: sid.into(),
            merchant: None,
            pending,
            category_hint: None,
            raw: serde_json::Value::Null,
        }],
        ..Default::default()
    }
}

fn note(v: &mut Vault, id: i64, text: &str) {
    v.update_transaction(
        id,
        TransactionUpdate {
            note: Some(text.into()),
            ..Default::default()
        },
    )
    .unwrap();
}

#[test]
fn a_pending_row_replaced_under_the_same_id_invalidates_a_merge_review() {
    let (_dir, mut v) = vault();
    let into = v
        .import(&feed("ofx", "bank", "groceries", -2_500, false))
        .unwrap()
        .coverage[0]
        .account_id;
    let from = v
        .import(&feed("finance", "export", "groceries", -2_500, true))
        .unwrap()
        .coverage[0]
        .account_id;
    let review = v.account_merge_review(from, into).unwrap();
    let pending = review.rows.iter().find(|row| row.pending).unwrap().id;
    let posted = review.rows.iter().find(|row| !row.pending).unwrap().id;

    let mut incoming = feed("finance", "export", "insurance", -80_000, true);
    incoming.transaction_windows.push(TransactionWindow {
        source_account_id: "export".into(),
        first_date: "2025-01-15".into(),
        last_date: "2025-01-15".into(),
        includes_transfers: true,
    });
    assert_eq!(v.import(&incoming).unwrap().pending_replaced, 1);
    let page = v.transactions(&TransactionFilter::default()).unwrap();
    let insurance = page
        .rows
        .iter()
        .find(|row| row.description == "insurance")
        .unwrap();
    assert_eq!(insurance.id, pending);
    let choices = [(pending, Some(posted)), (posted, None)];
    assert!(
        v.merge_accounts_with_review(from, into, &review.generation, &choices)
            .is_err()
    );
    assert!(v.merge_accounts_reviewed(from, into, &choices).is_err());
    assert_eq!(v.accounts().unwrap().len(), 2);
    assert_eq!(
        v.transactions(&TransactionFilter::default()).unwrap().sum,
        Cents(-82_500)
    );
}

#[test]
fn a_same_source_collision_reconciles_notes_and_splits_before_the_account_is_deleted() {
    let (_dir, mut v) = vault();
    let into = v
        .import(&feed("csv", "bank", "payment", -2_500, false))
        .unwrap()
        .coverage[0]
        .account_id;
    let from = v
        .import(&feed("csv", "export", "payment", -2_500, false))
        .unwrap()
        .coverage[0]
        .account_id;
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let outgoing = rows.iter().find(|row| row.account_id == from).unwrap().id;
    let survivor = rows.iter().find(|row| row.account_id == into).unwrap().id;
    note(&mut v, outgoing, "Receipt");
    let category = v.add_category("Parts", None, "expense").unwrap();
    v.set_splits(
        outgoing,
        vec![
            SplitInput {
                category_id: Some(category),
                amount: Cents(-1_000),
                note: Some("First part".into()),
            },
            SplitInput {
                category_id: None,
                amount: Cents(-1_500),
                note: None,
            },
        ],
    )
    .unwrap();
    note(&mut v, survivor, "Different receipt");
    let review = v.account_merge_review(from, into).unwrap();
    assert!(
        review
            .conflicts
            .iter()
            .any(|message| message.contains("annotations"))
    );
    assert!(v.merge_accounts(from, into).is_err());
    assert_eq!(
        v.transactions(&TransactionFilter::default()).unwrap().total,
        2
    );

    note(&mut v, survivor, "");
    v.merge_accounts(from, into).unwrap();
    v.import(&feed("csv", "export", "payment", -2_500, false))
        .unwrap();
    let page = v.transactions(&TransactionFilter::default()).unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.rows[0].id, survivor);
    assert_eq!(page.rows[0].note.as_deref(), Some("Receipt"));
    assert_eq!(page.rows[0].splits[0].note.as_deref(), Some("First part"));
}

#[test]
fn a_pending_duplicate_cannot_replace_the_posted_distribution() {
    let (_dir, mut v) = vault();
    let posted_batch = feed("ofx", "bank", "distribution", -500_000, false);
    let pending_batch = feed("finance", "export", "distribution", -500_000, true);
    let into = v.import(&posted_batch).unwrap().coverage[0].account_id;
    let from = v.import(&pending_batch).unwrap().coverage[0].account_id;
    v.set_balance(into, "2024-12-31", Cents(10_000_000))
        .unwrap();
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let pending = rows.iter().find(|row| row.pending).unwrap().id;
    let posted = rows.iter().find(|row| !row.pending).unwrap().id;
    let transfer = v
        .add_category("IRA distribution", None, "transfer")
        .unwrap();
    v.update_transaction(
        pending,
        TransactionUpdate {
            note: Some("Owner annotation".into()),
            category_id: Some(transfer),
            ..Default::default()
        },
    )
    .unwrap();
    let review = v.account_merge_review(from, into).unwrap();
    v.merge_accounts_with_review(
        from,
        into,
        &review.generation,
        &[(pending, None), (posted, Some(pending))],
    )
    .unwrap();
    for batch in [&posted_batch, &pending_batch] {
        v.import(batch).unwrap();
    }
    let page = v.transactions(&TransactionFilter::default()).unwrap();
    let [row] = page.rows.as_slice() else {
        panic!("expected one posted transaction")
    };
    assert_eq!(
        (row.id, row.source.as_str(), row.pending),
        (posted, "ofx", false)
    );
    assert_eq!(row.note.as_deref(), Some("Owner annotation"));
    assert_eq!(
        v.rmd_tracker(2025, "2025-06-01").unwrap().accounts[0].taken,
        Cents(500_000)
    );
}

#[test]
fn identical_holdings_keep_the_known_basis_and_surface_conflicting_bases() {
    let (_dir, mut v) = vault();
    let from = account(&mut v, "Old brokerage", "brokerage");
    let into = account(&mut v, "New brokerage", "brokerage");
    let as_of = "2025-01-15";
    let holding = |basis| HoldingInput {
        symbol: "FUND".into(),
        name: None,
        quantity: "1".into(),
        price: None,
        value: Cents(10_000_000),
        cost_basis: basis,
    };
    v.set_holdings(from, as_of, vec![holding(Some(Cents(6_000_000)))])
        .unwrap();
    v.set_holdings(into, as_of, vec![holding(Some(Cents(7_000_000)))])
        .unwrap();
    let review = v.account_merge_review(from, into).unwrap();
    assert!(
        review
            .conflicts
            .iter()
            .any(|message| message.contains("Cost basis") && message.contains("FUND"))
    );
    assert!(v.merge_accounts(from, into).is_err());
    assert_eq!(v.investments().unwrap().holdings.len(), 2);

    v.set_holdings(into, as_of, vec![holding(None)]).unwrap();
    v.merge_accounts(from, into).unwrap();
    assert_eq!(v.investments().unwrap().known_cost_basis, Cents(6_000_000));
}

#[test]
fn a_metadata_only_finance_correction_keeps_an_annotated_pending_transfer() {
    let (_dir, mut v) = vault();
    let mut payment = feed("finance", "card", "payment", -2_500, true);
    v.import(&payment).unwrap();
    let id = v.transactions(&TransactionFilter::default()).unwrap().rows[0].id;
    v.update_transaction(
        id,
        TransactionUpdate {
            description: Some("My payment".into()),
            note: Some("Receipt".into()),
            ..Default::default()
        },
    )
    .unwrap();
    payment.transactions[0].raw = serde_json::json!({"is_linked_transfer": true});
    assert_eq!(v.import(&payment).unwrap().updated, 1);

    let mut query = feed("finance", "card", "new purchase", -150, false);
    query.transaction_windows.push(TransactionWindow {
        source_account_id: "card".into(),
        first_date: "2025-01-15".into(),
        last_date: "2025-01-15".into(),
        includes_transfers: false,
    });
    assert_eq!(v.import(&query).unwrap().pending_replaced, 0);
    let page = v.transactions(&TransactionFilter::default()).unwrap();
    let payment = page.rows.iter().find(|row| row.id == id).unwrap();
    assert!(payment.pending);
    assert_eq!(payment.description, "My payment");
    assert_eq!(payment.note.as_deref(), Some("Receipt"));
}

fn finance(v: &mut Vault, result: serde_json::Value) -> aureum_vault::ImportSummary {
    let batch =
        aureum_core::ingest::finance::parse_conversations(&[&result.to_string()], "2025-02-01")
            .unwrap();
    v.import(&batch).unwrap()
}

#[test]
fn a_finance_profile_resolves_a_placeholder_and_later_balances_keep_the_liability_sign() {
    let (dir, mut v) = vault();
    let import_payment =
        |v: &mut Vault, key| {
            finance(v, serde_json::json!({"transactions": [
        {"account_id":key, "id":"txn", "date":"2025-01-15", "amount":25, "name":"Purchase"}
    ]})).coverage[0].account_id
        };
    let card = import_payment(&mut v, "card");
    let owner = import_payment(&mut v, "owner");
    let balance_only = |v: &mut Vault, key, date| {
        finance(
            v,
            serde_json::json!({"accounts": [
                {"account_id":key, "balances":{"current":5000,"as_of":date}}
            ]}),
        )
    };
    assert_eq!(balance_only(&mut v, "card", "2025-01-31").balances, 0);
    assert!(v.balances(card).unwrap().is_empty());
    v.update_account(
        owner,
        aureum_vault::AccountUpdate {
            kind: Some("other".into()),
            ..Default::default()
        },
    )
    .unwrap();
    finance(
        &mut v,
        serde_json::json!({"accounts":[
            {"account_id":"card","type":"credit","balances":{"current":5000,"as_of":"2025-02-01"}},
            {"account_id":"owner","type":"credit"}
        ]}),
    );
    assert_eq!(v.account(card).unwrap().kind, "credit_card");
    assert_eq!(v.account(owner).unwrap().kind, "other");
    assert_eq!(v.balances(card).unwrap()[0].balance, Cents(-500_000));
    v.close().unwrap();
    let mut v = Vault::open(dir.path(), PASS).unwrap();
    assert_eq!(balance_only(&mut v, "card", "2025-03-01").balances, 1);
    assert_eq!(v.balances(card).unwrap()[0].balance, Cents(-500_000));
    assert_eq!(balance_only(&mut v, "owner", "2025-03-01").balances, 1);
    assert_eq!(v.balances(owner).unwrap()[0].balance, Cents(-500_000));
}

#[test]
fn trimming_uncategorized_posted_investment_flows_excludes_the_older_return_baseline() {
    for split in [false, true] {
        let (_dir, mut v) = vault();
        let ira = account(&mut v, "IRA", "retirement");
        let old_date = "2024-12-31";
        v.set_balance(ira, old_date, Cents(10_000)).unwrap();
        v.set_balance(ira, "2025-12-31", Cents(20_000)).unwrap();
        let contribution = post(&mut v, ira, "2025-02-01", 10_000, None);
        if split {
            let category = v
                .add_category("Unrelated interest", None, "income")
                .unwrap();
            v.update_transaction(
                contribution,
                TransactionUpdate {
                    category_id: Some(category),
                    ..Default::default()
                },
            )
            .unwrap();
            v.set_splits(
                contribution,
                vec![
                    SplitInput {
                        category_id: Some(category),
                        amount: Cents(100),
                        note: None,
                    },
                    SplitInput {
                        category_id: None,
                        amount: Cents(9_900),
                        note: None,
                    },
                ],
            )
            .unwrap();
        }
        assert_eq!(v.performance().unwrap().uncategorized, 1);
        v.trim_history("2025-03-01", true).unwrap();
        let report = v.performance().unwrap();
        assert_eq!(report.history[0].date, old_date);
        assert_eq!(report.household.start.as_deref(), Some("2025-12-31"));
        assert_eq!(report.household.since_start, None);
        assert_eq!(
            v.january_review(2026, "2026-01-15").unwrap().return_percent,
            None
        );
    }
}

#[test]
fn a_confirmed_household_cutoff_covers_accounts_reclassified_after_confirmation() {
    let (dir, mut v) = vault();
    account(&mut v, "Known IRA", "retirement");
    let other = account(&mut v, "Unclassified brokerage", "other");
    v.set_balance(other, "2024-12-31", Cents(10_000)).unwrap();
    v.set_balance(other, "2025-12-31", Cents(20_000)).unwrap();
    v.close().unwrap();
    drop(legacy(dir.path(), 17));
    let mut v = Vault::open(dir.path(), PASS).unwrap();
    v.confirm_legacy_return_history(Some("2025-03-01")).unwrap();
    v.close().unwrap();
    let mut v = Vault::open(dir.path(), PASS).unwrap();
    v.update_account(
        other,
        aureum_vault::AccountUpdate {
            kind: Some("brokerage".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let report = v.performance().unwrap();
    assert_eq!(report.history.len(), 2);
    assert_eq!(report.household.start.as_deref(), Some("2025-12-31"));
    assert_eq!(report.household.since_start, None);
}

#[test]
fn january_waits_to_suggest_a_decum_target_when_the_loss_year_rule_depends_on_the_return() {
    let (_dir, mut v) = vault();
    account(&mut v, "Checking", "checking");
    let ira = account(&mut v, "IRA", "retirement");
    v.set_balance(ira, "2024-12-31", Cents(100_000_000))
        .unwrap();
    let mut plan = v.retirement_template().unwrap().plan;
    plan.dollars_year = 2025;
    plan.assumptions.inflation_percent = 2.5;
    plan.spending.guardrail_percent = 20.0;
    v.save_retirement_plan(0, &plan).unwrap();
    v.save_review_targets(2025, Cents(0), Cents(4_000_000), "2025-01-15")
        .unwrap();
    assert_eq!(
        v.review_targets(2025).unwrap().unwrap().decum_rate,
        Some(4.0)
    );
    v.set_balance(ira, "2025-12-31", Cents(95_000_000)).unwrap();
    v.meta_set("legacy_return_history", "unknown").unwrap();

    let unresolved = v.january_review(2026, "2026-01-15").unwrap();
    assert_eq!(unresolved.return_percent, None);
    let json = serde_json::to_value(unresolved).unwrap();
    assert!(json["suggested_big_ticket_yearly"].is_null());
    assert!(json["guardrails"]["suggested"].is_null());
    assert!(
        json["guardrails"]["verdict"]
            .as_str()
            .unwrap()
            .contains("return")
    );

    v.confirm_legacy_return_history(None).unwrap();
    let resolved = v.january_review(2026, "2026-01-15").unwrap();
    assert_eq!(resolved.return_percent, Some(-5.0));
    assert_eq!(resolved.suggested_big_ticket_yearly, Cents(4_000_000));
}
