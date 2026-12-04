use aureum_core::{
    Cents,
    ingest::{Batch, finance, ofx},
};
use aureum_vault::{BasisLink, NewAccount, NewTransaction, Vault};
use serde_json::{Value, json};

const DAY: &str = "2026-03-10";

fn vault() -> (tempfile::TempDir, Vault) {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::create(dir.path(), "synthetic passphrase").unwrap();
    (dir, vault)
}

fn finance_batch(document: Value) -> Batch {
    finance::parse_conversations(&[&document.to_string()], DAY).unwrap()
}

fn finance_exchange(id: &str, query: Value, reply: Value) -> [Value; 2] {
    let request = json!({"path":"/Finances/synthetic/query","args":{"queries":[query]}});
    [
        json!({"id":id,"author":{"role":"assistant"},"recipient":"api_tool.call_tool",
               "content":{"text":request.to_string()}}),
        json!({"author":{"role":"tool","name":"api_tool.call_tool"},"metadata":{"parent_id":id},
               "content":{"text":reply.to_string()}}),
    ]
}

#[test]
fn unmatched_dispatcher_replies_cannot_overwrite_a_finance_balance() {
    let (_dir, mut vault) = vault();
    let profile = json!({"accounts":[{"account_id":"A","type":"depository","current":100}]});
    vault.import(&finance_batch(profile.clone())).unwrap();
    let id = vault.accounts().unwrap()[0].id;
    let [call, reply] = finance_exchange("real", json!({"query_type":"balances"}), profile);
    let [_, mut bare] = finance_exchange(
        "missing",
        json!({}),
        json!({"accounts":[{"account_id":"A","current":0}]}),
    );
    let [_, mut orphan] = finance_exchange(
        "missing",
        json!({}),
        json!({
            "accounts":[{"account_id":"A","current":0}],
            "transactions":[{"account_id":"A","id":"foreign","date":DAY,"amount":1}]
        }),
    );
    for name in [json!("api_tool.call_tool"), json!("api_tool"), Value::Null] {
        bare["author"]["name"] = name.clone();
        orphan["author"]["name"] = name;
        let batch = finance_batch(json!({"messages":[call,reply,orphan,bare]}));
        let summary = vault.import(&batch).unwrap();
        assert_eq!(vault.account(id).unwrap().balance, Some(Cents(10_000)));
        assert_eq!((summary.balances, summary.added), (1, 0));
    }
}

fn position(symbol: &str, value: i64) -> Value {
    json!({"account_id":"A","symbol":symbol,"quantity":1,"value":value})
}

#[test]
fn finance_keeps_complete_portfolios_together_across_repeated_requests() {
    let (_dir, mut vault) = vault();
    let query = json!({"query_type":"holdings","account_id":"A"});
    let [first, old] = finance_exchange(
        "first",
        query.clone(),
        json!({"holdings":[position("OLD", 10000)]}),
    );
    let [second, new] = finance_exchange(
        "second",
        query,
        json!({"holdings":[position("NEW", 10000)]}),
    );
    let ordered = finance_batch(json!({"messages":[first,old,second,new]}));
    vault.import(&ordered).unwrap();
    let before = vault.investments().unwrap();
    assert_eq!(before.total_value, Cents(1_000_000));
    assert_eq!(before.holdings.len(), 1);
    assert_eq!(before.holdings[0].symbol, "NEW");

    // Document order says nothing about when independent conversations observed the account.
    for documents in [
        json!([{"messages":[first,old]},{"messages":[second,new]}]),
        json!([{"messages":[second,new]},{"messages":[first,old]}]),
    ] {
        let batch = finance_batch(documents);
        assert!(batch.holdings_snapshots.iter().any(|s| !s.complete));
        assert!(batch.warnings.iter().any(|w| w.contains("conflicting")));
        assert_eq!(vault.import(&batch).unwrap().holdings, 0);
        assert_eq!(vault.investments().unwrap(), before);
    }
    let repeated = finance_batch(json!([{"messages":[first,old]},{"messages":[first,old]}]));
    assert_eq!(vault.import(&repeated).unwrap().holdings, 1);
    assert_eq!(vault.investments().unwrap().holdings[0].symbol, "OLD");
    let [last, empty] = finance_exchange(
        "last",
        json!({"query_type":"holdings","account_id":"A"}),
        json!({"holdings":[]}),
    );
    vault
        .import(&finance_batch(json!({"messages":[first,old,last,empty]})))
        .unwrap();
    assert!(vault.investments().unwrap().holdings.is_empty());
}

