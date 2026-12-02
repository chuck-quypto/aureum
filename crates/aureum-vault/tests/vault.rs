// Amounts are written dollars_cents, as 1_200_00.
#![allow(clippy::inconsistent_digit_grouping)]

mod budgets_reports;
mod cash_forecast;
mod planning;

use aureum_core::{
    Cents,
    ingest::{AccountKind, Balance, Batch, Holding, SourceAccount, Transaction, simplefin},
};
use aureum_vault::{
    AccountUpdate, Error, HoldingInput, IncomeStream, NewAccount, Rule, SplitInput,
    TransactionFilter, TransactionUpdate, Vault, VirtualSchedule,
};

const PASS: &str = "correct horse battery";

fn vault() -> (tempfile::TempDir, Vault) {
    let dir = tempfile::tempdir().unwrap();
    let v = Vault::create(&dir.path().join("vault"), PASS).unwrap();
    (dir, v)
}

fn account(id: &str, kind: AccountKind) -> SourceAccount {
    SourceAccount {
        source_account_id: id.into(),
        name: format!("Account {id}"),
        institution: Some("Bank".into()),
        kind,
        mask: None,
    }
}

fn txn(account: &str, id: &str, date: &str, cents: i64, description: &str) -> Transaction {
    Transaction {
        source_account_id: account.into(),
        source_txn_id: id.into(),
        date: date.into(),
        amount: Cents(cents),
        description: description.into(),
        merchant: None,
        pending: false,
        category_hint: None,
        raw: serde_json::json!({ "id": id }),
    }
}

fn batch(transactions: Vec<Transaction>) -> Batch {
    Batch {
        source: "test".into(),
        accounts: vec![account("chk", AccountKind::Checking)],
        transactions,
        ..Default::default()
    }
}

fn category(v: &Vault, path: &str) -> i64 {
    v.categories()
        .unwrap()
        .into_iter()
        .find(|c| c.path == path)
        .unwrap_or_else(|| panic!("no category {path}"))
        .id
}

#[test]
fn wrong_passphrase_is_rejected_and_right_one_reopens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vault");
    drop(Vault::create(&path, PASS).unwrap());
    assert!(matches!(
        Vault::open(&path, "not the passphrase"),
        Err(Error::WrongPassphrase)
    ));
    assert!(matches!(
        Vault::create(&path, PASS),
        Err(Error::AlreadyExists)
    ));
    assert!(matches!(
        Vault::create(&dir.path().join("other"), "short"),
        Err(Error::WeakPassphrase)
    ));
    assert!(matches!(
        Vault::create(&dir.path().join("other"), "elevenchars"),
        Err(Error::WeakPassphrase)
    ));
    let v = Vault::open(&path, PASS).unwrap();
    assert!(!v.categories().unwrap().is_empty());
    assert!(matches!(
        v.verify_passphrase("not the passphrase"),
        Err(Error::WrongPassphrase)
    ));
    v.verify_passphrase(PASS).unwrap();
}

#[test]
fn restore_refuses_a_second_local_session_until_the_first_closes() {
    const CHILD_BACKUP: &str = "AUREUM_TEST_BUSY_BACKUP";
    if let Ok(id) = std::env::var(CHILD_BACKUP) {
        let path = std::env::current_dir().unwrap();
        assert!(matches!(Vault::open(&path, PASS), Err(Error::InUse)));
        assert!(matches!(
            aureum_vault::restore(&path, &id, PASS),
            Err(Error::InUse)
        ));
        return;
    }

    let (_dir, mut first) = vault();
    let path = first.dir().to_owned();
    let backup = first.backup("manual").unwrap();
    first.meta_set("note", "current owner's write").unwrap();
    let before = vault_files(&path);
    let shm = path.join("aureum.db-shm");
    let before_shm = std::fs::read(&shm).unwrap();

    let peer = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", std::thread::current().name().unwrap()])
        .current_dir(&path)
        .env(CHILD_BACKUP, &backup.id)
        .output()
        .unwrap();
    assert!(
        peer.status.success(),
        "{}",
        String::from_utf8_lossy(&peer.stdout)
    );
    assert!(matches!(Vault::open(&path, PASS), Err(Error::InUse)));
    assert!(matches!(
        aureum_vault::restore(&path, &backup.id, PASS),
        Err(Error::InUse)
    ));
    assert_eq!(first.backups().unwrap(), vec![backup.clone()]);
    assert!(vault_files(&path) == before);
    assert!(std::fs::read(&shm).unwrap() == before_shm);
    assert_eq!(
        first.meta_get("note").unwrap().as_deref(),
        Some("current owner's write")
    );
    first.close().unwrap();

    let restored = aureum_vault::restore(&path, &backup.id, PASS).unwrap();
    assert_eq!(restored.meta_get("note").unwrap(), None);
    assert!(Vault::open(&path, PASS).is_err());
    drop(restored);
    let reopened = Vault::open(&path, PASS).unwrap();
    assert!(aureum_vault::restore(&path, &backup.id, PASS).is_err());
    reopened.close().unwrap();
}

#[test]
fn the_database_file_is_encrypted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vault");
    let mut v = Vault::create(&path, PASS).unwrap();
    v.import(&batch(vec![txn(
        "chk",
        "1",
        "2026-01-02",
        -500,
        "UNIQUE-MARKER-TEXT",
    )]))
    .unwrap();
    drop(v);
    let bytes = std::fs::read(path.join("aureum.db")).unwrap();
    assert!(!bytes.starts_with(b"SQLite format 3"));
    assert!(!bytes.windows(18).any(|w| w == b"UNIQUE-MARKER-TEXT"));
}

#[test]
fn import_upserts_keeps_owner_edits_and_replaces_pending() {
    let (_d, mut v) = vault();
    let mut pending = txn("chk", "p1", "2026-01-05", -1000, "PENDING COFFEE");
    pending.pending = true;
    let first = v
        .import(&batch(vec![
            txn("chk", "1", "2026-01-02", -500, "Grocer"),
            txn("chk", "2", "2026-01-03", 250_000, "Payroll"),
            pending,
        ]))
        .unwrap();
    assert_eq!((first.added, first.updated, first.skipped), (3, 0, 0));
    assert_eq!(first.new_accounts, vec!["Account chk"]);

    let groceries = category(&v, "Food / Groceries");
    let page = v.transactions(&TransactionFilter::default()).unwrap();
    let grocer = page
        .rows
        .iter()
        .find(|r| r.description == "Grocer")
        .unwrap()
        .id;
    v.update_transaction(
        grocer,
        TransactionUpdate {
            category_id: Some(groceries),
            note: Some("weekly shop".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Second import: grocer amount corrected by the bank, pending replaced by posted.
    let second = v
        .import(&batch(vec![
            txn("chk", "1", "2026-01-02", -550, "Grocer"),
            txn("chk", "2", "2026-01-03", 250_000, "Payroll"),
            txn("chk", "3", "2026-01-06", -1000, "COFFEE"),
        ]))
        .unwrap();
    assert_eq!((second.added, second.updated, second.skipped), (1, 1, 1));
    assert_eq!(second.pending_replaced, 1);

    let page = v.transactions(&TransactionFilter::default()).unwrap();
    assert_eq!(page.total, 3);
    let grocer = page
        .rows
        .iter()
        .find(|r| r.description == "Grocer")
        .unwrap();
    assert_eq!(grocer.amount, Cents(-550));
    assert_eq!(grocer.category_id, Some(groceries));
    assert_eq!(grocer.note.as_deref(), Some("weekly shop"));
    assert_eq!(page.sum, Cents(250_000 - 550 - 1000));
}

#[test]
fn ignored_duplicate_dates_do_not_expand_pending_replacement() {
    let (_d, mut v) = vault();
    let pending = |id, date, description| Transaction {
        pending: true,
        ..txn("chk", id, date, -500, description)
    };
    v.import(&batch(vec![
        pending("stale", "2026-01-06", "Within the range"),
        pending("later", "2026-01-12", "Outside the range"),
    ]))
    .unwrap();

    let mut incoming = batch(vec![
        txn("chk", "first", "2026-01-01", -200, "First posted"),
        txn("chk", "last", "2026-01-06", -300, "Last posted"),
        txn(
            "chk",
            "first",
            "2026-01-20",
            -900,
            "Duplicate with a different date",
        ),
    ]);
    let preview = v.preview_import(&incoming).unwrap();
    assert_eq!(
        (preview.added, preview.skipped, preview.pending_replaced),
        (2, 1, 1)
    );

    incoming.transactions.swap(0, 1);
    let summary = v.import(&incoming).unwrap();
    assert_eq!(
        (summary.added, summary.skipped, summary.pending_replaced),
        (2, 1, 1)
    );
    let page = v.transactions(&TransactionFilter::default()).unwrap();
    assert_eq!(page.total, 3);
    assert_eq!(page.sum, Cents(-1_000));
    let remaining = page.rows.iter().filter(|r| r.pending).collect::<Vec<_>>();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].description, "Outside the range");
}

#[test]
fn simplefin_relinks_a_unique_legacy_account_without_an_institution() {
    let (_d, mut v) = vault();
    let parse = |body| simplefin::parse_account_response(body, "2026-01-01").unwrap();
    let legacy = parse(r#"{"accounts":[{"id":"A","name":"Checking"}]}"#);
    v.import_simplefin(&legacy).unwrap();
    let original_id = v.accounts().unwrap()[0].id;

    let scoped = parse(r#"{"accounts":[{"id":"A","conn_id":"bank","name":"Checking"}]}"#);
    let summary = v.import_simplefin(&scoped).unwrap();
    assert!(summary.new_accounts.is_empty());
    let accounts = v.accounts().unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].id, original_id);
    let key = &scoped.batch.accounts[0].source_account_id;
    assert_eq!(accounts[0].sources, [format!("simplefin:{key}")]);
}

#[test]
fn simplefin_relinks_renamed_accounts_and_syncs_with_general_errors() {
    let parse = |body| simplefin::parse_account_response(body, "2026-01-01").unwrap();
    let legacy = r#"{"accounts":[{"id":"A","name":"Checking","org":{"name":"Bank"},
        "transactions":[{"id":"T1","posted":1767225600,"amount":"-5.00"}]},
        {"id":"B","name":"Card","org":{"name":"Bank"}}]}"#;
    let scoped = [
        r#"{"accounts":[{"id":"A","conn_id":"bank","name":"Checking","org":{"name":"Bank"},
            "transactions":[{"id":"T1","posted":1767225600,"amount":"-5.00"}]},
            {"id":"B","conn_id":"bank","name":"Card","org":{"name":"Bank"}}]}"#,
        r#"{"errors":["Connection to Other Bank may need attention"],
            "accounts":[{"id":"A","conn_id":"bank","name":"Checking","org":{"name":"Bank Inc"},
            "transactions":[{"id":"T1","posted":1767225600,"amount":"-5.00"}]},
            {"id":"B","conn_id":"bank","name":"Card","org":{"name":"Bank Inc"}}]}"#,
    ];
    for body in scoped {
        let (_d, mut v) = vault();
        v.import_simplefin(&parse(legacy)).unwrap();
        let checking = v
            .accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.name == "Checking")
            .unwrap();
        v.update_account(
            checking.id,
            aureum_vault::AccountUpdate {
                name: Some("Joint checking".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let summary = v.import_simplefin(&parse(body)).unwrap();
        assert!(summary.new_accounts.is_empty(), "{body}");
        assert_eq!(v.accounts().unwrap().len(), 2, "{body}");
        let page = v.transactions(&TransactionFilter::default()).unwrap();
        assert_eq!(page.total, 1, "{body}");
    }
}

#[test]
fn simplefin_copy_with_a_posted_twin_folds_back_and_places_expected_income() {
    let (_d, mut v) = vault();
    // The original sync saw T1 while it was pending, on the 20th.
    let legacy = r#"{"accounts":[{"id":"A","name":"Checking","org":{"name":"Bank"},
        "transactions":[{"id":"T1","posted":0,"transacted_at":1763596800,"amount":"-5.00",
            "description":"Coffee","pending":true}]}]}"#;
    v.import_simplefin(&simplefin::parse_account_response(legacy, "2025-11-20").unwrap())
        .unwrap();
    let original = v.accounts().unwrap()[0].clone();
    let income = v.add_category("Social Security", None, "income").unwrap();
    v.save_income_stream(aureum_vault::IncomeStream {
        id: 0,
        name: "Alex's Social Security".into(),
        account_id: Some(original.id),
        account: None,
        min: Cents(416_700),
        max: Cents(800_000),
        payer: "ssa treas".into(),
        day: 23,
        biweekly_anchor: None,
        window_days: 5,
        category_id: Some(income),
        category: None,
        start_month: None,
        end_month: None,
    })
    .unwrap();
    // The copy got T1 posted on the 21st, then the Social Security deposit.
    let scoped = simplefin::parse_account_response(
        r#"{"accounts":[{"id":"A","conn_id":"bank","name":"Checking","org":{"name":"Bank"},
            "transactions":[{"id":"T1","posted":1763683200,"amount":"-5.00","description":"Coffee"},
                {"id":"SS","posted":1764028800,"amount":"4500.00","description":"SSA TREAS 310 XXSOC SEC"}]}]}"#,
        "2025-11-26",
    )
    .unwrap();
    v.import(&scoped.batch).unwrap();
    assert_eq!(v.accounts().unwrap().len(), 2);

    assert_eq!(v.merge_simplefin_duplicates().unwrap(), ["Checking"]);
    let accounts = v.accounts().unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].id, original.id);
    let page = v.transactions(&TransactionFilter::default()).unwrap();
    assert_eq!(page.total, 2);
    let coffee = page
        .rows
        .iter()
        .find(|r| r.description == "Coffee")
        .unwrap();
    assert!(!coffee.pending);
    assert_eq!(coffee.date, "2025-11-21");
    let deposit = page
        .rows
        .iter()
        .find(|r| r.amount == Cents(450_000))
        .unwrap();
    assert_eq!(
        deposit.income_stream.as_deref(),
        Some("Alex's Social Security")
    );
}

#[test]
fn simplefin_duplicates_from_scoped_ids_fold_into_the_original_accounts() {
    let (_d, mut v) = vault();
    let legacy = r#"{"accounts":[{"id":"A","name":"Checking","org":{"name":"Bank"},
        "balance":"100.00","balance-date":1767225600,
        "transactions":[{"id":"T1","posted":1767225600,"amount":"-5.00"}]}]}"#;
    v.import_simplefin(&simplefin::parse_account_response(legacy, "2026-01-01").unwrap())
        .unwrap();
    let original = v.accounts().unwrap()[0].clone();
    // What older builds did: the same bank account arrived under a scoped key
    // and became a second account with the same transactions.
    let scoped = simplefin::parse_account_response(
        r#"{"accounts":[{"id":"A","conn_id":"bank","name":"Checking","org":{"name":"Bank"},
            "balance":"120.00","balance-date":1767312000,
            "transactions":[{"id":"T1","posted":1767225600,"amount":"-5.00"},
                            {"id":"T2","posted":1767312000,"amount":"-7.00"}]}]}"#,
        "2026-01-02",
    )
    .unwrap();
    v.import(&scoped.batch).unwrap();
    assert_eq!(v.accounts().unwrap().len(), 2);

    assert_eq!(v.merge_simplefin_duplicates().unwrap(), ["Checking"]);
    let accounts = v.accounts().unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].id, original.id);
    assert_eq!(accounts[0].balance, Some(Cents(12_000)));
    let page = v.transactions(&TransactionFilter::default()).unwrap();
    assert_eq!((page.total, page.sum), (2, Cents(-1_200)));
    assert!(v.merge_simplefin_duplicates().unwrap().is_empty());

    // The next sync lands in the kept account.
    let summary = v.import_simplefin(&scoped).unwrap();
    assert!(summary.new_accounts.is_empty());
    assert_eq!(v.accounts().unwrap().len(), 1);
}

#[test]
fn simplefin_copies_fold_back_even_when_the_original_also_has_other_history() {
    let (_d, mut v) = vault();
    let legacy = r#"{"accounts":[{"id":"A","name":"Brokerage","org":{"name":"Bank"},
        "transactions":[{"id":"T1","posted":1767225600,"amount":"-5.00"},
                        {"id":"T9","posted":1767225600,"amount":"-9.00"}]}]}"#;
    v.import_simplefin(&simplefin::parse_account_response(legacy, "2026-01-01").unwrap())
        .unwrap();
    let original = v.accounts().unwrap()[0].id;
    // Downloaded history covering the same week, as an Empower or bank file
    // would, merged in with T9 set aside as a duplicate of D2.
    let csv: aureum_core::ingest::Batch = serde_json::from_value(serde_json::json!({
        "source": "csv",
        "accounts": [{"source_account_id": "download", "name": "Download", "kind": "checking"}],
        "transactions": [
            {"source_account_id": "download", "source_txn_id": "D1", "date": "2025-12-30",
             "amount": "-1.00", "description": "Older"},
            {"source_account_id": "download", "source_txn_id": "D2", "date": "2026-01-01",
             "amount": "-9.00", "description": "Same as T9"}]
    }))
    .unwrap();
    v.import(&csv).unwrap();
    let download = v
        .accounts()
        .unwrap()
        .into_iter()
        .find(|a| a.name == "Download")
        .unwrap()
        .id;
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let id_of = |amount: i64, source: &str| {
        rows.iter()
            .find(|t| t.amount == Cents(amount) && t.source == source)
            .unwrap()
            .id
    };
    let (t9, d2) = (id_of(-900, "simplefin"), id_of(-900, "csv"));
    let review = v.account_merge_review(download, original).unwrap();
    let choices: Vec<_> = review
        .rows
        .iter()
        .map(|r| (r.id, (r.id == t9).then_some(d2)))
        .collect();
    v.merge_accounts_with_review(download, original, &review.generation, &choices)
        .unwrap();
    assert_eq!(
        v.transactions(&TransactionFilter::default()).unwrap().total,
        3
    );

    let scoped = simplefin::parse_account_response(
        r#"{"accounts":[{"id":"A","conn_id":"bank","name":"Brokerage","org":{"name":"Bank"},
            "transactions":[{"id":"T1","posted":1767225600,"amount":"-5.00"},
                            {"id":"T9","posted":1767225600,"amount":"-9.00"},
                            {"id":"T2","posted":1767312000,"amount":"-7.00"}]}]}"#,
        "2026-01-02",
    )
    .unwrap();
    v.import(&scoped.batch).unwrap();
    assert_eq!(v.accounts().unwrap().len(), 2);

    assert_eq!(v.merge_simplefin_duplicates().unwrap(), ["Brokerage"]);
    let accounts = v.accounts().unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].id, original);
    let page = v.transactions(&TransactionFilter::default()).unwrap();
    // D1, D2, T1 and T2: T9 stays out, as the owner chose.
    assert_eq!((page.total, page.sum), (4, Cents(-2_200)));
}

#[test]
fn clean_simplefin_backfill_relinks_only_without_a_competing_claim() {
    let legacy = r#"{"accounts":[{"id":"A","name":"Checking","org":{"name":"Bank"},
        "balance":"100.00","balance-date":1767225600,
        "transactions":[{"id":"T1","posted":1767225600,"amount":"-5.00"}]}]}"#;
    let backfill = r#"{"accounts":[{"id":"A","conn_id":"bank","name":"Checking",
        "org":{"name":"Bank"},"balance":"120.00","balance-date":1767225600,
        "transactions":[{"id":"T1","posted":1767225600,"amount":"-6.00"}]}]}"#;
    for (recent, relinks) in [
        (
            r#"{"errlist":[{"conn_id":"offline","msg":"Connection unavailable"}],
            "accounts":[{"id":"A","conn_id":"bank","name":"Checking","org":{"name":"Bank"}}]}"#,
            true,
        ),
        (
            r#"{"accounts":[{"id":"S","conn_id":"bank","name":"Savings"}]}"#,
            true,
        ),
        (
            r#"{"errlist":[{"conn_id":"other","account_id":"A","msg":"Incomplete history"}],
            "accounts":[{"id":"A","conn_id":"bank","name":"Checking","org":{"name":"Bank"}}]}"#,
            false,
        ),
    ] {
        let (_d, mut v) = vault();
        let today = "2026-01-01";
        v.import_simplefin(&simplefin::parse_account_response(legacy, today).unwrap())
            .unwrap();
        let original = v.accounts().unwrap().pop().unwrap();
        let recent = simplefin::parse_account_response(recent, today).unwrap();
        let response =
            simplefin::parse_account_response_with_prior(backfill, today, Some(&recent)).unwrap();
        let summary = v.import_simplefin(&response).unwrap();
        let page = v.transactions(&TransactionFilter::default()).unwrap();

        if relinks {
            assert!(summary.new_accounts.is_empty());
            assert_eq!((summary.added, summary.updated), (0, 1));
            assert_eq!(v.accounts().unwrap().len(), 1);
            let account = v.account(original.id).unwrap();
            let key = &response.batch.accounts[0].source_account_id;
            assert_eq!(account.sources, [format!("simplefin:{key}")]);
            assert_eq!(account.balance, Some(Cents(12_000)));
            assert_eq!((page.total, page.sum), (1, Cents(-600)));
        } else {
            assert_eq!(v.account(original.id).unwrap(), original);
            assert_eq!(summary.new_accounts, ["Checking"]);
            assert_eq!(v.accounts().unwrap().len(), 2);
            assert_eq!((page.total, page.sum), (2, Cents(-1_100)));
        }
    }
}

#[test]
fn clean_simplefin_backfill_uses_the_prior_institution_only_when_omitted() {
    let today = "2026-01-01";
    let recent = simplefin::parse_account_response(
        r#"{"connections":[{"conn_id":"bank","org_name":"Bank"}],
            "accounts":[{"id":"A","conn_id":"bank","name":"Checking"}]}"#,
        today,
    )
    .unwrap();
    let legacy = simplefin::parse_account_response(
        r#"{"accounts":[{"id":"A","name":"Checking","org":{"name":"Bank"},
            "transactions":[{"id":"T1","posted":1767225600,"amount":"-5.00"}]}]}"#,
        today,
    )
    .unwrap();
    let mut backfill = serde_json::json!({"accounts": [{"id": "A", "conn_id": "bank",
        "name": "Checking", "balance": "120.00", "balance-date": 1767225600,
        "transactions": [{"id": "T1", "posted": 1767225600, "amount": "-6.00"}]}]});
    let (_d, mut v) = vault();
    v.import_simplefin(&legacy).unwrap();
    let original = v.accounts().unwrap().pop().unwrap();

    let response =
        simplefin::parse_account_response_with_prior(&backfill.to_string(), today, Some(&recent))
            .unwrap();
    let summary = v.import_simplefin(&response).unwrap();
    assert!(summary.new_accounts.is_empty());
    assert_eq!((summary.added, summary.updated), (0, 1));
    assert_eq!(v.accounts().unwrap().len(), 1);
    assert_eq!(v.account(original.id).unwrap().balance, Some(Cents(12_000)));
    assert_eq!(
        v.transactions(&TransactionFilter::default()).unwrap().total,
        1
    );

    backfill["accounts"][0]["org"] = serde_json::json!({"name": "Other Bank"});
    let explicit =
        simplefin::parse_account_response_with_prior(&backfill.to_string(), today, Some(&recent))
            .unwrap();
    assert_eq!(
        explicit.batch.accounts[0].institution.as_deref(),
        Some("Other Bank")
    );
    backfill["accounts"][0]
        .as_object_mut()
        .unwrap()
        .remove("org");
    backfill["accounts"][0]["conn_id"] = "other".into();
    let other_scope =
        simplefin::parse_account_response_with_prior(&backfill.to_string(), today, Some(&recent))
            .unwrap();
    assert_eq!(other_scope.batch.accounts[0].institution, None);
}

#[test]
fn incomplete_simplefin_history_keeps_annotated_pending_transactions() {
    let (_d, mut v) = vault();
    let initial = r#"{"accounts":[{"id":"A","conn_id":"bank","transactions":[
        {"id":"first","posted":1767225600,"amount":"-2.00"},
        {"id":"pending","posted":0,"transacted_at":1767312000,"amount":"-8.00",
            "description":"Pending groceries"}]},
        {"id":"B","conn_id":"bank","transactions":[
            {"id":"other-pending","posted":1767312000,"amount":"-5.00","pending":true}]}]}"#;
    v.import_simplefin(&simplefin::parse_account_response(initial, "2026-01-03").unwrap())
        .unwrap();
    let filter = TransactionFilter::default();
    let pending_id = v
        .transactions(&filter)
        .unwrap()
        .rows
        .into_iter()
        .find(|row| row.description == "Pending groceries")
        .unwrap()
        .id;
    let groceries = category(&v, "Food / Groceries");
    v.update_transaction(
        pending_id,
        TransactionUpdate {
            category_id: Some(groceries),
            note: Some("weekly shop".into()),
            ..Default::default()
        },
    )
    .unwrap();

    let complete = r#"{"accounts":[{"id":"A","conn_id":"bank","transactions":[
        {"id":"first","posted":1767225600,"amount":"-3.00"},
        {"id":"last","posted":1767398400,"amount":"-4.00"}]},
        {"id":"B","conn_id":"bank","transactions":[
            {"id":"other-posted","posted":1767312000,"amount":"-5.00"}]}]}"#;
    let mut partial: serde_json::Value = serde_json::from_str(complete).unwrap();
    partial["errlist"] = serde_json::json!([{
        "code": "act.missingdata", "msg": "Incomplete history", "conn_id": "bank", "account_id": "A"
    }]);
    let response = simplefin::parse_account_response(&partial.to_string(), "2026-01-03").unwrap();
    let summary = v.import_simplefin(&response).unwrap();
    assert_eq!(
        (summary.added, summary.updated, summary.pending_replaced),
        (2, 1, 1)
    );
    let page = v.transactions(&filter).unwrap();
    let pending = page.rows.iter().find(|row| row.id == pending_id).unwrap();
    assert!(pending.pending);
    assert_eq!(pending.category_id, Some(groceries));
    assert_eq!(pending.note.as_deref(), Some("weekly shop"));
    assert_eq!(page.sum, Cents(-2_000));

    let response = simplefin::parse_account_response(complete, "2026-01-03").unwrap();
    let summary = v.import_simplefin(&response).unwrap();
    assert_eq!(summary.pending_replaced, 1);
    assert_eq!(v.transactions(&filter).unwrap().total, 3);
}

#[test]
fn simplefin_keeps_colliding_account_and_transaction_ids_in_their_connections() {
    let (_d, mut v) = vault();
    let initial = r#"{"accounts":[
        {"id":"shared","conn_id":"left","name":"Left checking","transactions":[
            {"id":"pending","posted":0,"transacted_at":1767312000,"amount":"-2.00"}]},
        {"id":"shared","conn_id":"right","name":"Right checking","transactions":[
            {"id":"pending","posted":0,"transacted_at":1767312000,"amount":"-11.00"}]}
    ]}"#;
    let initial = simplefin::parse_account_response(initial, "2026-01-02").unwrap();
    assert!(initial.legacy_accounts.is_empty());
    assert_eq!(v.import_simplefin(&initial).unwrap().added, 2);
    let accounts = v.accounts().unwrap();
    assert_eq!(accounts.len(), 2);

    let next = r#"{"errlist":[{"conn_id":"left","account_id":"shared","msg":"Incomplete history"}],
        "accounts":[
        {"id":"shared","conn_id":"right","name":"Right checking","transactions":[
            {"id":"posted","posted":1767312000,"amount":"-13.00"}]},
        {"id":"shared","conn_id":"left","name":"Left checking","transactions":[
            {"id":"posted","posted":1767312000,"amount":"-3.00"}]}
    ]}"#;
    let next = simplefin::parse_account_response(next, "2026-01-02").unwrap();
    let summary = v.import_simplefin(&next).unwrap();
    assert!(summary.new_accounts.is_empty());
    assert_eq!((summary.added, summary.pending_replaced), (2, 1));
    for (name, total, sum, pending) in [
        ("Left checking", 2, Cents(-500), 1),
        ("Right checking", 1, Cents(-1_300), 0),
    ] {
        let account_id = accounts.iter().find(|a| a.name == name).unwrap().id;
        let page = v
            .transactions(&TransactionFilter {
                account_id: Some(account_id),
                ..Default::default()
            })
            .unwrap();
        assert_eq!((page.total, page.sum), (total, sum), "{name}");
        assert_eq!(page.rows.iter().filter(|r| r.pending).count(), pending);
    }
}

#[test]
fn preview_changes_nothing() {
    let (_d, mut v) = vault();
    let summary = v
        .preview_import(&batch(vec![txn("chk", "1", "2026-01-02", -500, "Grocer")]))
        .unwrap();
    assert_eq!(summary.added, 1);
    assert_eq!(summary.import_id, None);
    assert!(v.accounts().unwrap().is_empty());
    assert!(v.imports().unwrap().is_empty());
}

#[test]
fn owner_corrections_survive_reimport() {
    let (_d, mut v) = vault();
    v.import(&batch(vec![txn("chk", "1", "2026-01-02", -500, "Grocer")]))
        .unwrap();
    let id = v.transactions(&TransactionFilter::default()).unwrap().rows[0].id;
    v.update_transaction(
        id,
        TransactionUpdate {
            amount: Some(Cents(-505)),
            ..Default::default()
        },
    )
    .unwrap();
    let again = v
        .import(&batch(vec![txn("chk", "1", "2026-01-02", -500, "Grocer")]))
        .unwrap();
    assert_eq!(again.skipped, 1);
    assert_eq!(
        v.transactions(&TransactionFilter::default()).unwrap().rows[0].amount,
        Cents(-505)
    );
}

#[test]
fn rules_categorize_new_rows_but_never_override_the_owner() {
    let (_d, mut v) = vault();
    let dining = category(&v, "Food / Restaurants");
    let coffee = category(&v, "Food / Coffee");
    v.save_rule(Rule {
        id: 0,
        priority: 1,
        field: "description".into(),
        pattern: "starbucks".into(),
        account_id: None,
        category_id: Some(coffee),
        merchant: Some("Starbucks".into()),
        month_day: None,
    })
    .unwrap();
    let summary = v
        .import(&batch(vec![
            txn("chk", "1", "2026-01-02", -500, "STARBUCKS #123"),
            txn("chk", "2", "2026-01-03", -900, "STARBUCKS #456"),
        ]))
        .unwrap();
    assert_eq!(summary.categorized_by_rules, 2);
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    assert!(rows.iter().all(|r| r.category_id == Some(coffee)));
    assert!(
        rows.iter()
            .all(|r| r.merchant.as_deref() == Some("Starbucks"))
    );

    let owned = rows[0].id;
    v.update_transaction(
        owned,
        TransactionUpdate {
            category_id: Some(dining),
            ..Default::default()
        },
    )
    .unwrap();
    let preview = v.run_rules(false).unwrap();
    assert!(preview.matches.is_empty());
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let corrected = rows.iter().find(|r| r.id == owned).unwrap();
    assert_eq!(corrected.category_id, Some(dining));
    // The correction stays traceable to the rule it overrode.
    assert_eq!(corrected.category_by.as_deref(), Some("user"));
    assert!(corrected.rule_id.is_some());
}

