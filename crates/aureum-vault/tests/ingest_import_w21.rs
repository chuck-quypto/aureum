use aureum_core::{
    Cents,
    ingest::{finance, ofx, simplefin},
};
use aureum_vault::{NewAccount, TransactionFilter, TransactionUpdate, Vault};
use serde_json::{Value, json};

const STATEMENT: &str = include_str!("../../aureum-core/tests/fixtures/brokerage-statement.xml");

fn vault() -> (tempfile::TempDir, Vault) {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(&dir.path().join("vault"), "synthetic passphrase").unwrap();
    (dir, vault)
}

#[test]
fn unfinished_ofx_positions_preserve_the_dated_portfolio() {
    let (_dir, mut vault) = vault();
    vault
        .import(&ofx::parse_ofx(STATEMENT, None).unwrap())
        .unwrap();
    let before = vault.investments().unwrap();
    assert_eq!(before.holdings.len(), 2);

    let (header, positions) = STATEMENT.split_once("<INVPOSLIST>").unwrap();
    let (first, _) = positions.split_once("<POSMF>").unwrap();
    for tail in [
        "",
        first,
        "</INVPOSLIST>",
        "</INVSTMTRS></INVSTMTTRNRS></INVSTMTMSGSRSV1></OFX>",
    ] {
        let partial = format!("{header}<INVPOSLIST>{tail}");
        let imported = vault
            .import(&ofx::parse_ofx(&partial, None).unwrap())
            .unwrap();
        assert_eq!(imported.holdings, 0);
        assert_eq!(vault.investments().unwrap(), before);
    }
}

#[test]
fn ofx_combines_subaccounts_and_defers_a_shared_ticker_for_different_securities() {
    let (_dir, mut vault) = vault();
    let first = "<POSSTOCK><INVPOS><SECID><UNIQUEID>922908769<UNIQUEIDTYPE>CUSIP</SECID>\
                 <HELDINACCT>CASH<UNITS>4.00000001<UNITPRICE>250<MKTVAL>1000</INVPOS></POSSTOCK>";
    let second = first
        .replace("CASH", "MARGIN")
        .replace("4.00000001", "2.00000002")
        .replace("1000", "500");
    let securities = "<STOCKINFO><SECINFO><SECID><UNIQUEID>922908769<UNIQUEIDTYPE>CUSIP</SECID>\
                      <TICKER>VTI</SECINFO></STOCKINFO>";
    let statement = |positions: &str, securities: &str| {
        format!(
            "<OFX><INVSTMTRS><DTASOF>20260131<INVACCTFROM><BROKERID>broker<ACCTID>acct</INVACCTFROM>\
         <INVPOSLIST>{positions}</INVPOSLIST></INVSTMTRS><SECLIST>{securities}</SECLIST></OFX>"
        )
    };
    let batch = ofx::parse_ofx(&statement(&format!("{first}{second}"), securities), None).unwrap();
    assert_eq!(vault.import(&batch).unwrap().holdings, 1);
    let position = &vault.investments().unwrap().holdings[0];
    assert_eq!(position.quantity, "6.00000003");
    assert_eq!(position.value, Cents(150_000));
    let id = position.account_id;
    assert_eq!(vault.account(id).unwrap().balance, Some(Cents(150_000)));
    vault
        .set_cost_basis(id, "VTI", "6.00000003", Cents(131_200))
        .unwrap();
    let before = vault.investments().unwrap();

    let other = "928281844";
    let ambiguous = statement(
        &format!("{first}{}", second.replace("922908769", other)),
        &format!("{securities}{}", securities.replace("922908769", other)),
    );
    let summary = vault
        .import(&ofx::parse_ofx(&ambiguous, None).unwrap())
        .unwrap();
    assert_eq!(summary.holdings, 0);
    assert_eq!(vault.investments().unwrap(), before);
    assert_eq!(vault.account(id).unwrap().balance, Some(Cents(150_000)));
}