#[test]
fn finance_defers_foreign_balances_and_the_whole_affected_portfolio() {
    let (_dir, mut vault) = vault();
    let seed = json!({"accounts":[{"account_id":"A","type":"investment","balances":{"current":100}}],
                      "holdings":[{"account_id":"A","symbol":"OLD","quantity":1,"value":100,"cost_basis":90}]});
    vault.import(&finance_batch(seed)).unwrap();
    let before = vault.investments().unwrap();
    let id = before.holdings[0].account_id;
    for (account, currency) in [
        (
            json!({"account_id":"A","balances":{"current":1000000,"iso_currency_code":"JPY"}}),
            json!({"iso_currency_code":"JPY"}),
        ),
        (
            json!({"account_id":"A","iso_currency_code":"JPY","balances":{"current":1000000}}),
            json!({"unofficial_currency_code":"BTC"}),
        ),
    ] {
        let mut foreign = position("FOREIGN", 1000000);
        foreign["cost_basis"] = json!(900000);
        foreign
            .as_object_mut()
            .unwrap()
            .extend(currency.as_object().unwrap().clone());
        let batch = finance_batch(
            json!({"accounts":[account,{"account_id":"B","type":"depository",
            "current":42,"iso_currency_code":"USD"}],"holdings":[position("NEW", 10),foreign]}),
        );
        assert!(batch.warnings.iter().any(|w| w.contains("USD")));
        assert_eq!(vault.import(&batch).unwrap().holdings, 0);
        assert_eq!(vault.account(id).unwrap().balance, Some(Cents(10_000)));
        assert_eq!(vault.investments().unwrap(), before);
        assert!(
            vault
                .accounts()
                .unwrap()
                .iter()
                .any(|a| a.balance == Some(Cents(4200)))
        );
    }
}

#[test]
fn a_foreign_account_total_cannot_be_replaced_by_its_usd_securities_subtotal() {
    let (_dir, mut vault) = vault();
    vault
        .import(&finance_batch(json!({"holdings":[position("OLD", 100)]})))
        .unwrap();
    let id = vault.accounts().unwrap()[0].id;
    let batch = finance_batch(json!({"accounts":[{"account_id":"A","type":"investment",
        "balances":{"current":1000000,"iso_currency_code":"JPY"}}],"holdings":[
        {"account_id":"A","symbol":"USD-FUND","quantity":1,"value":30,"iso_currency_code":"USD"}
    ]}));
    assert_eq!(vault.import(&batch).unwrap().holdings, 1);
    assert_eq!(vault.account(id).unwrap().balance, Some(Cents(10_000)));
    assert_eq!(vault.investments().unwrap().holdings[0].value, Cents(3_000));
}

fn ofx_statement(symbol: &str, name: &str, quantity: i64, price: i64, cash: &str) -> Batch {
    let value = quantity * price;
    let statement = format!(
        "<OFX><INVSTMTRS><CURDEF>USD</CURDEF><DTASOF>20260310</DTASOF>
        <INVACCTFROM><BROKERID>broker</BROKERID><ACCTID>A</ACCTID></INVACCTFROM>
        <INVPOSLIST><INVPOS><SECID><UNIQUEID>one</UNIQUEID></SECID><UNITS>{quantity}</UNITS>
        <UNITPRICE>{price}</UNITPRICE><MKTVAL>{value}</MKTVAL></INVPOS></INVPOSLIST>
        <INVBAL><AVAILCASH>{cash}</AVAILCASH></INVBAL></INVSTMTRS>
        <SECINFO><SECID><UNIQUEID>one</UNIQUEID></SECID><TICKER>{symbol}</TICKER>
        <SECNAME>{name}</SECNAME></SECINFO></OFX>"
    );
    ofx::parse_ofx(&statement, None).unwrap()
}