#[test]
fn splits_must_add_up_and_feed_reports() {
    let (_d, mut v) = vault();
    v.import(&batch(vec![txn(
        "chk",
        "1",
        "2026-03-02",
        -10_000,
        "Big box store",
    )]))
    .unwrap();
    let id = v.transactions(&TransactionFilter::default()).unwrap().rows[0].id;
    let groceries = category(&v, "Food / Groceries");
    let home = category(&v, "Shopping / Home goods");
    let wrong = v.set_splits(
        id,
        vec![
            SplitInput {
                category_id: Some(groceries),
                amount: Cents(-6_000),
                note: None,
            },
            SplitInput {
                category_id: Some(home),
                amount: Cents(-3_000),
                note: None,
            },
        ],
    );
    assert!(matches!(wrong, Err(Error::Invalid(_))));
    v.set_splits(
        id,
        vec![
            SplitInput {
                category_id: Some(groceries),
                amount: Cents(-6_000),
                note: None,
            },
            SplitInput {
                category_id: Some(home),
                amount: Cents(-4_000),
                note: None,
            },
        ],
    )
    .unwrap();
    let totals = v.category_totals("2026-03-01", "2026-03-31").unwrap();
    let food = totals.iter().find(|t| t.category == "Food").unwrap();
    assert_eq!(food.total, Cents(-6_000));
    let shopping = totals.iter().find(|t| t.category == "Shopping").unwrap();
    assert_eq!(shopping.total, Cents(-4_000));
    let filtered = v
        .transactions(&TransactionFilter {
            category_id: Some(home),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(filtered.total, 1);
}

#[test]
fn budgets_roll_over_unspent_amounts() {
    let (_d, mut v) = vault();
    let groceries = category(&v, "Food / Groceries");
    v.import(&batch(vec![
        txn("chk", "1", "2026-01-10", -30_000, "Grocer"),
        txn("chk", "2", "2026-02-10", -45_000, "Grocer"),
        txn("chk", "3", "2026-02-12", 2_000, "Grocer refund"),
        txn("chk", "4", "2026-02-15", -1_500, "Diner"),
    ]))
    .unwrap();
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let diner = category(&v, "Food / Restaurants");
    for r in rows {
        let cat = if r.description == "Diner" {
            diner
        } else {
            groceries
        };
        v.update_transaction(
            r.id,
            TransactionUpdate {
                category_id: Some(cat),
                ..Default::default()
            },
        )
        .unwrap();
    }
    v.set_budget(groceries, "2026-01", Cents(40_000), true)
        .unwrap();
    v.set_budget(groceries, "2026-02", Cents(40_000), true)
        .unwrap();
    let feb = v.budget_report("2026-02").unwrap();
    let line = &feb.lines[0];
    assert_eq!(line.carried_in, Cents(10_000));
    assert_eq!(line.spent, Cents(43_000));
    assert_eq!(line.remaining, Cents(7_000));
    assert_eq!(feb.unbudgeted_spent, Cents(1_500));
}

#[test]
fn cash_flow_ignores_transfers() {
    let (_d, mut v) = vault();
    v.import(&batch(vec![
        txn("chk", "1", "2026-01-03", 300_000, "Payroll"),
        txn("chk", "2", "2026-01-04", -100_000, "Card payment"),
        txn("chk", "3", "2026-01-05", -20_000, "Grocer"),
        txn("chk", "4", "2026-01-06", -700, "Mystery"),
    ]))
    .unwrap();
    let pay = category(&v, "Income / Paycheck");
    let card = category(&v, "Transfers / Credit card payment");
    let food = category(&v, "Food / Groceries");
    for r in v.transactions(&TransactionFilter::default()).unwrap().rows {
        let cat = match r.description.as_str() {
            "Payroll" => pay,
            "Card payment" => card,
            "Grocer" => food,
            _ => continue,
        };
        v.update_transaction(
            r.id,
            TransactionUpdate {
                category_id: Some(cat),
                ..Default::default()
            },
        )
        .unwrap();
    }
    let flow = v.cash_flow("2026-01", "2026-02").unwrap();
    assert_eq!(flow.len(), 2);
    assert_eq!(flow[0].income, Cents(300_000));
    assert_eq!(flow[0].expenses, Cents(20_000));
    assert_eq!(flow[0].uncategorized_out, Cents(700));
    assert_eq!(flow[0].net, Cents(300_000 - 20_000 - 700));
    assert_eq!(flow[1].net, Cents::ZERO);
}

#[test]
fn net_worth_rolls_a_current_balance_back_through_transactions() {
    let (_d, mut v) = vault();
    let mut b = batch(vec![
        txn("chk", "1", "2026-01-15", -10_000, "Rent"),
        txn("chk", "2", "2026-02-15", 50_000, "Payroll"),
        txn("card", "c1", "2026-02-20", -3_000, "Shop"),
    ]);
    b.accounts.push(account("card", AccountKind::CreditCard));
    b.balances = vec![
        Balance {
            source_account_id: "chk".into(),
            as_of: "2026-03-01".into(),
            balance: Cents(100_000),
        },
        Balance {
            source_account_id: "card".into(),
            as_of: "2026-03-01".into(),
            balance: Cents(-3_000),
        },
    ];
    v.import(&b).unwrap();
    let points = v.net_worth("2025-12", "2026-02").unwrap();
    // December: before the first transaction, the history is unknown.
    assert_eq!(points[0].unknown_accounts.len(), 2);
    assert_eq!(points[1].assets, Cents(100_000 - 50_000));
    assert_eq!(points[2].assets, Cents(100_000));
    assert_eq!(points[2].liabilities, Cents(-3_000));
    assert_eq!(points[2].net_worth, Cents(97_000));
}

#[test]
fn holdings_feed_investments_and_allocation() {
    let (_d, mut v) = vault();
    let mut b = batch(vec![]);
    b.accounts = vec![account("ira", AccountKind::Retirement)];
    let holding = |symbol: &str, value: i64, basis: Option<i64>| Holding {
        source_account_id: "ira".into(),
        as_of: "2026-10-01".into(),
        symbol: symbol.into(),
        name: None,
        quantity: "10".into(),
        price: None,
        value: Cents(value),
        cost_basis: basis.map(Cents),
    };
    b.holdings = vec![
        holding("VTI", 60_000, Some(50_000)),
        holding("BND", 40_000, None),
    ];
    v.import(&b).unwrap();
    let ira = v.accounts().unwrap()[0].clone();
    assert_eq!(ira.tax_treatment, "traditional");
    assert_eq!(ira.balance, Some(Cents(100_000)));
    let summary = v.investments().unwrap();
    assert_eq!(summary.total_value, Cents(100_000));
    assert_eq!(summary.known_gain, Cents(10_000));
    assert_eq!(summary.holdings_without_basis, 1);

    // With no saved policy the bundled map classifies both funds.
    let report = v.allocation().unwrap();
    assert!(report.unclassified.is_empty());
    let us = report
        .rows
        .iter()
        .find(|r| r.class_id == "us-stocks")
        .unwrap();
    assert_eq!(us.actual_percent, "60.00");
    assert_eq!(report.by_tax_treatment.len(), 1);
    assert_eq!(report.by_tax_treatment[0].key, "traditional");
    assert_eq!(report.by_account[0].classes[0].percent, "60.00");
    assert_eq!(
        report.securities[0].basis.as_deref(),
        Some("Known fund or ETF")
    );
    // VTI 600 and BND 400: 60/40/0 against a 70/25/5 target.
    assert_eq!(report.mix[0].actual_percent, "60.00");
    assert_eq!(report.mix[0].drift, None);
    assert!(
        v.set_mix_target(&aureum_vault::MixTarget {
            stocks: "70".into(),
            bonds: "20".into(),
            cash: "5".into()
        })
        .is_err()
    );
    v.set_mix_target(&aureum_vault::MixTarget {
        stocks: "70".into(),
        bonds: "25".into(),
        cash: "5".into(),
    })
    .unwrap();
    let mix = v.allocation().unwrap().mix;
    assert_eq!(mix[0].drift, Some(Cents(-10_000)));
    assert_eq!(mix[1].drift, Some(Cents(15_000)));
    assert_eq!(mix[2].drift, Some(Cents(-5_000)));
    assert_eq!(report.concentration.largest[0].symbol, "VTI");
    assert_eq!(report.concentration.largest[0].percent, "60.00");
    assert_eq!(report.concentration.top_ten_percent, "100.00");
    assert_eq!(report.concentration.single_stocks_value, Cents::ZERO);
    let stock = v.account_stock_percent().unwrap();
    assert_eq!(stock.get(&ira.id), Some(&60.0));

    let policy: aureum_core::allocation::Policy = serde_json::from_value(serde_json::json!({
        "note": "Simple",
        "classes": [{"id": "stocks", "name": "Stocks"}, {"id": "bonds", "name": "Bonds"}],
        "mappings": [
            {"security_id": "VTI", "class_id": "stocks", "reason": "Total market"},
            {"security_id": "BND", "class_id": "bonds", "reason": "Aggregate bonds"}
        ],
        "overrides": [],
        "targets": [{"class_id": "stocks", "percent": "70.00"}, {"class_id": "bonds", "percent": "30.00"}]
    }))
    .unwrap();
    v.set_allocation_policy(&policy).unwrap();
    let report = v.allocation().unwrap();
    let stocks = report.rows.iter().find(|r| r.class_id == "stocks").unwrap();
    assert_eq!(stocks.actual_percent, "60.00");
    assert_eq!(stocks.drift, Some(Cents(-10_000)));

    // A manual snapshot replaces the holdings and sets the balance.
    v.set_holdings(
        ira.id,
        "2026-10-15",
        vec![HoldingInput {
            symbol: "VTI".into(),
            name: None,
            quantity: "12".into(),
            price: None,
            value: Cents(72_000),
            cost_basis: None,
        }],
    )
    .unwrap();
    assert_eq!(v.investments().unwrap().total_value, Cents(72_000));
    assert_eq!(v.account(ira.id).unwrap().balance, Some(Cents(72_000)));

    // Deferred compensation keeps its balance but leaves the investments.
    v.update_account(
        ira.id,
        AccountUpdate {
            kind: Some("income_stream".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(v.investments().unwrap().holdings.is_empty());
    assert_eq!(v.account(ira.id).unwrap().balance, Some(Cents(72_000)));
}

#[test]
fn empty_manual_holdings_preserve_positions_basis_and_balance() {
    let (_d, mut v) = vault();
    let id = v
        .add_account(NewAccount {
            name: "Brokerage".into(),
            kind: "brokerage".into(),
            institution: None,
            tax_treatment: None,
        })
        .unwrap();
    let date = "2026-01-01";
    v.set_holdings(
        id,
        date,
        vec![HoldingInput {
            symbol: "VTI".into(),
            name: None,
            quantity: "1".into(),
            price: None,
            value: Cents(10_000),
            cost_basis: Some(Cents(8_000)),
        }],
    )
    .unwrap();
    let before = v.investments().unwrap();
    let balances = v.balances(id).unwrap();
    assert!(v.set_holdings(id, date, vec![]).is_err());
    assert_eq!(v.investments().unwrap().holdings, before.holdings);
    assert_eq!(v.investments().unwrap().known_cost_basis, Cents(8_000));
    assert_eq!(v.balances(id).unwrap(), balances);
    assert_eq!(v.account(id).unwrap().balance, Some(Cents(10_000)));
}

#[test]
fn investment_cash_is_counted_once_for_each_same_named_account() {
    let (_d, mut v) = vault();
    let date = "2026-01-01";
    let mut ids = Vec::new();
    for (balance, positions) in [
        (19_000, vec![("VTI", 10_000), ("BND", 2_000)]),
        (5_000, vec![("VXUS", 4_000)]),
    ] {
        let id = v
            .add_account(NewAccount {
                name: "Brokerage".into(),
                kind: "brokerage".into(),
                institution: None,
                tax_treatment: None,
            })
            .unwrap();
        let rows = positions
            .into_iter()
            .map(|(symbol, value)| HoldingInput {
                symbol: symbol.into(),
                name: None,
                quantity: "1".into(),
                price: None,
                value: Cents(value),
                cost_basis: None,
            })
            .collect();
        v.set_holdings(id, date, rows).unwrap();
        v.set_balance(id, date, Cents(balance)).unwrap();
        ids.push(id);
    }
    let summary = v.investments().unwrap();
    assert_eq!(summary.total_value, Cents(24_000));
    let cash: Vec<_> = summary
        .holdings
        .iter()
        .filter(|h| h.symbol == "Cash")
        .map(|h| (h.account_id, h.value))
        .collect();
    assert_eq!(cash, [(ids[0], Cents(7_000)), (ids[1], Cents(1_000))]);
}

#[test]
fn manual_accounts_merge() {
    let (_d, mut v) = vault();
    let hsa = v
        .add_account(NewAccount {
            name: "HSA".into(),
            kind: "retirement".into(),
            institution: None,
            tax_treatment: Some("hsa".into()),
        })
        .unwrap();
    v.set_balance(hsa, "2026-09-30", Cents(1_000_000)).unwrap();
    v.import(&batch(vec![txn("chk", "1", "2026-09-02", -500, "Grocer")]))
        .unwrap();
    let chk = v
        .accounts()
        .unwrap()
        .into_iter()
        .find(|a| a.kind == "checking")
        .unwrap()
        .id;
    v.set_balance(chk, "2026-09-30", Cents(500_000)).unwrap();
    v.update_account(
        chk,
        AccountUpdate {
            name: Some("Everyday".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Merge a second feed into the checking account.
    let mut other = batch(vec![txn("chk2", "x", "2026-09-03", -100, "Other feed")]);
    other.source = "csv".into();
    other.accounts = vec![account("chk2", AccountKind::Checking)];
    v.import(&other).unwrap();
    let dup = v
        .accounts()
        .unwrap()
        .into_iter()
        .find(|a| a.name == "Account chk2")
        .unwrap()
        .id;
    v.merge_accounts(dup, chk).unwrap();
    let merged = v.account(chk).unwrap();
    assert_eq!(merged.transaction_count, 2);
    assert_eq!(merged.sources.len(), 2);
}

#[test]
fn merged_account_keeps_its_balance_in_saved_retirement_plans() {
    let (_d, mut v) = vault();
    let mut b = batch(vec![]);
    b.accounts = vec![
        account("old", AccountKind::Brokerage),
        account("keep", AccountKind::Brokerage),
    ];
    b.balances.push(Balance {
        source_account_id: "old".into(),
        as_of: "2026-06-30".into(),
        balance: Cents(125_000),
    });
    v.import(&b).unwrap();
    let mut plan = v.retirement_template().unwrap().plan;
    let old = plan
        .accounts
        .iter()
        .find(|a| a.name == "Account old")
        .unwrap()
        .clone();
    let keep = plan
        .accounts
        .iter()
        .find(|a| a.name == "Account keep")
        .unwrap()
        .clone();
    v.save_retirement_plan(0, &plan).unwrap();
    plan.name = "Source account only".into();
    plan.accounts = vec![old.clone()];
    let single = v.save_retirement_plan(0, &plan).unwrap();

    v.merge_accounts(old.account_id, keep.account_id).unwrap();

    let plans = v.retirement_plans().unwrap();
    assert_eq!(plans.len(), 2);
    for record in plans {
        let expected = if record.id == single {
            aureum_core::retirement::PlanAccount {
                account_id: keep.account_id,
                ..old.clone()
            }
        } else {
            keep.clone()
        };
        assert_eq!(record.plan.accounts, [expected]);
        assert_eq!(
            v.retirement_projection(&record.plan)
                .unwrap()
                .starting_total,
            Cents(125_000)
        );
    }
}

#[test]
fn backup_listing_accepts_only_timestamped_single_component_ids() {
    let (_dir, v) = vault();
    let root = v.dir().join("backups");
    std::fs::create_dir(&root).unwrap();
    for id in [
        "202é0101-101010-manual",
        "20260101x101010-manual",
        "20260101-10101x-manual",
    ] {
        let folder = root.join(id);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join(aureum_vault::DB_FILE), b"synthetic").unwrap();
        std::fs::write(folder.join(aureum_vault::KEY_FILE), b"synthetic").unwrap();
    }
    assert!(v.backups().unwrap().is_empty());
    for id in [
        "",
        ".",
        "..",
        "C:backup",
        "20260101-101010-manual/child",
        "20260101-101010-manual\\child",
        "20260101-101010-manual:stream",
    ] {
        assert!(
            matches!(
                aureum_vault::check_backup(v.dir(), id, PASS),
                Err(Error::Invalid(_))
            ),
            "{id:?}"
        );
    }
    let backup = v.backup("before-passphrase-change").unwrap();
    let listed = v.backups().unwrap();
    assert_eq!(listed, vec![backup]);
    std::fs::rename(
        root.join(&listed[0].id),
        root.join("20260101-101010-before-passphrase-change-2"),
    )
    .unwrap();
    let listed = v.backups().unwrap();
    assert_eq!(listed[0].created, "2026-01-01T10:10:10Z");
    assert_eq!(listed[0].kind, "before-passphrase-change");
}

#[test]
fn backup_listing_and_restore_reject_linked_directories() {
    let (dir, v) = vault();
    let backup = v.backup("manual").unwrap();
    let root = v.dir().join("backups");
    let target = dir.path().join("moved-backup");
    let folder = root.join(&backup.id);
    std::fs::rename(&folder, &target).unwrap();

    #[cfg(unix)]
    fn link_dir(link: &std::path::Path, target: &std::path::Path) {
        std::os::unix::fs::symlink(target, link).unwrap();
    }
    #[cfg(windows)]
    fn link_dir(link: &std::path::Path, target: &std::path::Path) {
        let status = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path $env:BACKUP_LINK -Target $env:BACKUP_TARGET | Out-Null"])
            .env("BACKUP_LINK", link)
            .env("BACKUP_TARGET", target)
            .status().unwrap();
        assert!(status.success());
    }
    link_dir(&folder, &target);
    assert!(aureum_vault::check_backup(v.dir(), &backup.id, PASS).is_err());
    assert!(v.backups().unwrap().is_empty());

    let moved_root = dir.path().join("moved-root");
    std::fs::rename(&root, &moved_root).unwrap();
    link_dir(&root, &moved_root);
    assert!(v.backup("manual").is_err());
    assert!(v.backups().is_err());
}

#[cfg(unix)]
#[test]
fn backup_rejects_linked_files() {
    let (dir, v) = vault();
    let backup = v.backup("manual").unwrap();
    let folder = v.dir().join("backups").join(&backup.id);
    for name in [aureum_vault::DB_FILE, aureum_vault::KEY_FILE] {
        let file = folder.join(name);
        let moved = dir.path().join(name);
        std::fs::rename(&file, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &file).unwrap();
        assert!(aureum_vault::check_backup(v.dir(), &backup.id, PASS).is_err());
        assert!(v.backups().unwrap().is_empty());
        std::fs::rename(&moved, &file).unwrap();
    }
}

#[test]
fn interrupted_rekey_survives_a_wrong_passphrase() {
    use aureum_vault::{DB_FILE, KEY_FILE};
    let (dir, v) = vault();
    let live = v.dir().to_owned();
    drop(v);
    let staged = dir.path().join("new-vault");
    let new_pass = "new synthetic passphrase";
    let mut new = Vault::create(&staged, new_pass).unwrap();
    new.meta_set("rekey_test", "staged").unwrap();
    new.close().unwrap();
    for name in [DB_FILE, KEY_FILE] {
        std::fs::rename(staged.join(name), live.join(format!("{name}.rekey"))).unwrap();
    }
    assert!(matches!(
        Vault::open(&live, "mistyped"),
        Err(Error::WrongPassphrase)
    ));
    for name in [DB_FILE, KEY_FILE] {
        assert!(live.join(format!("{name}.rekey")).is_file());
    }
    let reopened = Vault::open(&live, new_pass).unwrap();
    assert_eq!(
        reopened.meta_get("rekey_test").unwrap().as_deref(),
        Some("staged")
    );
}

#[test]
fn restore_installs_the_verified_copy_of_a_pending_rekey() {
    use aureum_vault::{DB_FILE, KEY_FILE, PreparedRestore};
    use std::fs;

    let (dir, v) = vault();
    let live = v.dir().to_owned();
    let backup = v.backup("manual").unwrap();
    let folder = live.join("backups").join(&backup.id);
    let replacement = dir.path().join("replacement");
    let pass = "new synthetic passphrase";
    let mut new = Vault::create(&replacement, pass).unwrap();
    new.meta_set("note", "pending export").unwrap();
    new.close().unwrap();
    for name in [DB_FILE, KEY_FILE] {
        let companion = folder.join(format!("{name}.rekey"));
        fs::create_dir(&companion).unwrap();
        assert!(matches!(
            aureum_vault::check_backup(&live, &backup.id, PASS),
            Err(Error::Invalid(_))
        ));
        fs::remove_dir(&companion).unwrap();
        fs::rename(replacement.join(name), companion).unwrap();
    }

    // Checking the old passphrase may discard the pending export only in staging.
    aureum_vault::check_backup(&live, &backup.id, PASS).unwrap();
    let prepared = PreparedRestore::new(&live, &backup.id, pass).unwrap();
    v.close().unwrap();
    fs::rename(folder, dir.path().join("moved-after-verification")).unwrap();
    let restored = prepared.install().unwrap();
    assert_eq!(
        restored.meta_get("note").unwrap().as_deref(),
        Some("pending export")
    );
}

#[test]
fn unrestorable_backup_leaves_the_live_vault_in_place() {
    let (_dir, mut v) = vault();
    let live = v.dir().to_owned();
    let version = v.meta_get("schema_version").unwrap().unwrap();
    v.meta_set("schema_version", "99999").unwrap();
    let backup = v.backup("manual").unwrap();
    v.meta_set("schema_version", &version).unwrap();
    v.close().unwrap();
    assert!(matches!(
        aureum_vault::restore(&live, &backup.id, PASS),
        Err(Error::NewerSchema(99999))
    ));
    let reopened = Vault::open(&live, PASS).unwrap();
    assert_eq!(reopened.backups().unwrap(), vec![backup]);
}

#[test]
fn restore_keeps_the_live_database_when_its_key_cannot_be_saved() {
    use aureum_vault::{DB_FILE, KEY_FILE};
    let (dir, v) = vault();
    let live = v.dir().to_owned();
    let backup = v.backup("manual").unwrap();
    v.close().unwrap();
    let db = std::fs::read(live.join(DB_FILE)).unwrap();
    let key = dir.path().join("saved-key");
    std::fs::rename(live.join(KEY_FILE), &key).unwrap();
    assert!(aureum_vault::restore(&live, &backup.id, PASS).is_err());
    assert_eq!(std::fs::read(live.join(DB_FILE)).unwrap(), db);
    std::fs::rename(key, live.join(KEY_FILE)).unwrap();
    assert_eq!(
        Vault::open(&live, PASS).unwrap().backups().unwrap(),
        vec![backup]
    );
}

#[test]
fn restore_keeps_committed_wal_rows_in_the_undo_backup() {
    use aureum_vault::{DB_FILE, KEY_FILE};
    let (dir, mut v) = vault();
    let live = v.dir().to_owned();
    let backup = v.backup("manual").unwrap();
    v.meta_set("restore_test", "committed in WAL").unwrap();
    // Snapshot the idle writer before close checkpoints its WAL.
    let snapshot = dir.path().join("snapshot");
    std::fs::create_dir(&snapshot).unwrap();
    let wal = format!("{DB_FILE}-wal");
    for name in [DB_FILE, KEY_FILE, &wal] {
        std::fs::copy(live.join(name), snapshot.join(name)).unwrap();
    }
    v.close().unwrap();
    for name in [DB_FILE, KEY_FILE, &wal] {
        std::fs::copy(snapshot.join(name), live.join(name)).unwrap();
    }
    let restored = aureum_vault::restore(&live, &backup.id, PASS).unwrap();
    assert_eq!(restored.meta_get("restore_test").unwrap(), None);
    let undo = restored
        .backups()
        .unwrap()
        .into_iter()
        .find(|b| b.kind == "before-restore")
        .unwrap();
    restored.close().unwrap();
    let recovered = aureum_vault::restore(&live, &undo.id, PASS).unwrap();
    assert_eq!(
        recovered.meta_get("restore_test").unwrap().as_deref(),
        Some("committed in WAL")
    );
}

#[test]
fn backups_restore_and_passphrase_change() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vault");
    let mut v = Vault::create(&path, PASS).unwrap();
    v.import(&batch(vec![txn(
        "chk",
        "1",
        "2026-01-02",
        -500,
        "Before backup",
    )]))
    .unwrap();
    let backup = v.backup("manual").unwrap();
    assert_eq!(backup.kind, "manual");
    v.import(&batch(vec![txn(
        "chk",
        "2",
        "2026-01-03",
        -700,
        "After backup",
    )]))
    .unwrap();

    for _ in 0..12 {
        v.backup("automatic").unwrap();
    }
    let automatic = v
        .backups()
        .unwrap()
        .into_iter()
        .filter(|b| b.kind == "automatic")
        .count();
    assert_eq!(automatic, 10);

    v.change_passphrase("a brand new passphrase").unwrap();
    assert_eq!(
        v.transactions(&TransactionFilter::default()).unwrap().total,
        2
    );
    drop(v);
    assert!(matches!(
        Vault::open(&path, PASS),
        Err(Error::WrongPassphrase)
    ));
    let v = Vault::open(&path, "a brand new passphrase").unwrap();
    assert_eq!(
        v.transactions(&TransactionFilter::default()).unwrap().total,
        2
    );
    drop(v);

    // The manual backup still opens with the passphrase it was taken under,
    // and a wrong passphrase is caught before the live vault is touched.
    assert!(matches!(
        aureum_vault::check_backup(&path, &backup.id, "a brand new passphrase"),
        Err(Error::WrongPassphrase)
    ));
    assert!(aureum_vault::check_backup(&path, "../escape", PASS).is_err());
    let restored = aureum_vault::restore(&path, &backup.id, PASS).unwrap();
    let rows = restored
        .transactions(&TransactionFilter::default())
        .unwrap()
        .rows;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].description, "Before backup");
    assert!(
        restored
            .backups()
            .unwrap()
            .iter()
            .any(|b| b.kind == "before-restore")
    );
}

// Capture a closed vault image whose last commit is present only in its WAL.
fn copy_with_wal(to: &std::path::Path, passphrase: &str, note: &str) {
    use aureum_vault::{DB_FILE, KEY_FILE};
    use std::fs;

    let writer = tempfile::tempdir().unwrap();
    drop(Vault::create(writer.path(), passphrase).unwrap());
    let mut vault = Vault::open(writer.path(), passphrase).unwrap();
    fs::create_dir_all(to).unwrap();
    for name in [DB_FILE, KEY_FILE] {
        fs::copy(writer.path().join(name), to.join(name)).unwrap();
    }
    vault.meta_set("note", note).unwrap();
    assert!(
        fs::copy(
            writer.path().join("aureum.db-wal"),
            to.join("aureum.db-wal")
        )
        .unwrap()
            > 0
    );
}

fn vault_files(dir: &std::path::Path) -> [Vec<u8>; 3] {
    [
        aureum_vault::DB_FILE,
        aureum_vault::KEY_FILE,
        "aureum.db-wal",
    ]
    .map(|name| std::fs::read(dir.join(name)).unwrap())
}

// Recreate the files left by a stopped process on either side of the key rename.
fn reopen_interrupted_restore(key_replaced: bool) {
    use aureum_vault::{DB_FILE, KEY_FILE};
    use std::fs;

    let live = tempfile::tempdir().unwrap();
    let dir = live.path();
    let undo_id = "20261125-120000-before-restore-2";
    let undo = dir.join("backups").join(undo_id);
    let old_pass = "outgoing passphrase";
    copy_with_wal(&undo, old_pass, "outgoing WAL-only commit");
    let saved = vault_files(&undo);
    fs::copy(undo.join(DB_FILE), dir.join(DB_FILE)).unwrap();
    if key_replaced {
        let incoming = tempfile::tempdir().unwrap();
        drop(Vault::create(incoming.path(), PASS).unwrap());
        fs::copy(incoming.path().join(KEY_FILE), dir.join(KEY_FILE)).unwrap();
    } else {
        fs::copy(undo.join(KEY_FILE), dir.join(KEY_FILE)).unwrap();
    }
    fs::write(dir.join("aureum.restore-pending"), undo_id).unwrap();

    let recovered = Vault::open(dir, old_pass).unwrap();
    assert_eq!(
        recovered.meta_get("note").unwrap().as_deref(),
        Some("outgoing WAL-only commit")
    );
    assert!(!dir.join("aureum.restore-pending").exists());
    assert!(vault_files(&undo) == saved);
    recovered.close().unwrap();
    assert!(matches!(
        Vault::open(dir, PASS),
        Err(Error::WrongPassphrase)
    ));
}

#[test]
fn restart_after_restore_removes_the_wal_recovers_its_last_commit() {
    reopen_interrupted_restore(false);
}

#[test]
fn restart_after_restore_replaces_the_key_recovers_the_outgoing_pair() {
    reopen_interrupted_restore(true);
}

#[test]
fn restore_recovers_wal_only_commits_from_the_backup_and_undo() {
    let live = tempfile::tempdir().unwrap();
    let id = "20261125-120000-set-aside";
    let backup = live.path().join("backups").join(id);
    let old_pass = "outgoing passphrase";
    copy_with_wal(&backup, PASS, "from backup WAL");
    copy_with_wal(live.path(), old_pass, "from outgoing WAL");
    let incoming = vault_files(&backup);
    let outgoing = vault_files(live.path());

    let restored = aureum_vault::restore(live.path(), id, PASS).unwrap();
    assert_eq!(
        restored.meta_get("note").unwrap().as_deref(),
        Some("from backup WAL")
    );
    assert!(
        vault_files(&backup) == incoming,
        "restore changed its source"
    );
    let undo = restored
        .backups()
        .unwrap()
        .into_iter()
        .find(|b| b.kind == "before-restore")
        .unwrap();
    assert!(vault_files(&live.path().join("backups").join(&undo.id)) == outgoing);
    drop(restored);
    let reopened = Vault::open(live.path(), PASS).unwrap();
    assert_eq!(
        reopened.meta_get("note").unwrap().as_deref(),
        Some("from backup WAL")
    );
    reopened.close().unwrap();

    let undone = aureum_vault::restore(live.path(), &undo.id, old_pass).unwrap();
    assert_eq!(
        undone.meta_get("note").unwrap().as_deref(),
        Some("from outgoing WAL")
    );
}

#[test]
fn restore_rejects_a_damaged_wal_header_before_changing_live_files() {
    use std::fs;

    let live = tempfile::tempdir().unwrap();
    let id = "20261125-120000-set-aside";
    let backups = live.path().join("backups");
    let backup = backups.join(id);
    copy_with_wal(&backup, PASS, "from backup WAL");
    copy_with_wal(live.path(), PASS, "keep this commit");
    let wal = backup.join("aureum.db-wal");
    let mut bytes = fs::read(&wal).unwrap();
    bytes[24] ^= 1; // Damage only the header checksum.
    fs::write(wal, bytes).unwrap();

    let before = vault_files(live.path());
    assert!(aureum_vault::restore(live.path(), id, PASS).is_err());
    assert!(
        vault_files(live.path()) == before,
        "restore modified the outgoing vault"
    );
    assert_eq!(fs::read_dir(backups).unwrap().count(), 1);
    assert!(aureum_vault::check_backup(live.path(), id, PASS).is_err());
}

#[test]
fn restore_rejects_damaged_data_before_changing_live_files() {
    use aureum_vault::DB_FILE;
    use std::fs;

    let live = tempfile::tempdir().unwrap();
    copy_with_wal(live.path(), PASS, "keep this commit");
    let id = "20261125-120000-manual";
    let backups = live.path().join("backups");
    let backup = backups.join(id);
    let mut candidate = Vault::create(&backup, PASS).unwrap();
    candidate
        .meta_set("large-note", &"a".repeat(65536))
        .unwrap();
    candidate.close().unwrap();
    // Damage an overflow page without disturbing the schema or the passphrase check.
    let db = backup.join(DB_FILE);
    let mut bytes = fs::read(&db).unwrap();
    let end = bytes.len();
    bytes[end - 100] ^= 1;
    fs::write(db, bytes).unwrap();

    let before = vault_files(live.path());
    assert!(aureum_vault::restore(live.path(), id, PASS).is_err());
    assert!(
        vault_files(live.path()) == before,
        "restore modified the outgoing vault"
    );
    assert_eq!(fs::read_dir(backups).unwrap().count(), 1);
}

#[test]
#[cfg(windows)]
fn restore_puts_back_the_live_key_and_wal_if_windows_blocks_db_replacement() {
    use std::{fs, os::windows::fs::OpenOptionsExt};

    let live = tempfile::tempdir().unwrap();
    let id = "20261125-120000-manual";
    let backup = live.path().join("backups").join(id);
    drop(Vault::create(&backup, PASS).unwrap());
    let source_key = backup.join(aureum_vault::KEY_FILE);
    let key_bytes = fs::read(&source_key).unwrap();
    let permissions = fs::metadata(&source_key).unwrap().permissions();
    let mut read_only = permissions.clone();
    read_only.set_readonly(true);
    fs::set_permissions(&source_key, read_only).unwrap();
    let old_pass = "outgoing passphrase";
    copy_with_wal(live.path(), old_pass, "still live");
    let before = vault_files(live.path());
    let reader = fs::OpenOptions::new()
        .read(true)
        .share_mode(1) // FILE_SHARE_READ permits the undo copy but denies replacement.
        .open(live.path().join(aureum_vault::DB_FILE))
        .unwrap();
    assert!(aureum_vault::restore(live.path(), id, PASS).is_err());
    drop(reader);
    assert!(fs::metadata(&source_key).unwrap().permissions().readonly());
    fs::set_permissions(&source_key, permissions).unwrap();
    assert_eq!(fs::read(&source_key).unwrap(), key_bytes);
    assert!(vault_files(live.path()) == before);
    let reopened = Vault::open(live.path(), old_pass).unwrap();
    let undo = reopened
        .backups()
        .unwrap()
        .into_iter()
        .find(|b| b.kind == "before-restore")
        .unwrap();
    assert!(vault_files(&live.path().join("backups").join(undo.id)) == before);
    assert_eq!(
        reopened.meta_get("note").unwrap().as_deref(),
        Some("still live")
    );
}

#[test]
#[cfg(windows)]
fn interrupted_restore_retries_after_windows_releases_the_live_db() {
    use aureum_vault::{DB_FILE, KEY_FILE};
    use std::{fs, os::windows::fs::OpenOptionsExt};

    let live = tempfile::tempdir().unwrap();
    drop(Vault::create(live.path(), "incoming passphrase").unwrap());
    let undo_id = "20261125-120000-before-restore";
    let undo = live.path().join("backups").join(undo_id);
    copy_with_wal(&undo, PASS, "outgoing WAL commit");
    let saved_key = undo.join(KEY_FILE);
    let mut permissions = fs::metadata(&saved_key).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&saved_key, permissions).unwrap();
    let before = vault_files(&undo);
    let marker = live.path().join("aureum.restore-pending");
    fs::write(&marker, undo_id).unwrap();
    let shm = live.path().join("aureum.db-shm");
    fs::write(&shm, b"stale index").unwrap();
    let reader = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(live.path().join(DB_FILE))
        .unwrap();

    let error = Vault::open(live.path(), PASS).err().unwrap().to_string();
    assert!(error.contains(undo_id), "{error}");
    assert_eq!(fs::read_to_string(&marker).unwrap(), undo_id);
    assert_eq!(fs::read(live.path().join(KEY_FILE)).unwrap(), before[1]);
    assert_eq!(
        fs::read(live.path().join("aureum.db-wal")).unwrap(),
        before[2]
    );
    assert!(!shm.exists());

    drop(reader);
    let recovered = Vault::open(live.path(), PASS).unwrap();
    assert_eq!(
        recovered.meta_get("note").unwrap().as_deref(),
        Some("outgoing WAL commit")
    );
    assert!(!marker.exists());
    assert!(vault_files(&undo) == before);
    assert!(fs::metadata(saved_key).unwrap().permissions().readonly());
}

#[test]
fn twenty_five_accounts_and_fifteen_thousand_transactions() {
    let (_d, mut v) = vault();
    let mut b = Batch {
        source: "finance".into(),
        ..Default::default()
    };
    for a in 0..25 {
        b.accounts
            .push(account(&format!("acct{a}"), AccountKind::Checking));
        for n in 0..600 {
            let day = n % 365;
            let (y, m, d) = civil(20_454 + day); // from 2026-01-01
            b.transactions.push(txn(
                &format!("acct{a}"),
                &format!("{a}-{n}"),
                &format!("{y:04}-{m:02}-{d:02}"),
                -(100 + n),
                "Purchase",
            ));
        }
    }
    let started = std::time::Instant::now();
    let summary = v.import(&b).unwrap();
    assert_eq!(summary.added, 15_000);
    let again = v.import(&b).unwrap();
    assert_eq!(again.skipped, 15_000);
    let page = v
        .transactions(&TransactionFilter {
            limit: Some(50),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page.total, 15_000);
    assert_eq!(page.rows.len(), 50);
    let groceries = category(&v, "Food / Groceries");
    let t = std::time::Instant::now();
    v.update_transaction(
        page.rows[0].id,
        TransactionUpdate {
            category_id: Some(groceries),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        t.elapsed() < std::time::Duration::from_millis(500),
        "a save took {:?}",
        t.elapsed()
    );
    v.cash_flow("2026-01", "2026-12").unwrap();
    v.net_worth("2026-01", "2026-12").unwrap();
    eprintln!(
        "15,000-row import, reimport and reports took {:?}",
        started.elapsed()
    );
}

fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

#[test]
fn tax_facts_in_the_form_shape_estimate() {
    // What the Taxes form saves for a single filer born in 1976.
    let facts = serde_json::json!({
        "assumptions": {
            "tax_year": 2026, "rule_version": "us-federal-2026-v1", "filing_status": "single",
            "residency": "us_resident", "deduction": "standard", "full_year_facts": true,
            "unsupported_effects": [],
            "taxpayers": [{"person_id": "owner", "age_65_or_older": false, "blind": false, "senior_ssn_eligible": null}],
            "ordinary_income": "90000.00", "qualified_dividends": "2000.00", "short_term_gain_loss": "0.00",
            "long_term_gain_loss": "-1500.00", "short_term_loss_carryin": "0.00", "long_term_loss_carryin": "0.00",
            "social_security_benefits": "0.00", "tax_exempt_interest": "0.00", "adjustments": "0.00",
            "medicare_wages": "90000.00", "qualified_cash_charity": "0.00"
        },
        "people": [{"id": "owner", "name": "Me", "age_months": 611}]
    });
    let report = aureum_vault::federal_estimate(&facts).unwrap();
    assert!(report.available, "{:?}", report.gaps);
    assert!(report.estimate.is_some());

    // Unreviewed exclusions withhold the estimate instead of guessing.
    let mut unreviewed = facts.clone();
    unreviewed["assumptions"]["unsupported_effects"] = serde_json::Value::Null;
    assert!(
        !aureum_vault::federal_estimate(&unreviewed)
            .unwrap()
            .available
    );
}

#[test]
fn saved_tax_facts_without_payments_still_project() {
    let mut facts = serde_json::json!({
        "assumptions": {
            "tax_year": 2026, "rule_version": "us-federal-2026-v1", "filing_status": "single",
            "residency": "us_resident", "deduction": "standard", "full_year_facts": true,
            "unsupported_effects": [],
            "taxpayers": [{"person_id": "owner", "age_65_or_older": true, "blind": false, "senior_ssn_eligible": true}],
            "ordinary_income": "40000.00", "qualified_dividends": "0.00", "short_term_gain_loss": "0.00",
            "long_term_gain_loss": "0.00", "short_term_loss_carryin": "0.00", "long_term_loss_carryin": "0.00",
            "social_security_benefits": "30000.00", "tax_exempt_interest": "0.00", "adjustments": "0.00",
            "medicare_wages": "0.00", "qualified_cash_charity": "0.00"
        },
        "people": [{"id": "owner", "name": "Me", "age_months": 850}]
    });
    let p = aureum_vault::tax_projection(&facts).unwrap();
    assert!(p.federal_outcome.is_some());
    assert!(p.virginia.is_none());
    facts["state"] = "virginia".into();
    facts["payments"] =
        serde_json::json!({"federal_withholding": "2,000.00", "virginia_withholding": ""});
    let p = aureum_vault::tax_projection(&facts).unwrap();
    assert_eq!(p.federal_outcome.unwrap().withholding.amount, "2000.00");
    assert!(p.virginia_outcome.is_some());
}

#[test]
fn fidelity_positions_fill_missing_cost_basis() {
    let (_d, mut v) = vault();
    let mut b = batch(vec![]);
    b.accounts = vec![account("brk", AccountKind::Brokerage)];
    b.holdings = vec![Holding {
        source_account_id: "brk".into(),
        as_of: "2026-10-28".into(),
        symbol: "FXAIX".into(),
        name: None,
        quantity: "10".into(),
        price: None,
        value: Cents(250_000),
        cost_basis: None,
    }];
    v.import(&b).unwrap();
    let id = v.accounts().unwrap()[0].id;
    let csv = "Account Number,Account Name,Symbol,Description,Quantity,Current Value,Cost Basis Total\n\
               Z11112222,Individual,FXAIX,FIDELITY 500 INDEX,10.000,$2500.00,\"$1,500.00\"\n\
               Z99998888,Roth IRA,FXAIX,FIDELITY 500 INDEX,3,$750.00,$600.00\n";
    let preview = v.cost_basis_preview(csv).unwrap();
    assert_eq!(preview.accounts.len(), 2);
    // One shared fund with a different share count is not enough to match.
    assert_eq!(preview.accounts[1].suggested_account_id, None);
    assert_eq!(preview.accounts[0].suggested_account_id, Some(id));
    assert_eq!(preview.accounts[0].with_basis, 1);
    assert_eq!(v.investments().unwrap().known_cost_basis, Cents::ZERO);

    let links = [aureum_vault::BasisLink {
        account_number: "Z11112222".into(),
        account_id: id,
    }];
    assert_eq!(v.save_cost_basis(csv, "2026-10-29", &links).unwrap(), 1);
    let h = &v.investments().unwrap().holdings[0];
    assert_eq!(h.cost_basis, Some(Cents(150_000)));
    assert_eq!(h.gain, Some(Cents(100_000)));
    assert_eq!(
        h.basis_from.as_deref(),
        Some("Fidelity download, 2026-10-29")
    );

    // A later sync with more shares scales the per-share basis.
    b.holdings[0].as_of = "2026-10-30".into();
    b.holdings[0].quantity = "12.5".into();
    v.import(&b).unwrap();
    let h = &v.investments().unwrap().holdings[0];
    assert_eq!(h.cost_basis, Some(Cents(187_500)));
}

#[test]
fn snapshots_give_time_weighted_returns() {
    let (_d, mut v) = vault();
    let mut b = batch(vec![]);
    b.accounts = vec![account("brk", AccountKind::Brokerage)];
    b.balances = vec![
        Balance {
            source_account_id: "brk".into(),
            as_of: "2026-07-01".into(),
            balance: Cents(1_000_000),
        },
        Balance {
            source_account_id: "brk".into(),
            as_of: "2026-09-01".into(),
            balance: Cents(1_100_000),
        },
        Balance {
            source_account_id: "brk".into(),
            as_of: "2026-10-01".into(),
            balance: Cents(1_650_000),
        },
    ];
    // A contribution of 5,000 in September.
    b.transactions = vec![txn("brk", "c1", "2026-09-15", 500_000, "Transfer in")];
    v.import(&b).unwrap();
    let id = v.transactions(&TransactionFilter::default()).unwrap().rows[0].id;
    let before = v.performance().unwrap();
    assert_eq!(before.uncategorized, 1);
    assert_eq!(before.household.since_start.as_deref(), Some("65.00"));

    let contribution = category(&v, "Transfers / Investment contribution");
    v.update_transaction(
        id,
        TransactionUpdate {
            category_id: Some(contribution),
            ..Default::default()
        },
    )
    .unwrap();
    let p = v.performance().unwrap();
    assert_eq!(p.uncategorized, 0);
    assert_eq!(p.household.start.as_deref(), Some("2026-07-01"));
    assert_eq!(p.household.since_start.as_deref(), Some("15.00"));
    assert_eq!(p.household.one_month.as_deref(), Some("4.55"));
    assert_eq!(p.household.three_months.as_deref(), Some("15.00"));
    assert_eq!(p.accounts[0].value, Some(Cents(1_650_000)));
    assert_eq!(p.history.len(), 3);
}

#[test]
fn review_groups_by_merchant_and_always_saves_a_rule() {
    let (_d, mut v) = vault();
    let groceries = category(&v, "Food / Groceries");
    v.import(&batch(vec![
        txn("chk", "1", "2026-01-02", -4510, "CARYTOWN GROCER #12"),
        txn("chk", "2", "2026-01-09", -6020, "CARYTOWN GROCER #40"),
        txn("chk", "3", "2026-01-10", -999, "CORNER DELI 5521"),
    ]))
    .unwrap();
    let queue = v.review_queue().unwrap();
    assert_eq!(queue.uncategorized_count, 3);
    // Different amounts are different groups.
    assert_eq!(queue.groups.len(), 3);
    assert_eq!(queue.groups[0].key, "carytown grocer");
    assert_eq!(queue.groups[0].count, 1);
    assert_eq!(queue.groups[0].total, Cents(-6020));

    // "Always" places every row with that key, whatever its amount.
    let n = v
        .categorize_group(
            "description",
            "carytown grocer",
            &queue.groups[0].ids,
            groceries,
            true,
        )
        .unwrap();
    assert_eq!(n, 2);
    let queue = v.review_queue().unwrap();
    assert_eq!(queue.uncategorized_count, 1);
    assert_eq!(queue.uncategorized_size, Cents(999));

    // The saved rule catches the next import.
    let summary = v
        .import(&batch(vec![txn(
            "chk",
            "4",
            "2026-02-01",
            -1200,
            "CARYTOWN GROCER #99",
        )]))
        .unwrap();
    assert_eq!(summary.categorized_by_rules, 1);
    assert!(
        v.rules()
            .unwrap()
            .iter()
            .any(|r| r.pattern == "carytown grocer" && r.category_id == Some(groceries))
    );
}

#[test]
fn transfers_between_own_accounts_are_matched() {
    let (_d, mut v) = vault();
    let card_payment = category(&v, "Transfers / Credit card payment");
    let between = category(&v, "Transfers / Between accounts");
    let summary = v
        .import(&Batch {
            source: "test".into(),
            accounts: vec![
                account("chk", AccountKind::Checking),
                account("sav", AccountKind::Savings),
                account("card", AccountKind::CreditCard),
            ],
            transactions: vec![
                txn("chk", "1", "2026-03-01", -50000, "CHASE CARD AUTOPAY"),
                txn("card", "2", "2026-03-03", 50000, "AUTOMATIC PAYMENT"),
                txn("chk", "3", "2026-03-05", -20000, "TRANSFER OUT"),
                txn("sav", "4", "2026-03-05", 20000, "TRANSFER IN"),
                // Too far apart to be the same money.
                txn("chk", "5", "2026-03-10", -7000, "SOMETHING"),
                txn("sav", "6", "2026-03-20", 7000, "OTHER"),
            ],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(summary.transfers_matched, 2);
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let cat = |desc: &str| {
        rows.iter()
            .find(|r| r.description == desc)
            .unwrap()
            .category_id
    };
    assert_eq!(cat("CHASE CARD AUTOPAY"), Some(card_payment));
    assert_eq!(cat("AUTOMATIC PAYMENT"), Some(card_payment));
    assert_eq!(cat("TRANSFER IN"), Some(between));
    assert_eq!(cat("SOMETHING"), None);
    assert!(v.match_transfers(false).unwrap().is_empty());
}

#[test]
fn starter_rules_and_suggestions() {
    let (_d, mut v) = vault();
    v.import(&batch(vec![
        txn("chk", "1", "2026-01-02", -1599, "NETFLIX.COM"),
        txn("chk", "2", "2026-01-03", -2500, "BLUE RIDGE HARDWARE 112"),
        txn("chk", "3", "2026-01-04", -900, "MYSTERY 4455667788"),
    ]))
    .unwrap();
    let available = v.review_queue().unwrap().starter_rules_available;
    assert!(available > 50);
    assert_eq!(v.add_starter_rules().unwrap(), available);
    assert_eq!(v.add_starter_rules().unwrap(), 0);
    assert_eq!(v.review_queue().unwrap().uncategorized_count, 2);

    let names = v.merchant_names().unwrap();
    assert!(
        names
            .iter()
            .all(|n| !n.samples.iter().any(|s| s.contains("4455")))
    );

    let suggestions = vec![
        aureum_vault::RuleSuggestion {
            field: "description".into(),
            pattern: "blue ridge hardware".into(),
            category: "Shopping / Home goods".into(),
            merchant: Some("Blue Ridge Hardware".into()),
            origin: None,
        },
        aureum_vault::RuleSuggestion {
            field: "description".into(),
            pattern: "mystery".into(),
            category: "No Such / Category".into(),
            merchant: None,
            origin: None,
        },
    ];
    let checked = v.check_rule_suggestions(suggestions.clone()).unwrap();
    assert_eq!(checked[0].matches, 1);
    assert!(checked[1].problem.is_some());
    assert!(v.add_rule_suggestions(suggestions.clone()).is_err());
    assert_eq!(
        v.add_rule_suggestions(suggestions[..1].to_vec()).unwrap(),
        1
    );
    assert_eq!(v.review_queue().unwrap().uncategorized_count, 1);
}

#[test]
#[allow(clippy::inconsistent_digit_grouping)]
fn retirement_plan_starts_from_accounts_and_deposits() {
    let (_d, mut v) = vault();
    v.import(&batch(vec![
        txn(
            "chk",
            "1",
            "2026-09-03",
            2_100_00,
            "SSA TREAS 310 XXSOC SEC",
        ),
        txn(
            "chk",
            "2",
            "2026-09-03",
            1_400_00,
            "SSA TREAS 310 XXSOC SEC",
        ),
        txn(
            "chk",
            "3",
            "2026-10-03",
            2_100_00,
            "SSA TREAS 310 XXSOC SEC",
        ),
        txn(
            "chk",
            "4",
            "2026-10-03",
            1_400_00,
            "SSA TREAS 310 XXSOC SEC",
        ),
        // A payout rising each month and a flat pension, under one name that
        // older rows spell differently.
        txn("chk", "5", "2026-08-15", 990_83, "Acme Retirement Nr"),
        txn("chk", "6", "2026-09-15", 995_42, "ACME RETIREMENT NR"),
        txn("chk", "7", "2026-10-15", 1_000_00, "ACME RETIREMENT NR"),
        txn("chk", "8", "2026-08-29", 305_15, "Acme Retirement Nr"),
        txn("chk", "9", "2026-09-29", 305_15, "ACME RETIREMENT NR"),
        txn("chk", "10", "2026-10-29", 305_15, "ACME RETIREMENT NR"),
        // A second pension, and a one-off deposit from the same payer.
        txn("chk", "11", "2026-08-01", 925_40, "Pine Mutual"),
        txn("chk", "12", "2026-09-01", 925_40, "PINE MUTUAL"),
        txn("chk", "13", "2026-10-01", 925_40, "PINE MUTUAL"),
        txn("chk", "14", "2026-09-10", 4_452_72, "PINE MUTUAL"),
        // Social Security spelled with two spaces is not a pension.
        txn("chk", "15", "2026-08-03", 2_100_00, "SSA  TREAS 310"),
        txn("chk", "16", "2026-08-03", 1_400_00, "SSA  TREAS 310"),
    ]))
    .unwrap();
    let id_of = |v: &Vault, kind: &str| {
        v.accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.kind == kind)
            .unwrap()
            .id
    };
    let chk = id_of(&v, "checking");
    v.set_balance(chk, "2026-10-28", Cents(50_000_00)).unwrap();
    let ira = v
        .add_account(NewAccount {
            name: "IRA".into(),
            kind: "retirement".into(),
            institution: None,
            tax_treatment: Some("traditional".into()),
        })
        .unwrap();
    v.set_balance(ira, "2026-10-28", Cents(800_000_00)).unwrap();
    let payout = v
        .add_account(NewAccount {
            name: "Plan A".into(),
            kind: "income_stream".into(),
            institution: Some("Payout".into()),
            tax_treatment: None,
        })
        .unwrap();
    v.set_balance(payout, "2026-10-28", Cents(84_000_00))
        .unwrap();
    // A second, larger plan at the same institution that has not started paying.
    let later = v
        .add_account(NewAccount {
            name: "Plan B".into(),
            kind: "income_stream".into(),
            institution: Some("Payout".into()),
            tax_treatment: None,
        })
        .unwrap();
    v.set_balance(later, "2026-10-28", Cents(120_000_00))
        .unwrap();
    // An empty plan has nothing left to pay.
    v.add_account(NewAccount {
        name: "Plan D".into(),
        kind: "income_stream".into(),
        institution: Some("Payout".into()),
        tax_treatment: None,
    })
    .unwrap();
    // A zero-balance IRA is left out; an empty savings account stays for surplus income.
    v.add_account(NewAccount {
        name: "Empty IRA".into(),
        kind: "retirement".into(),
        institution: None,
        tax_treatment: Some("traditional".into()),
    })
    .unwrap();
    let savings = v
        .add_account(NewAccount {
            name: "Savings".into(),
            kind: "savings".into(),
            institution: None,
            tax_treatment: None,
        })
        .unwrap();
    // A brokerage account with a known cost basis: $30,000 of $50,000 is gain.
    let brokerage = v
        .add_account(NewAccount {
            name: "Brokerage".into(),
            kind: "brokerage".into(),
            institution: None,
            tax_treatment: Some("taxable".into()),
        })
        .unwrap();
    v.set_holdings(
        brokerage,
        "2026-10-28",
        vec![HoldingInput {
            symbol: "VTI".into(),
            name: None,
            quantity: "100".into(),
            price: None,
            value: Cents(50_000_00),
            cost_basis: Some(Cents(20_000_00)),
        }],
    )
    .unwrap();

    let mut household = v.household().unwrap();
    household.people[0].birth_date = Some("1955-03-01".into());
    household.people[1].birth_date = Some("1956-07-01".into());
    v.save_household(&household).unwrap();

    let template = v.retirement_template().unwrap();
    let plan = &template.plan;
    assert_eq!(
        plan.people.iter().map(|p| p.birth_year).collect::<Vec<_>>(),
        [1955, 1956]
    );
    // The income stream is income, not a spendable balance.
    assert_eq!(
        plan.accounts
            .iter()
            .map(|a| a.account_id)
            .collect::<Vec<_>>(),
        [brokerage, chk, ira, savings]
    );
    let gain = plan.accounts.iter().find(|a| a.account_id == brokerage);
    assert_eq!(gain.unwrap().gain_percent, Some(60.0));
    let ss: Vec<Cents> = plan
        .income
        .iter()
        .filter(|s| s.kind == aureum_core::retirement::IncomeKind::SocialSecurity)
        .map(|s| s.monthly)
        .collect();
    // The deposits plus the standard Part B premium taken out of them.
    assert_eq!(ss, [Cents(2_302_90), Cents(1_602_90)]);
    assert_eq!(plan.part_b_monthly, Some(Cents(202_90)));
    let streams: Vec<_> = plan
        .income
        .iter()
        .filter(|s| s.kind == aureum_core::retirement::IncomeKind::DeferredComp)
        .map(|s| {
            (
                s.name.as_str(),
                s.start.as_str(),
                s.end.as_deref(),
                s.earns_percent,
            )
        })
        .collect();
    // $84,000 left after a $1,000 payment in October is 84 more payments from
    // November; the plan not yet paying gets 120 from next January.
    let next: i32 = aureum_vault::today()[..4].parse::<i32>().unwrap() + 1;
    let (b_start, b_end) = (format!("{next}-01"), format!("{}-12", next + 9));
    assert_eq!(
        streams,
        [
            ("Plan A", "2026-11", Some("2033-10"), Some(5.56)),
            ("Plan B", b_start.as_str(), Some(b_end.as_str()), Some(5.56)),
        ]
    );
    // The next payment is October's plus a month's interest.
    assert_eq!(
        plan.income
            .iter()
            .find(|s| s.name == "Plan A")
            .unwrap()
            .monthly,
        Cents(1_004_63)
    );

    let pensions: Vec<(&str, Cents, bool)> = plan
        .income
        .iter()
        .filter(|s| s.kind == aureum_core::retirement::IncomeKind::Pension)
        .map(|s| (s.name.as_str(), s.monthly, s.cola))
        .collect();
    assert_eq!(
        pensions,
        [
            ("Pension (Pine Mutual)", Cents(925_40), false),
            ("Pension (Acme Retirement Nr)", Cents(305_15), false),
        ]
    );

    let id = v.save_retirement_plan(0, plan).unwrap();
    assert_eq!(v.retirement_plans().unwrap()[0].id, id);
    let projection = v.retirement_projection(plan).unwrap();
    assert_eq!(projection.starting_total, Cents(900_000_00));
    assert!(projection.years.iter().any(|y| y.rmd.0 > 0));
    v.retirement_monte_carlo(plan, 1).unwrap();
}

#[test]
fn empower_categories_become_hints_and_rules() {
    let (_d, mut v) = vault();
    let groceries = category(&v, "Food / Groceries");
    v.import(&batch(vec![
        txn("chk", "1", "2026-10-01", -4510, "WHOLE FDS MKT 1234"),
        txn("chk", "2", "2026-10-03", -2000, "ODD SHOP 99"),
        txn("chk", "3", "2026-10-05", -800, "NO MATCH"),
    ]))
    .unwrap();
    let text = "Date,Account,Description,Category,Tags,Amount\n\
                2026-10-02,Checking,Whole Foods,Groceries,,-45.10\n\
                2026-10-03,Checking,Odd Shop,Mystery Things,,-20.00\n\
                2026-10-04,Checking,Elsewhere,Groceries,,-3.00\n\
                2025-01-01,Checking,Old,Groceries,,-3.00\n";
    let hints = v.apply_empower_hints(text).unwrap();
    assert_eq!(hints.rows, 4);
    assert_eq!(hints.matched, 2);
    assert_eq!(hints.unmatched_in_range, 1);
    let g = hints
        .suggestions
        .iter()
        .find(|s| s.suggestion.pattern == "Groceries")
        .unwrap();
    assert_eq!(g.category_id, Some(groceries));
    assert_eq!(g.matches, 1);
    let m = hints
        .suggestions
        .iter()
        .find(|s| s.suggestion.pattern == "Mystery Things")
        .unwrap();
    assert!(m.problem.is_some());
    assert_eq!(m.matches, 1);

    // Loading the same file again keeps each row on the same transaction.
    let again = v.apply_empower_hints(text).unwrap();
    assert_eq!(again.matched, 2);
    let hinted = v
        .transactions(&TransactionFilter::default())
        .unwrap()
        .rows
        .iter()
        .filter(|r| r.source_category.is_some())
        .count();
    assert_eq!(hinted, 2);

    v.add_rule_suggestions(vec![g.suggestion.clone()]).unwrap();
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let whole = rows
        .iter()
        .find(|r| r.description.starts_with("WHOLE"))
        .unwrap();
    assert_eq!(whole.category_id, Some(groceries));
    assert_eq!(whole.source_category.as_deref(), Some("Groceries"));
}

#[test]
fn a_rule_categorized_card_payment_still_pairs_with_a_later_debit() {
    let (_d, mut v) = vault();
    let card_payment = category(&v, "Transfers / Credit card payment");
    let groceries = category(&v, "Food / Groceries");
    v.add_starter_rules().unwrap();
    let card = |transactions| Batch {
        source: "test".into(),
        accounts: vec![
            account("chk", AccountKind::Checking),
            account("card", AccountKind::CreditCard),
        ],
        transactions,
        ..Default::default()
    };
    v.import(&card(vec![
        txn("card", "1", "2026-03-03", 50000, "PAYMENT THANK YOU"),
        txn("card", "2", "2026-03-04", -3000, "WHOLE FOODS 12"),
    ]))
    .unwrap();
    let summary = v
        .import(&card(vec![txn(
            "chk",
            "3",
            "2026-03-01",
            -50000,
            "CARD CO EPAY",
        )]))
        .unwrap();
    assert_eq!(summary.transfers_matched, 1);
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    assert!(
        rows.iter()
            .filter(|r| r.amount.0.abs() == 50000)
            .all(|r| r.category_id == Some(card_payment))
    );

    // A drafted rule only fills uncategorized rows, never moving a
    // starter rule's pick that the preview did not show.
    v.add_rule_suggestions(vec![aureum_vault::RuleSuggestion {
        field: "description".into(),
        pattern: "whole foods".into(),
        category: "Shopping / General merchandise".into(),
        merchant: None,
        origin: None,
    }])
    .unwrap();
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let wf = rows
        .iter()
        .find(|r| r.description.starts_with("WHOLE"))
        .unwrap();
    assert_eq!(wf.category_id, Some(groceries));
}

#[test]
fn budgets_from_the_average_of_earlier_months() {
    let (_d, mut v) = vault();
    let groceries = category(&v, "Food / Groceries");
    let food = category(&v, "Food");
    v.import(&batch(vec![
        txn("chk", "1", "2026-07-10", -40_000, "Grocer"),
        txn("chk", "2", "2026-08-10", -50_000, "Grocer"),
        txn("chk", "3", "2026-09-10", -45_500, "Grocer"),
        txn("chk", "4", "2026-10-02", -10_000, "Grocer"),
    ]))
    .unwrap();
    for r in v.transactions(&TransactionFilter::default()).unwrap().rows {
        v.update_transaction(
            r.id,
            TransactionUpdate {
                category_id: Some(groceries),
                ..Default::default()
            },
        )
        .unwrap();
    }
    let oct = v.budget_report("2026-10").unwrap();
    assert!(oct.lines.is_empty());
    let line = oct
        .unbudgeted
        .iter()
        .find(|u| u.category_id == food)
        .unwrap();
    assert_eq!(line.spent, Cents(10_000));
    assert_eq!(line.average, Cents(45_167));

    assert_eq!(v.budgets_from_average("2026-10").unwrap(), 1);
    let oct = v.budget_report("2026-10").unwrap();
    assert_eq!(oct.lines[0].category_id, food);
    assert_eq!(oct.lines[0].budgeted, Cents(46_000));
    assert_eq!(oct.lines[0].average, Cents(45_167));
    assert!(oct.unbudgeted.iter().all(|u| u.category_id != food));
    // A parent with a budgeted child lists only the rest of its spending
    // and is not given an overlapping budget.
    let restaurants = category(&v, "Food / Restaurants");
    v.delete_budget(food, "2026-10").unwrap();
    v.set_budget(groceries, "2026-10", Cents(50_000), false)
        .unwrap();
    let id = v
        .add_transaction(aureum_vault::NewTransaction {
            account_id: v.accounts().unwrap()[0].id,
            date: "2026-10-05".into(),
            amount: Cents(-2_500),
            description: "Diner".into(),
            category_id: Some(restaurants),
            note: None,
        })
        .unwrap();
    assert!(id > 0);
    let oct = v.budget_report("2026-10").unwrap();
    let rest = oct
        .unbudgeted
        .iter()
        .find(|u| u.category_id == food)
        .unwrap();
    assert!(rest.partly_budgeted);
    assert_eq!(rest.spent, Cents(2_500));
    assert_eq!(v.budgets_from_average("2026-10").unwrap(), 0);
    // Only one earlier month with data: the average is that month.
    assert_eq!(
        v.budget_report("2026-08").unwrap().unbudgeted[0].average,
        Cents(40_000)
    );
}

#[test]
fn cash_rows_and_typed_in_basis() {
    let (_d, mut v) = vault();
    let mut b = batch(vec![]);
    b.accounts = vec![account("brk", AccountKind::Brokerage)];
    let holding = |symbol: &str, value: i64| Holding {
        source_account_id: "brk".into(),
        as_of: "2026-10-29".into(),
        symbol: symbol.into(),
        name: None,
        quantity: "100".into(),
        price: None,
        value: Cents(value),
        cost_basis: None,
    };
    b.holdings = vec![holding("ACME", 1_000_000), holding("SPAXX", 50_000)];
    b.balances = vec![Balance {
        source_account_id: "brk".into(),
        as_of: "2026-10-29".into(),
        balance: Cents(1_080_000),
    }];
    v.import(&b).unwrap();
    let id = v.accounts().unwrap()[0].id;
    let s = v.investments().unwrap();
    // The balance holds 300.00 more than the holdings.
    let cash = s.holdings.iter().find(|h| h.symbol == "Cash").unwrap();
    assert_eq!(cash.value, Cents(30_000));
    assert_eq!(s.total_value, Cents(1_080_000));
    // Money market and cash count at their value; ACME has no basis yet.
    assert_eq!(s.holdings_without_basis, 1);
    // Only ACME, which came without a name, lacks a class.
    assert_eq!(
        v.allocation().unwrap().unclassified,
        vec!["ACME".to_string()]
    );

    v.set_cost_basis(id, "ACME", "100", Cents(400_000)).unwrap();
    let s = v.investments().unwrap();
    let acme = s.holdings.iter().find(|h| h.symbol == "ACME").unwrap();
    assert_eq!(acme.gain, Some(Cents(600_000)));
    assert!(
        acme.basis_from
            .as_deref()
            .unwrap()
            .starts_with("Entered by you")
    );
    assert_eq!(s.holdings_without_basis, 0);
}

#[test]
fn holdings_do_not_replace_an_older_reported_balance() {
    let (_d, mut v) = vault();
    let mut b = batch(vec![]);
    b.accounts = vec![account("schwab", AccountKind::Brokerage)];
    // The balance includes $80 of cash that the holdings leave out, and is
    // dated a day before the holdings.
    b.balances = vec![Balance {
        source_account_id: "schwab".into(),
        as_of: "2026-10-29".into(),
        balance: Cents(100_000),
    }];
    b.holdings = vec![Holding {
        source_account_id: "schwab".into(),
        as_of: "2026-10-30".into(),
        symbol: "VTI".into(),
        name: None,
        quantity: "10".into(),
        price: None,
        value: Cents(92_000),
        cost_basis: None,
    }];
    // An earlier holdings-only import filled in a balance for the holdings date.
    // The next import supplies the reported balance and removes the calculated one.
    let mut early = b.clone();
    early.balances.clear();
    v.import(&early).unwrap();
    assert_eq!(v.accounts().unwrap()[0].balance, Some(Cents(92_000)));
    v.import(&b).unwrap();
    assert_eq!(v.accounts().unwrap()[0].balance, Some(Cents(100_000)));
    let summary = v.investments().unwrap();
    assert_eq!(summary.total_value, Cents(100_000));
    assert!(
        summary
            .holdings
            .iter()
            .any(|h| h.symbol == "Cash" && h.value == Cents(8_000))
    );
}

#[test]
fn replacing_same_day_holdings_updates_only_the_derived_balance() {
    let (_d, mut v) = vault();
    let mut b = batch(vec![]);
    b.source = "ofx".into();
    b.accounts = vec![account("broker", AccountKind::Brokerage)];
    let holding = |symbol: &str, cents| Holding {
        source_account_id: "broker".into(),
        as_of: "2026-06-30".into(),
        symbol: symbol.into(),
        name: None,
        quantity: "1".into(),
        price: None,
        value: Cents(cents),
        cost_basis: None,
    };
    b.holdings = vec![holding("VTI", 60_000), holding("BND", 40_000)];
    v.import(&b).unwrap();
    let account = &v.accounts().unwrap()[0];
    assert_eq!(account.balance, Some(Cents(100_000)));

    b.holdings = vec![holding("VTI", 80_000)];
    v.import(&b).unwrap();
    assert_eq!(v.account(account.id).unwrap().balance, Some(Cents(80_000)));
    let investments = v.investments().unwrap();
    assert_eq!(investments.total_value, Cents(80_000));
    assert_eq!(investments.holdings.len(), 1);
    assert_eq!(investments.holdings[0].symbol, "VTI");
    assert_eq!(investments.holdings[0].value, Cents(80_000));

    // A reported balance can equal the old holdings total and still include cash next time.
    b.balances = vec![Balance {
        source_account_id: "broker".into(),
        as_of: "2026-06-30".into(),
        balance: Cents(80_000),
    }];
    v.import(&b).unwrap();
    b.balances.clear();
    b.holdings = vec![holding("BND", 75_000)];
    v.import(&b).unwrap();
    assert_eq!(v.account(account.id).unwrap().balance, Some(Cents(80_000)));
    assert!(
        v.investments()
            .unwrap()
            .holdings
            .iter()
            .any(|h| h.symbol == "Cash" && h.value == Cents(5_000))
    );
}

#[test]
fn zero_dollar_simplefin_holding_replaces_a_positive_snapshot() {
    let (_d, mut v) = vault();
    let snapshot = |symbol, value| {
        let response = serde_json::json!({"accounts": [{
            "id": "portfolio", "conn_id": "broker", "name": "Brokerage",
            "holdings": [{"symbol": symbol, "shares": "2", "market_value": value,
                          "cost_basis": "12.34"}]
        }]});
        simplefin::parse_account_response(&response.to_string(), "2026-06-30").unwrap()
    };
    v.import_simplefin(&snapshot("OLD", "20.00")).unwrap();
    let account = v.accounts().unwrap().pop().unwrap();
    assert_eq!(account.balance, Some(Cents(2_000)));

    let summary = v.import_simplefin(&snapshot("ZERO", "0.00")).unwrap();
    assert_eq!(summary.holdings, 1);
    assert_eq!(v.account(account.id).unwrap().balance, Some(Cents::ZERO));
    let investments = v.investments().unwrap();
    assert_eq!(investments.total_value, Cents::ZERO);
    assert_eq!(investments.holdings.len(), 1);
    let holding = &investments.holdings[0];
    assert_eq!(holding.symbol, "ZERO");
    assert_eq!(holding.value, Cents::ZERO);
    assert_eq!(holding.cost_basis, Some(Cents(1_234)));
    assert_eq!(holding.gain, Some(Cents(-1_234)));
}

#[test]
fn incomplete_simplefin_holdings_keep_the_complete_same_day_snapshot() {
    let (_d, mut v) = vault();
    let today = "2026-01-01";
    let mut reply = serde_json::json!({"accounts": [{
        "id": "portfolio", "conn_id": "broker", "name": "Brokerage",
        "holdings": [{"symbol": "VTI", "market_value": "150.00", "cost_basis": "100.00"},
                     {"symbol": "BND", "market_value": "50.00", "cost_basis": "40.00"}]
    }]});
    let parse = |reply: &serde_json::Value| {
        simplefin::parse_account_response(&reply.to_string(), today).unwrap()
    };
    v.import_simplefin(&parse(&reply)).unwrap();
    let id = v.accounts().unwrap()[0].id;
    let original = v.investments().unwrap().holdings;

    reply["accounts"][0]["holdings"][0]["market_value"] = "120.00".into();
    reply["accounts"][0]["holdings"][1]["market_value"] = "unknown".into();
    reply["accounts"][0]["transactions"] = serde_json::json!([
        {"id": "T1", "posted": 1767225600, "amount": "5.00"}
    ]);
    let partial = v.import_simplefin(&parse(&reply)).unwrap();
    assert_eq!((partial.holdings, partial.added), (0, 1));
    assert_eq!(v.investments().unwrap().holdings, original);
    assert_eq!(v.account(id).unwrap().balance, Some(Cents(20_000)));

    reply["accounts"][0]["balance"] = "205.00".into();
    reply["accounts"][0]["balance-date"] = 1767225600.into();
    let reported = v.import_simplefin(&parse(&reply)).unwrap();
    assert_eq!((reported.holdings, reported.balances), (0, 1));
    assert_eq!(v.account(id).unwrap().balance, Some(Cents(20_500)));
    assert_eq!(&v.investments().unwrap().holdings[..2], original.as_slice());
}

#[test]
fn empower_history_fills_in_before_each_account_starts() {
    let (_d, mut v) = vault();
    let mut b = batch(vec![
        txn("chk", "a", "2026-08-05", -2_000, "COFFEE"),
        txn("chk", "b", "2026-09-01", -5_000, "GROCER"),
    ]);
    b.accounts[0].name = "360 Checking (9596)".into();
    v.import(&b).unwrap();
    let checking = v.accounts().unwrap()[0].id;

    let text = "\u{feff}Date,Account,Description,Category,Tags,Amount\n\
        2026-07-01,Working C1 360 Checking X9596,OLD GROCER,Groceries,,-30.00\n\
        2026-07-01,Working C1 360 Checking X9596,OLD GROCER,Groceries,,-30.00\n\
        2026-08-03,Working C1 360 Checking X9596,COFFEE,Restaurants,,-20.00\n\
        2026-09-01,Working C1 360 Checking X9596,GROCER,Groceries,,-50.00\n\
        2020-01-02,Checking - Ending in 4075,RENT,Mortgages,,-1000.00\n\
        2025-07-01,Rollover Ira ( ) - Ending in 3550,BUY,Securities Trades,,-500.00\n";
    let plan = v.empower_history_plan(text).unwrap();
    let find = |name: &str| {
        plan.iter()
            .find(|p| p.empower_name.starts_with(name))
            .unwrap()
    };
    let c1 = find("Working");
    assert_eq!(c1.account_id, Some(checking));
    assert_eq!((c1.rows, c1.new_rows), (4, 2));
    assert!(c1.include);
    assert_eq!(find("Checking - Ending").account_id, None);
    assert!(!find("Rollover").include);

    let choices: Vec<aureum_vault::EmpowerChoice> = plan
        .iter()
        .map(|p| aureum_vault::EmpowerChoice {
            empower_name: p.empower_name.clone(),
            account_id: p.account_id,
            include: p.include,
        })
        .collect();
    let summary = v.import_empower_history(text, &choices).unwrap();
    assert_eq!(summary.added, 3);
    assert_eq!(
        summary.new_accounts,
        vec!["Checking - Ending in 4075".to_string()]
    );
    let accounts = v.accounts().unwrap();
    let old = accounts
        .iter()
        .find(|a| a.name == "Checking - Ending in 4075")
        .unwrap();
    assert!(old.archived);
    assert!(accounts.iter().all(|a| !a.name.contains("3550")));
    let rows = v
        .transactions(&TransactionFilter {
            account_id: Some(checking),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rows.total, 4);
    assert!(
        rows.rows
            .iter()
            .any(|r| r.date == "2026-07-01" && r.source_category.as_deref() == Some("Groceries"))
    );

    // Loading the same file again adds nothing.
    let again = v.import_empower_history(text, &choices).unwrap();
    assert_eq!(again.added, 0);
}

#[test]
fn trimming_history_removes_old_rows_and_emptied_closed_accounts() {
    let (_d, mut v) = vault();
    let mut b = batch(vec![
        txn("chk", "a", "2024-06-01", -1_000, "OLD"),
        txn("chk", "b", "2025-02-01", -2_000, "NEW"),
        txn("old", "c", "2023-01-01", -3_000, "GONE"),
    ]);
    b.accounts.push(account("old", AccountKind::CreditCard));
    v.import(&b).unwrap();
    let old = v
        .accounts()
        .unwrap()
        .into_iter()
        .find(|a| a.name == "Account old")
        .unwrap();
    v.update_account(
        old.id,
        AccountUpdate {
            archived: Some(true),
            ..Default::default()
        },
    )
    .unwrap();

    let check = v.trim_history("2025-01-01", false).unwrap();
    assert_eq!(check.transactions, 2);
    assert_eq!(check.accounts, vec!["Account old".to_string()]);
    assert_eq!(v.accounts().unwrap().len(), 2);

    v.trim_history("2025-01-01", true).unwrap();
    let accounts = v.accounts().unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].transaction_count, 1);
    assert!(v.trim_history("not a date", false).is_err());
}

#[test]
fn trimming_history_previews_balance_deletions_and_preserves_post_cutoff_net_worth() {
    let (_d, mut v) = vault();
    let mut b = batch(vec![
        txn("chk", "a", "2024-12-25", -10_000, "OLD"),
        txn("chk", "b", "2025-02-10", -2_000, "NEW"),
        txn("later", "a", "2024-12-20", 1_000, "OLD"),
        txn("later", "b", "2025-02-05", 1_000, "NEW"),
    ]);
    b.accounts.extend([
        account("home", AccountKind::Property),
        account("later", AccountKind::Savings),
        account("old", AccountKind::CreditCard),
    ]);
    b.balances = [
        ("home", "2024-01-01", 29_000_000),
        ("home", "2024-12-01", 30_000_000),
        ("chk", "2024-12-20", 100_000),
        ("later", "2025-02-28", 50_000),
        ("old", "2024-11-01", 0),
    ]
    .into_iter()
    .map(|(id, as_of, cents)| Balance {
        source_account_id: id.into(),
        as_of: as_of.into(),
        balance: Cents(cents),
    })
    .collect();
    v.import(&b).unwrap();
    let accounts = v.accounts().unwrap();
    let id = |name: &str| accounts.iter().find(|a| a.name == name).unwrap().id;
    v.update_account(
        id("Account old"),
        AccountUpdate {
            archived: Some(true),
            ..Default::default()
        },
    )
    .unwrap();

    let cutoff = "2025-01-01";
    let preview = v.trim_history(cutoff, false).unwrap();
    assert_eq!(preview.transactions, 2);
    assert_eq!(preview.balances, 2);
    assert_eq!(preview.accounts, ["Account old"]);
    assert_eq!(v.balances(id("Account home")).unwrap().len(), 2);
    assert_eq!(v.balances(id("Account chk")).unwrap().len(), 1);
    assert_eq!(
        v.transactions(&TransactionFilter::default()).unwrap().total,
        4
    );

    assert_eq!(v.trim_history(cutoff, true).unwrap(), preview);
    let home = v.balances(id("Account home")).unwrap();
    assert_eq!(home.len(), 1);
    assert_eq!(
        (home[0].as_of.as_str(), home[0].balance),
        ("2024-12-01", Cents(30_000_000))
    );
    assert!(v.account(id("Account old")).is_err());
    assert_eq!(
        v.transactions(&TransactionFilter::default()).unwrap().total,
        2
    );
    let worth = v.net_worth("2025-01", "2025-02").unwrap();
    assert_eq!(worth[0].net_worth, Cents(30_139_000));
    assert_eq!(worth[1].net_worth, Cents(30_138_000));
    assert!(worth.iter().all(|point| point.unknown_accounts.is_empty()));
    assert_eq!(v.trim_history(cutoff, false).unwrap().balances, 0);
}

#[test]
fn balance_history_fills_in_past_investment_values() {
    let (_d, mut v) = vault();
    let mut b = batch(vec![]);
    b.accounts = vec![account("ira", AccountKind::Retirement)];
    b.balances = vec![Balance {
        source_account_id: "ira".into(),
        as_of: "2026-10-29".into(),
        balance: Cents(500_000),
    }];
    v.import(&b).unwrap();
    assert!(
        v.net_worth("2025-01", "2025-01").unwrap()[0]
            .unknown_accounts
            .len()
            == 1
    );

    let text = "Date,Account,Balance\n\
                2025-01-31,Account ira,4000.00\n\
                2026-10-29,Account ira,1.00\n\
                2025-01-31,No such account,5.00\n";
    let result = v.import_balance_history(text).unwrap();
    assert_eq!((result.added, result.kept), (1, 1));
    assert_eq!(result.unknown_accounts, vec!["No such account".to_string()]);
    let jan = &v.net_worth("2025-01", "2025-01").unwrap()[0];
    assert!(jan.unknown_accounts.is_empty());
    assert_eq!(jan.net_worth, Cents(400_000));
    // The reported balance for a day wins over the file.
    assert_eq!(v.accounts().unwrap()[0].balance, Some(Cents(500_000)));
}

/// The owner's real shape: Social Security written with two spaces, two
/// pensions, one Payout payout running and one not started, a Payout feed
/// that shows every withdrawal on both plans and lags the bank by a month,
/// a pension paid out through Payout, and a monthly transfer from savings.
#[test]
#[allow(clippy::inconsistent_digit_grouping)]
fn retirement_plan_finds_exactly_the_owners_six_income_streams() {
    let (_d, mut v) = vault();
    let mut rows = Vec::new();
    let mut n = 0;
    let mut add = |date: &str, cents: i64, description: &str| {
        n += 1;
        rows.push(txn("chk", &n.to_string(), date, cents, description));
    };
    for month in ["08", "09", "10"] {
        add(&format!("2026-{month}-03"), 4_400_00, "SSA  TREAS 310");
        add(&format!("2026-{month}-03"), 1_650_00, "SSA  TREAS 310");
        add(&format!("2026-{month}-01"), 925_40, "PINE MUTUAL");
        add(&format!("2026-{month}-05"), 500_00, "TRANSFER FROM SAVINGS");
    }
    // As the bank shows them: paid on the 29th, 30th or 1st (July's on
    // August 1st), and October's not in yet.
    for (date, payout) in [
        ("2026-06-29", 316_10),
        ("2026-08-01", 317_57),
        ("2026-08-30", 319_04),
        ("2026-09-29", 320_53),
    ] {
        add(date, 305_15, "ACME RETIREMENT NR");
        add(date, payout, "ACME RETIREMENT NR");
    }
    v.import(&batch(rows)).unwrap();

    let new = |v: &mut Vault, name: &str, kind: &str| {
        v.add_account(NewAccount {
            name: name.into(),
            kind: kind.into(),
            institution: Some("Payout".into()),
            tax_treatment: None,
        })
        .unwrap()
    };
    let out = |v: &mut Vault, account_id: i64, date: &str, cents: i64| {
        v.add_transaction(aureum_vault::NewTransaction {
            account_id,
            date: date.into(),
            amount: Cents(-cents),
            description: "DISTRIBUTION".into(),
            category_id: None,
            note: None,
        })
        .unwrap();
    };
    let savings = new(&mut v, "Savings", "savings");
    for month in ["08", "09", "10"] {
        out(&mut v, savings, &format!("2026-{month}-04"), 500_00);
    }
    let three = new(&mut v, "Payout-3", "income_stream");
    let two = new(&mut v, "Payout-2", "income_stream");
    v.set_balance(three, "2026-10-31", Cents(26_666_00))
        .unwrap();
    v.set_balance(two, "2026-10-31", Cents(68_359_79)).unwrap();
    for plan in [three, two] {
        for (date, cents) in [
            ("2026-08-01", 317_57),
            ("2026-08-30", 319_04),
            ("2026-09-29", 320_53),
        ] {
            out(&mut v, plan, date, cents);
        }
    }
    // The pension shows going out of an old retirement account, which makes
    // its deposits look like transfers between the owner's accounts.
    let old = new(&mut v, "Payout-1", "retirement");
    for date in ["2026-06-29", "2026-08-01", "2026-08-30", "2026-09-29"] {
        out(&mut v, old, date, 305_15);
    }

    let plan = v.retirement_template().unwrap().plan;
    let next: i32 = aureum_vault::today()[..4].parse::<i32>().unwrap() + 1;
    let income: Vec<(String, Cents, String, Option<String>)> = plan
        .income
        .iter()
        .map(|s| {
            (
                format!("{:?}", s.kind),
                s.monthly,
                s.start.clone(),
                s.end.clone(),
            )
        })
        .collect();
    let payout_2 = plan.income.iter().find(|s| s.name == "Payout-2").unwrap();
    assert_eq!(
        income,
        [
            (
                "SocialSecurity".into(),
                Cents(4_602_90),
                "2000-01".into(),
                None
            ),
            (
                "SocialSecurity".into(),
                Cents(1_852_90),
                "2000-01".into(),
                None
            ),
            ("Pension".into(), Cents(925_40), "2000-01".into(), None),
            ("Pension".into(), Cents(305_15), "2000-01".into(), None),
            // September's $320.53 plus two months' interest at the 5.58%
            // its rises show (October's was paid by the balance's date),
            // 83 payments left.
            (
                "DeferredComp".into(),
                Cents(323_52),
                "2026-11".into(),
                Some("2033-09".into())
            ),
            (
                "DeferredComp".into(),
                payout_2.monthly,
                format!("{next}-01"),
                Some(format!("{}-12", next + 9))
            ),
        ]
    );
    assert_eq!(plan.income[4].name, "Payout-3");
    // About $68,360 grown to January, over 120 payments.
    assert!((570_00..=580_00).contains(&payout_2.monthly.0));
}

/// Retirement payments the bank posts a few days early or late count toward
/// the month they are for, one each month, and a payout out of an
/// income-stream account is income where it lands, counted once.
#[test]
#[allow(clippy::inconsistent_digit_grouping)]
fn payments_count_toward_the_month_they_are_for() {
    let (_d, mut v) = vault();
    let other_income = category(&v, "Income / Other income");
    let rule = |pattern: &str, day: i64| Rule {
        id: 0,
        priority: 1,
        field: "description".into(),
        pattern: pattern.into(),
        account_id: None,
        category_id: Some(other_income),
        merchant: None,
        month_day: Some(day),
    };
    v.save_rule(rule("acme retirement", 30)).unwrap();
    let mut pension = rule("pine mutual", 1);
    pension.month_day = None;
    pension.id = v.save_rule(pension.clone()).unwrap();
    let mut rows = Vec::new();
    for (n, date) in ["2026-06-29", "2026-08-01", "2026-08-30", "2026-09-29"]
        .iter()
        .enumerate()
    {
        rows.push(txn(
            "chk",
            &format!("nq{n}"),
            date,
            305_15,
            "ACME RETIREMENT NR",
        ));
    }
    // Due on the 1st; September's 29th is October's payment.
    for (n, date) in ["2026-08-01", "2026-09-01", "2026-09-29"]
        .iter()
        .enumerate()
    {
        rows.push(txn("chk", &format!("q{n}"), date, 925_40, "PINE MUTUAL"));
    }
    v.import(&batch(rows)).unwrap();
    // A budget day given later dates rows already there.
    pension.month_day = Some(1);
    v.save_rule(pension).unwrap();

    let income: Vec<(String, Cents)> = v
        .cash_flow("2026-06", "2026-10")
        .unwrap()
        .into_iter()
        .map(|m| (m.month, m.income))
        .collect();
    assert_eq!(
        income,
        [
            ("2026-06".into(), Cents(305_15)),
            ("2026-07".into(), Cents(305_15)),
            ("2026-08".into(), Cents(305_15 + 925_40)),
            ("2026-09".into(), Cents(305_15 + 925_40)),
            ("2026-10".into(), Cents(925_40)),
        ]
    );
    // The transaction keeps the date the bank posted.
    let page = v
        .transactions(&TransactionFilter {
            search: Some("pine".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(page.rows.iter().any(|t| t.date == "2026-09-29"));
    // Each word only has to appear somewhere, whatever the spacing.
    let page = v
        .transactions(&TransactionFilter {
            search: Some(" nr  acme ".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page.rows.len(), 4);

    // A Payout payout: the withdrawal pairs with its deposit, which is
    // income; the withdrawal itself stays out of budgets.
    let payout = v
        .add_account(NewAccount {
            name: "Payout-3".into(),
            kind: "income_stream".into(),
            institution: None,
            tax_treatment: None,
        })
        .unwrap();
    v.add_transaction(aureum_vault::NewTransaction {
        account_id: payout,
        date: "2026-11-01".into(),
        amount: Cents(-322_02),
        description: "DISTRIBUTION".into(),
        category_id: None,
        note: None,
    })
    .unwrap();
    // Payout shows the same withdrawal on every plan.
    let other_plan = v
        .add_account(NewAccount {
            name: "Payout-2".into(),
            kind: "income_stream".into(),
            institution: None,
            tax_treatment: None,
        })
        .unwrap();
    v.add_transaction(aureum_vault::NewTransaction {
        account_id: other_plan,
        date: "2026-11-01".into(),
        amount: Cents(-322_02),
        description: "DISTRIBUTION".into(),
        category_id: None,
        note: None,
    })
    .unwrap();
    v.import(&batch(vec![txn(
        "chk",
        "n1",
        "2026-10-30",
        322_02,
        "PAYOUT",
    )]))
    .unwrap();
    v.match_transfers(true).unwrap();
    let months = v.cash_flow("2026-10", "2026-11").unwrap();
    assert_eq!(months[0].income, Cents(925_40 + 322_02));
    assert_eq!(months[1].uncategorized_out, Cents::ZERO);
}

#[test]
#[allow(clippy::inconsistent_digit_grouping)]
fn virtual_transactions_gross_up_income_and_spread_a_bill_over_the_year() {
    let (_d, mut v) = vault();
    let other_income = category(&v, "Income / Other income");
    let insurance = category(&v, "Insurance");
    let property_tax = category(&v, "Housing / Property tax");
    let schedule = |name: &str, kind: &str, cents: i64, category_id: i64, income: Option<i64>| {
        VirtualSchedule {
            id: 0,
            name: name.into(),
            kind: kind.into(),
            amount: Cents(cents),
            day: 1,
            start_month: "2026-01".into(),
            end_month: None,
            category_id,
            income_category_id: income,
        }
    };
    v.save_virtual_schedule(schedule(
        "Medicare Part B",
        "gross_up",
        202_90,
        insurance,
        Some(other_income),
    ))
    .unwrap();
    let tax = v
        .save_virtual_schedule(schedule(
            "Property tax",
            "set_aside",
            1000_00,
            property_tax,
            None,
        ))
        .unwrap();
    // A gross-up needs an income category; a day must be 1 to 28.
    assert!(
        v.save_virtual_schedule(schedule("x", "gross_up", 1_00, insurance, None))
            .is_err()
    );
    let mut bad = schedule("x", "set_aside", 1_00, insurance, None);
    bad.day = 31;
    assert!(v.save_virtual_schedule(bad).is_err());

    // The county bill, paid in June.
    v.import(&batch(vec![
        txn("chk", "ss", "2026-06-03", 2000_00, "SSA  TREAS 310"),
        txn("chk", "county", "2026-06-05", -6100_00, "COUNTY TREASURER"),
    ]))
    .unwrap();
    let county = v
        .transactions(&TransactionFilter::default())
        .unwrap()
        .rows
        .into_iter()
        .find(|r| r.description == "COUNTY TREASURER")
        .unwrap()
        .id;
    v.update_transaction(
        county,
        TransactionUpdate {
            category_id: Some(property_tax),
            ..Default::default()
        },
    )
    .unwrap();

    let june = v.cash_flow("2026-06", "2026-06").unwrap().remove(0);
    // Income is grossed up by the premium; spending is the premium plus a
    // month of property tax, not the $6,100 bill.
    assert_eq!(june.income, Cents(202_90));
    assert_eq!(june.expenses, Cents(202_90 + 1000_00));
    assert_eq!(june.uncategorized_in, Cents(2000_00));
    let may = v.cash_flow("2026-05", "2026-05").unwrap().remove(0);
    assert_eq!(may.expenses, Cents(202_90 + 1000_00));
    assert_eq!(may.net, Cents(-1000_00));

    let rows = v.virtual_schedules().unwrap();
    let tax_row = rows.iter().find(|r| r.schedule.id == tax).unwrap();
    assert_eq!(tax_row.paid, Cents(6100_00));
    assert_eq!(tax_row.charged.0 % 1000_00, 0);
    assert_eq!(tax_row.reserve, Cents(tax_row.charged.0 - 6100_00));

    // The budget drill-down can list June's entries for property tax.
    let entries = v
        .virtual_entries("2026-06-01", "2026-06-30", Some(property_tax))
        .unwrap();
    let mut roles: Vec<(String, Cents)> = entries.into_iter().map(|e| (e.role, e.amount)).collect();
    roles.sort();
    assert_eq!(
        roles,
        [
            ("charge".into(), Cents(-1000_00)),
            ("paid".into(), Cents(6100_00))
        ]
    );

    // Stopping a schedule removes its entries from the ledger.
    v.delete_virtual_schedule(tax).unwrap();
    let june = v.cash_flow("2026-06", "2026-06").unwrap().remove(0);
    assert_eq!(june.expenses, Cents(202_90 + 6100_00));
}

#[test]
fn merchant_list_places_known_chains_after_the_owners_rules() {
    let (_d, mut v) = vault();
    let dining = category(&v, "Food / Restaurants");
    let coffee = category(&v, "Food / Coffee");
    v.save_rule(Rule {
        id: 0,
        priority: 1,
        field: "description".into(),
        pattern: "longhorn steak 99".into(),
        account_id: None,
        category_id: Some(coffee),
        merchant: None,
        month_day: None,
    })
    .unwrap();
    let summary = v
        .import(&batch(vec![
            txn(
                "chk",
                "1",
                "2026-01-02",
                -4520,
                "LONGHORN STEAK 5432 RICHMOND VA",
            ),
            txn("chk", "2", "2026-01-03", -1200, "LONGHORN STEAK 99"),
            txn("chk", "3", "2026-01-04", 4520, "LONGHORN STEAK 5432 REFUND"),
            txn("chk", "4", "2026-01-05", -800, "MYSTERY SHOP 12"),
        ]))
        .unwrap();
    assert_eq!(summary.categorized_by_rules, 1);
    assert_eq!(summary.categorized_by_merchant_list, 1);
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let by = |id: &str| {
        rows.iter()
            .find(|r| r.description.contains(id))
            .unwrap()
            .clone()
    };
    let placed = by("RICHMOND");
    assert_eq!(placed.category_id, Some(dining));
    assert_eq!(placed.category_by.as_deref(), Some("merchants"));
    assert_eq!(placed.merchant.as_deref(), Some("Longhorn Steakhouse"));
    // The owner's rule came first; money in and unknown merchants wait for the owner.
    assert_eq!(by("STEAK 99").category_id, Some(coffee));
    assert_eq!(by("REFUND").category_id, None);
    assert_eq!(by("MYSTERY").category_id, None);
    assert_eq!(v.review_queue().unwrap().merchant_list_available, 0);

    // A rule the owner adds later overrides the list.
    v.save_rule(Rule {
        id: 0,
        priority: 1,
        field: "merchant".into(),
        pattern: "longhorn".into(),
        account_id: None,
        category_id: Some(coffee),
        merchant: None,
        month_day: None,
    })
    .unwrap();
    v.run_rules(true).unwrap();
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let placed = rows.iter().find(|r| r.id == placed.id).unwrap();
    assert_eq!(placed.category_id, Some(coffee));
    assert_eq!(placed.category_by.as_deref(), Some("rule"));
}

#[test]
fn merchant_list_fills_existing_rows_on_request() {
    let (_d, mut v) = vault();
    v.import(&batch(vec![txn(
        "chk",
        "1",
        "2026-01-02",
        -500,
        "TST* OLIVE GARDEN 0012",
    )]))
    .unwrap();
    let id = v.transactions(&TransactionFilter::default()).unwrap().rows[0].id;
    v.update_transaction(
        id,
        TransactionUpdate {
            category_id: None,
            ..Default::default()
        },
    )
    .unwrap();
    // Cleared by the owner: the list leaves it alone.
    assert_eq!(v.review_queue().unwrap().merchant_list_available, 0);
    assert_eq!(v.apply_merchant_list().unwrap(), 0);
}

#[test]
fn tax_year_credits_saved_payments_only_for_the_matching_year() {
    let (_d, mut v) = vault();
    let mut b = batch(vec![]);
    b.balances.push(Balance {
        source_account_id: "chk".into(),
        as_of: aureum_vault::today(),
        balance: Cents(100_00),
    });
    v.import(&b).unwrap();
    let mut settings = v.tax_year_settings().unwrap();
    let year = settings.year.unwrap();
    settings
        .overrides
        .insert("other_ordinary".into(), Cents(150_000_00));
    v.save_tax_year_settings(&settings).unwrap();
    let unpaid = v.tax_year().unwrap().federal_payments;
    assert_ne!(unpaid.january_payment.amount, "0.00");

    let mut facts = serde_json::json!({
        "assumptions": { "tax_year": year - 1 },
        "payments": {
            "federal_withholding": "1500.00",
            "federal_estimates_paid": "500.00",
            "prior_year_federal_tax": "3000.00",
            "prior_year_agi": "80000.00"
        }
    });
    v.save_tax_facts(&facts).unwrap();
    assert_eq!(v.tax_year().unwrap().federal_payments, unpaid);

    facts["assumptions"] = serde_json::json!({});
    v.save_tax_facts(&facts).unwrap();
    assert_eq!(v.tax_year().unwrap().federal_payments, unpaid);

    facts["assumptions"]["tax_year"] = serde_json::json!(year);
    v.save_tax_facts(&facts).unwrap();
    let paid = v.tax_year().unwrap().federal_payments;
    assert_eq!(paid.withholding.amount, "1500.00");
    assert_eq!(paid.estimates_paid.amount, "500.00");
    assert_eq!(paid.january_payment.amount, "1000.00");

    settings.payments = Some(Default::default());
    v.save_tax_year_settings(&settings).unwrap();
    assert_eq!(v.tax_year().unwrap().federal_payments, unpaid);
}

#[test]
fn rejected_tax_packet_payments_keep_tax_year_readable() {
    let (_d, mut v) = vault();
    let today = aureum_vault::today();
    let year = today[..4].parse().unwrap();
    let account = v
        .add_account(NewAccount {
            name: "Sample checking".into(),
            kind: "checking".into(),
            institution: None,
            tax_treatment: None,
        })
        .unwrap();
    v.set_balance(account, &today, Cents(100_00)).unwrap();

    let figures = aureum_vault::PacketFigures {
        realized_gains: Some(Cents(-5_00)),
        federal_withholding: Some(Cents(42_00)),
        ..Default::default()
    };
    v.save_tax_packet_figures(year, &figures).unwrap();
    let saved = v.tax_year().unwrap();
    assert_eq!(saved.federal_payments.withholding.amount, "42.00");

    let rejected = aureum_vault::PacketFigures {
        realized_gains: Some(Cents(9_00)),
        federal_withholding: Some(Cents(-1)),
        ..figures
    };
    let error = v.save_tax_packet_figures(year, &rejected).unwrap_err();
    assert!(error.to_string().contains("federal withholding"), "{error}");
    assert_eq!(v.tax_year().unwrap().settings, saved.settings);
}

#[test]
fn tax_year_limits_and_payment_validation_preserve_saved_settings() {
    use aureum_core::tax_projection::Payments;
    use aureum_vault::TaxYearSettings;

    let (dir, mut v) = vault();
    let saved = [2000, 2100].map(|year| TaxYearSettings {
        year: Some(year),
        overrides: [("realized_gains".into(), Cents(-1_234))].into(),
        payments: Some(Payments {
            federal_withholding: Some(format!("{year}.01")),
            virginia_estimates_paid: Some("0.00".into()),
            ..Default::default()
        }),
        ..Default::default()
    });
    for settings in &saved {
        v.save_tax_year_settings(settings).unwrap();
    }
    let mut rejected = saved[1].clone();
    rejected.overrides.clear();
    rejected.payments.as_mut().unwrap().virginia_estimates_paid = Some("-0.01".into());
    assert!(
        matches!(v.save_tax_year_settings(&rejected), Err(Error::Invalid(message))
        if message.contains("Virginia estimated payments"))
    );

    for year in [1999, 2101, i32::MIN, i32::MAX] {
        let unsupported = TaxYearSettings {
            year: Some(year),
            ..saved[0].clone()
        };
        assert!(matches!(
            v.save_tax_year_settings(&unsupported),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            v.tax_year_settings_for(year),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            v.save_tax_packet_figures(year, &Default::default()),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            v.tax_packet(year, "2026-01-02"),
            Err(Error::Invalid(_))
        ));
    }
    v.close().unwrap();
    let v = Vault::open(&dir.path().join("vault"), PASS).unwrap();
    for settings in saved {
        assert_eq!(
            v.tax_year_settings_for(settings.year.unwrap()).unwrap(),
            settings
        );
    }
}

#[test]
fn tax_year_builds_income_from_streams_and_dividends_and_compares_moves() {
    let (_d, mut v) = vault();
    let year: i32 = aureum_vault::today()[..4].parse().unwrap();
    let mut rows = Vec::new();
    for (n, month) in ["08", "09", "10"].iter().enumerate() {
        rows.push(txn(
            "chk",
            &format!("a{n}"),
            &format!("{year}-{month}-03"),
            3_000_00,
            "SSA  TREAS 310",
        ));
        rows.push(txn(
            "chk",
            &format!("b{n}"),
            &format!("{year}-{month}-01"),
            925_40,
            "PINE MUTUAL",
        ));
    }
    v.import(&batch(rows)).unwrap();
    let new = |v: &mut Vault, name: &str, kind: &str, tax: &str| {
        v.add_account(NewAccount {
            name: name.into(),
            kind: kind.into(),
            institution: None,
            tax_treatment: Some(tax.into()),
        })
        .unwrap()
    };
    let ira = new(&mut v, "IRA", "retirement", "traditional");
    v.set_balance(ira, &format!("{}-12-31", year - 1), Cents(400_000_00))
        .unwrap();
    v.set_balance(ira, &format!("{year}-10-31"), Cents(410_000_00))
        .unwrap();
    let roth = new(&mut v, "Roth IRA", "retirement", "roth");
    v.set_balance(roth, &format!("{year}-10-31"), Cents(50_000_00))
        .unwrap();
    let brokerage = new(&mut v, "Computershare", "brokerage", "taxable");
    v.set_holdings(
        brokerage,
        &format!("{year}-10-31"),
        vec![
            HoldingInput {
                symbol: "ACME".into(),
                name: None,
                quantity: "5000".into(),
                price: None,
                value: Cents(600_000_00),
                cost_basis: None,
            },
            HoldingInput {
                symbol: "VTI".into(),
                name: None,
                quantity: "1000".into(),
                price: None,
                value: Cents(300_000_00),
                cost_basis: Some(Cents(200_000_00)),
            },
        ],
    )
    .unwrap();
    let dividends = category(&v, "Income / Interest and dividends");
    for (date, cents) in [
        (format!("{year}-03-10"), 5_000_00),
        (format!("{year}-06-10"), 5_000_00),
        (format!("{}-12-10", year - 1), 6_000_00),
    ] {
        v.add_transaction(aureum_vault::NewTransaction {
            account_id: brokerage,
            date,
            amount: Cents(cents),
            description: "DIVIDEND".into(),
            category_id: Some(dividends),
            note: None,
        })
        .unwrap();
    }
    let mut household = v.household().unwrap();
    household.people[0].birth_date = Some("1953-03-01".into());
    household.people[1].birth_date = Some("1955-07-01".into());
    household.state = Some("VA".into());
    v.save_household(&household).unwrap();
    let mut plan = v.retirement_template().unwrap().plan;
    for a in &mut plan.accounts {
        a.owner = plan.people[0].id.clone();
    }
    v.save_retirement_plan(0, &plan).unwrap();

    let t = v.tax_year().unwrap();
    let total = |key: &str| t.lines.iter().find(|l| l.key == key).unwrap().total;
    let ss: i64 = t
        .lines
        .iter()
        .filter(|l| l.taxed_as == "social_security")
        .map(|l| l.total.0)
        .sum();
    // A whole year of the benefit plus the Part B premium taken out of it.
    assert_eq!(ss, (3_000_00 + 202_90) * 12);
    assert_eq!(
        total("qualified_dividends"),
        Cents(10_000_00 * 80 / 100 + 6_000_00 * 80 / 100)
    );
    // Age 73: last year's $400,000 over 26.5.
    assert_eq!(total("rmd"), Cents(15_094_34));
    let focus = t.focus.as_ref().unwrap();
    assert_eq!(focus.symbol, "ACME");
    assert_eq!(focus.basis, None);
    let keys: Vec<&str> = t.choices.iter().map(|c| c.choice.key.as_str()).collect();
    assert_eq!(keys[0], "nothing");
    assert!(keys.contains(&"sell_to_target"), "{keys:?}");
    assert!(t.recommended.is_some());
    assert!(!t.schedule.is_empty());
    let conversions: Vec<_> = t
        .choices
        .iter()
        .filter(|c| c.choice.conversion.0 > 0)
        .collect();
    assert!(!conversions.is_empty());
    assert!(conversions.iter().all(|c| {
        c.lifetime
            .as_ref()
            .is_some_and(|l| l.ending_change != Cents::ZERO)
    }));

    // Without last year's tax, the January payment is 90% of this year's.
    assert_eq!(t.federal_payments.safe_harbor, "90% of this year's tax");
    assert!(t.virginia_payments.is_some());

    // An owner's total replaces a line, and a custom move is compared too.
    let mut s = t.settings.clone();
    s.overrides
        .insert("realized_gains".into(), Cents(12_000_00));
    s.custom_conversion = Some(Cents(20_000_00));
    v.save_tax_year_settings(&s).unwrap();
    let t2 = v.tax_year().unwrap();
    assert_eq!(t2.income.capital_gains, Cents(12_000_00));
    assert!(t2.outcome.total_tax.0 > t.outcome.total_tax.0);
    assert!(
        t2.choices
            .iter()
            .any(|c| c.choice.key == "custom" && c.choice.added_tax.0 > 0)
    );
    // The year-end packet: the same income, the gains typed for this
    // year, medical spending and a January estimate, and the forms to expect.
    let chk_id = v
        .accounts()
        .unwrap()
        .into_iter()
        .find(|a| a.kind == "checking")
        .unwrap()
        .id;
    for (date, cents, cat, what) in [
        (
            format!("{year}-04-02"),
            -250_00,
            "Health / Medical",
            "DR SMITH",
        ),
        (format!("{year}-05-02"), -40_00, "Health / Pharmacy", "CVS"),
        (
            format!("{year}-12-01"),
            -500_00,
            "Gifts and donations",
            "RED CROSS",
        ),
        (
            format!("{}-01-14", year + 1),
            -3_000_00,
            "Taxes",
            "IRS USATAXPYMT",
        ),
    ] {
        v.add_transaction(aureum_vault::NewTransaction {
            account_id: chk_id,
            date,
            amount: Cents(cents),
            description: what.into(),
            category_id: Some(category(&v, cat)),
            note: None,
        })
        .unwrap();
    }
    // A store receipt with a medical part counts only that part.
    let receipt = v
        .add_transaction(aureum_vault::NewTransaction {
            account_id: chk_id,
            date: format!("{year}-06-02"),
            amount: Cents(-100_00),
            description: "TARGET".into(),
            category_id: Some(category(&v, "Health / Medical")),
            note: None,
        })
        .unwrap();
    v.set_splits(
        receipt,
        vec![
            SplitInput {
                category_id: Some(category(&v, "Health / Medical")),
                amount: Cents(-25_00),
                note: None,
            },
            SplitInput {
                category_id: Some(category(&v, "Shopping / General merchandise")),
                amount: Cents(-75_00),
                note: None,
            },
        ],
    )
    .unwrap();
    let p = v.tax_packet(year, &format!("{}-01-20", year + 1)).unwrap();
    assert!(p.complete);
    let packet_ss: i64 = p
        .income
        .iter()
        .filter(|l| l.taxed_as == "social_security")
        .map(|l| l.amount.unwrap().0)
        .sum();
    assert_eq!(packet_ss, ss);
    let line = |label: &str| p.income.iter().find(|l| l.label == label).unwrap();
    assert_eq!(
        line("Long-term capital gains").amount,
        Some(Cents(12_000_00))
    );
    assert_eq!(line("Qualified dividends").amount, Some(Cents(8_000_00)));
    assert_eq!(
        line("IRA withdrawals and RMDs").amount,
        Some(Cents(15_094_34))
    );
    let spent = |label: &str| p.spending.iter().find(|s| s.label == label).unwrap().amount;
    assert_eq!(spent("Health: Medical"), Cents(275_00));
    assert_eq!(spent("Health: Pharmacy"), Cents(40_00));
    assert_eq!(spent("Gifts and donations"), Cents(500_00));
    assert_eq!(p.agency_payments.len(), 1);
    assert_eq!(p.agency_payments[0].amount, Cents(3_000_00));
    let form = |f: &str, covers: &str| {
        p.forms
            .iter()
            .any(|x| x.form.starts_with(f) && x.covers == covers)
    };
    assert!(p.forms.iter().any(|x| x.form == "SSA-1099"));
    assert!(form("1099 composite", "Computershare"));
    assert!(!form("1099-DIV", "Computershare"));
    assert!(form("5498", "Roth IRA"));
    assert!(form("1099-R if", "IRA"));
    assert!(
        p.missing
            .iter()
            .any(|m| m.starts_with("Federal tax withheld"))
    );
    assert!(
        p.missing
            .iter()
            .any(|m| m.starts_with("Virginia tax withheld"))
    );
    // Saving next year's settings in January leaves this year's figures alone,
    // and next year starts without them.
    let mut next = v.tax_year_settings_for(year + 1).unwrap();
    assert!(next.overrides.is_empty() && next.payments.is_none());
    next.overrides.insert("realized_gains".into(), Cents(1_00));
    v.save_tax_year_settings(&next).unwrap();
    let again = v.tax_packet(year, &format!("{}-01-21", year + 1)).unwrap();
    assert_eq!(
        again
            .income
            .iter()
            .find(|l| l.label == "Long-term capital gains")
            .unwrap()
            .amount,
        Some(Cents(12_000_00))
    );
    // Last year's packet doesn't take this year's typed figures.
    let earlier = v.tax_packet(year - 1, &format!("{year}-01-20")).unwrap();
    assert_eq!(
        earlier
            .income
            .iter()
            .find(|l| l.label == "Long-term capital gains")
            .unwrap()
            .amount,
        None
    );
    // Last year's typed tax figures keep their safe-harbor inputs when the
    // packet's figures are saved.
    v.save_tax_facts(&serde_json::json!({
        "assumptions": { "tax_year": year - 1 },
        "payments": { "prior_year_federal_tax": "9000.00" }
    }))
    .unwrap();
    // Figures typed on last year's packet go to last year.
    v.save_tax_packet_figures(
        year - 1,
        &aureum_vault::PacketFigures {
            realized_gains: Some(Cents(5_000_00)),
            short_term_gains: Some(Cents(700_00)),
            federal_withholding: Some(Cents(3_000_00)),
            ..Default::default()
        },
    )
    .unwrap();
    let earlier = v.tax_packet(year - 1, &format!("{year}-01-20")).unwrap();
    assert_eq!(
        earlier
            .income
            .iter()
            .find(|l| l.label == "Long-term capital gains")
            .unwrap()
            .amount,
        Some(Cents(5_000_00))
    );
    assert_eq!(earlier.payments[0].amount, Some(Cents(3_000_00)));
    let short = earlier
        .income
        .iter()
        .find(|l| l.label == "Short-term capital gains")
        .unwrap();
    assert_eq!(
        (short.taxed_as.as_str(), short.amount),
        ("short_term_gains", Some(Cents(700_00)))
    );
    assert_eq!(
        v.tax_year_settings_for(year - 1)
            .unwrap()
            .payments
            .unwrap()
            .prior_year_federal_tax
            .as_deref(),
        Some("9000.00")
    );
    assert_eq!(
        v.tax_year_settings_for(year)
            .unwrap()
            .overrides
            .get("realized_gains"),
        Some(&Cents(12_000_00))
    );
    // A packet for the year still running counts only what has been paid.
    let partial = v.tax_packet(year, &format!("{year}-07-15")).unwrap();
    assert!(!partial.complete);
    let partial_ss: i64 = partial
        .income
        .iter()
        .filter(|l| l.taxed_as == "social_security")
        .map(|l| l.amount.unwrap().0)
        .sum();
    assert_eq!(partial_ss, ss / 12 * 6);

    // Paying for a $40,000 car: the bank can't cover it, VTI's sale is
    // a third gain, ACME's is all gain, and the IRA is grossed up.
    let chk = v
        .accounts()
        .unwrap()
        .into_iter()
        .find(|a| a.kind == "checking")
        .unwrap()
        .id;
    v.set_balance(chk, &aureum_vault::today(), Cents(30_000_00))
        .unwrap();
    let f = v.big_ticket_funding(Cents(40_000_00)).unwrap();
    let keys: Vec<&str> = f.options.iter().map(|o| o.key.as_str()).collect();
    assert_eq!(keys, ["sell:VTI", "sell:ACME", "ira", "cash"]);
    assert_eq!(f.recommended.as_deref(), Some("sell:VTI"));
    assert_eq!(f.options[0].taxable, Cents(13_333_33));
    assert!(f.options[0].cost.0 < f.options[1].cost.0);
    assert!(f.options[1].note.contains("toward your 10% target"));
    let ira = &f.options[2];
    assert!(ira.draw.0 > 40_000_00 && ira.draw.0 - ira.added_tax.0 >= 40_000_00);
    assert!(!f.options[3].enough);
    let f = v.big_ticket_funding(Cents(10_000_00)).unwrap();
    assert_eq!(f.recommended.as_deref(), Some("cash"));
    assert!(v.big_ticket_funding(Cents::ZERO).is_err());
}

#[test]
fn suggestions_place_confident_merchants_and_become_rules() {
    use aureum_core::suggest::Suggestion;
    let (_d, mut v) = vault();
    let dining = category(&v, "Food / Restaurants");
    v.import(&batch(vec![
        txn("chk", "1", "2026-01-02", -2500, "CARYTOWN BURGERS 1234567"),
        txn("chk", "2", "2026-01-09", -1800, "CARYTOWN BURGERS 1234567"),
        txn("chk", "3", "2026-01-10", -999, "ODD SHOP"),
        txn("chk", "4", "2026-01-11", 5000, "JANE DOE"),
    ]))
    .unwrap();
    let asked = v.merchants_to_suggest(100).unwrap();
    // Money out only, merchant text only.
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0].text, "carytown burgers");
    assert!(
        v.suggestion_categories()
            .unwrap()
            .contains(&"Food / Restaurants".to_owned())
    );
    let answers = vec![
        Suggestion {
            merchant: "carytown burgers".into(),
            category: Some("Food / Restaurants".into()),
            confidence: 92,
        },
        Suggestion {
            merchant: "odd shop".into(),
            category: Some("Shopping / General merchandise".into()),
            confidence: 40,
        },
    ];
    let run = v.record_suggestions("claude", &asked, &answers).unwrap();
    assert_eq!(
        (run.asked, run.suggested, run.placed, run.rules_added),
        (2, 2, 2, 0)
    );
    assert!(v.merchants_to_suggest(100).unwrap().is_empty());

    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let burger = rows
        .iter()
        .find(|r| r.id > 0 && r.description.starts_with("CARYTOWN"))
        .unwrap();
    assert_eq!(burger.category_id, Some(dining));
    assert_eq!(burger.category_by.as_deref(), Some("suggester"));
    assert_eq!(burger.confidence, Some(92));
    // The unsure one waits on the Review page with its suggestion.
    let queue = v.review_queue().unwrap();
    let odd = queue.groups.iter().find(|g| g.key == "odd shop").unwrap();
    assert_eq!(odd.suggestion.as_ref().unwrap().confidence, 40);

    // A third placement without a correction makes it a rule.
    let summary = v
        .import(&batch(vec![txn(
            "chk",
            "5",
            "2026-02-02",
            -2100,
            "CARYTOWN BURGERS 1234567",
        )]))
        .unwrap();
    assert_eq!(summary.categorized_by_suggester, 1);
    let rule = v
        .rules()
        .unwrap()
        .into_iter()
        .find(|r| r.pattern == "carytown burgers");
    assert_eq!(rule.and_then(|r| r.category_id), Some(dining));
}

#[test]
fn amazon_orders_split_matching_charges_into_items() {
    let (_d, mut v) = vault();
    let hobbies = category(&v, "Entertainment / Hobbies");
    let general = category(&v, "Shopping / General merchandise");
    v.import(&batch(vec![
        txn("chk", "1", "2026-10-03", -3180, "AMAZON MKTPL*AB12CD"),
        txn("chk", "2", "2026-10-06", -530, "Amazon.com*XY98"),
        txn("chk", "3", "2026-10-06", -1499, "Amazon Prime*ZZ11"),
    ]))
    .unwrap();
    let csv = "\"Order ID\",\"Order Date\",\"Total Owed\",\"Payment Instrument Type\",\"Order Status\",\"Ship Date\",\"Product Name\"\n\
        \"111-1\",\"2026-10-01T10:00:00Z\",\"10.60\",\"Visa - 1234\",\"Closed\",\"2026-10-02T08:00:00Z\",\"Paperback Novel\"\n\
        \"111-1\",\"2026-10-01T10:00:00Z\",\"21.20\",\"Visa - 1234\",\"Closed\",\"2026-10-02T08:00:00Z\",\"Dog Food, 30 lb\"\n\
        \"111-1\",\"2026-10-01T10:00:00Z\",\"5.30\",\"Visa - 1234\",\"Closed\",\"2026-10-05T08:00:00Z\",\"USB-C Cable\"\n\
        \"444-4\",\"2026-10-04T10:00:00Z\",\"8.00\",\"Visa - 1234\",\"Closed\",\"2026-10-04T08:00:00Z\",\"Lost Item\"\n";
    let preview = v.import_amazon_orders(csv, false).unwrap();
    assert_eq!(
        (preview.items, preview.matches.len(), preview.unmatched),
        (4, 2, 1)
    );
    assert_eq!(preview.items_categorized, 2);
    assert!(
        v.transactions(&TransactionFilter::default())
            .unwrap()
            .rows
            .iter()
            .all(|r| r.splits.is_empty())
    );

    v.import_amazon_orders(csv, true).unwrap();
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let split = rows
        .iter()
        .find(|r| r.description.starts_with("AMAZON MKTPL"))
        .unwrap();
    assert_eq!(split.category_by.as_deref(), Some("amazon"));
    assert_eq!(split.splits.len(), 2);
    assert_eq!(split.splits[0].category_id, Some(hobbies));
    assert_eq!(split.splits[0].amount, Cents(-1060));
    assert_eq!(
        split.splits[0].note.as_deref(),
        Some("Amazon: Paperback Novel")
    );
    let single = rows
        .iter()
        .find(|r| r.description.starts_with("Amazon.com"))
        .unwrap();
    assert_eq!(single.category_id, Some(general));
    assert_eq!(single.note.as_deref(), Some("Amazon: USB-C Cable"));
    let by_amazon = v
        .transactions(&TransactionFilter {
            categorized_by: Some("amazon".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(by_amazon.rows.len(), 2);
    let large = v
        .transactions(&TransactionFilter {
            min_amount: Some(Cents(1499)),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(large.rows.len(), 2);
    let prime = rows
        .iter()
        .find(|r| r.description.starts_with("Amazon Prime"))
        .unwrap();
    assert!(prime.note.is_none());
    // Loading the same file again changes nothing.
    assert!(
        v.import_amazon_orders(csv, true)
            .unwrap()
            .matches
            .is_empty()
    );
}

#[test]
fn tier_average_includes_zero_months_and_rounds_to_cents() {
    let (_d, mut v) = vault();
    let average = |v: &Vault| {
        serde_json::to_value(v.tier_report("2025-11", "2026-10").unwrap())
            .unwrap()
            .get("average_monthly_everyday")
            .unwrap()
            .clone()
    };
    assert_eq!(average(&v), serde_json::Value::Null);

    let account_id = v
        .add_account(NewAccount {
            name: "Test checking".into(),
            kind: "checking".into(),
            institution: None,
            tax_treatment: None,
        })
        .unwrap();
    let groceries = category(&v, "Food / Groceries");
    let entry = |v: &mut Vault, cents| {
        v.add_transaction(aureum_vault::NewTransaction {
            account_id,
            date: "2026-04-10".into(),
            amount: Cents(cents),
            description: "Test groceries".into(),
            category_id: Some(groceries),
            note: None,
        })
        .unwrap();
    };
    entry(&mut v, -1206);
    assert_eq!(average(&v), "1.01");
    entry(&mut v, 1206);
    assert_eq!(average(&v), "0.00");
    entry(&mut v, 6);
    assert_eq!(average(&v), "-0.01");
}

#[test]
fn tiers_split_everyday_from_big_ticket_against_recurring_income() {
    let (_d, mut v) = vault();
    v.import(&batch(vec![
        txn("chk", "1", "2026-09-03", 5_000_00, "SSA  TREAS 310"),
        txn("chk", "2", "2026-09-10", -1_200_00, "GROCER"),
        txn("chk", "3", "2026-09-12", -3_000_00, "ROOFING CO"),
        txn("chk", "4", "2026-09-20", -4_000_00, "AIRLINE"),
    ]))
    .unwrap();
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let id = |d: &str| rows.iter().find(|r| r.description == d).unwrap().id;
    let set = |v: &mut Vault, t: i64, path: &str| {
        let category_id = Some(category(v, path));
        v.update_transaction(
            t,
            TransactionUpdate {
                category_id,
                ..Default::default()
            },
        )
        .unwrap();
    };
    set(&mut v, id("SSA  TREAS 310"), "Income / Other income");
    set(&mut v, id("GROCER"), "Food / Groceries");
    set(&mut v, id("ROOFING CO"), "Housing / Maintenance");
    set(&mut v, id("AIRLINE"), "Travel");
    let improvement = v
        .add_category("Home improvement", Some(category(&v, "Housing")), "expense")
        .unwrap();
    let drafts = v.draft_tiers(true).unwrap();
    assert_eq!(
        drafts.iter().map(|d| d.category_id).collect::<Vec<_>>(),
        [improvement]
    );

    // The airfare is everyday until moved; it is the largest candidate.
    let candidates = v
        .big_ticket_candidates("2026-01-01", "2026-12-31", Cents(2_500_00))
        .unwrap();
    assert_eq!(
        candidates
            .iter()
            .map(|c| c.description.as_str())
            .collect::<Vec<_>>(),
        ["AIRLINE", "Roofing"]
    );
    v.set_transaction_big_ticket(id("AIRLINE"), Some(true))
        .unwrap();
    // A whole category can be big-ticket too; its children follow it.
    v.set_category_tier(category(&v, "Housing"), Some("big_ticket"))
        .unwrap();

    let r = v.tier_report("2026-09", "2026-10").unwrap();
    let sep = &r.months[0];
    assert_eq!(sep.recurring_income, Cents(5_000_00));
    assert_eq!(sep.everyday, Cents(1_200_00));
    assert_eq!(sep.big_ticket, Cents(7_000_00));
    assert_eq!(sep.left_after_everyday, Cents(3_800_00));
    assert_eq!(sep.coverage_percent, Some(416.7));
    assert_eq!(r.months[1].coverage_percent, None);
    assert_eq!(r.total.big_ticket, Cents(7_000_00));
    // The moved airfare stays listed so the move can be undone; the roof
    // is now big-ticket through its category and drops off.
    let listed = v
        .big_ticket_candidates("2026-01-01", "2026-12-31", Cents(2_500_00))
        .unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|c| (c.description.as_str(), c.moved))
            .collect::<Vec<_>>(),
        [("AIRLINE", true)]
    );
    // Outside the dates, nothing.
    assert!(
        v.big_ticket_candidates("2026-10-01", "2026-12-31", Cents(2_500_00))
            .unwrap()
            .iter()
            .all(|c| c.date.as_str() >= "2026-10-01")
    );
    v.set_transaction_big_ticket(id("AIRLINE"), None).unwrap();
    assert_eq!(
        v.tier_report("2026-09", "2026-09").unwrap().months[0].everyday,
        Cents(1_200_00 + 4_000_00)
    );
    assert!(
        v.set_category_tier(category(&v, "Income"), Some("big_ticket"))
            .is_err()
    );

    // A payment a set-aside covers takes its reversal along when moved to
    // big-ticket, so everyday keeps only the monthly set-aside.
    v.set_category_tier(category(&v, "Housing"), None).unwrap();
    v.import(&batch(vec![txn(
        "chk",
        "5",
        "2026-10-15",
        -1_200_00,
        "INSURER",
    )]))
    .unwrap();
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let insurer = rows.iter().find(|r| r.description == "INSURER").unwrap().id;
    set(&mut v, insurer, "Insurance");
    v.save_virtual_schedule(VirtualSchedule {
        id: 0,
        name: "Insurance".into(),
        kind: "set_aside".into(),
        amount: Cents(100_00),
        day: 1,
        start_month: "2026-10".into(),
        end_month: Some("2026-10".into()),
        category_id: category(&v, "Insurance"),
        income_category_id: None,
    })
    .unwrap();
    v.set_transaction_big_ticket(insurer, Some(true)).unwrap();
    let oct = &v.tier_report("2026-10", "2026-10").unwrap().months[0];
    assert_eq!(oct.everyday, Cents(100_00));
    assert_eq!(oct.big_ticket, Cents::ZERO);
}

#[test]
fn category_health_proposes_changes_and_applies_only_what_is_accepted() {
    let (_d, mut v) = vault();
    let home = category(&v, "Shopping / Home goods");
    let groceries = category(&v, "Food / Groceries");
    let restaurants = category(&v, "Food / Restaurants");
    let care = category(&v, "Personal care");
    let other = category(&v, "Other expenses");
    let rule = v
        .save_rule(Rule {
            id: 0,
            priority: 100,
            field: "description".into(),
            pattern: "corner cafe".into(),
            account_id: None,
            category_id: Some(groceries),
            merchant: None,
            month_day: None,
        })
        .unwrap();
    let mut rows = vec![txn("chk", "old", "2025-10-15", -100, "OPENING PURCHASE")];
    let mut n = 0;
    let mut add = |rows: &mut Vec<Transaction>, date: &str, cents: i64, d: &str| {
        n += 1;
        rows.push(txn("chk", &n.to_string(), date, cents, d));
    };
    for m in ["2026-08", "2026-09", "2026-10"] {
        add(&mut rows, &format!("{m}-05"), -30000, "HARDWARE PLACE");
        add(&mut rows, &format!("{m}-06"), -20000, "LUMBER YARD");
        add(&mut rows, &format!("{m}-07"), -33333, "FARM MARKET");
        add(&mut rows, &format!("{m}-08"), -1000, "CORNER CAFE");
    }
    add(&mut rows, "2026-06-01", -5000, "BARBER SHOP");
    v.import(&batch(rows)).unwrap();
    let all = v.transactions(&TransactionFilter::default()).unwrap().rows;
    for r in &all {
        let to = match r.description.as_str() {
            "HARDWARE PLACE" | "LUMBER YARD" => Some(home),
            "FARM MARKET" => Some(groceries),
            "CORNER CAFE" => Some(restaurants),
            "BARBER SHOP" => Some(care),
            _ => None,
        };
        if let Some(category_id) = to {
            v.update_transaction(
                r.id,
                TransactionUpdate {
                    category_id: Some(category_id),
                    ..Default::default()
                },
            )
            .unwrap();
        }
    }
    for m in ["2026-08", "2026-09", "2026-10"] {
        v.set_budget(groceries, m, Cents(10000), false).unwrap();
    }

    let month = "2026-11";
    let found = v.category_health(month).unwrap();
    let get = |key: &str| found.iter().find(|p| p.key == key).cloned();
    let split = get(&format!("split:{home}")).expect("split proposal");
    assert_eq!(split.merchants.len(), 2);
    assert_eq!(split.merchants[0].key, "hardware place");
    assert!(get(&format!("split:{groceries}")).is_none(), "one merchant");
    let merge = get(&format!("merge:{care}")).expect("small category");
    assert_eq!(
        (merge.kind.as_str(), merge.target_id),
        ("merge", Some(other))
    );
    let education = category(&v, "Education");
    assert_eq!(get(&format!("merge:{education}")).unwrap().kind, "remove");
    let rule_fix = get(&format!("rule:{rule}:{restaurants}")).expect("rule proposal");
    assert_eq!(rule_fix.target_id, Some(restaurants));
    let budget = get(&format!("budget:{groceries}:{month}")).expect("budget proposal");
    assert_eq!(budget.amount, Some(Cents(34000)));

    // Nothing changed until accepted.
    assert!(v.categories().unwrap().iter().any(|c| c.id == care));

    let moved = v
        .accept_health_proposal(
            &split.key,
            month,
            &aureum_vault::HealthChoice {
                field: Some("description".into()),
                key: Some("hardware place".into()),
                name: Some("Hardware".into()),
            },
        )
        .unwrap();
    assert_eq!(moved, 3);
    let hardware = category(&v, "Shopping / Hardware");
    assert!(
        v.rules()
            .unwrap()
            .iter()
            .any(|r| r.pattern == "hardware place" && r.category_id == Some(hardware))
    );

    assert_eq!(
        v.accept_health_proposal(&merge.key, month, &Default::default())
            .unwrap(),
        1
    );
    assert!(!v.categories().unwrap().iter().any(|c| c.id == care));
    let barber = v
        .transactions(&TransactionFilter::default())
        .unwrap()
        .rows
        .into_iter()
        .find(|r| r.description == "BARBER SHOP")
        .unwrap();
    assert_eq!(barber.category_id, Some(other));

    v.accept_health_proposal(&rule_fix.key, month, &Default::default())
        .unwrap();
    let r = v
        .rules()
        .unwrap()
        .into_iter()
        .find(|r| r.id == rule)
        .unwrap();
    assert_eq!(r.category_id, Some(restaurants));

    v.accept_health_proposal(&budget.key, month, &Default::default())
        .unwrap();
    let report = v.budget_report(month).unwrap();
    assert_eq!(report.lines[0].budgeted, Cents(34000));

    v.dismiss_health_proposal(&format!("merge:{education}"), month)
        .unwrap();
    let after = v.category_health(month).unwrap();
    assert!(!after.iter().any(|p| p.key == format!("merge:{education}")));
    assert!(
        v.category_health("2027-05")
            .unwrap()
            .iter()
            .any(|p| p.key == format!("merge:{education}"))
    );
}

#[test]
fn lumpy_bills_are_found_and_matched_to_set_asides() {
    let (_d, mut v) = vault();
    v.import(&batch(vec![
        txn("chk", "1", "2025-03-14", -1_150_00, "COUNTY TAX"),
        txn("chk", "2", "2025-09-15", -1_150_00, "COUNTY TAX"),
        txn("chk", "3", "2026-03-13", -1_210_00, "COUNTY TAX"),
        txn("chk", "4", "2026-09-14", -1_210_00, "COUNTY TAX"),
        txn("chk", "5", "2025-06-02", -1_830_00, "AUTO INSURER"),
        txn("chk", "6", "2026-06-01", -1_960_00, "AUTO INSURER"),
        txn("chk", "7", "2026-08-01", -60_00, "GROCER"),
        txn("chk", "8", "2026-09-01", -60_00, "GROCER"),
        txn("chk", "9", "2026-10-01", -60_00, "GROCER"),
        txn("chk", "10", "2026-07-07", -45_00, "ROAD SERVICE"),
    ]))
    .unwrap();
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    for r in &rows {
        let path = match r.description.as_str() {
            "COUNTY TAX" => "Housing / Property tax",
            "GROCER" => continue,
            _ => "Insurance",
        };
        let category_id = Some(category(&v, path));
        v.update_transaction(
            r.id,
            TransactionUpdate {
                category_id,
                ..Default::default()
            },
        )
        .unwrap();
    }

    let bills = v.lumpy_bills("2026-11-05").unwrap();
    let summary: Vec<_> = bills
        .iter()
        .map(|b| (b.name.as_str(), b.period_months, b.times_paid, b.monthly))
        .collect();
    // Largest yearly cost first; the insurer's monthly rounds up to dollars.
    assert_eq!(
        summary,
        [
            ("COUNTY TAX", 6, 4, Cents(202_00)),
            ("AUTO INSURER", 12, 2, Cents(164_00)),
        ]
    );
    assert_eq!(bills[0].next_due, "2027-03-15");
    assert_eq!(bills[1].other_in_category, Cents(45_00));
    assert_eq!(bills[0].other_in_category, Cents(0));
    assert!(bills[0].set_aside.is_none());

    v.save_virtual_schedule(VirtualSchedule {
        id: 0,
        name: "Property tax".into(),
        kind: "set_aside".into(),
        amount: Cents(202_00),
        day: 1,
        start_month: "2026-10".into(),
        end_month: None,
        category_id: category(&v, "Housing / Property tax"),
        income_category_id: None,
    })
    .unwrap();
    let bills = v.lumpy_bills("2026-11-05").unwrap();
    assert_eq!(bills[0].set_aside.as_deref(), Some("Property tax"));
    assert!(bills[0].reserve.is_some());
    assert_eq!(bills[0].reserve_needed, Some(Cents(1_210_00)));
    assert_eq!(bills[0].funded, Some(false));
    assert_eq!(bills[1].funded, None);
    // A second bill in the same category shares the set-aside.
    v.import(&batch(vec![
        txn("chk", "11", "2025-07-01", -600_00, "CITY TAX"),
        txn("chk", "12", "2026-07-01", -600_00, "CITY TAX"),
    ]))
    .unwrap();
    let property = category(&v, "Housing / Property tax");
    for r in v.transactions(&TransactionFilter::default()).unwrap().rows {
        if r.description == "CITY TAX" {
            v.update_transaction(
                r.id,
                TransactionUpdate {
                    category_id: Some(property),
                    ..Default::default()
                },
            )
            .unwrap();
        }
    }
    let shared: Vec<_> = v
        .lumpy_bills("2026-11-05")
        .unwrap()
        .into_iter()
        .filter(|b| b.category_id == property)
        .collect();
    assert_eq!(shared.len(), 2);
    assert!(
        shared
            .iter()
            .all(|b| b.reserve_needed == Some(Cents(1_810_00)))
    );
    // A set-aside that has ended no longer covers it.
    let mut ended = v.virtual_schedules().unwrap()[0].schedule.clone();
    ended.end_month = Some("2026-10".into());
    v.save_virtual_schedule(ended).unwrap();
    assert!(v.lumpy_bills("2026-11-05").unwrap()[0].set_aside.is_none());
    // A bill that stopped coming is dropped.
    assert_eq!(v.lumpy_bills("2028-06-01").unwrap().len(), 0);
}

#[test]
fn income_watch_flags_late_and_changed_payments() {
    let (_d, mut v) = vault();
    let mut rows = Vec::new();
    for (n, m) in ["08", "09", "10", "11"].iter().enumerate() {
        rows.push(txn(
            "chk",
            &format!("a{n}"),
            &format!("2026-{m}-03"),
            3_000_00,
            "SSA TREAS 310",
        ));
        let spouse = if *m == "11" { 1_850_00 } else { 1_800_00 };
        rows.push(txn(
            "chk",
            &format!("b{n}"),
            &format!("2026-{m}-03"),
            spouse,
            "SSA TREAS 310",
        ));
    }
    for (n, m) in ["07", "08", "09"].iter().enumerate() {
        rows.push(txn(
            "chk",
            &format!("c{n}"),
            &format!("2026-{m}-01"),
            305_15,
            "PENSION NQ",
        ));
    }
    for (n, (m, cents)) in [("08", 320_00), ("09", 321_50), ("10", 323_00)]
        .iter()
        .enumerate()
    {
        rows.push(txn(
            "chk",
            &format!("d{n}"),
            &format!("2026-{m}-15"),
            *cents,
            "ACME RETIREMENT NR",
        ));
    }
    rows.push(txn("chk", "e", "2026-10-20", 55_00, "REFUND"));
    v.import(&batch(rows)).unwrap();
    let income = category(&v, "Income / Other income");
    for r in v.transactions(&TransactionFilter::default()).unwrap().rows {
        v.update_transaction(
            r.id,
            TransactionUpdate {
                category_id: Some(income),
                ..Default::default()
            },
        )
        .unwrap();
    }

    let w = v.income_watch("2026-11-10").unwrap();
    let got: Vec<(&str, &str)> = w
        .streams
        .iter()
        .map(|s| (s.name.as_str(), s.status.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("SSA TREAS 310 ($3000.00)", "on_track"),
            ("SSA TREAS 310 ($1850.00)", "changed"),
            ("ACME RETIREMENT NR", "on_track"),
            ("PENSION NQ", "late"),
        ]
    );
    assert_eq!(w.alerts, 2);
    assert_eq!(w.streams[2].next_date, "2026-11-15");
    assert!(w.streams[1].explanation.starts_with("Up by $50.00"));
    assert_eq!(
        w.monthly_total,
        Cents(3_000_00 + 1_850_00 + 323_00 + 305_15)
    );
    // A raise over 5% stays with its stream and a missed month doesn't drop it.
    let more = vec![
        txn("chk", "f1", "2026-12-03", 3_180_00, "SSA TREAS 310"),
        txn("chk", "f2", "2026-12-03", 1_850_00, "SSA TREAS 310"),
        txn("chk", "f3", "2026-12-01", 305_15, "PENSION NQ"),
    ];
    v.import(&batch(more)).unwrap();
    for r in v.transactions(&TransactionFilter::default()).unwrap().rows {
        v.update_transaction(
            r.id,
            TransactionUpdate {
                category_id: Some(income),
                ..Default::default()
            },
        )
        .unwrap();
    }
    let w = v.income_watch("2026-12-05").unwrap();
    let ss = w
        .streams
        .iter()
        .find(|s| s.last_amount == Cents(3_180_00))
        .unwrap();
    assert_eq!(
        (ss.status.as_str(), ss.previous_amount),
        ("changed", Cents(3_000_00))
    );
    let nq = w.streams.iter().find(|s| s.name == "PENSION NQ").unwrap();
    assert_eq!(nq.status, "on_track");
    assert_eq!(w.streams.len(), 4);
}

#[test]
fn overview_flow_outlook_and_net_worth_by_treatment() {
    let (_d, mut v) = vault();
    let year: i32 = aureum_vault::today()[..4].parse().unwrap();
    let month = &aureum_vault::today()[..7];
    v.import(&batch(vec![
        txn(
            "chk",
            "1",
            &format!("{month}-01"),
            3_000_00,
            "SSA TREAS 310",
        ),
        txn("chk", "2", &format!("{month}-01"), 925_40, "PENSION Q"),
        txn("chk", "3", &format!("{month}-01"), -400_00, "GROCER"),
        txn("chk", "4", &format!("{month}-01"), -5_000_00, "ROOFING CO"),
        txn("chk", "5", &format!("{month}-01"), 100_00, "INSURER REFUND"),
    ]))
    .unwrap();
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    for r in &rows {
        let path = match r.description.as_str() {
            "GROCER" => "Food / Groceries",
            "INSURER REFUND" => "Insurance",
            "Roofing" | "ROOFING CO" => "Housing / Maintenance",
            _ => "Income / Other income",
        };
        let category_id = Some(category(&v, path));
        v.update_transaction(
            r.id,
            TransactionUpdate {
                category_id,
                ..Default::default()
            },
        )
        .unwrap();
        if path == "Housing / Maintenance" {
            v.set_transaction_big_ticket(r.id, Some(true)).unwrap();
        }
    }

    let f = v.money_flow(month).unwrap();
    assert_eq!(f.income, Cents(3_925_40));
    assert_eq!(f.sources[0].name, "SSA TREAS 310");
    // The refund lowers everyday spending but can't be drawn as a flow.
    assert_eq!(f.everyday, Cents(300_00));
    assert!(f.everyday_categories.iter().all(|c| c.name != "Insurance"));
    assert_eq!(f.big_ticket, Cents(5_000_00));
    assert_eq!(f.everyday_categories[0].name, "Food");
    assert_eq!(f.big_ticket_categories[0].name, "Housing");
    assert_eq!(f.left_over, Cents(3_925_40 - 5_300_00));

    let ira = v
        .add_account(NewAccount {
            name: "IRA".into(),
            kind: "retirement".into(),
            institution: None,
            tax_treatment: Some("traditional".into()),
        })
        .unwrap();
    v.set_balance(ira, &aureum_vault::today(), Cents(400_000_00))
        .unwrap();
    let chk = v
        .accounts()
        .unwrap()
        .into_iter()
        .find(|a| a.kind == "checking")
        .unwrap()
        .id;
    v.set_balance(chk, &aureum_vault::today(), Cents(20_000_00))
        .unwrap();
    let nw = v.net_worth(month, month).unwrap();
    assert_eq!(
        nw[0].by_treatment.get("traditional"),
        Some(&Cents(400_000_00))
    );
    assert_eq!(nw[0].by_treatment.get("cash"), Some(&Cents(20_000_00)));
    assert_eq!(nw[0].savings_and_investments, Cents(420_000_00));

    let mut plan = v.retirement_template().unwrap().plan;
    plan.monthly_spending = Cents(6_000_00);
    plan.dollars_year = year;
    v.save_retirement_plan(0, &plan).unwrap();
    let o = v.outlook(&aureum_vault::today(), year + 10).unwrap();
    let last = o.spending.last().unwrap();
    assert_eq!(last.actual, Cents(5_300_00));
    assert_eq!(o.variance, Cents(last.actual.0 - last.plan.0));
    assert_eq!(o.spending.len(), month[5..].parse::<usize>().unwrap());
    assert_eq!(o.plan_year, Cents(72_000_00));
    assert!(o.coverage.iter().all(|c| c.year <= year + 10));
}

#[test]
fn what_changed_lists_jumps_unusual_charges_stale_syncs_and_late_income() {
    let (_d, mut v) = vault();
    let mut rows = Vec::new();
    for (n, m) in ["07", "08", "09"].iter().enumerate() {
        rows.push(txn(
            "chk",
            &format!("p{n}"),
            &format!("2026-{m}-01"),
            305_15,
            "PENSION NQ",
        ));
        rows.push(txn(
            "chk",
            &format!("u{n}"),
            &format!("2026-{m}-05"),
            -80_00,
            "POWER CO",
        ));
    }
    rows.push(txn("chk", "u9", "2026-10-05", -400_00, "POWER CO"));
    rows.push(txn("chk", "g1", "2026-10-06", -50_00, "GROCER"));
    v.import(&batch(rows)).unwrap();
    let income = category(&v, "Income / Other income");
    for r in v.transactions(&TransactionFilter::default()).unwrap().rows {
        if r.description == "PENSION NQ" {
            v.update_transaction(
                r.id,
                TransactionUpdate {
                    category_id: Some(income),
                    ..Default::default()
                },
            )
            .unwrap();
        }
    }
    let chk = v.accounts().unwrap()[0].id;
    v.set_balance(chk, "2026-10-01", Cents(10_000_00)).unwrap();
    // The power bill and groceries explain $450; $1,000 more is missing.
    v.set_balance(chk, "2026-10-07", Cents(10_000_00 - 450_00 - 1_000_00))
        .unwrap();

    let w = v.what_changed("2026-10-20").unwrap();
    let kinds: Vec<&str> = w.items.iter().map(|i| i.kind.as_str()).collect();
    for k in ["income", "stale", "unusual", "merchants"] {
        assert!(kinds.contains(&k), "{k} missing from {kinds:?}");
    }
    // Nothing has synced since the gap, so a late posting could still fill
    // it: no alert yet.
    assert!(!kinds.contains(&"balance_jump"), "{kinds:?}");
    // Ten days of syncs later the money still hasn't shown up.
    v.set_balance(chk, "2026-10-12", Cents(10_000_00 - 450_00 - 1_000_00))
        .unwrap();
    v.set_balance(chk, "2026-10-18", Cents(10_000_00 - 450_00 - 1_000_00))
        .unwrap();
    let w = v.what_changed("2026-10-20").unwrap();
    let jump = w.items.iter().find(|i| i.kind == "balance_jump").unwrap();
    assert!(jump.title.contains("-$1,450.00"), "{}", jump.title);
    let odd = w.items.iter().find(|i| i.kind == "unusual").unwrap();
    assert!(odd.title.contains("POWER CO"));
    assert!(w.items.iter().all(|i| i.new));
    assert_eq!(w.new_count, w.items.len());

    // A next-day posting cancels out in both directions: no alert either way.
    let sav = {
        v.import(&Batch {
            source: "test".into(),
            accounts: vec![account("sav", AccountKind::Savings)],
            transactions: vec![txn("sav", "s1", "2026-10-12", -1_000_00, "TRANSFER OUT")],
            ..Default::default()
        })
        .unwrap();
        v.accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.kind == "savings")
            .unwrap()
            .id
    };
    v.set_balance(sav, "2026-10-10", Cents(10_000_00)).unwrap();
    v.set_balance(sav, "2026-10-11", Cents(9_000_00)).unwrap();
    v.set_balance(sav, "2026-10-12", Cents(9_000_00)).unwrap();
    let w = v.what_changed("2026-10-20").unwrap();
    assert_eq!(
        w.items.iter().filter(|i| i.kind == "balance_jump").count(),
        1
    );

    // Two accounts with the same name don't cancel each other's mismatches.
    let mut twins = Vec::new();
    for (src, change) in [("t1", -1_000_00), ("t2", 1_000_00)] {
        let mut a = account(src, AccountKind::Checking);
        a.name = "Twin".into();
        v.import(&Batch {
            source: "test".into(),
            accounts: vec![a],
            ..Default::default()
        })
        .unwrap();
        let id = v
            .accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.name == "Twin" && !twins.iter().any(|(t, _)| *t == a.id))
            .unwrap()
            .id;
        twins.push((id, change));
    }
    for (id, change) in &twins {
        v.set_balance(*id, "2026-10-10", Cents(10_000_00)).unwrap();
        v.set_balance(*id, "2026-10-11", Cents(10_000_00 + change))
            .unwrap();
        v.set_balance(*id, "2026-10-22", Cents(10_000_00 + change))
            .unwrap();
    }
    let w = v.what_changed("2026-10-20").unwrap();
    assert_eq!(
        w.items
            .iter()
            .filter(|i| i.kind == "balance_jump" && i.title.starts_with("Twin"))
            .count(),
        2
    );

    // An account that goes stale after a visit is new: synced on the 15th,
    // seen on the 16th, stale from the 22nd.
    v.mark_changes_seen("2026-10-16").unwrap();
    let late = v.what_changed("2026-10-25").unwrap();
    let stale = late
        .items
        .iter()
        .find(|i| i.kind == "stale" && i.title.contains("sav"))
        .unwrap();
    assert!(stale.new, "{stale:?}");

    // A payment due on the 1st, seen on the 3rd while still in its grace
    // period, is new once it turns late.
    v.mark_changes_seen("2026-10-03").unwrap();
    let w = v.what_changed("2026-10-20").unwrap();
    let pension = w.items.iter().find(|i| i.kind == "income").unwrap();
    assert!(pension.new, "{pension:?}");
    assert_eq!(pension.date.as_deref(), Some("2026-10-07"));

    v.mark_changes_seen("2026-10-20").unwrap();
    let w = v.what_changed("2026-10-20").unwrap();
    assert_eq!(w.since.as_deref(), Some("2026-10-20"));
    assert_eq!(w.new_count, 0);
}

#[test]
fn a_card_payment_that_posts_days_late_is_not_a_balance_jump() {
    let (_d, mut v) = vault();
    v.import(&batch(vec![txn(
        "chk",
        "pay",
        "2026-10-08",
        -2_000_00,
        "CAPITAL ONE CARD PAYMENT",
    )]))
    .unwrap();
    let chk = v.accounts().unwrap()[0].id;
    // The balance drops on the 4th; the payment is dated the 8th.
    for (date, cents) in [
        ("2026-10-01", 10_000_00),
        ("2026-10-04", 8_000_00),
        ("2026-10-06", 8_000_00),
        ("2026-10-08", 8_000_00),
        ("2026-10-20", 8_000_00),
    ] {
        v.set_balance(chk, date, Cents(cents)).unwrap();
    }
    let w = v.what_changed("2026-10-21").unwrap();
    assert!(
        !w.items.iter().any(|i| i.kind == "balance_jump"),
        "{:?}",
        w.items
    );
}

#[test]
fn review_groups_split_by_account_and_amount_and_interest_places_itself() {
    let (_d, mut v) = vault();
    v.import(&batch(vec![
        txn("chk", "1", "2026-01-02", -25_00, "CHECK"),
        txn("chk", "2", "2026-01-09", -900_00, "CHECK"),
        txn("chk", "3", "2026-01-10", -25_00, "CHECK"),
        txn("chk", "4", "2026-01-31", 4_12, "INTEREST PAID"),
        txn("chk", "5", "2026-01-31", 18_40, "DIVIDEND RECEIVED VTSAX"),
        txn(
            "chk",
            "6",
            "2026-01-31",
            -31_07,
            "INTEREST CHARGE ON PURCHASES",
        ),
    ]))
    .unwrap();
    let queue = v.review_queue().unwrap();
    // Only the two $25 checks share a group.
    assert_eq!(queue.groups.len(), 2, "{:?}", queue.groups);
    let small = queue
        .groups
        .iter()
        .find(|g| g.amount == Cents(-25_00))
        .unwrap();
    assert_eq!(small.count, 2);
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let path = |desc: &str| {
        rows.iter()
            .find(|r| r.description == desc)
            .and_then(|r| r.category.clone())
    };
    assert_eq!(
        path("INTEREST PAID").as_deref(),
        Some("Income / Interest and dividends")
    );
    assert_eq!(
        path("DIVIDEND RECEIVED VTSAX").as_deref(),
        Some("Income / Interest and dividends")
    );
    assert_eq!(
        path("INTEREST CHARGE ON PURCHASES").as_deref(),
        Some("Fees and charges")
    );

    // Picking the small group's category leaves the $900 check alone.
    let other = category(&v, "Other expenses");
    let n = v
        .categorize_group("description", &small.key, &small.ids, other, false)
        .unwrap();
    assert_eq!(n, 2);
    assert_eq!(v.review_queue().unwrap().uncategorized_count, 1);
}

#[test]
fn a_payout_starting_next_january_stays_out_of_this_years_packet() {
    use aureum_core::retirement::{IncomeKind, Stream};
    let (_d, mut v) = vault();
    let today = aureum_vault::today();
    let year: i32 = today[..4].parse().unwrap();
    let month: i32 = today[5..7].parse().unwrap();
    let next = if month == 12 {
        format!("{}-01", year + 1)
    } else {
        format!("{year}-{:02}", month + 1)
    };
    let ira = v
        .add_account(NewAccount {
            name: "IRA".into(),
            kind: "retirement".into(),
            institution: None,
            tax_treatment: Some("traditional".into()),
        })
        .unwrap();
    v.set_balance(ira, &today, Cents(100_000_00)).unwrap();
    let bank = v
        .add_account(NewAccount {
            name: "Bank".into(),
            kind: "checking".into(),
            institution: None,
            tax_treatment: None,
        })
        .unwrap();
    v.set_balance(bank, &today, Cents(20_000_00)).unwrap();
    let mut plan = v.retirement_template().unwrap().plan;
    plan.income.clear();
    let payout = |id: &str, start: &str| Stream {
        id: id.into(),
        name: id.into(),
        kind: IncomeKind::DeferredComp,
        owner: plan.people[0].id.clone(),
        monthly: Cents(500_00),
        start: start.into(),
        end: Some(format!("{}-12", year + 5)),
        cola: false,
        earns_percent: Some(6.0),
        already_paying: None,
    };
    let running = payout("Running", &next);
    let later = payout("Later", &format!("{}-02", year + 1));
    plan.income = vec![running, later];
    let id = v.save_retirement_plan(0, &plan).unwrap();
    let saved = v.retirement_plans().unwrap().remove(0).plan;
    let flag = |name: &str| {
        saved
            .income
            .iter()
            .find(|s| s.name == name)
            .unwrap()
            .already_paying
    };
    // Drafted from its next payment, so already paying; the other starts later.
    assert_eq!(flag("Running"), Some(true));
    assert_eq!(flag("Later"), Some(false));
    // Saving again keeps the answers, whenever it happens.
    v.save_retirement_plan(id, &saved).unwrap();
    let p = v.tax_packet(year, &format!("{}-01-20", year + 1)).unwrap();
    let names: Vec<&str> = p.income.iter().map(|l| l.label.as_str()).collect();
    assert!(names.contains(&"Running"), "{names:?}");
    assert!(!names.contains(&"Later"), "{names:?}");
    let running = p.income.iter().find(|l| l.label == "Running").unwrap();
    assert!(running.amount.unwrap().0 > 500_00 * 11, "{running:?}");
}

#[test]
fn rmd_tracker_shows_required_taken_and_first_year_deadline() {
    let (_d, mut v) = vault();
    let today = aureum_vault::today();
    let year: i32 = today[..4].parse().unwrap();
    let new = |v: &mut Vault, name: &str, kind: &str, tax: &str| {
        v.add_account(NewAccount {
            name: name.into(),
            kind: kind.into(),
            institution: Some("Fidelity".into()),
            tax_treatment: Some(tax.into()),
        })
        .unwrap()
    };
    let ira = new(&mut v, "IRA", "retirement", "traditional");
    v.set_balance(ira, &format!("{}-12-31", year - 1), Cents(400_000_00))
        .unwrap();
    v.set_balance(ira, &today, Cents(395_000_00)).unwrap();
    let bank = new(&mut v, "Bank", "checking", "taxable");
    v.set_balance(bank, &today, Cents(20_000_00)).unwrap();
    v.add_transaction(aureum_vault::NewTransaction {
        account_id: ira,
        date: format!("{year}-03-15"),
        amount: Cents(-5_000_00),
        description: "DISTRIBUTION".into(),
        category_id: Some(category(&v, "Transfers / Between accounts")),
        note: None,
    })
    .unwrap();
    let mut plan = v.retirement_template().unwrap().plan;
    for a in &mut plan.accounts {
        a.owner = plan.people[0].id.clone();
    }
    v.save_retirement_plan(0, &plan).unwrap();
    // Birth dates entered after the plan was saved still count.
    let mut household = v.household().unwrap();
    // Reaches RMD age (73) this year; the spouse is two years younger.
    household.people[0].birth_date = Some(format!("{}-03-01", year - 73));
    household.people[1].birth_date = Some(format!("{}-07-01", year - 71));
    v.save_household(&household).unwrap();

    let t = v.rmd_tracker(year, &today).unwrap();
    assert_eq!(t.accounts.len(), 1);
    let a = &t.accounts[0];
    // $400,000 over 26.5, rounded up.
    assert_eq!(a.required, Cents(15_094_34));
    assert_eq!(a.taken, Cents(5_000_00));
    assert_eq!(a.remaining, Cents(10_094_34));
    let first = &t.people[0];
    assert_eq!(
        first.deadline.as_deref(),
        Some(format!("{}-04-01", year + 1).as_str())
    );
    assert!(first.note.contains("two RMDs"), "{}", first.note);
    let second = &t.people[1];
    assert_eq!(second.deadline, None);
    assert_eq!(second.first_year, year + 2);

    // The first RMD can wait until 1 April: money out then counts toward it,
    // not toward the next year's.
    v.add_transaction(aureum_vault::NewTransaction {
        account_id: ira,
        date: format!("{}-02-01", year + 1),
        amount: Cents(-12_000_00),
        description: "DISTRIBUTION".into(),
        category_id: Some(category(&v, "Transfers / Between accounts")),
        note: None,
    })
    .unwrap();
    let t = v.rmd_tracker(year, &today).unwrap();
    assert_eq!(t.accounts[0].taken, Cents(17_000_00));
    assert_eq!(t.accounts[0].remaining, Cents::ZERO);
    let next = v.rmd_tracker(year + 1, &today).unwrap();
    // $10,094.34 went to the first RMD; the rest counts for the next year.
    assert_eq!(next.accounts[0].taken, Cents(1_905_66));
    assert!(next.accounts[0].taken_source.contains("by 1 April"));
    // Moving money to another traditional IRA isn't a distribution.
    let other = new(&mut v, "Other IRA", "retirement", "traditional");
    for (account, date, cents) in [
        (ira, format!("{year}-06-01"), -3_000_00),
        (other, format!("{year}-06-03"), 3_000_00),
    ] {
        v.add_transaction(aureum_vault::NewTransaction {
            account_id: account,
            date,
            amount: Cents(cents),
            description: "TRANSFER".into(),
            category_id: Some(category(&v, "Transfers / Between accounts")),
            note: None,
        })
        .unwrap();
    }
    let t = v.rmd_tracker(year, &today).unwrap();
    assert_eq!(t.accounts[0].taken, Cents(17_000_00));
    // One deposit there pairs with one outflow only: a same-sized payout
    // to the bank days later is still a distribution.
    v.add_transaction(aureum_vault::NewTransaction {
        account_id: ira,
        date: format!("{year}-06-04"),
        amount: Cents(-3_000_00),
        description: "DISTRIBUTION".into(),
        category_id: Some(category(&v, "Transfers / Between accounts")),
        note: None,
    })
    .unwrap();
    let t = v.rmd_tracker(year, &today).unwrap();
    assert_eq!(t.accounts[0].taken, Cents(20_000_00));

    // The custodian's figure and the owner's count of what came out win.
    v.save_rmd_figures(
        year,
        ira,
        aureum_vault::RmdFigures {
            required: Some(Cents(15_100_00)),
            taken: Some(Cents(15_100_00)),
        },
    )
    .unwrap();
    let t = v.rmd_tracker(year, &today).unwrap();
    assert_eq!(t.accounts[0].required, Cents(15_100_00));
    assert_eq!(t.accounts[0].remaining, Cents::ZERO);
    // Next year is no longer the first: due by 31 December.
    let next = v.rmd_tracker(year + 1, &today).unwrap();
    assert_eq!(
        next.people[0].deadline.as_deref(),
        Some(format!("{}-12-31", year + 1).as_str())
    );
    // Without a 31 December balance yet, today's balance is only an estimate.
    if today < format!("{year}-12-24") {
        assert_eq!(next.accounts[0].required, Cents(15_490_20));
        assert!(
            next.accounts[0].required_source.starts_with("An estimate"),
            "{}",
            next.accounts[0].required_source
        );
    }
    assert!(
        v.save_rmd_figures(
            year,
            ira,
            aureum_vault::RmdFigures {
                required: Some(Cents(-1)),
                taken: None
            }
        )
        .is_err()
    );
}

#[test]
fn survivor_view_shows_each_spouse_dying_beside_the_plan() {
    use aureum_core::retirement::{IncomeKind, Stream};
    let (_d, mut v) = vault();
    let today = aureum_vault::today();
    let year: i32 = today[..4].parse().unwrap();
    let ira = v
        .add_account(NewAccount {
            name: "IRA".into(),
            kind: "retirement".into(),
            institution: None,
            tax_treatment: Some("traditional".into()),
        })
        .unwrap();
    v.set_balance(ira, &today, Cents(500_000_00)).unwrap();
    let bank = v
        .add_account(NewAccount {
            name: "Bank".into(),
            kind: "checking".into(),
            institution: None,
            tax_treatment: Some("taxable".into()),
        })
        .unwrap();
    v.set_balance(bank, &today, Cents(50_000_00)).unwrap();
    let mut household = v.household().unwrap();
    household.people[0].birth_date = Some(format!("{}-03-01", year - 70));
    household.people[1].birth_date = Some(format!("{}-07-01", year - 68));
    v.save_household(&household).unwrap();
    let mut plan = v.retirement_template().unwrap().plan;
    let (a, b) = (plan.people[0].id.clone(), plan.people[1].id.clone());
    let stream = |id: &str, owner: &str, kind: IncomeKind, monthly: i64| Stream {
        id: id.into(),
        name: id.into(),
        owner: owner.into(),
        kind,
        monthly: Cents(monthly),
        start: format!("{year}-01"),
        end: None,
        cola: false,
        earns_percent: None,
        already_paying: None,
    };
    plan.income = vec![
        stream("ss-a", &a, IncomeKind::SocialSecurity, 3_000_00),
        stream("ss-b", &b, IncomeKind::SocialSecurity, 2_000_00),
        stream("pension", &a, IncomeKind::Pension, 1_000_00),
    ];
    v.save_retirement_plan(0, &plan).unwrap();

    let s = v.survivor_view(&today).unwrap();
    assert_eq!(s.death_year, year);
    assert_eq!(s.scenarios.len(), 3, "{:?}", s.notes);
    let first = |i: usize| s.scenarios[i].years[0].clone();
    assert_eq!(first(0).year, year + 1);
    assert!(first(0).joint);
    // Both benefits and the pension, then the larger benefit and the pension.
    assert_eq!(first(0).income, Cents(72_000_00));
    assert_eq!(first(1).income, Cents(48_000_00));
    assert!(!first(1).joint);
    assert_eq!(s.scenarios[1].income_lost, Cents(24_000_00));
    assert_eq!(first(2).income, Cents(48_000_00));
    assert!(s.scenarios[1].label.starts_with("If "));
    assert_eq!(s.scenarios[1].dies.as_deref(), Some(a.as_str()));
}

#[test]
fn household_summary_lists_accounts_streams_and_whom_to_call() {
    let (_d, mut v) = vault();
    let today = aureum_vault::today();
    // With nothing to draft a plan from, the page still loads.
    let s = v.household_summary(&today).unwrap();
    assert!(s.plan.is_none() && s.streams.is_empty());
    let ira = v
        .add_account(NewAccount {
            name: "IRA".into(),
            kind: "retirement".into(),
            institution: Some("Fidelity".into()),
            tax_treatment: Some("traditional".into()),
        })
        .unwrap();
    v.set_balance(ira, &today, Cents(300_000_00)).unwrap();
    let bank = v
        .add_account(NewAccount {
            name: "Checking".into(),
            kind: "checking".into(),
            institution: Some("Navy Federal".into()),
            tax_treatment: Some("taxable".into()),
        })
        .unwrap();
    v.set_balance(bank, &today, Cents(20_000_00)).unwrap();
    let mut plan = v.retirement_template().unwrap().plan;
    // A COLA benefit is shown at this year's amount, a payout that grows
    // at its current payment.
    let year: i32 = today[..4].parse().unwrap();
    plan.dollars_year = year - 2;
    plan.assumptions.next_cola_percent = Some(2.0);
    plan.assumptions.inflation_percent = 3.0;
    let owner = plan.people[0].id.clone();
    plan.income = vec![aureum_core::retirement::Stream {
        id: "ss".into(),
        name: "Social Security".into(),
        owner,
        kind: aureum_core::retirement::IncomeKind::SocialSecurity,
        monthly: Cents(2_000_00),
        start: format!("{}-01", year - 2),
        end: None,
        cola: true,
        earns_percent: None,
        already_paying: None,
    }];
    v.save_retirement_plan(0, &plan).unwrap();

    let s = v.household_summary(&today).unwrap();
    // The announced 2% raise once, then 3% inflation.
    assert_eq!(s.streams[0].monthly, Cents(2_101_20));
    assert_eq!(s.streams[0].key, "stream:social security");
    assert_eq!(s.accounts.len(), 2);
    // Sorted by where they are held.
    assert_eq!(s.accounts[0].institution.as_deref(), Some("Fidelity"));
    assert_eq!(s.total, Cents(320_000_00));
    assert!(s.accounts[0].owner.is_some());
    assert!(
        s.warnings
            .iter()
            .any(|w| w.contains("2 accounts have no one to call"))
    );
    assert!(s.plan.is_some());
    // One month of history averages over one month, not twelve.
    v.add_transaction(aureum_vault::NewTransaction {
        account_id: bank,
        date: today.clone(),
        amount: Cents(-400_00),
        description: "GROCER".into(),
        category_id: Some(category(&v, "Food / Groceries")),
        note: None,
    })
    .unwrap();
    let s = v.household_summary(&today).unwrap();
    assert_eq!(s.monthly.months, 1);
    assert_eq!(s.monthly.everyday, Cents(400_00));

    let mut notes = aureum_vault::SummaryNotes::default();
    notes
        .contacts
        .insert(format!("account:{ira}"), "Fidelity 800-343-3548".into());
    notes
        .contacts
        .insert(format!("account:{bank}"), "  ".into());
    notes.notes = "The will is with the lawyer.".into();
    v.save_summary_notes(notes).unwrap();
    let s = v.household_summary(&today).unwrap();
    assert_eq!(s.accounts[0].contact, "Fidelity 800-343-3548");
    assert_eq!(s.accounts[1].contact, "");
    assert_eq!(s.notes, "The will is with the lawyer.");
    assert!(
        s.warnings
            .iter()
            .any(|w| w.contains("1 account has no one to call"))
    );
    // A contact not sent (an archived account, say) is kept; a blank one clears.
    let mut notes = aureum_vault::SummaryNotes::default();
    notes.contacts.insert(format!("account:{ira}"), "".into());
    v.save_summary_notes(notes).unwrap();
    let s = v.household_summary(&today).unwrap();
    assert_eq!(s.accounts[0].contact, "");
    assert_eq!(s.notes, "");
    let mut notes = aureum_vault::SummaryNotes::default();
    notes
        .contacts
        .insert(format!("account:{bank}"), "Navy Federal".into());
    v.save_summary_notes(notes).unwrap();
    let mut notes = aureum_vault::SummaryNotes::default();
    notes
        .contacts
        .insert(format!("account:{ira}"), "Fidelity".into());
    v.save_summary_notes(notes).unwrap();
    let s = v.household_summary(&today).unwrap();
    assert_eq!(s.accounts[1].contact, "Navy Federal");
}

#[test]
fn january_review_compares_last_year_and_applies_guardrails() {
    let (_d, mut v) = vault();
    let ira = v
        .add_account(NewAccount {
            name: "IRA".into(),
            kind: "retirement".into(),
            institution: Some("Fidelity".into()),
            tax_treatment: Some("traditional".into()),
        })
        .unwrap();
    let bank = v
        .add_account(NewAccount {
            name: "Checking".into(),
            kind: "checking".into(),
            institution: None,
            tax_treatment: Some("taxable".into()),
        })
        .unwrap();
    // The year's return opens at the last December snapshot, not the first.
    v.set_balance(ira, "2025-12-01", Cents(500_000_00)).unwrap();
    v.set_balance(ira, "2025-12-31", Cents(400_000_00)).unwrap();
    v.set_balance(ira, "2026-12-31", Cents(440_000_00)).unwrap();
    let groceries = category(&v, "Food / Groceries");
    for year in [2026, 2027] {
        for m in 1..=12 {
            v.add_transaction(aureum_vault::NewTransaction {
                account_id: bank,
                date: format!("{year}-{m:02}-10"),
                amount: Cents(-1_000_00),
                description: "GROCER".into(),
                category_id: Some(groceries),
                note: None,
            })
            .unwrap();
        }
    }
    let mut plan = v.retirement_template().unwrap().plan;
    plan.dollars_year = 2026;
    plan.assumptions.inflation_percent = 3.0;
    plan.income.clear();
    plan.monthly_spending = Cents(1_000_00);
    v.save_retirement_plan(0, &plan).unwrap();

    // The first review: last year beside the plan, and this year's rate
    // becomes the one later years are held to.
    // An uncategorized move in an investment account may be a contribution.
    v.add_transaction(aureum_vault::NewTransaction {
        account_id: ira,
        date: "2026-06-01".into(),
        amount: Cents(5_000_00),
        description: "TRANSFER IN".into(),
        category_id: None,
        note: None,
    })
    .unwrap();
    let r = v.january_review(2027, "2027-01-15").unwrap();
    assert!(
        r.notes
            .iter()
            .any(|n| n.starts_with("1 investment transaction in 2026 has no category"))
    );
    assert_eq!(r.months, 12);
    assert_eq!(r.spending[0].actual, Cents(12_000_00));
    assert_eq!(r.spending[2].plan, Some(Cents(12_000_00)));
    assert_eq!(r.return_percent, Some(10.0));
    // The first review starts Decum from the active plan; the rate saved
    // with it is the one later years are held to.
    let g = r.guardrails.as_ref().unwrap();
    assert_eq!(g.portfolio, Cents(440_000_00));
    let plan_decum = r.plan_decum.as_ref().unwrap().decum;
    assert_eq!(g.suggested, plan_decum);
    assert!(g.verdict.contains("first review"));
    assert_eq!(r.suggested_everyday_monthly, Cents(1_030_00));
    assert_eq!(r.suggested_big_ticket_yearly, plan_decum);
    let so_far = r.so_far.as_ref().unwrap();
    assert_eq!((so_far.months, so_far.everyday), (1, Cents(1_000_00)));
    assert_eq!(so_far.everyday_budget, Cents(1_030_00));
    v.save_review_targets(2027, Cents(1_030_00), Cents(20_000_00), "2027-01-15")
        .unwrap();
    let saved = v.review_targets(2027).unwrap().unwrap();
    assert_eq!(saved.everyday_monthly, Cents(1_030_00));
    // The Decum rate chosen: $20,000 over $440,000 invested.
    assert_eq!(saved.decum_rate, Some(4.55));
    assert!(
        v.save_review_targets(2027, Cents(-1), Cents(0), "2027-01-15")
            .is_err()
    );

    // A losing year with the rate above where it started: no raise, and
    // with the rate still above the upper guardrail, a 10% cut of Decum.
    // Everyday is left alone.
    v.set_balance(ira, "2027-12-31", Cents(300_000_00)).unwrap();
    let r = v.january_review(2028, "2028-01-15").unwrap();
    assert!(r.return_percent.unwrap() < 0.0);
    let g = r.guardrails.as_ref().unwrap();
    assert_eq!(g.start_rate, Some(4.55));
    assert_eq!(g.last_budget, Cents(20_000_00));
    assert_eq!(g.inflated, Cents(20_600_00));
    assert_eq!(g.suggested, Cents(18_000_00));
    assert!(
        g.steps
            .iter()
            .any(|s| s.contains("skip the inflation raise"))
    );
    assert!(g.steps.iter().any(|s| s.contains("cut 10%")));
    assert_eq!(r.suggested_everyday_monthly, Cents(1_030_00));
    // A floor holds Decum up; a floor above the ceiling is refused.
    v.save_decum_limits(&aureum_vault::DecumLimits {
        floor: Some(Cents(19_000_00)),
        ceiling: None,
    })
    .unwrap();
    let g = v
        .january_review(2028, "2028-01-15")
        .unwrap()
        .guardrails
        .unwrap();
    assert_eq!(g.suggested, Cents(19_000_00));
    assert!(
        v.save_decum_limits(&aureum_vault::DecumLimits {
            floor: Some(Cents(19_000_00)),
            ceiling: Some(Cents(10_000_00)),
        })
        .is_err()
    );

    // History that stops in June is six months scaled to a year, not
    // twelve with six empty.
    for m in 1..=6 {
        v.add_transaction(aureum_vault::NewTransaction {
            account_id: bank,
            date: format!("2028-{m:02}-10"),
            amount: Cents(-1_000_00),
            description: "GROCER".into(),
            category_id: Some(groceries),
            note: None,
        })
        .unwrap();
    }
    let r = v.january_review(2029, "2029-01-15").unwrap();
    assert_eq!(r.months, 6);
    assert_eq!(r.spending[0].actual, Cents(12_000_00));
    // With no balance from 2028's December there is no year's return to
    // report, though there is one from June.
    v.set_balance(ira, "2028-06-30", Cents(330_000_00)).unwrap();
    let r = v.january_review(2029, "2029-01-15").unwrap();
    assert_eq!(r.return_percent, None);
}

#[test]
fn edits_from_claude_preview_then_apply_in_one_go() {
    use aureum_vault::ClaudeEdits;
    let (_d, mut v) = vault();
    v.import(&batch(vec![
        txn("chk", "1", "2026-06-11", -1_377_500, "Check #311 Cashed"),
        txn("chk", "2", "2026-07-29", -596_458, "Check #313 Cashed"),
    ]))
    .unwrap();
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let id = |d: &str| rows.iter().find(|r| r.description == d).unwrap().id;
    let (windows, tax) = (id("Check #311 Cashed"), id("Check #313 Cashed"));
    let edits: ClaudeEdits = serde_json::from_value(serde_json::json!({
        "categories": [{"path": "Housing / Home improvement", "tier": "big_ticket"}],
        "transactions": [
            {"id": windows, "date": "2026-06-11", "amount": "-13775.00",
             "category": "Housing / Home improvement", "note": "Windows and gutters"},
            {"id": tax, "date": "2026-07-29", "amount": "-5964.58", "category": "Housing / Property tax"}
        ],
        "set_asides": [{"name": "Property tax escrow", "category": "Housing / Property tax",
                        "amount": "994.10", "start_month": "2026-01"}]
    }))
    .unwrap();

    let preview = v.preview_claude_edits(&edits).unwrap();
    assert!(preview.problems.is_empty(), "{:?}", preview.problems);
    assert_eq!(preview.categories.len(), 1);
    assert_eq!(preview.transactions.len(), 2);
    assert_eq!(preview.transactions[0].from_category, None);
    assert_eq!(preview.set_asides.len(), 1);
    // A preview changes nothing.
    assert!(
        v.categories()
            .unwrap()
            .iter()
            .all(|c| c.path != "Housing / Home improvement")
    );
    assert!(v.virtual_schedules().unwrap().is_empty());

    v.apply_claude_edits(&edits).unwrap();
    let improvement = category(&v, "Housing / Home improvement");
    let cats = v.categories().unwrap();
    assert_eq!(
        cats.iter()
            .find(|c| c.id == improvement)
            .unwrap()
            .tier
            .as_deref(),
        Some("big_ticket")
    );
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let w = rows.iter().find(|r| r.id == windows).unwrap();
    assert_eq!(w.category_id, Some(improvement));
    assert_eq!(w.category_by.as_deref(), Some("user"));
    assert_eq!(w.note.as_deref(), Some("Windows and gutters"));
    assert_eq!(
        v.virtual_schedules().unwrap()[0].schedule.amount,
        Cents(99_410)
    );

    // A stale edit (wrong amount, unknown id or category) is refused whole.
    let bad: ClaudeEdits = serde_json::from_value(serde_json::json!({
        "transactions": [
            {"id": tax, "date": "2026-07-29", "amount": "-1.00", "category": "Housing / Property tax"},
            {"id": 999_999, "date": "2026-07-29", "amount": "-1.00", "category": "Housing / Property tax"},
            {"id": windows, "date": "2026-06-11", "amount": "-13775.00", "category": "Nope"}
        ]
    }))
    .unwrap();
    assert_eq!(v.preview_claude_edits(&bad).unwrap().problems.len(), 3);
    assert!(v.apply_claude_edits(&bad).is_err());
}

#[test]
fn stale_transaction_edits_report_only_id_and_changed_fields() {
    let (_d, mut v) = vault();
    v.import(&batch(vec![txn(
        "chk",
        "fixture",
        "2026-07-20",
        -4567,
        "Synthetic shop",
    )]))
    .unwrap();
    let row = v
        .transactions(&TransactionFilter::default())
        .unwrap()
        .rows
        .remove(0);
    for (date, amount, fields) in [
        ("2026-07-21", "-45.67", "date"),
        ("2026-07-20", "-12.34", "amount"),
        ("2026-07-21", "-12.34", "date and amount"),
    ] {
        let edits = serde_json::from_value(serde_json::json!({
            "transactions": [{"id": row.id, "date": date, "amount": amount, "category": "Housing"}]
        }))
        .unwrap();
        let problem = format!("Transaction {}: {fields} changed.", row.id);
        assert_eq!(
            v.preview_claude_edits(&edits).unwrap().problems,
            std::slice::from_ref(&problem)
        );
        assert_eq!(
            v.apply_claude_edits(&edits).unwrap_err().to_string(),
            format!("Nothing was changed: {problem}")
        );
        assert_eq!(
            v.transactions(&TransactionFilter::default()).unwrap().rows[0].category_id,
            row.category_id
        );
    }
}

#[test]
fn two_budgets_lend_everyday_overruns_from_decum_and_track_projects() {
    let (_d, mut v) = vault();
    v.import(&batch(vec![
        txn("chk", "1", "2026-01-03", 5_000_00, "SSA  TREAS 310"),
        txn("chk", "2", "2026-01-10", -6_000_00, "GROCER"),
        txn("chk", "3", "2026-02-03", 5_000_00, "SSA  TREAS 310"),
        txn("chk", "4", "2026-02-10", -3_000_00, "GROCER"),
        txn("chk", "5", "2026-03-03", 5_000_00, "SSA  TREAS 310"),
        txn("chk", "6", "2026-03-05", 500_00, "STORE REFUND"),
        txn("chk", "7", "2026-03-10", -4_000_00, "GROCER"),
        txn("chk", "8", "2026-03-20", -20_000_00, "WINDOWS CO"),
        txn("chk", "9", "2026-04-20", -8_000_00, "LANDSCAPER"),
    ]))
    .unwrap();
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let set = |v: &mut Vault, source: &str, path: &str| {
        let category_id = Some(category(v, path));
        for r in rows.iter().filter(|r| r.description == source) {
            v.update_transaction(
                r.id,
                TransactionUpdate {
                    category_id,
                    ..Default::default()
                },
            )
            .unwrap();
        }
    };
    let id = |d: &str| rows.iter().find(|r| r.description == d).unwrap().id;
    set(&mut v, "SSA  TREAS 310", "Income / Other income");
    set(&mut v, "STORE REFUND", "Income / Refunds");
    set(&mut v, "GROCER", "Food / Groceries");
    set(&mut v, "WINDOWS CO", "Housing / Maintenance");
    set(&mut v, "LANDSCAPER", "Housing / Maintenance");

    let windows = v
        .save_decum_project(&aureum_vault::DecumProject {
            id: 0,
            year: 2026,
            name: "Windows and gutters".into(),
            planned: Cents(25_000_00),
            status: "committed".into(),
            spent: Cents::ZERO,
            transactions: 0,
        })
        .unwrap();
    v.set_transaction_decum_project(id("WINDOWS CO"), Some(windows))
        .unwrap();
    v.set_transaction_big_ticket(id("LANDSCAPER"), Some(true))
        .unwrap();
    // The transactions list names the project.
    let listed = v.transactions(&TransactionFilter::default()).unwrap();
    let row = listed
        .rows
        .iter()
        .find(|r| r.description == "WINDOWS CO")
        .unwrap();
    assert_eq!(row.decum_project_id, Some(windows));
    assert_eq!(row.decum_project.as_deref(), Some("Windows and gutters"));

    let b = v.two_budgets(2026, "2026-05-15").unwrap();
    // Everyday totals stop at the last complete month.
    assert_eq!(b.through.as_deref(), Some("2026-04"));
    // Refunds aren't recurring income.
    assert_eq!(b.recurring_income, Cents(15_000_00));
    assert_eq!(b.other_income, Cents(500_00));
    assert_eq!(b.everyday, Cents(13_000_00));
    // January ran $1,000 past income; February paid it back.
    assert_eq!(b.months[0].borrowed, Cents(1_000_00));
    assert_eq!(b.months[1].repaid, Cents(1_000_00));
    assert_eq!(
        (b.borrowed, b.repaid, b.loan_balance),
        (Cents(1_000_00), Cents(1_000_00), Cents::ZERO)
    );
    // May is still running.
    assert!(!b.months[4].complete);
    assert_eq!(b.spent, Cents(28_000_00));
    assert_eq!(b.not_in_projects, Cents(8_000_00));
    assert_eq!(b.unassigned.len(), 1);
    assert_eq!(b.projects[0].spent, Cents(20_000_00));
    assert_eq!(b.budget_from, "projects");
    assert_eq!(b.budget, Some(Cents(25_000_00)));
    assert_eq!(b.expected, Cents(33_000_00));
    assert_eq!(b.left, Some(Cents(-3_000_00)));

    // With a January budget, the unspent part shows ahead of time.
    v.save_review_targets(2026, Cents(4_000_00), Cents(40_000_00), "2026-01-05")
        .unwrap();
    let b = v.two_budgets(2026, "2026-05-15").unwrap();
    assert_eq!(b.budget_from, "january_review");
    assert_eq!(b.likely_unspent, Some(Cents(7_000_00)));
    assert_eq!(b.likely_unspent_percent, Some(17.5));
    assert!(b.notes.iter().any(|n| n.contains("go unspent")));

    // A refund category can be made recurring.
    v.set_category_recurring(category(&v, "Income / Refunds"), Some(true))
        .unwrap();
    assert_eq!(
        v.two_budgets(2026, "2026-05-15").unwrap().recurring_income,
        Cents(15_500_00)
    );
    assert!(
        v.set_category_recurring(category(&v, "Food / Groceries"), Some(true))
            .is_err()
    );

    // Moving a payment back to everyday takes it out of its project.
    v.set_transaction_big_ticket(id("WINDOWS CO"), Some(false))
        .unwrap();
    assert_eq!(v.decum_projects(2026).unwrap()[0].spent, Cents::ZERO);
    // Deleting a project leaves its transactions Decum.
    v.set_transaction_decum_project(id("LANDSCAPER"), Some(windows))
        .unwrap();
    v.delete_decum_project(windows).unwrap();
    let b = v.two_budgets(2026, "2026-05-15").unwrap();
    assert!(b.projects.is_empty());
    assert_eq!(b.not_in_projects, Cents(8_000_00));
}

#[test]
fn one_saved_plan_is_active_and_says_what_the_portfolio_pays() {
    let (_d, mut v) = vault();
    let mut b = batch(vec![
        txn("chk", "1", "2026-09-03", 3_000_00, "SSA  TREAS 310"),
        txn("chk", "2", "2026-10-03", 3_000_00, "SSA  TREAS 310"),
    ]);
    b.accounts.push(account("ira", AccountKind::Retirement));
    b.balances.push(Balance {
        source_account_id: "ira".into(),
        as_of: "2026-10-31".into(),
        balance: Cents(1_000_000_00),
    });
    v.import(&b).unwrap();
    let mut household = v.household().unwrap();
    household.people[0].birth_date = Some("1953-03-01".into());
    household.people[1].birth_date = Some("1955-07-01".into());
    v.save_household(&household).unwrap();
    let mut plan = v.retirement_template().unwrap().plan;
    for a in &mut plan.accounts {
        a.owner = plan.people[0].id.clone();
    }
    plan.monthly_spending = Cents(8_000_00);
    plan.name = "First".into();
    let first = v.save_retirement_plan(0, &plan).unwrap();
    plan.name = "Second".into();
    let second = v.save_retirement_plan(0, &plan).unwrap();
    // The first plan saved is active until another is chosen.
    let active = |v: &Vault| v.active_retirement_plan().unwrap().unwrap().id;
    assert_eq!(active(&v), first);
    v.set_active_retirement_plan(second).unwrap();
    assert_eq!(active(&v), second);
    assert!(v.set_active_retirement_plan(9_999).is_err());

    let mut notes = Vec::new();
    let d = v
        .plan_decum(plan.first_year, &mut notes)
        .unwrap()
        .unwrap_or_else(|| panic!("no plan figure: {notes:?}"));
    assert_eq!(d.plan_id, second);
    assert!(d.decum.0 > 0);
    assert_eq!(d.from_portfolio.0, d.spending.0 + d.tax.0 - d.income.0);
    let rate = d.rate_percent.unwrap();
    assert!((rate - d.decum.0 as f64 / d.portfolio.0 as f64 * 100.0).abs() < 0.01);
    assert!(d.explanation.contains("Second"));

    // Deleting the active plan falls back to the newest one.
    v.delete_retirement_plan(second).unwrap();
    assert_eq!(active(&v), first);
}

#[test]
fn decum_funding_finds_withdrawals_and_keeps_cash_set_aside() {
    let (_d, mut v) = vault();
    let mut b = batch(vec![
        txn("ira", "1", "2026-04-01", -10_000_00, "DISTRIBUTION"),
        txn("chk", "2", "2026-04-03", 10_000_00, "FIDELITY TRANSFER"),
        // Moved between investment accounts: not a draw.
        txn("ira", "3", "2026-05-01", -2_000_00, "TO ROTH"),
    ]);
    b.accounts.push(account("ira", AccountKind::Retirement));
    v.import(&b).unwrap();
    let between = category(&v, "Transfers / Between accounts");
    for r in v.transactions(&TransactionFilter::default()).unwrap().rows {
        v.update_transaction(
            r.id,
            TransactionUpdate {
                category_id: Some(between),
                ..Default::default()
            },
        )
        .unwrap();
    }
    v.save_decum_funding(&aureum_vault::DecumFunding {
        id: None,
        transaction_id: None,
        year: 0,
        date: "2026-03-01".into(),
        amount: Cents(30_000_00),
        kind: String::new(),
        source: "Excess cash in 360 Checking".into(),
        note: Some("Windows, gutters and landscaping".into()),
    })
    .unwrap();
    let f = v.decum_funding(2026).unwrap();
    assert_eq!(
        f.iter()
            .map(|f| (f.kind.as_str(), f.amount))
            .collect::<Vec<_>>(),
        [("set_aside", Cents(30_000_00)), ("draw", Cents(10_000_00))]
    );
    assert_eq!(
        v.two_budgets(2026, "2026-06-15").unwrap().funded,
        Cents(40_000_00)
    );
    v.delete_decum_funding(f[0].id.unwrap()).unwrap();
    assert_eq!(v.decum_funding(2026).unwrap().len(), 1);
    assert!(v.decum_funding(2027).unwrap().is_empty());
}

#[test]
fn decum_history_tripwire_and_everyday_alert() {
    let (_d, mut v) = vault();
    let ira = v
        .add_account(NewAccount {
            name: "IRA".into(),
            kind: "retirement".into(),
            institution: None,
            tax_treatment: Some("traditional".into()),
        })
        .unwrap();
    let bank = v
        .add_account(NewAccount {
            name: "Checking".into(),
            kind: "checking".into(),
            institution: None,
            tax_treatment: Some("taxable".into()),
        })
        .unwrap();
    v.set_balance(ira, "2025-12-31", Cents(1_000_000_00))
        .unwrap();
    let groceries = category(&v, "Food / Groceries");
    let other = category(&v, "Income / Other income");
    for m in 1..=5 {
        for (cents, category_id, d) in [
            (2_000_00, other, "PENSION"),
            (-2_500_00, groceries, "GROCER"),
        ] {
            v.add_transaction(aureum_vault::NewTransaction {
                account_id: bank,
                date: format!("2026-{m:02}-10"),
                amount: Cents(cents),
                description: d.into(),
                category_id: Some(category_id),
                note: None,
            })
            .unwrap();
        }
    }
    let mut household = v.household().unwrap();
    household.people[0].birth_date = Some("1953-03-01".into());
    household.people[1].birth_date = Some("1955-07-01".into());
    v.save_household(&household).unwrap();
    let mut plan = v.retirement_template().unwrap().plan;
    for a in &mut plan.accounts {
        a.owner = plan.people[0].id.clone();
    }
    v.save_retirement_plan(0, &plan).unwrap();
    v.save_review_targets(2026, Cents(2_500_00), Cents(40_000_00), "2026-01-05")
        .unwrap();
    assert_eq!(
        v.review_targets(2026).unwrap().unwrap().decum_rate,
        Some(4.0)
    );
    v.save_decum_project(&aureum_vault::DecumProject {
        id: 0,
        year: 2026,
        name: "Kitchen".into(),
        planned: Cents(30_000_00),
        status: "idea".into(),
        spent: Cents::ZERO,
        transactions: 0,
    })
    .unwrap();
    v.set_balance(ira, "2026-05-31", Cents(700_000_00)).unwrap();

    let b = v.two_budgets(2026, "2026-06-15").unwrap();
    assert!(
        b.notes.iter().any(|n| n.contains("three months running")),
        "{:?}",
        b.notes
    );
    assert!(
        b.notes
            .iter()
            .any(|n| n.contains("down 30% since January") && n.contains("$30,000")),
        "{:?}",
        b.notes
    );
    // Five months of $500 past income, borrowed from Decum.
    assert_eq!(b.borrowed, Cents(2_500_00));

    let h = v.decum_history("2026-06-15").unwrap();
    assert_eq!(h.len(), 1);
    assert_eq!(h[0].year, 2026);
    assert_eq!(h[0].budget, Some(Cents(40_000_00)));
    assert_eq!(h[0].rate, Some(4.0));
    assert_eq!(h[0].net_borrowed, Cents(2_500_00));
    // Likely unused: $40,000 less the $30,000 kitchen and the $2,500 borrowed.
    assert_eq!(h[0].unused, Some(Cents(7_500_00)));
    assert!(!h[0].finished);
}

#[test]
fn a_plan_with_two_budgets_states_its_decum_and_finds_a_safe_rate() {
    let (_d, mut v) = vault();
    let ira = v
        .add_account(NewAccount {
            name: "IRA".into(),
            kind: "retirement".into(),
            institution: None,
            tax_treatment: Some("traditional".into()),
        })
        .unwrap();
    v.set_balance(ira, "2026-10-31", Cents(1_000_000_00))
        .unwrap();
    let bank = v
        .add_account(NewAccount {
            name: "Checking".into(),
            kind: "checking".into(),
            institution: None,
            tax_treatment: Some("taxable".into()),
        })
        .unwrap();
    v.set_balance(bank, "2026-10-31", Cents(20_000_00)).unwrap();
    let mut household = v.household().unwrap();
    household.people[0].birth_date = Some("1953-03-01".into());
    household.people[1].birth_date = Some("1955-07-01".into());
    v.save_household(&household).unwrap();
    let mut plan = v.retirement_template().unwrap().plan;
    for a in &mut plan.accounts {
        a.owner = plan.people[0].id.clone();
    }
    plan.years = 10;
    plan.two_budgets = Some(aureum_core::retirement::TwoBudgetPlan {
        everyday_monthly: Cents(2_000_00),
        decum_rate_percent: 3.0,
        projects: vec![],
        spend_down: false,
    });
    v.save_retirement_plan(0, &plan).unwrap();
    let mut notes = Vec::new();
    let d = v.plan_decum(plan.first_year, &mut notes).unwrap().unwrap();
    assert!(d.split);
    assert_eq!(d.rate_percent, Some(3.0));
    assert_eq!(d.decum, Cents(30_000_00));
    let rate = v.sustainable_decum_rate(&plan).unwrap().unwrap();
    assert!(rate > 0.0);
}

#[test]
fn paired_payout_fills_the_expected_payment_and_counts_once_in_the_budget() {
    let (_d, mut v) = vault();
    v.save_income_stream(monthly_payout(None)).unwrap();
    let mut payout = batch(vec![
        txn("plan", "out", "2026-03-15", -500_00, "Distribution"),
        txn("chk", "in", "2026-03-15", 500_00, "Plan deposit"),
    ]);
    payout
        .accounts
        .push(account("plan", AccountKind::IncomeStream));
    let summary = v.import(&payout).unwrap();
    assert_eq!(summary.transfers_matched, 1);
    assert_eq!(summary.income_streams_matched, 1);

    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let deposit = rows.iter().find(|r| r.amount.0 > 0).unwrap();
    assert_eq!(deposit.category_by.as_deref(), Some("transfer"));
    assert_eq!(deposit.category.as_deref(), Some("Income / Other income"));
    assert_eq!(deposit.income_stream.as_deref(), Some("Plan payout"));
    let march = v.everyday_income("2026-03", "2026-04-01").unwrap();
    assert_eq!(march.streams[0].received, Some(Cents(500_00)));
    let budget = v.two_budgets(2026, "2026-04-01").unwrap();
    assert_eq!(budget.recurring_income, Cents(500_00));
}

fn monthly_payout(category_id: Option<i64>) -> IncomeStream {
    IncomeStream {
        id: 0,
        name: "Plan payout".into(),
        account_id: None,
        account: None,
        payer: String::new(),
        min: Cents(500_00),
        max: Cents(500_00),
        day: 15,
        biweekly_anchor: None,
        window_days: 0,
        category_id,
        category: None,
        start_month: None,
        end_month: None,
    }
}

#[test]
fn paired_and_rule_categorized_transfers_cannot_fill_an_expected_payment() {
    let (_d, mut v) = vault();
    v.add_starter_rules().unwrap();
    let income = category(&v, "Income / Other income");
    v.save_income_stream(monthly_payout(Some(income))).unwrap();
    let mut transfers = batch(vec![
        txn("sav", "out", "2026-03-15", -500_00, "Move to checking"),
        txn("chk", "in", "2026-03-15", 500_00, "From savings"),
        txn("chk", "rule", "2026-04-15", 500_00, "Online transfer"),
    ]);
    transfers
        .accounts
        .push(account("sav", AccountKind::Savings));
    let summary = v.import(&transfers).unwrap();
    assert_eq!(summary.transfers_matched, 1);
    assert_eq!(summary.categorized_by_rules, 1);
    assert_eq!(summary.income_streams_matched, 0);
    assert_eq!(v.match_income_streams().unwrap(), 0);

    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let between = category(&v, "Transfers / Between accounts");
    assert!(rows.iter().all(|r| r.category_id == Some(between)));
    let budget = v.two_budgets(2026, "2026-05-01").unwrap();
    assert_eq!(budget.recurring_income, Cents::ZERO);
}

#[test]
fn expected_payments_preserve_owner_categories_when_linking_deposits() {
    let (_d, mut v) = vault();
    v.import(&batch(vec![
        txn("chk", "a", "2026-01-15", 500_00, "Cleared"),
        txn("chk", "b", "2026-02-15", 500_00, "Chosen"),
        txn("chk", "c", "2026-03-15", 500_00, "Untouched"),
        txn("chk", "d", "2026-04-16", 500_00, "April pension"),
    ]))
    .unwrap();
    let owner_category = category(&v, "Income / Paycheck");
    let stream_category = category(&v, "Income / Other income");
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let id = |name| rows.iter().find(|r| r.description == name).unwrap().id;
    v.update_transaction(
        id("Cleared"),
        TransactionUpdate {
            clear_category: true,
            ..Default::default()
        },
    )
    .unwrap();
    v.update_transaction(
        id("Chosen"),
        TransactionUpdate {
            category_id: Some(owner_category),
            ..Default::default()
        },
    )
    .unwrap();

    let stream = v
        .save_income_stream(IncomeStream {
            id: 0,
            name: "Pension".into(),
            account_id: Some(rows[0].account_id),
            account: None,
            payer: String::new(),
            min: Cents(500_00),
            max: Cents(500_00),
            day: 15,
            biweekly_anchor: None,
            window_days: 0,
            category_id: Some(stream_category),
            category: None,
            start_month: None,
            end_month: None,
        })
        .unwrap();
    let check = |v: &Vault| {
        let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
        for (name, cat, by) in [
            ("Cleared", None, "user"),
            ("Chosen", Some(owner_category), "user"),
            ("Untouched", Some(stream_category), "income"),
        ] {
            let row = rows.iter().find(|r| r.description == name).unwrap();
            assert_eq!(row.income_stream.as_deref(), Some("Pension"), "{name}");
            assert_eq!(
                (row.category_id, row.category_by.as_deref()),
                (cat, Some(by)),
                "{name}"
            );
        }
    };
    check(&v);
    assert_eq!(v.match_income_streams().unwrap(), 3);
    check(&v);

    // Correcting the April date makes it eligible on the next import.
    let april = id("April pension");
    v.update_transaction(
        april,
        TransactionUpdate {
            date: Some("2026-04-15".into()),
            clear_category: true,
            ..Default::default()
        },
    )
    .unwrap();
    let summary = v
        .import(&batch(vec![txn("chk", "e", "2026-05-01", -100, "Fee")]))
        .unwrap();
    assert_eq!(summary.income_streams_matched, 1);
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let row = rows.iter().find(|r| r.id == april).unwrap();
    assert_eq!(row.income_stream.as_deref(), Some("Pension"));
    assert_eq!(
        (row.category_id, row.category_by.as_deref()),
        (None, Some("user"))
    );
    check(&v);

    v.count_toward_income_stream(id("Cleared"), Some(stream))
        .unwrap();
    check(&v);
}

#[test]
fn expected_income_places_known_payments_and_is_the_only_recurring_income() {
    let (_d, mut v) = vault();
    let mut rows = Vec::new();
    for (n, m) in ["07", "08", "09"].iter().enumerate() {
        rows.push(txn(
            "chk",
            &format!("q{n}"),
            &format!("2026-{m}-01"),
            925_40,
            "PINE MUTUAL PENSION",
        ));
        rows.push(txn(
            "chk",
            &format!("s{n}"),
            &format!("2026-{m}-03"),
            4_400_00,
            "SSA  TREAS 310 XXSOC SEC",
        ));
        rows.push(txn(
            "chk",
            &format!("i{n}"),
            &format!("2026-{m}-28"),
            12_34,
            "INTEREST PAID",
        ));
        rows.push(txn(
            "chk",
            &format!("v{n}"),
            &format!("2026-{m}-15"),
            250_00,
            "VENMO CASHOUT",
        ));
    }
    v.import(&batch(rows)).unwrap();
    let chk = v.accounts().unwrap()[0].id;
    let other_income = category(&v, "Income / Other income");

    // Drafts find the pension and Social Security, not the one-off amounts.
    let drafts = v.draft_income_streams().unwrap();
    assert!(
        drafts
            .iter()
            .any(|d| d.min == Cents(925_40) && d.max == Cents(925_40) && d.day == 1),
        "{drafts:?}"
    );
    assert!(
        drafts.iter().any(|d| d.min == Cents(4_400_00)),
        "{drafts:?}"
    );

    for (name, payer, cents, day) in [
        ("Pension Q", "pine mutual", 925_40, 31),
        ("Social Security", "ssa", 4_400_00, 3),
    ] {
        v.save_income_stream(IncomeStream {
            id: 0,
            name: name.into(),
            account_id: Some(chk),
            account: None,
            payer: payer.into(),
            min: Cents(cents),
            max: Cents(cents),
            day,
            biweekly_anchor: None,
            window_days: 3,
            category_id: Some(other_income),
            category: None,
            start_month: None,
            end_month: None,
        })
        .unwrap();
    }
    v.set_everyday_interest(chk, true).unwrap();

    // October's pension comes worded differently on the 30th: still placed,
    // and it counts toward October.
    let summary = v
        .import(&batch(vec![txn(
            "chk",
            "q9",
            "2026-10-30",
            925_40,
            "ACME ANNUITY PMT",
        )]))
        .unwrap();
    assert_eq!(summary.income_streams_matched, 1);
    let row = v
        .transactions(&TransactionFilter::default())
        .unwrap()
        .rows
        .into_iter()
        .find(|r| r.description == "ACME ANNUITY PMT")
        .unwrap();
    assert_eq!(row.category.as_deref(), Some("Income / Other income"));

    let oct = v.everyday_income("2026-10", "2026-10-20").unwrap();
    let pension = oct
        .streams
        .iter()
        .find(|s| s.stream.name == "Pension Q")
        .unwrap();
    assert_eq!(pension.status, "received");
    let ss = oct
        .streams
        .iter()
        .find(|s| s.stream.name == "Social Security")
        .unwrap();
    assert_eq!(ss.status, "late", "{ss:?}");

    // Recurring income is the streams and the checking interest; the Venmo
    // money, even in an income category, is not.
    for r in v.transactions(&TransactionFilter::default()).unwrap().rows {
        if r.description == "VENMO CASHOUT" {
            v.update_transaction(
                r.id,
                TransactionUpdate {
                    category_id: Some(other_income),
                    ..Default::default()
                },
            )
            .unwrap();
        }
    }
    let t = v.tier_report("2026-08", "2026-08").unwrap();
    assert_eq!(t.total.recurring_income, Cents(925_40 + 4_400_00 + 12_34));
    assert_eq!(t.total.other_income, Cents(250_00));

    // Interest in an account that doesn't count is an investment return.
    v.set_everyday_interest(chk, false).unwrap();
    let t = v.tier_report("2026-08", "2026-08").unwrap();
    assert_eq!(t.total.recurring_income, Cents(925_40 + 4_400_00));
    assert_eq!(t.total.invested_income, Cents(12_34));
}

#[test]
fn corrected_imports_free_the_payment_slot_and_preserve_valid_links() {
    let (_d, mut v) = vault();
    v.import(&batch(vec![])).unwrap();
    let income = category(&v, "Income / Other income");
    v.save_income_stream(IncomeStream {
        id: 0,
        name: "Pension".into(),
        account_id: Some(v.accounts().unwrap()[0].id),
        account: None,
        payer: "Pension".into(),
        min: Cents(1_000_00),
        max: Cents(1_000_00),
        day: 15,
        biweekly_anchor: None,
        window_days: 2,
        category_id: Some(income),
        category: None,
        start_month: None,
        end_month: None,
    })
    .unwrap();

    for (month, amount, day, pending) in [
        ("2026-01", 900_00, 14, false),
        ("2026-02", 1_000_00, 20, false),
        ("2026-03", 1_000_00, 14, true),
    ] {
        let deposit = |id: &str, day, cents| {
            txn(
                "chk",
                &format!("{month}-{id}"),
                &format!("{month}-{day}"),
                cents,
                id,
            )
        };
        let original = deposit("original", 14, 1_000_00);
        assert_eq!(
            v.import(&batch(vec![original]))
                .unwrap()
                .income_streams_matched,
            1
        );
        let today = format!("{month}-28");
        let filter = TransactionFilter {
            from: Some(format!("{month}-01")),
            to: Some(today.clone()),
            ..Default::default()
        };
        let id = v.transactions(&filter).unwrap().rows[0].id;
        v.update_transaction(
            id,
            TransactionUpdate {
                category_id: Some(income),
                ..Default::default()
            },
        )
        .unwrap();
        let mut corrected = deposit("original", day, amount);
        corrected.pending = pending;
        v.import(&batch(vec![corrected])).unwrap();

        let missing = v.everyday_income(month, &today).unwrap();
        assert_eq!(missing.streams[0].status, "late");
        assert_eq!(missing.received_total, Cents(0));
        let rows = v.transactions(&filter).unwrap().rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].income_stream, None);
        assert_eq!(rows[0].budget_date, None);
        assert_eq!(rows[0].category_id, Some(income));
        assert_eq!(rows[0].category_by.as_deref(), Some("user"));

        v.import(&batch(vec![deposit("replacement", 16, 1_000_00)]))
            .unwrap();
        // An earlier eligible deposit must not displace the valid replacement.
        v.import(&batch(vec![deposit("other", 13, 1_000_00)]))
            .unwrap();
        let received = v.everyday_income(month, &today).unwrap();
        assert_eq!(
            received.streams[0].received_date,
            Some(format!("{month}-16"))
        );
        assert_eq!(received.received_total, Cents(1_000_00));
        assert_eq!(received.expected_total, Cents(1_000_00));
        assert_eq!(
            v.tier_report(month, month).unwrap().total.recurring_income,
            Cents(1_000_00)
        );
        for _ in 0..2 {
            v.match_income_streams().unwrap();
            assert_eq!(v.everyday_income(month, &today).unwrap(), received);
        }
    }
}

#[test]
fn two_payments_from_one_payer_with_overlapping_amounts_stay_apart() {
    let (_d, mut v) = vault();
    let mut rows = Vec::new();
    for (n, (m, payout)) in [("08", 320_53), ("09", 322_02), ("10", 323_51)]
        .iter()
        .enumerate()
    {
        rows.push(txn(
            "chk",
            &format!("nq{n}"),
            &format!("2026-{m}-29"),
            305_15,
            "ACME RETIREMENT NR",
        ));
        rows.push(txn(
            "chk",
            &format!("np{n}"),
            &format!("2026-{m}-29"),
            *payout,
            "ACME RETIREMENT NR",
        ));
    }
    rows.push(txn("chk", "n2", "2027-01-29", 576_00, "ACME RETIREMENT NR"));
    rows.push(txn(
        "chk",
        "np9",
        "2027-01-29",
        330_00,
        "ACME RETIREMENT NR",
    ));
    v.import(&batch(rows)).unwrap();
    let income = category(&v, "Income / Other income");
    let stream = |name: &str, min: i64, max: i64, start: Option<&str>| IncomeStream {
        id: 0,
        name: name.into(),
        account_id: None,
        account: None,
        payer: "acme retirement".into(),
        min: Cents(min),
        max: Cents(max),
        day: 30,
        biweekly_anchor: None,
        window_days: 4,
        category_id: Some(income),
        category: None,
        start_month: start.map(Into::into),
        end_month: None,
    };
    // The pension checks no wording; its exact amount still wins.
    v.save_income_stream(IncomeStream {
        payer: String::new(),
        ..stream("Pension NQ", 305_15, 305_15, None)
    })
    .unwrap();
    v.save_income_stream(stream("Payout 3", 302_00, 600_00, None))
        .unwrap();
    v.save_income_stream(stream("Payout 2", 540_00, 650_00, Some("2027-01")))
        .unwrap();
    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    for r in &rows {
        let want = match r.amount.0 {
            305_15 => "Pension NQ",
            576_00 => "Payout 2",
            _ => "Payout 3",
        };
        assert_eq!(
            r.income_stream.as_deref(),
            Some(want),
            "{} {}",
            r.date,
            r.amount
        );
    }
    let oct = v.everyday_income("2026-10", "2026-11-09").unwrap();
    assert_eq!(oct.expected_total, Cents(305_15 + 323_51));
    assert!(
        oct.streams.iter().all(|s| s.status != "late"),
        "{:?}",
        oct.streams
    );
}

#[test]
fn overlapping_ranges_keep_all_payments_on_incremental_import() {
    check_overlapping_payments(false);
}

#[test]
fn overlapping_ranges_keep_all_payments_on_full_rematch() {
    check_overlapping_payments(true);
}

fn check_overlapping_payments(full_rematch: bool) {
    let (_d, mut v) = vault();
    v.import(&batch(vec![])).unwrap();
    let account = v.accounts().unwrap()[0].id;
    let income = category(&v, "Income / Other income");
    for (name, max) in [("A", 350_00), ("B", 600_00)] {
        v.save_income_stream(IncomeStream {
            id: 0,
            name: name.into(),
            account_id: Some(account),
            account: None,
            payer: "pension".into(),
            min: Cents(300_00),
            max: Cents(max),
            day: 15,
            biweekly_anchor: None,
            window_days: 3,
            category_id: Some(income),
            category: None,
            start_month: None,
            end_month: None,
        })
        .unwrap();
    }
    for (date, amount) in [
        ("2026-08-15", 300_00),
        ("2026-08-16", 335_00),
        ("2026-09-15", 340_00),
        ("2026-09-16", 500_00),
    ] {
        let summary = v
            .import(&batch(vec![txn("chk", date, date, amount, "PENSION")]))
            .unwrap();
        if !full_rematch {
            assert_eq!(summary.income_streams_matched, 1, "{date}");
        }
        if amount == 340_00 {
            let row = v
                .transactions(&TransactionFilter::default())
                .unwrap()
                .rows
                .into_iter()
                .find(|r| r.date == date)
                .unwrap();
            assert_eq!(row.income_stream.as_deref(), Some("B"));
            v.update_transaction(
                row.id,
                TransactionUpdate {
                    category_id: Some(category(&v, "Income / Paycheck")),
                    ..Default::default()
                },
            )
            .unwrap();
        }
    }
    if full_rematch {
        assert_eq!(v.match_income_streams().unwrap(), 4);
    }

    let check = |v: &Vault| {
        for (month, a, b) in [("2026-08", 300_00, 335_00), ("2026-09", 340_00, 500_00)] {
            let report = v.everyday_income(month, "2026-09-30").unwrap();
            assert_eq!(report.streams.len(), 2);
            for stream in report.streams {
                assert_eq!(stream.status, "received");
                let amount = if stream.stream.name == "A" { a } else { b };
                assert_eq!(stream.received, Some(Cents(amount)));
            }
        }
        let tiers = v.tier_report("2026-09", "2026-09").unwrap();
        assert_eq!(tiers.total.recurring_income, Cents(840_00));
        let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
        let moved = rows.iter().find(|r| r.amount == Cents(340_00)).unwrap();
        assert_eq!(moved.category.as_deref(), Some("Income / Paycheck"));
    };
    check(&v);
    assert_eq!(v.match_income_streams().unwrap(), 4);
    check(&v);
}

#[test]
fn a_payment_whose_wording_changed_still_places_every_month() {
    let (_d, mut v) = vault();
    v.import(&batch(vec![
        txn(
            "chk",
            "s1",
            "2026-06-22",
            4_400_00,
            "Social Security Administration",
        ),
        txn(
            "chk",
            "s2",
            "2026-07-20",
            4_400_00,
            "Social Security Administration",
        ),
        txn("chk", "s3", "2026-08-24", 4_400_00, "SSA  TREAS 310"),
        txn("chk", "x1", "2026-08-24", 4_400_00, "MANASSAS REFUND"),
    ]))
    .unwrap();
    let income = category(&v, "Income / Other income");
    v.save_income_stream(IncomeStream {
        id: 0,
        name: "Social Security".into(),
        account_id: None,
        account: None,
        payer: "ssa treas or Social  Security".into(),
        min: Cents(4_100_00),
        max: Cents(4_600_00),
        day: 23,
        biweekly_anchor: None,
        window_days: 3,
        category_id: Some(income),
        category: None,
        start_month: None,
        end_month: None,
    })
    .unwrap();
    let placed: Vec<String> = v
        .transactions(&TransactionFilter::default())
        .unwrap()
        .rows
        .into_iter()
        .filter(|r| r.income_stream.is_some())
        .map(|r| r.description)
        .collect();
    assert_eq!(placed.len(), 3, "{placed:?}");
    assert!(!placed.iter().any(|d| d.contains("MANASSAS")));
}

#[test]
fn back_pay_counts_toward_a_payment_on_top_of_its_regular_deposit() {
    let (_d, mut v) = vault();
    v.import(&batch(vec![
        txn(
            "chk",
            "a",
            "2026-04-20",
            1_317_00,
            "Social Security Administration",
        ),
        txn(
            "chk",
            "b",
            "2026-04-29",
            1_815_00,
            "Social Security Administration",
        ),
    ]))
    .unwrap();
    let income = category(&v, "Income / Other income");
    let id = v
        .save_income_stream(IncomeStream {
            id: 0,
            name: "Social Security 2".into(),
            account_id: None,
            account: None,
            payer: "social security".into(),
            min: Cents(1_300_00),
            max: Cents(1_750_00),
            day: 23,
            biweekly_anchor: None,
            window_days: 3,
            category_id: Some(income),
            category: None,
            start_month: None,
            end_month: None,
        })
        .unwrap();
    let apr = v.everyday_income("2026-04", "2026-11-09").unwrap();
    assert_eq!(apr.loose.len(), 1);
    let back = apr.loose[0].transaction_id;
    v.count_toward_income_stream(back, Some(id)).unwrap();
    // Matching again keeps it and still places the regular deposit.
    v.match_income_streams().unwrap();
    let apr = v.everyday_income("2026-04", "2026-11-09").unwrap();
    assert!(apr.loose.is_empty());
    assert_eq!(apr.streams[0].received, Some(Cents(1_317_00 + 1_815_00)));
    assert_eq!(apr.streams[0].extras.len(), 1);
    assert_eq!(apr.streams[0].months_placed, 1);
    v.count_toward_income_stream(back, None).unwrap();
    let apr = v.everyday_income("2026-04", "2026-11-09").unwrap();
    assert_eq!(apr.loose.len(), 1);
    assert_eq!(apr.streams[0].received, Some(Cents(1_317_00)));
}

#[test]
fn manually_counted_extras_stay_in_their_receipt_month() {
    for (date, day, due) in [
        ("2026-04-29", 1, "2026-05-01"),
        ("2026-05-02", 31, "2026-04-30"),
    ] {
        let (_d, mut v) = vault();
        let income = category(&v, "Income / Other income");
        let id = v
            .save_income_stream(IncomeStream {
                id: 0,
                name: "Pension".into(),
                account_id: None,
                account: None,
                payer: "Pension".into(),
                min: Cents(1_000_00),
                max: Cents(1_000_00),
                day,
                biweekly_anchor: None,
                window_days: 3,
                category_id: Some(income),
                category: None,
                start_month: None,
                end_month: None,
            })
            .unwrap();
        let deposits = batch(vec![
            txn("chk", "regular", date, 1_000_00, "Pension"),
            txn("chk", "extra", date, 800_00, "Back pay"),
        ]);
        v.import(&deposits).unwrap();
        let receipt_month = &date[..7];
        let scheduled_month = &due[..7];
        let report = |v: &Vault, month: &str| v.everyday_income(month, "2026-05-31").unwrap();
        let extra = report(&v, receipt_month).loose[0].transaction_id;
        let extra_budget_date = |v: &Vault| {
            v.transactions(&TransactionFilter::default())
                .unwrap()
                .rows
                .into_iter()
                .find(|r| r.id == extra)
                .unwrap()
                .budget_date
        };
        let check_months = |v: &Vault| {
            let receipt = report(v, receipt_month);
            let scheduled = report(v, scheduled_month);
            assert_eq!(receipt.received_total, Cents(800_00), "{date}");
            assert_eq!(receipt.streams[0].extras.len(), 1);
            assert_eq!(receipt.streams[0].extras[0].transaction_id, extra);
            assert_eq!(scheduled.received_total, Cents(1_000_00));
            assert!(scheduled.streams[0].extras.is_empty());
            assert_eq!(extra_budget_date(v), None);
        };
        v.count_toward_income_stream(extra, Some(id)).unwrap();
        check_months(&v);
        v.match_income_streams().unwrap();
        check_months(&v);
        v.import(&deposits).unwrap();
        check_months(&v);

        // A separate budget-day rule can still move the extra.
        let rule = v
            .save_rule(Rule {
                id: 0,
                priority: 1,
                field: "description".into(),
                pattern: "Back pay".into(),
                account_id: None,
                category_id: Some(income),
                merchant: None,
                month_day: Some(day),
            })
            .unwrap();
        assert_eq!(report(&v, scheduled_month).received_total, Cents(1_800_00));
        assert_eq!(extra_budget_date(&v).as_deref(), Some(due));
        v.delete_rule(rule).unwrap();
        check_months(&v);

        v.count_toward_income_stream(extra, None).unwrap();
        let receipt = report(&v, receipt_month);
        assert_eq!(receipt.received_total, Cents(0));
        assert_eq!(receipt.loose[0].transaction_id, extra);
        assert_eq!(extra_budget_date(&v), None);
    }
}

/// A new vault has no profile until the first-run answers are saved; a vault
/// with transactions says so, so its owner keeps every page; unknown feature
/// names are refused.
#[test]
fn profile_starts_empty_and_keeps_the_features_chosen() {
    let (_d, mut v) = vault();
    let status = v.profile().unwrap();
    assert_eq!(status.profile, None);
    assert!(!status.has_data);

    let mut profile = aureum_vault::Profile {
        retired: false,
        features: [("amazon".to_string(), false)].into_iter().collect(),
    };
    v.save_profile(&profile).unwrap();
    assert_eq!(v.profile().unwrap().profile, Some(profile.clone()));

    profile.features.insert("rocket".into(), true);
    assert!(v.save_profile(&profile).is_err());

    v.import(&batch(vec![txn(
        "chk",
        "1",
        "2026-10-01",
        -12_00,
        "COFFEE",
    )]))
    .unwrap();
    assert!(v.profile().unwrap().has_data);
}

/// Each guide step has a summary; the guide's changes (a rule, an expected
/// payment, a budget) apply together, are marked as the guide's, and none
/// apply when one can't be made.
#[test]
fn guide_summaries_and_changes() {
    let (_d, mut v) = vault();
    let mut rows = Vec::new();
    for (n, month) in ["08", "09", "10"].iter().enumerate() {
        rows.push(txn(
            "chk",
            &format!("p{n}"),
            &format!("2026-{month}-01"),
            900_00,
            "ACME PENSION 123456789",
        ));
        rows.push(txn(
            "chk",
            &format!("c{n}"),
            &format!("2026-{month}-12"),
            -45_00,
            "PELLWOOD MARKET 0042",
        ));
    }
    v.import(&batch(rows)).unwrap();
    for step in aureum_vault::GUIDE_STEPS {
        let s = v.guide_summary(step, "2026-11-12").unwrap();
        assert!(!s.text.contains("123456789"), "{step} leaks a long number");
    }
    let income = v.guide_summary("income", "2026-11-12").unwrap().text;
    assert!(income.contains("\"times\": 3"), "{income}");
    assert!(v.guide_summary("taxes", "2026-11-12").is_err());

    let changes: aureum_vault::ClaudeEdits = serde_json::from_value(serde_json::json!({
        "categories": [{"path": "Food / Bakery", "tier": null}],
        "rules": [{"pattern": "pellwood market", "category": "Food / Bakery", "merchant": "Pellwood Market"}],
        "expected_payments": [{"name": "Pension", "payer": "acme pension", "account": "Account chk",
            "min": "900.00", "max": "900.00", "day": 1, "window_days": 3,
            "category": "Income / Other income", "start_month": null, "end_month": null}],
        "budgets": [{"category": "Food / Bakery", "month": "2026-11", "amount": "50.00"}]
    }))
    .unwrap();
    let preview = v
        .preview_edits_by(&changes, aureum_vault::EditsBy::Guide)
        .unwrap();
    assert!(preview.problems.is_empty(), "{:?}", preview.problems);
    assert_eq!(preview.rules[0].places, 3);
    assert!(
        v.income_streams().unwrap().is_empty(),
        "a preview changes nothing"
    );

    v.apply_edits_by(&changes, aureum_vault::EditsBy::Guide)
        .unwrap();
    assert_eq!(v.income_streams().unwrap().len(), 1);
    assert!(
        v.rules()
            .unwrap()
            .iter()
            .any(|r| r.pattern == "pellwood market")
    );
    let bakery = v
        .transactions(&TransactionFilter {
            search: Some("pellwood".into()),
            ..Default::default()
        })
        .unwrap()
        .rows;
    assert!(
        bakery
            .iter()
            .all(|r| r.category.as_deref() == Some("Food / Bakery"))
    );
    assert_eq!(bakery.len(), 3);

    let bad: aureum_vault::ClaudeEdits = serde_json::from_value(serde_json::json!({
        "rules": [{"pattern": "x", "category": "Food / Bakery", "merchant": null}],
        "budgets": [{"category": "Nope", "month": "2026-11", "amount": "1.00"}]
    }))
    .unwrap();
    assert!(
        v.apply_edits_by(&bad, aureum_vault::EditsBy::Guide)
            .is_err()
    );
    assert!(!v.rules().unwrap().iter().any(|r| r.pattern == "x"));
}

#[test]
fn guide_history_uses_the_last_four_mask_characters() {
    let (_dir, mut v) = vault();
    let mut b = batch(vec![]);
    b.accounts[0].mask = Some("00é123".into());
    let mut short = account("short", AccountKind::Checking);
    short.mask = Some("猫12".into());
    b.accounts.push(short);
    v.import(&b).unwrap();

    let history = v.guide_summary("history", "2026-11-12").unwrap().text;
    assert!(
        history.contains(r#""shown_as": "Account chk (…é123)""#),
        "{history}"
    );
    assert!(
        history.contains(r#""shown_as": "Account short""#),
        "{history}"
    );
}

/// An account name that holds a full account number is masked in every
/// field the guide sees, not only in `shown_as`, and the guide's expected
/// payment finds the account by id.
#[test]
fn guide_summaries_mask_account_names() {
    let (_d, mut v) = vault();
    let mut rows = Vec::new();
    for (n, month) in ["08", "09", "10"].iter().enumerate() {
        rows.push(txn(
            "chk",
            &format!("p{n}"),
            &format!("2026-{month}-01"),
            900_00,
            "ACME PENSION",
        ));
    }
    let mut b = batch(rows);
    b.accounts[0].name = "Joint Checking 987654321".into();
    b.accounts[0].mask = Some("4321".into());
    v.import(&b).unwrap();
    let id = v.accounts().unwrap()[0].id;

    let changes: aureum_vault::ClaudeEdits = serde_json::from_value(serde_json::json!({
        "expected_payments": [{"name": "Pension 55667788", "payer": "acme pension 11223344",
            "account_id": id, "min": "900.00", "max": "900.00", "day": 1, "window_days": 3,
            "category": null, "start_month": null, "end_month": null}]
    }))
    .unwrap();
    let preview = v
        .preview_edits_by(&changes, aureum_vault::EditsBy::Guide)
        .unwrap();
    assert!(preview.problems.is_empty(), "{:?}", preview.problems);
    v.apply_edits_by(&changes, aureum_vault::EditsBy::Guide)
        .unwrap();
    assert_eq!(v.income_streams().unwrap()[0].account_id, Some(id));

    for step in aureum_vault::GUIDE_STEPS {
        let s = v.guide_summary(step, "2026-11-12").unwrap().text;
        for number in ["987654321", "55667788", "11223344"] {
            assert!(!s.contains(number), "{step} leaks {number}: {s}");
        }
    }
    let income = v.guide_summary("income", "2026-11-12").unwrap().text;
    assert!(
        income.contains(&format!("\"account_id\": {id}")),
        "{income}"
    );
    assert!(income.contains("Joint Checking #### (…4321)"), "{income}");

    let missing: aureum_vault::ClaudeEdits = serde_json::from_value(serde_json::json!({
        "expected_payments": [{"name": "Other", "payer": "", "account_id": id + 99,
            "min": "1.00", "max": "1.00", "day": 1}]
    }))
    .unwrap();
    let preview = v
        .preview_edits_by(&missing, aureum_vault::EditsBy::Guide)
        .unwrap();
    assert!(!preview.problems.is_empty());
}

/// A guide rule places only the uncategorized transactions it matches:
/// applying it does not rerun the other stored rules or move transactions
/// that already have a category, and the preview counts what it places.
#[test]
fn guide_rules_place_only_uncategorized_matches() {
    let (_d, mut v) = vault();
    let coffee = category(&v, "Food / Coffee");
    v.save_rule(Rule {
        id: 0,
        priority: 200,
        field: "description".into(),
        pattern: "cafe".into(),
        account_id: None,
        category_id: Some(coffee),
        merchant: None,
        month_day: None,
    })
    .unwrap();
    v.import(&batch(vec![
        txn("chk", "1", "2026-10-01", -12_00, "PELLWOOD MARKET 0042"),
        txn("chk", "2", "2026-10-02", -8_00, "PELLWOOD MARKET CAFE"),
        txn("chk", "3", "2026-10-03", -5_00, "QUILLAN 77"),
    ]))
    .unwrap();
    // A stored rule the owner hasn't run yet.
    v.save_rule(Rule {
        id: 0,
        priority: 1,
        field: "description".into(),
        pattern: "quillan".into(),
        account_id: None,
        category_id: Some(coffee),
        merchant: None,
        month_day: None,
    })
    .unwrap();

    let changes: aureum_vault::ClaudeEdits = serde_json::from_value(serde_json::json!({
        "categories": [{"path": "Food / Bakery", "tier": null}],
        "rules": [{"pattern": "pellwood market", "category": "Food / Bakery", "merchant": null}]
    }))
    .unwrap();
    let preview = v
        .preview_edits_by(&changes, aureum_vault::EditsBy::Guide)
        .unwrap();
    assert!(preview.problems.is_empty(), "{:?}", preview.problems);
    assert_eq!(preview.rules[0].places, 1);
    v.apply_edits_by(&changes, aureum_vault::EditsBy::Guide)
        .unwrap();

    let rows = v.transactions(&TransactionFilter::default()).unwrap().rows;
    let by = |d: &str| {
        rows.iter()
            .find(|r| r.description == d)
            .unwrap()
            .category
            .clone()
    };
    assert_eq!(by("PELLWOOD MARKET 0042").as_deref(), Some("Food / Bakery"));
    assert_eq!(
        by("PELLWOOD MARKET CAFE").as_deref(),
        Some("Food / Coffee"),
        "a row with a category stays as it was"
    );
    assert_eq!(by("QUILLAN 77"), None, "other stored rules don't run");
}
