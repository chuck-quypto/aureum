use aureum_core::{
    Cents,
    ingest::{Batch, finance, ofx},
    retirement::Bucket,
};
use aureum_vault::{AccountUpdate, TransactionUpdate, Vault};
use serde_json::{Value, json};

const DAY: &str = "2026-03-10";

fn vault() -> (tempfile::TempDir, Vault) {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), "synthetic passphrase").unwrap();
    (dir, vault)
}

fn statement(account: &str, symbol: &str, units: i64, price: i64, balances: &str) -> String {
    format!(
        "<INVSTMTRS><DTASOF>20260310</DTASOF>
         <INVACCTFROM><BROKERID>broker</BROKERID><ACCTID>{account}</ACCTID></INVACCTFROM>
         <INVPOSLIST><INVPOS><SECID><UNIQUEID>{symbol}</UNIQUEID></SECID><UNITS>{units}</UNITS>
         <UNITPRICE>{price}</UNITPRICE><MKTVAL>{}</MKTVAL></INVPOS></INVPOSLIST>
         {balances}</INVSTMTRS>",
        units * price
    )
}

fn ofx_batch(statements: &str) -> Batch {
    ofx::parse_ofx(&format!("<OFX>{statements}</OFX>"), None).unwrap()
}

const CASH: &str = "<INVBAL><AVAILCASH>26000</AVAILCASH></INVBAL>";

#[test]
fn deferring_ofx_cash_retracts_an_estimate_but_preserves_a_statement_balance() {
    let (dir, mut vault) = vault();
    let priced = ofx_batch(&statement("A", "STOCK", 250, 100, CASH));
    let ambiguous = ofx_batch(&statement("A", "FDRXX", 25_000, 1, CASH));
    vault.import(&priced).unwrap();
    let id = vault.accounts().unwrap()[0].id;
    assert_eq!(vault.investments().unwrap().total_value, Cents(5_100_000));
    vault.preview_import(&ambiguous).unwrap();
    assert_eq!(vault.account(id).unwrap().balance, Some(Cents(5_100_000)));
    vault.close().unwrap();
    let mut vault = Vault::open(dir.path(), "synthetic passphrase").unwrap();
    vault.import(&ambiguous).unwrap();
    assert_eq!(vault.account(id).unwrap().balance, None);
    assert_eq!(vault.investments().unwrap().total_value, Cents(2_500_000));

    let ledger = "<LEDGERBAL><BALAMT>27000</BALAMT><DTASOF>20260310</DTASOF></LEDGERBAL>";
    vault
        .import(&ofx_batch(&statement("A", "FDRXX", 25_000, 1, ledger)))
        .unwrap();
    vault.import(&priced).unwrap();
    vault.import(&ambiguous).unwrap();
    assert_eq!(vault.account(id).unwrap().balance, Some(Cents(2_700_000)));
    assert_eq!(vault.investments().unwrap().total_value, Cents(2_700_000));
}

#[test]
fn independent_ofx_statements_never_pool_disjoint_or_empty_portfolios() {
    let (_dir, mut vault) = vault();
    let seed = ofx_batch(&statement("A", "PRIOR", 3, 100, ""));
    vault.import(&seed).unwrap();
    let before = vault.investments().unwrap();
    let id = before.holdings[0].account_id;
    vault.link_source("ofx", "broker:B", id).unwrap();
    for alias in ["A", "B"] {
        let first = statement("A", "OLD", 100, 100, "");
        let second = statement(alias, "NEW", 100, 100, "");
        let empty = second.split_once("<INVPOS>").unwrap().0.to_owned()
            + second.split_once("</INVPOS>").unwrap().1;
        for statements in [
            format!("{first}{second}"),
            format!("{second}{first}"),
            format!("{first}{empty}"),
        ] {
            let summary = vault.import(&ofx_batch(&statements)).unwrap();
            assert!(
                summary.warnings.iter().any(|w| w.contains("conflicting")),
                "{alias}"
            );
            assert_eq!((summary.holdings, summary.balances), (0, 0));
            assert_eq!(vault.account(id).unwrap().balance, Some(Cents(30_000)));
            assert_eq!(vault.investments().unwrap(), before);
        }
        let ledger = "<LEDGERBAL><BALAMT>10000</BALAMT><DTASOF>20260310</DTASOF></LEDGERBAL>";
        for second in [
            statement(alias, "NEW", 100, 100, ledger),
            statement(alias, "OLD", 100, 100, &ledger.replace("10000", "11000")),
        ] {
            let first = statement("A", "OLD", 100, 100, ledger);
            let summary = vault
                .import(&ofx_batch(&format!("{first}{second}")))
                .unwrap();
            assert!(summary.warnings.iter().any(|w| w.contains("conflicting")));
            assert_eq!((summary.holdings, summary.balances), (0, 0));
            assert_eq!(vault.investments().unwrap(), before);
            assert_eq!(vault.account(id).unwrap().balance, Some(Cents(30_000)));
        }
    }
    for alias in ["A", "B"] {
        let one = statement("A", "SAME", 100, 100, CASH);
        let two = statement(alias, "SAME", 100, 100, CASH);
        let result = vault.import(&ofx_batch(&format!("{one}{two}"))).unwrap();
        assert_eq!((result.holdings, result.balances), (1, 1));
        assert_eq!(vault.investments().unwrap().total_value, Cents(3_600_000));
    }
}