#[test]
fn cash_reserves_with_additional_available_cash_defer_only_the_balance() {
    let (_dir, mut vault) = vault();
    for (symbol, name) in [
        ("FDRXX", "Synthetic fund"),
        ("R", "Fidelity Government Cash Reserves"),
    ] {
        let batch = ofx_statement(symbol, name, 25000, 1, "26000");
        let summary = vault.import(&batch).unwrap();
        assert_eq!((summary.holdings, summary.balances), (1, 0));
        assert!(summary.warnings.iter().any(|w| w.contains("overlap")));
        assert_eq!(vault.accounts().unwrap()[0].balance, None);
        assert_eq!(vault.investments().unwrap().total_value, Cents(2_500_000));
    }
}

#[test]
fn a_reported_ofx_cash_debit_reconciles_accounts_and_investments_to_the_cent() {
    let (_dir, mut vault) = vault();
    let mut legacy = ofx_statement("VTI", "Synthetic fund", 1000, 100, "-20000");
    legacy.holdings.retain(|h| h.symbol == "VTI");
    vault.import(&legacy).unwrap();
    assert!(
        vault
            .investments()
            .unwrap()
            .valuation_warnings
            .iter()
            .any(|w| w.contains("Re-import"))
    );
    for (available, debit, total) in [
        ("-20000", -2_000_000, 8_000_000),
        ("-20000", -2_000_000, 8_000_000),
        ("-0.01", -1, 9_999_999),
        ("0", 0, 10_000_000),
    ] {
        vault
            .import(&ofx_statement(
                "VTI",
                "Synthetic fund",
                1000,
                100,
                available,
            ))
            .unwrap();
        let investments = vault.investments().unwrap();
        assert!(investments.valuation_warnings.is_empty());
        assert_eq!(vault.accounts().unwrap()[0].balance, Some(Cents(total)));
        assert_eq!(investments.total_value, Cents(total));
        assert!(
            investments
                .holdings
                .iter()
                .any(|h| h.symbol == "VTI" && h.value == Cents(10_000_000))
        );
        assert_eq!(
            investments
                .holdings
                .iter()
                .filter(|h| h.symbol != "VTI")
                .map(|h| h.value)
                .sum::<Cents>(),
            Cents(debit)
        );
    }
}

#[test]
fn rmd_tracker_reassigns_competing_receipts_and_notes_uncertain_owner_credit() {
    let (_dir, mut vault) = vault();
    vault
        .add_account(NewAccount {
            name: "Cash".into(),
            kind: "checking".into(),
            institution: None,
            tax_treatment: None,
        })
        .unwrap();
    let [a, b, c] = ["First IRA", "Second IRA", "Receiving IRA"].map(|name| {
        let id = vault
            .add_account(NewAccount {
                name: name.into(),
                kind: "retirement".into(),
                institution: None,
                tax_treatment: Some("traditional".into()),
            })
            .unwrap();
        vault
            .set_balance(id, "2025-12-31", Cents(20_000_000))
            .unwrap();
        id
    });
    let mut plan = vault.retirement_template().unwrap().plan;
    for person in &mut plan.people {
        person.birth_year = 1950;
    }
    plan.accounts
        .iter_mut()
        .find(|p| p.account_id == b)
        .unwrap()
        .owner = plan.people[1].id.clone();
    vault.save_retirement_plan(0, &plan).unwrap();
    let transfer = vault
        .add_category("Synthetic rollover", None, "transfer")
        .unwrap();
    let post = |vault: &mut Vault, account_id, date: &str, cents| {
        vault
            .add_transaction(NewTransaction {
                account_id,
                date: date.into(),
                amount: Cents(cents),
                description: "Synthetic transfer".into(),
                category_id: Some(transfer),
                note: None,
            })
            .unwrap();
    };
    post(&mut vault, a, DAY, -500_000);
    post(&mut vault, b, "2026-03-11", -500_000);
    post(&mut vault, c, "2026-03-11", 500_000);
    let ambiguous = vault.rmd_tracker(2026, "2026-12-31").unwrap();
    assert_eq!(
        ambiguous.people.iter().map(|p| p.taken).sum::<Cents>(),
        Cents(500_000)
    );
    assert!(
        ambiguous
            .notes
            .iter()
            .any(|n| n.contains("ambiguous") && n.contains("rollover"))
    );

    // B cannot receive its own withdrawal. A can take this receipt, freeing C's for B.
    post(&mut vault, b, "2026-03-12", 500_000);
    let paired = vault.rmd_tracker(2026, "2026-12-31").unwrap();
    assert!(paired.accounts.iter().all(|a| a.taken == Cents::ZERO));
    assert!(
        paired
            .accounts
            .iter()
            .all(|a| a.required.0 > 0 && a.remaining == a.required)
    );
    assert!(!paired.notes.iter().any(|n| n.contains("ambiguous")));

    post(&mut vault, a, "2026-03-20", -500_000);
    let real = vault.rmd_tracker(2026, "2026-12-31").unwrap();
    assert_eq!(
        real.accounts
            .iter()
            .find(|row| row.account_id == a)
            .unwrap()
            .taken,
        Cents(500_000)
    );
    assert!(!real.notes.iter().any(|n| n.contains("ambiguous")));
}