#[test]
fn ofx_values_cash_and_counts_an_identified_sweep_once() {
    let (_dir, mut vault) = vault();
    let (header, rest) = STATEMENT.split_once("<INVPOSLIST>").unwrap();
    let (positions, footer) = rest.split_once("</INVPOSLIST>").unwrap();
    let cash = "<INVBAL><AVAILCASH>25000.00</AVAILCASH><MARGINBALANCE>0.00</MARGINBALANCE>\
                <SHORTBALANCE>0.00</SHORTBALANCE></INVBAL>";
    let statement = |positions: &str, footer: &str| {
        format!("{header}<INVPOSLIST>{positions}</INVPOSLIST>{cash}{footer}")
    };
    let import = |vault: &mut Vault, text: &str| {
        vault.import(&ofx::parse_ofx(text, None).unwrap()).unwrap();
        vault.accounts().unwrap()[0].balance
    };

    assert_eq!(
        import(&mut vault, &statement("", footer)),
        Some(Cents(2_500_000))
    );
    let cash_only = vault.investments().unwrap();
    assert_eq!(cash_only.total_value, Cents(2_500_000));
    assert_eq!(cash_only.holdings.len(), 1);
    assert_eq!(cash_only.holdings[0].symbol, "Cash");
    assert_eq!(
        import(&mut vault, &statement(positions, footer)),
        Some(Cents(2_753_698))
    );

    let sweep_info = "<MFINFO><SECINFO><SECID><UNIQUEID>000000000</UNIQUEID><UNIQUEIDTYPE>CUSIP</UNIQUEIDTYPE></SECID>\
                      <SECNAME>Broker Cash Sweep</SECNAME><TICKER>SWP</TICKER></SECINFO></MFINFO>";
    let sweep_footer = footer.replace("</SECLIST>", &format!("{sweep_info}</SECLIST>"));
    assert_eq!(
        import(&mut vault, &statement(positions, &sweep_footer)),
        Some(Cents(2_753_198))
    );
}

#[test]
fn simplefin_an_omitted_history_preserves_an_annotated_pending_row() {
    let (_dir, mut vault) = vault();
    let parse = |body: serde_json::Value| {
        simplefin::parse_account_response(&body.to_string(), "2026-01-31").unwrap()
    };
    vault
        .import_simplefin(&parse(json!({"accounts":[{"id":"A","transactions":[
            {"id":"pending","posted":0,"transacted_at":1769817600,"amount":"-20.00"}
        ]}]})))
        .unwrap();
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
                note: Some("Keep the receipt".into()),
                ..Default::default()
            },
        )
        .unwrap();
    vault.link_source("simplefin", "B", row.account_id).unwrap();

    let mut body = json!({"accounts":[{"id":"A","balance":"42.00","balance-date":1769817600},
        {"id":"B","transactions":[{"id":"before","posted":1769731200,"amount":"-4.00"},
                                  {"id":"after","posted":1769904000,"amount":"-5.00"}]}]});
    let summary = vault.import_simplefin(&parse(body.clone())).unwrap();
    assert_eq!(
        (summary.added, summary.balances, summary.pending_replaced),
        (2, 1, 0)
    );
    assert!(
        vault
            .transactions(&TransactionFilter::default())
            .unwrap()
            .rows
            .iter()
            .any(|t| t.id == row.id && t.pending && t.note.as_deref() == Some("Keep the receipt"))
    );

    body["accounts"][0]["transactions"] = json!([]);
    assert_eq!(
        vault
            .import_simplefin(&parse(body))
            .unwrap()
            .pending_replaced,
        1
    );
}

fn finance_batch(document: Value) -> aureum_core::ingest::Batch {
    finance::parse_conversations(&[&document.to_string()], "2026-02-10").unwrap()
}

fn finance_exchange(index: usize, query: Value, reply: Value) -> [Value; 2] {
    let request = json!({"path":"/Finances/synthetic/query", "args":{"queries":[query]}});
    let call = format!("call-{index}");
    [
        json!({"id":call,"author":{"role":"assistant"},"recipient":"api_tool.call_tool",
               "content":{"text":request.to_string()}}),
        json!({"id":format!("reply-{index}"),"author":{"role":"tool"},"metadata":{"parent_id":call},
               "content":{"text":reply.to_string()}}),
    ]
}

fn finance_result(kind: &str, result: Value) -> Value {
    json!({"results":[{"index":0,"query_type":kind,"is_error":false,"result":result}]})
}