fn finance_batch(document: Value) -> Batch {
    finance::parse_conversations(&[&document.to_string()], DAY).unwrap()
}

#[test]
fn a_finance_ira_reaches_the_traditional_bucket_in_every_import_order() {
    let (dir, mut vault) = vault();
    let profile = |id| {
        finance_batch(json!({"accounts":[
        {"account_id":id,"type":"investment","subtype":"ira","name":"Traditional IRA","current":1000}]}))
    };
    let holdings = |id| {
        finance_batch(json!({"holdings":[
        {"account_id":id,"symbol":"FUND","quantity":1,"value":1000}]}))
    };
    let transactions = |id| {
        finance_batch(json!({"transactions":[
        {"account_id":id,"id":"deposit","date":DAY,"amount":-1000}]}))
    };
    for (id, order) in [
        ("profile", [0, 1, 2]),
        ("transaction", [1, 2, 0]),
        ("holding", [2, 1, 0]),
    ] {
        let pages = [profile(id), transactions(id), holdings(id)];
        for i in order {
            vault.import(&pages[i]).unwrap();
        }
    }
    let generic = finance_batch(
        json!({"accounts":[{"account_id":"roster","type":"investment"}],
        "holdings":[{"account_id":"roster","symbol":"FUND","quantity":1,"value":1000}]}),
    );
    vault.import(&generic).unwrap();
    vault.import(&profile("roster")).unwrap();
    for id in ["keep-taxable", "keep-roth", "keep-kind"] {
        vault.import(&holdings(id)).unwrap();
    }
    vault.close().unwrap();
    let mut vault = Vault::open(dir.path(), "synthetic passphrase").unwrap();
    for (key, kind, tax) in [
        ("keep-taxable", None, "taxable"),
        ("keep-roth", None, "roth"),
        ("keep-kind", Some("brokerage"), "taxable"),
    ] {
        let id = vault
            .accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.sources.contains(&format!("finance:{key}")))
            .unwrap()
            .id;
        vault
            .update_account(
                id,
                AccountUpdate {
                    kind: kind.map(str::to_owned),
                    tax_treatment: Some(tax.into()),
                    ..Default::default()
                },
            )
            .unwrap();
        vault.import(&profile(key)).unwrap();
        let account = vault.account(id).unwrap();
        assert_eq!(account.kind, kind.unwrap_or("retirement"));
        assert_eq!(account.tax_treatment, tax);
    }
    let plan = vault.retirement_template().unwrap().plan;
    for key in ["profile", "transaction", "holding", "roster"] {
        let account = vault
            .accounts()
            .unwrap()
            .into_iter()
            .find(|a| a.sources.contains(&format!("finance:{key}")))
            .unwrap();
        assert_eq!(
            (account.kind.as_str(), account.tax_treatment.as_str()),
            ("retirement", "traditional")
        );
        assert_eq!(
            plan.accounts
                .iter()
                .find(|a| a.account_id == account.id)
                .unwrap()
                .bucket,
            Bucket::Traditional
        );
    }
}