#[test]
fn unreadable_fidelity_lots_preserve_basis_and_legacy_subtotals_need_confirmation() {
    let (_dir, mut vault) = vault();
    let holding = json!({"account_id":"A","symbol":"FUND","quantity":10,"value":1500});
    vault
        .import(&finance_batch(json!({"holdings":[holding]})))
        .unwrap();
    let id = vault.accounts().unwrap()[0].id;
    let links = [BasisLink {
        account_number: "A".into(),
        account_id: id,
    }];
    vault
        .set_cost_basis(id, "FUND", "10", Cents(100_000))
        .unwrap();
    let csv = |quantity: &str| {
        format!(
            "Account Number,Symbol,Quantity,Cost Basis Total\nA,FUND,1,$10\nA,fund,{quantity},$990\n"
        )
    };
    for bad in ["unknown", "--", ""] {
        let partial = csv(bad);
        let preview = vault.cost_basis_preview(&partial).unwrap();
        let account = &preview.accounts[0];
        assert_eq!(account.partial_symbols, ["FUND"]);
        assert_eq!((account.positions, account.with_basis), (2, 1));
        assert_eq!(vault.save_cost_basis(&partial, DAY, &links).unwrap(), 0);
        let position = &vault.investments().unwrap().holdings[0];
        assert_eq!(position.cost_basis, Some(Cents(100_000)));
        assert!(
            position
                .basis_from
                .as_ref()
                .unwrap()
                .starts_with("Entered by you")
        );
    }

    let legacy = json!({id.to_string(): {"as_of": DAY, "positions":[
        {"symbol":"FUND","quantity":"1","cost_basis":"10.00"}
    ]}});
    vault
        .meta_set("cost_basis_downloads", &legacy.to_string())
        .unwrap();
    assert_eq!(vault.investments().unwrap().holdings[0].cost_basis, None);
    vault
        .save_cost_basis(&csv("unknown"), "2026-03-11", &links)
        .unwrap();
    assert_eq!(vault.investments().unwrap().holdings[0].cost_basis, None);

    let earlier = json!({id.to_string(): {"as_of":"2026-03-09","positions":[
        {"symbol":"FUND","quantity":"20","cost_basis":"2000.00"}
    ]}});
    vault
        .meta_set("cost_basis_downloads", &earlier.to_string())
        .unwrap();
    assert_eq!(vault.investments().unwrap().holdings[0].cost_basis, None);

    assert_eq!(vault.save_cost_basis(&csv("9"), DAY, &links).unwrap(), 2);
    let complete = vault.investments().unwrap();
    assert_eq!(complete.holdings[0].cost_basis, Some(Cents(100_000)));
    vault
        .save_cost_basis(&csv("unknown"), "2026-03-12", &links)
        .unwrap();
    assert_eq!(vault.investments().unwrap(), complete);
    let fewer = json!({"as_of":"2026-03-13","holdings":[{"account_id":"A","symbol":"FUND","quantity":5,"value":800}]});
    vault.import(&finance_batch(fewer)).unwrap();
    assert_eq!(
        vault.investments().unwrap().holdings[0].cost_basis,
        Some(Cents(50_000))
    );
}
