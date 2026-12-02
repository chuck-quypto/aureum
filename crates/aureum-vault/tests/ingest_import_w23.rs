use aureum_core::{
    Cents,
    ingest::{finance, ofx},
};
use aureum_vault::{NewAccount, TransactionUpdate, Vault};
use serde_json::{Value, json};

const AS_OF: &str = "2026-01-31";

fn vault() -> (tempfile::TempDir, Vault) {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(&dir.path().join("vault"), "synthetic passphrase").unwrap();
    (dir, vault)
}

fn import_finance(vault: &mut Vault, document: Value) -> aureum_vault::ImportSummary {
    let batch = finance::parse_conversations(&[&document.to_string()], AS_OF).unwrap();
    vault.import(&batch).unwrap()
}

fn finance_request(id: &str, query: Value) -> Value {
    let request = json!({"path":"/Finances/synthetic/query","args":{"queries":[query]}});
    json!({"id":id,"author":{"role":"assistant"},"recipient":"api_tool.call_tool",
           "content":{"text":request.to_string()}})
}

fn finance_reply(parent: &str, query_type: &str, result: Value) -> Value {
    let response = json!({"results":[{"index":0,"query_type":query_type,"result":result}]});
    json!({"author":{"role":"tool","name":"api_tool.call_tool"},"metadata":{"parent_id":parent},
           "content":{"text":response.to_string()}})
}

#[test]
fn finance_conversation_holdings_require_a_matched_first_request() {
    let (_dir, mut vault) = vault();
    let vt = json!({"account_id":"A","symbol":"VT","quantity":"1","value":"100.00"});
    let bnd = json!({"account_id":"A","symbol":"BND","quantity":"1","value":"80.00"});
    import_finance(&mut vault, json!({"holdings":[vt,bnd]}));
    let before = vault.investments().unwrap();
    assert_eq!(before.total_value, Cents(18_000));

    let query = json!({"query_type":"holdings","account_id":"A"});
    let last_page = finance_reply(
        "missing",
        "holdings",
        json!({"items":[bnd],"next_cursor":null}),
    );
    let summary = import_finance(&mut vault, json!({"messages":[last_page]}));
    assert_eq!(summary.holdings, 0);
    assert_eq!(vault.investments().unwrap(), before);

    let hypothetical =
        json!({"holdings":[{"account_id":"A","symbol":"BND","quantity":"1","value":"1.00"}]});
    let user_only = json!([{"role":"user","content":hypothetical}]).to_string();
    assert!(finance::parse_conversations(&[&user_only], AS_OF).is_err());
    let example = json!({"author":{"role":"user"},"content":{"parts":[hypothetical.to_string()]}});
    let unrelated = json!({"author":{"role":"tool","name":"some_other_tool"},
                           "metadata":{"parent_id":"unrelated"},
                           "content":{"text":hypothetical.to_string()}});
    let balances = finance_reply(
        "balance",
        "balances",
        json!({"items":[{"account_id":"B","type":"depository","current":180}]}),
    );
    let summary = import_finance(
        &mut vault,
        json!({"messages":[finance_request("balance",json!({"query_type":"balances"})),balances,example,
                           finance_request("unrelated", query.clone()), unrelated]}),
    );
    assert_eq!((summary.holdings, summary.balances), (0, 1));
    assert_eq!(vault.investments().unwrap(), before);

    let summary = import_finance(
        &mut vault,
        json!({"mapping":{
            "call-node":{"message":finance_request("first",query)},
            "tool-node":{"parent":"call-node","message":finance_reply("call-node","holdings",json!({"items":[bnd]}))}
        }}),
    );
    assert_eq!(summary.holdings, 1);
    assert_eq!(vault.investments().unwrap().total_value, Cents(8_000));
}