#[test]
fn finance_resolves_currency_before_accepting_amounts_in_either_response_order() {
    let (_dir, mut vault) = vault();
    let seed = finance_batch(
        json!({"accounts":[{"account_id":"A","type":"investment","current":100}],
        "holdings":[{"account_id":"A","symbol":"PRIOR","value":100,"quantity":1}]}),
    );
    vault.import(&seed).unwrap();
    let before = vault.investments().unwrap();
    let profile = json!({"institutions":[{"accounts":[{"account_id":"A","type":"investment",
        "balances":{"iso_currency_code":"JPY"}}]}]})
    .to_string();
    let amounts = json!({"accounts":[{"account_id":"A","current":1000000}],
        "holdings":[{"account_id":"A","symbol":"JPY","value":1000000,"quantity":1}],
        "transactions":[{"account_id":"A","id":"yen","date":DAY,"amount":1000000},
                        {"account_id":"A","id":"dollars","date":DAY,"amount":2,"iso_currency_code":"usd"}]}).to_string();
    for documents in [
        [profile.as_str(), amounts.as_str()],
        [amounts.as_str(), profile.as_str()],
    ] {
        let batch = finance::parse_conversations(&documents, DAY).unwrap();
        assert!(batch.warnings.iter().any(|w| w.contains("USD")));
        assert_eq!(batch.transactions.len(), 1);
        assert_eq!(batch.transactions[0].source_txn_id, "dollars");
        let result = vault.import(&batch).unwrap();
        assert_eq!((result.holdings, result.balances), (0, 0));
        assert_eq!(vault.investments().unwrap(), before);
        assert_eq!(vault.accounts().unwrap()[0].balance, Some(Cents(10_000)));
    }
}

#[test]
fn finance_page_currency_and_unofficial_units_apply_to_balances_and_transactions() {
    let batch = finance_batch(json!([
        {"query_type":"balances","result":{"iso_currency_code":"EUR","items":[
            {"account_id":"A","type":"depository","current":50000},
            {"account_id":"B","type":"depository","balances":{"current":8,"iso_currency_code":"USD"}}]}},
        {"transactions":[{"account_id":"B","id":"points","date":DAY,"amount":2000,"unofficial_currency_code":"POINTS"}]},
        {"query_type":"investment_transactions","result":{"unofficial_currency_code":"BTC","items":[
            {"account_id":"C","id":"btc","date":DAY,"amount":1000}]}},
        {"iso_currency_code":"JPY","transactions":[{"account_id":"B","id":"yen","date":DAY,"amount":9000}]},
        {"accounts":[{"account_id":"D","type":"investment"}],"iso_currency_code":"JPY"},
        {"holdings":[{"account_id":"D","symbol":"JPY","quantity":1,"value":1000000}]}
    ]));
    assert!(batch.transactions.is_empty());
    assert!(batch.holdings.is_empty());
    assert_eq!(batch.balances.len(), 1);
    assert_eq!(
        (
            batch.balances[0].source_account_id.as_str(),
            batch.balances[0].balance
        ),
        ("B", Cents(800))
    );
}

#[test]
fn replaying_a_pending_alias_keeps_the_posted_distribution_and_its_receipt() {
    let (_dir, mut vault) = vault();
    let distribution = |account, date, amount, pending| {
        finance_batch(json!({
            "accounts":[{"account_id":account,"name":"Traditional IRA","type":"investment","subtype":"ira"}],
            "transactions":[{"account_id":account,"id":"dist","date":date,"amount":amount,"pending":pending}]
        }))
    };
    let pending = distribution("alias", DAY, 5_000, true);
    let posted = distribution("current", DAY, 5_000, false);
    let from = vault.import(&pending).unwrap().coverage[0].account_id;
    let into = vault.import(&posted).unwrap().coverage[0].account_id;
    vault
        .set_balance(into, "2025-12-31", Cents(10_000_000))
        .unwrap();
    let receipt = vault
        .transactions(&Default::default())
        .unwrap()
        .rows
        .into_iter()
        .find(|row| row.pending)
        .unwrap()
        .id;
    let transfer = vault
        .add_category("Distribution", None, "transfer")
        .unwrap();
    vault
        .update_transaction(
            receipt,
            TransactionUpdate {
                note: Some("Receipt".into()),
                category_id: Some(transfer),
                ..Default::default()
            },
        )
        .unwrap();
    vault.merge_accounts(from, into).unwrap();
    let before = vault.transactions(&Default::default()).unwrap();
    assert_eq!(before.total, 1);
    assert!(!before.rows[0].pending);
    let older_pending = distribution("alias", "2026-03-09", 4_900, true);
    assert_eq!(vault.import(&older_pending).unwrap().skipped, 1);
    let rows = vault.transactions(&Default::default()).unwrap().rows;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(
        (row.id, row.pending, row.date.as_str(), row.amount),
        (before.rows[0].id, false, DAY, Cents(-500_000))
    );
    assert_eq!(row.note.as_deref(), Some("Receipt"));
    assert_eq!(
        vault.rmd_tracker(2026, DAY).unwrap().accounts[0].taken,
        Cents(500_000)
    );
    // Both aliases can also reappear together with a correction to the posted amount.
    let mut together = older_pending;
    let correction = distribution("current", DAY, 5_100, false);
    together.accounts.extend(correction.accounts);
    together.transactions.extend(correction.transactions);
    vault.import(&together).unwrap();
    assert_eq!(
        vault.rmd_tracker(2026, DAY).unwrap().accounts[0].taken,
        Cents(510_000)
    );
}