#[test]
fn finance_holdings_require_a_successful_continuation_of_the_same_observation() {
    let (_dir, mut vault) = vault();
    let vt = json!({"account_id":"A","symbol":"VT","quantity":"1","value":"100.00","cost_basis":"70.00"});
    let bnd = json!({"account_id":"A","symbol":"BND","quantity":"1","value":"80.00"});
    vault
        .import(&finance_batch(
            json!({"as_of":"2026-01-31","holdings":[vt,bnd]}),
        ))
        .unwrap();
    let before = vault.investments().unwrap();
    let mut updated = bnd.clone();
    updated["value"] = "60.00".into();
    let query = |account: &str, cursor: Option<&str>| json!({"query_type":"holdings","account_id":{"op":"in","val":[account]},"cursor":cursor});
    let base = finance_exchange(
        0,
        query("A", None),
        finance_result(
            "holdings",
            json!({"as_of":"2026-01-31","items":[vt],"next_cursor":"more","has_more":true}),
        ),
    );
    let import = |vault: &mut Vault, account: &str, reply: Value| {
        let continuation = finance_exchange(1, query(account, Some("more")), reply);
        let document = json!({"messages":[base[0],base[1],continuation[0],continuation[1]]});
        vault.import(&finance_batch(document)).unwrap()
    };
    let err = json!({"results":[{"index":0,"query_type":"holdings","is_error":true,"error":"unavailable"}]});
    assert_eq!(import(&mut vault, "A", err).holdings, 0);
    assert_eq!(vault.investments().unwrap(), before);
    let other_date = finance_result("holdings", json!({"as_of":"2026-02-01","items":[updated]}));
    assert_eq!(import(&mut vault, "A", other_date).holdings, 0);
    assert_eq!(vault.investments().unwrap(), before);
    let mut wrong_account = updated.clone();
    wrong_account["account_id"] = "B".into();
    let different = finance_result(
        "holdings",
        json!({"as_of":"2026-01-31","items":[wrong_account]}),
    );
    assert_eq!(import(&mut vault, "B", different).holdings, 0);
    assert_eq!(vault.investments().unwrap(), before);

    let good = finance_result(
        "holdings",
        json!({"items":[updated],"next_cursor":null,"has_more":false}),
    );
    assert_eq!(import(&mut vault, "A", good).holdings, 2);
    let after = vault.investments().unwrap();
    assert_eq!(after.total_value, Cents(16_000));
    assert!(after.holdings.iter().all(|h| h.as_of == "2026-01-31"));
}

#[test]
fn finance_a_complete_empty_roster_clears_only_the_covered_investment_account() {
    let (_dir, mut vault) = vault();
    vault
        .import(&finance_batch(json!({"as_of":"2026-01-31","holdings":[
            {"account_id":"A","symbol":"VT","quantity":"1","value":"100.00"},
            {"account_id":"B","symbol":"BND","quantity":"1","value":"80.00"}
        ]})))
        .unwrap();
    let before = vault.investments().unwrap();
    vault
        .import(&finance_batch(json!({"as_of":"2026-02-05","holdings":[]})))
        .unwrap();
    assert_eq!(vault.investments().unwrap(), before);
    let mut result = json!({"as_of":"2026-02-05","holdings":[],"accounts":[
        {"account_id":"A","type":"investment","subtype":"ira","balances":{"current":"0.00","as_of":"2026-02-05"}}
    ],"next_cursor":"more"});
    vault.import(&finance_batch(result.clone())).unwrap();
    assert_eq!(vault.investments().unwrap().holdings, before.holdings);

    result["next_cursor"] = Value::Null;
    result["filters"] = json!({"symbol":"VT"});
    vault.import(&finance_batch(result.clone())).unwrap();
    assert_eq!(vault.investments().unwrap().holdings, before.holdings);
    result.as_object_mut().unwrap().remove("filters");
    vault.import(&finance_batch(result)).unwrap();
    let after = vault.investments().unwrap();
    assert_eq!(after.holdings.len(), 1);
    assert_eq!(after.holdings[0].symbol, "BND");
    assert_eq!(after.total_value, Cents(8_000));
}