#[test]
fn finance_reconciles_pending_transfers_only_when_the_query_includes_them() {
    let (_dir, mut vault) = vault();
    import_finance(
        &mut vault,
        json!({"transactions":[
            {"account_id":"A","id":"pending","date":"2026-01-15","amount":"20.00","pending":true,
             "name":"Payment","personal_finance_category":{"detailed":"TRANSFER_OUT_ACCOUNT_TRANSFER"}},
            {"account_id":"A","id":"ordinary","date":"2026-01-16","amount":"5.00","pending":true,"name":"Purchase"}
        ]}),
    );
    let pending = vault
        .transactions(&Default::default())
        .unwrap()
        .rows
        .into_iter()
        .find(|row| row.description == "Payment")
        .unwrap();
    vault
        .update_transaction(
            pending.id,
            TransactionUpdate {
                note: Some("Owner annotation".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let items = json!({"items":[
        {"account_id":"A","id":"first","date":"2026-01-01","amount":"1.00"},
        {"account_id":"A","id":"last","date":"2026-01-31","amount":"1.00"}
    ]});
    let mut query = json!({"query_type":"transactions","account_id":"A"});
    let document = |query: &Value| {
        json!({"messages":[
            finance_request("query", query.clone()), finance_reply("query", "transactions", items.clone())
        ]})
    };
    assert_eq!(
        import_finance(&mut vault, document(&query)).pending_replaced,
        1
    );
    let rows = vault.transactions(&Default::default()).unwrap().rows;
    assert!(rows.iter().any(|row| row.id == pending.id
        && row.pending
        && row.note.as_deref() == Some("Owner annotation")));
    assert!(rows.iter().all(|row| row.description != "Purchase"));

    query["include_transfers"] = json!(false);
    assert_eq!(
        import_finance(&mut vault, document(&query)).pending_replaced,
        0
    );
    query["include_transfers"] = json!(true);
    assert_eq!(
        import_finance(&mut vault, document(&query)).pending_replaced,
        1
    );
    assert!(
        vault
            .transactions(&Default::default())
            .unwrap()
            .rows
            .iter()
            .all(|row| !row.pending)
    );
}

#[test]
fn partial_finance_results_use_the_linked_accounts_kind() {
    let (_dir, mut vault) = vault();
    import_finance(
        &mut vault,
        json!({
            "accounts":[
                {"account_id":"ira","name":"IRA","type":"investment","subtype":"ira"},
                {"account_id":"card","name":"Card","type":"credit","current":20}
            ],
            "holdings":[{"account_id":"ira","symbol":"VT","quantity":"1","value":"100.00"}]
        }),
    );
    let accounts = vault.accounts().unwrap();
    let ira = accounts
        .iter()
        .find(|account| account.kind == "retirement")
        .unwrap();
    let card = accounts
        .iter()
        .find(|account| account.kind == "credit_card")
        .unwrap();
    assert_eq!(card.balance, Some(Cents(-2_000)));
    assert_eq!(vault.investments().unwrap().total_value, Cents(10_000));

    let summary = import_finance(
        &mut vault,
        json!({"messages":[
            finance_request("ira", json!({"query_type":"holdings","account_id":"ira"})),
            finance_reply("ira", "holdings", json!({"as_of":"2026-02-01","items":[]})),
            finance_request("card", json!({"query_type":"balances","account_id":"card"})),
            finance_reply("card", "balances", json!({"items":[{"account_id":"card","current":5000}]}))
        ]}),
    );
    assert!(summary.new_accounts.is_empty());
    assert!(vault.investments().unwrap().holdings.is_empty());
    assert_eq!(vault.account(ira.id).unwrap().balance, Some(Cents::ZERO));
    assert_eq!(
        vault.account(card.id).unwrap().balance,
        Some(Cents(-500_000))
    );
}

fn investment_statement(account: &str, positions: &str, details: &str) -> String {
    format!(
        r#"<INVSTMTRS><CURDEF>USD</CURDEF><DTASOF>20260131</DTASOF>
        <INVACCTFROM><BROKERID>broker</BROKERID><ACCTID>{account}</ACCTID></INVACCTFROM>
        <INVPOSLIST>{positions}</INVPOSLIST>{details}</INVSTMTRS>"#
    )
}

fn position(id: &str, price: &str, value: &str, details: &str) -> String {
    format!(
        r#"<INVPOS><SECID><UNIQUEID>{id}</UNIQUEID></SECID>
        <UNITS>1</UNITS><UNITPRICE>{price}</UNITPRICE><MKTVAL>{value}</MKTVAL>{details}</INVPOS>"#
    )
}

fn security(id: &str, ticker: &str, name: &str) -> String {
    format!(
        r#"<SECINFO><SECID><UNIQUEID>{id}</UNIQUEID></SECID>
        <TICKER>{ticker}</TICKER><SECNAME>{name}</SECNAME></SECINFO>"#
    )
}

#[test]
fn ambiguous_mapped_ofx_positions_preserve_their_previous_balance() {
    let (_dir, mut vault) = vault();
    let security = security("one", "VTI", "Total Market ETF");
    let cash = "<INVBAL><AVAILCASH>0.00</AVAILCASH></INVBAL>";
    let statement =
        |account, amount| investment_statement(account, &position("one", "250", amount, ""), cash);
    let seed = format!("<OFX>{}{security}</OFX>", statement("first", "1500.00"));
    vault.import(&ofx::parse_ofx(&seed, None).unwrap()).unwrap();
    let account = vault.accounts().unwrap().pop().unwrap();
    let before = vault.investments().unwrap();
    assert_eq!(account.balance, Some(Cents(150_000)));
    vault
        .link_source("ofx", "broker:second", account.id)
        .unwrap();

    let combined = format!(
        "<OFX>{}{}{security}</OFX>",
        statement("first", "1000.00"),
        statement("second", "500.00")
    );
    let batch = ofx::parse_ofx(&combined, None).unwrap();
    let result = vault.import(&batch).unwrap();
    assert_eq!((result.holdings, result.balances), (0, 0));
    assert_eq!(vault.investments().unwrap(), before);
    assert_eq!(
        vault.account(account.id).unwrap().balance,
        Some(Cents(150_000))
    );
}

#[test]
fn ofx_defers_foreign_amounts_and_accepts_amounts_already_converted_to_usd() {
    let (_dir, mut vault) = vault();
    let security = security("one", "TEST", "Synthetic ETF");
    let jpy = "<CURRENCY><CURRATE>0.0065</CURRATE><CURSYM>JPY</CURSYM></CURRENCY>";
    let original = jpy.replace("CURRENCY", "ORIGCURRENCY");
    let statement = |value, details, activity| {
        let statement =
            investment_statement("first", &position("one", "1", value, details), activity);
        format!("<OFX>{statement}{security}</OFX>")
    };
    let seed = statement("1000.00", "", "");
    vault.import(&ofx::parse_ofx(&seed, None).unwrap()).unwrap();
    let account = vault.accounts().unwrap().pop().unwrap();
    let before = vault.investments().unwrap();

    let txn = |id, amount, currency| {
        format!(
            "<INVBANKTRAN><STMTTRN><DTPOSTED>20260131</DTPOSTED><FITID>{id}</FITID>
            <TRNAMT>{amount}</TRNAMT>{currency}</STMTTRN></INVBANKTRAN>"
        )
    };
    let activity = format!(
        "<INVTRANLIST>{}{}</INVTRANLIST><INVBAL><AVAILCASH>0</AVAILCASH></INVBAL>",
        txn("unconverted", "-1000000", jpy),
        txn("converted", "-6500", &original)
    );
    let foreign = statement("1000000", jpy, &activity);
    let result = vault
        .import(&ofx::parse_ofx(&foreign, None).unwrap())
        .unwrap();
    assert_eq!((result.added, result.holdings, result.balances), (1, 0, 0));
    assert!(
        result
            .warnings
            .iter()
            .any(|w| w.contains("foreign-currency position")
                && w.contains("foreign-currency transaction"))
    );
    assert_eq!(vault.investments().unwrap(), before);
    assert_eq!(
        vault.account(account.id).unwrap().balance,
        Some(Cents(100_000))
    );
    assert_eq!(
        vault.transactions(&Default::default()).unwrap().rows[0].amount,
        Cents(-650_000)
    );

    let converted = statement("6500.00", &original, "");
    vault
        .import(&ofx::parse_ofx(&converted, None).unwrap())
        .unwrap();
    assert_eq!(
        vault.account(account.id).unwrap().balance,
        Some(Cents(650_000))
    );
}

#[test]
fn ofx_preserves_money_market_positions_when_available_cash_may_include_them() {
    let (_dir, mut vault) = vault();
    let cash = "<INVBAL><AVAILCASH>25000.00</AVAILCASH></INVBAL>";
    let core = investment_statement("core", &position("core", "1", "25000", ""), cash);
    let info = security("core", "SPAXX", "Fidelity Government Money Market Fund");
    let batch = ofx::parse_ofx(&format!("<OFX>{core}{info}</OFX>"), None).unwrap();
    let summary = vault.import(&batch).unwrap();
    assert_eq!((summary.holdings, summary.balances), (1, 0));
    assert!(summary.warnings.iter().any(|w| w.contains("overlap")));
    assert_eq!(vault.accounts().unwrap()[0].balance, None);
    let holdings = vault.investments().unwrap();
    assert_eq!(holdings.total_value, Cents(2_500_000));
    assert_eq!(holdings.holdings[0].symbol, "SPAXX");

    let ledger =
        format!("<LEDGERBAL><BALAMT>30000.00</BALAMT><DTASOF>20260131</DTASOF></LEDGERBAL>{cash}");
    let independent =
        investment_statement("separate", &position("separate", "1", "5000", ""), &ledger);
    let info = security("separate", "OTHERXX", "Separately held money market fund");
    let batch = ofx::parse_ofx(&format!("<OFX>{independent}{info}</OFX>"), None).unwrap();
    let summary = vault.import(&batch).unwrap();
    assert_eq!((summary.holdings, summary.balances), (1, 1));
    let value = vault.investments().unwrap();
    assert_eq!(value.total_value, Cents(5_500_000));
    assert!(
        value
            .holdings
            .iter()
            .any(|h| h.symbol == "OTHERXX" && h.value == Cents(500_000))
    );
    assert!(
        value
            .holdings
            .iter()
            .any(|h| h.symbol == "Cash" && h.value == Cents(2_500_000))
    );
}

#[test]
fn ofx_truncation_before_the_security_list_preserves_the_ticker_and_basis() {
    const FULL: &str = include_str!("../../aureum-core/tests/fixtures/brokerage-statement.xml");
    let (_dir, mut vault) = vault();
    vault.import(&ofx::parse_ofx(FULL, None).unwrap()).unwrap();
    let account = vault.accounts().unwrap().pop().unwrap();
    vault
        .set_cost_basis(account.id, "VTI", "10.12345679", Cents(200_000))
        .unwrap();
    let before = vault.investments().unwrap();
    assert!(
        before
            .holdings
            .iter()
            .any(|h| h.symbol == "VTI" && h.cost_basis == Some(Cents(200_000)))
    );
    let (truncated, _) = FULL.split_once("</INVSTMTRS>").unwrap();
    let batch = ofx::parse_ofx(&format!("{truncated}</INVSTMTRS>"), None).unwrap();
    assert_eq!(vault.import(&batch).unwrap().holdings, 0);
    assert_eq!(vault.investments().unwrap(), before);
    assert_eq!(vault.account(account.id).unwrap().balance, account.balance);
}

#[test]
fn ofx_numeric_card_references_are_scoped_to_the_issuer() {
    const REFERENCE: &str = "4111000011119999";
    let (_dir, mut vault) = vault();
    let legacy_account = |vault: &mut Vault, name: &str, issuer: Option<&str>, reference: &str| {
        let id = vault
            .add_account(NewAccount {
                name: name.into(),
                kind: "credit_card".into(),
                institution: issuer.map(str::to_owned),
                tax_treatment: None,
            })
            .unwrap();
        vault.link_source("ofx", reference, id).unwrap();
        id
    };
    let first = legacy_account(&mut vault, "First card", Some("Issuer A"), REFERENCE);
    let card = |issuer, fid, reference, amount, name| {
        ofx::parse_ofx(&format!(
        "<OFX><SIGNONMSGSRSV1><SONRS><FI><ORG>{issuer}</ORG><FID>{fid}</FID></FI></SONRS></SIGNONMSGSRSV1>
         <CCSTMTRS><CCACCTFROM><ACCTID>{reference}</ACCTID></CCACCTFROM>
         <BANKTRANLIST><STMTTRN><DTPOSTED>20260131</DTPOSTED><FITID>same</FITID>
         <TRNAMT>{amount}</TRNAMT><NAME>{name}</NAME></STMTTRN></BANKTRANLIST></CCSTMTRS></OFX>"
    ), None).unwrap()
    };
    let a = card("Issuer A", "01", REFERENCE, "-20.00", "A payee");
    let b = card("Issuer B", "02", REFERENCE, "-45.00", "B payee");
    assert_ne!(
        a.accounts[0].source_account_id,
        b.accounts[0].source_account_id
    );
    assert!(vault.import(&a).unwrap().new_accounts.is_empty());
    assert_eq!(vault.import(&b).unwrap().new_accounts.len(), 1);
    let rows = vault.transactions(&Default::default()).unwrap().rows;
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|row| row.account_id == first
        && row.description == "A payee"
        && row.amount == Cents(-2_000)));
    assert!(rows.iter().any(|row| row.account_id != first
        && row.description == "B payee"
        && row.amount == Cents(-4_500)));

    let unscoped = "4111000011111234";
    let unknown = legacy_account(&mut vault, "Unlabeled card", None, unscoped);
    let ambiguous = card(
        "Issuer A",
        "01",
        unscoped,
        "-15.00",
        "Owner confirmed payee",
    );
    assert!(
        vault
            .preview_import(&ambiguous)
            .unwrap_err()
            .to_string()
            .contains("Choose")
    );
    assert_eq!(
        vault
            .import_ofx_card(&ambiguous, unknown, true)
            .unwrap()
            .added,
        1
    );
}