fn transfer_excluding_query() -> Batch {
    let request = json!({"path":"/Finances/synthetic/query","args":{"queries":[
        {"query_type":"transactions","account_id":"A","include_transfers":false}]}});
    let reply = json!({"query_type":"transactions","result":{"items":[
        {"account_id":"A","id":"posted","date":DAY,"amount":1}
    ]}});
    finance_batch(json!({"messages":[
        {"id":"q","author":{"role":"assistant"},"recipient":"api_tool.call_tool",
         "content":{"text":request.to_string()}},
        {"author":{"role":"tool","name":"api_tool.call_tool"},"metadata":{"parent_id":"q"},
         "content":{"text":reply.to_string()}}
    ]}))
}

#[test]
fn a_transfer_correction_survives_duplicate_responses_and_a_sparse_reimport() {
    let (_dir, mut vault) = vault();
    let sparse = json!({"id":"payment","account_id":"A","date":DAY,"amount":25,"pending":true});
    let mut linked = sparse.clone();
    linked["is_linked_transfer"] = json!(true);
    let duplicates = finance_batch(json!([{"transactions":[sparse]},{"transactions":[linked]}]));
    assert_eq!(duplicates.transactions.len(), 1);
    vault.import(&duplicates).unwrap();
    let id = vault.transactions(&Default::default()).unwrap().rows[0].id;
    vault
        .update_transaction(
            id,
            TransactionUpdate {
                note: Some("Payment receipt".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let cleanup = transfer_excluding_query();
    assert_eq!(cleanup.transaction_windows.len(), 1);
    assert!(!cleanup.transaction_windows[0].includes_transfers);
    assert_eq!(vault.import(&cleanup).unwrap().pending_replaced, 0);
    vault
        .import(&finance_batch(json!({"transactions":[sparse]})))
        .unwrap();
    assert_eq!(vault.import(&cleanup).unwrap().pending_replaced, 0);
    let payment = vault
        .transactions(&Default::default())
        .unwrap()
        .rows
        .into_iter()
        .find(|row| row.id == id)
        .unwrap();
    assert!(payment.pending);
    assert_eq!(payment.note.as_deref(), Some("Payment receipt"));

    linked["is_linked_transfer"] = json!(false);
    vault
        .import(&finance_batch(json!({"transactions":[linked]})))
        .unwrap();
    assert_eq!(vault.import(&cleanup).unwrap().pending_replaced, 1);
}

#[test]
fn treasury_etfs_leave_separately_reported_cash_available() {
    let (_dir, mut vault) = vault();
    for symbol in ["SGOV", "BIL", "SHV", "USFR", "TFLO"] {
        let batch = ofx_batch(&statement("A", symbol, 1_000, 100, CASH));
        vault.import(&batch).unwrap();
        let view = vault.investments().unwrap();
        assert_eq!(view.total_value, Cents(12_600_000), "{symbol}");
        let cash = view.holdings.iter().find(|h| h.symbol == "Cash").unwrap();
        assert_eq!((cash.as_of.as_str(), cash.value), (DAY, Cents(2_600_000)));
    }
    let reserves = ofx_batch(&statement("B", "FDRXX", 25_000, 1, CASH));
    assert_eq!(vault.import(&reserves).unwrap().balances, 0);
    assert_eq!(vault.investments().unwrap().total_value, Cents(15_100_000));
}