#[test]
fn finance_only_reconciles_pending_rows_inside_one_complete_unfiltered_window() {
    let (_dir, mut vault) = vault();
    let row = |id: &str, date: &str| json!({"account_id":"A","id":id,"date":date,"amount":"20.00"});
    let mut pending = row("pending", "2026-01-15");
    pending["pending"] = json!(true);
    vault
        .import(&finance_batch(json!({"transactions":[pending]})))
        .unwrap();
    let payment = vault
        .transactions(&TransactionFilter::default())
        .unwrap()
        .rows
        .pop()
        .unwrap();
    vault
        .update_transaction(
            payment.id,
            TransactionUpdate {
                note: Some("Owner annotation".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let before = row("before", "2026-01-01");
    let after = row("after", "2026-01-31");
    let query = json!({"query_type":"transactions","account_id":{"op":"in","val":["A"]},"date":{"op":"between","val":["2026-01-01","2026-01-31"]},"limit":100});
    let page = |query, items, next| {
        finance_exchange(
            0,
            query,
            finance_result("transactions", json!({"items":items,"next_cursor":next})),
        )
    };
    let import = |vault: &mut Vault, messages: Vec<Value>| {
        vault
            .import(&finance_batch(json!({"messages":messages})))
            .unwrap()
    };
    let unfinished = page(query.clone(), json!([before, after]), json!("more"));
    let summary = import(&mut vault, unfinished.into());
    assert_eq!((summary.added, summary.pending_replaced), (2, 0));

    let mut filtered = query.clone();
    filtered["merchant_name"] = json!({"op":"eq","val":"One store"});
    assert_eq!(
        import(
            &mut vault,
            page(filtered, json!([before, after]), Value::Null).into()
        )
        .pending_replaced,
        0
    );
    let disjoint = json!([{"messages":page(query.clone(),json!([before]),Value::Null)},
                         {"messages":page(query.clone(),json!([after]),Value::Null)}]);
    assert_eq!(
        vault
            .import(&finance_batch(disjoint))
            .unwrap()
            .pending_replaced,
        0
    );
    assert!(
        vault
            .transactions(&TransactionFilter::default())
            .unwrap()
            .rows
            .iter()
            .any(|t| t.id == payment.id
                && t.pending
                && t.note.as_deref() == Some("Owner annotation"))
    );

    let mut next_query = query.clone();
    next_query["cursor"] = "more".into();
    let finished = finance_exchange(
        1,
        next_query,
        finance_result("transactions", json!({"items":[after],"next_cursor":null})),
    );
    let first = page(query, json!([before]), json!("more"));
    let summary = import(&mut vault, first.into_iter().chain(finished).collect());
    assert_eq!(summary.pending_replaced, 1);
    assert_eq!(
        vault
            .transactions(&TransactionFilter::default())
            .unwrap()
            .rows
            .len(),
        2
    );
}

#[test]
fn ofx_masked_cards_keep_issuers_apart_and_ask_when_the_issuer_is_unknown() {
    let (_dir, mut vault) = vault();
    let legacy = vault
        .add_account(NewAccount {
            name: "First card".into(),
            kind: "credit_card".into(),
            institution: Some("Issuer A".into()),
            tax_treatment: None,
        })
        .unwrap();
    vault.link_source("ofx", "XXXX1234", legacy).unwrap();

    let card = |issuer: &str, amount: &str, payee: &str| {
        ofx::parse_ofx(&format!("<OFX>{issuer}<CCSTMTRS><CCACCTFROM><ACCTID>XXXX1234</CCACCTFROM>\
            <BANKTRANLIST><STMTTRN><DTPOSTED>20260131<TRNAMT>{amount}<FITID>same<NAME>{payee}</STMTTRN></BANKTRANLIST>\
            <LEDGERBAL><BALAMT>{amount}<DTASOF>20260131</LEDGERBAL></CCSTMTRS></OFX>"), None).unwrap()
    };
    let first = card(
        "<SIGNONMSGSRSV1><SONRS><FI><ORG>Issuer A<FID>1</FI></SONRS></SIGNONMSGSRSV1>",
        "-20.00",
        "A payee",
    );
    let second = card(
        "<SIGNONMSGSRSV1><SONRS><FI><ORG>Issuer B<FID>2</FI></SONRS></SIGNONMSGSRSV1>",
        "-45.00",
        "B payee",
    );
    assert_ne!(
        first.accounts[0].source_account_id,
        second.accounts[0].source_account_id
    );
    assert!(vault.import(&first).unwrap().new_accounts.is_empty());
    assert_eq!(vault.import(&second).unwrap().new_accounts.len(), 1);
    let rows = vault
        .transactions(&TransactionFilter::default())
        .unwrap()
        .rows;
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .any(|r| r.account_id == legacy && r.description == "A payee")
    );
    assert!(
        rows.iter()
            .any(|r| r.account_id != legacy && r.description == "B payee")
    );
    assert_eq!(vault.account(legacy).unwrap().balance, Some(Cents(-2_000)));

    let same_label = card(
        "<SIGNONMSGSRSV1><SONRS><FI><ORG>Issuer A<FID>3</FI></SONRS></SIGNONMSGSRSV1>",
        "-90.00",
        "Another issuer with the same label",
    );
    assert!(vault.import(&same_label).is_err());
    assert_eq!(vault.account(legacy).unwrap().balance, Some(Cents(-2_000)));

    let unknown = card("", "-30.00", "Confirmed A payee");
    assert!(
        vault
            .preview_import(&unknown)
            .unwrap_err()
            .to_string()
            .contains("Choose")
    );
    assert!(vault.import(&unknown).is_err());
    assert_eq!(vault.account(legacy).unwrap().balance, Some(Cents(-2_000)));
    assert_eq!(
        vault
            .import_ofx_card(&unknown, legacy, false)
            .unwrap()
            .updated,
        1
    );
    assert_eq!(vault.account(legacy).unwrap().balance, Some(Cents(-2_000)));
    assert_eq!(
        vault
            .import_ofx_card(&unknown, legacy, true)
            .unwrap()
            .updated,
        1
    );
    assert_eq!(vault.account(legacy).unwrap().balance, Some(Cents(-3_000)));
    assert!(vault.import(&unknown).is_err());
}
