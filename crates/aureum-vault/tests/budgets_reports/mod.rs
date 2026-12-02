use super::{batch, category, txn, vault};
use aureum_core::Cents;
use aureum_vault::{
    AccountUpdate, FlowItem, NewAccount, NewTransaction, Rule, SplitInput, TransactionFilter,
    TransactionUpdate, Vault,
};
use std::collections::BTreeMap;

fn account(v: &mut Vault, name: &str, kind: &str) -> i64 {
    v.add_account(NewAccount {
        name: name.into(),
        kind: kind.into(),
        institution: None,
        tax_treatment: None,
    })
    .unwrap()
}

fn post(
    v: &mut Vault,
    account_id: i64,
    date: &str,
    cents: i64,
    category_id: Option<i64>,
    description: &str,
) -> i64 {
    v.add_transaction(NewTransaction {
        account_id,
        date: date.into(),
        amount: Cents(cents),
        description: description.into(),
        category_id,
        note: None,
    })
    .unwrap()
}

fn split(v: &mut Vault, id: i64, parts: &[(i64, i64)]) {
    let parts = parts
        .iter()
        .map(|&(category, cents)| SplitInput {
            category_id: Some(category),
            amount: Cents(cents),
            note: None,
        })
        .collect();
    v.set_splits(id, parts).unwrap();
}

#[test]
fn filtered_pages_keep_date_and_id_order_and_whole_result_totals() {
    let (_dir, mut v) = vault();
    let bank = account(&mut v, "Checking", "checking");
    let food = category(&v, "Food");
    let groceries = category(&v, "Food / Groceries");
    let dining = category(&v, "Food / Restaurants");
    let older = post(&mut v, bank, "2024-01-31", -501, Some(groceries), "Market");
    let newer = post(&mut v, bank, "2024-02-02", -210, Some(food), "Lunch");
    let mixed = post(&mut v, bank, "2024-02-01", -729, None, "Food hall");
    split(&mut v, mixed, &[(groceries, -309), (dining, -420)]);
    post(&mut v, bank, "2024-02-01", -9_999, None, "Unrelated");
    let refund = post(&mut v, bank, "2024-02-01", 150, Some(dining), "Refund");

    let expected = [newer, refund, mixed, older];
    let past_end = expected.len() as i64 + 1;
    for limit in 0..=past_end {
        for offset in -1..=past_end {
            let page = v
                .transactions(&TransactionFilter {
                    category_id: Some(food),
                    limit: Some(limit),
                    offset: Some(offset),
                    ..Default::default()
                })
                .unwrap();
            assert_eq!((page.total, page.sum), (4, Cents(-1_290)));
            let expected_ids: Vec<_> = expected
                .iter()
                .copied()
                .skip(offset.max(0) as usize)
                .take(limit.max(1) as usize)
                .collect();
            assert_eq!(
                page.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
                expected_ids,
                "page size {limit}, offset {offset}"
            );
        }
    }
}

#[test]
fn clearing_a_rule_assigned_expense_keeps_it_uncategorized() {
    let (_dir, mut v) = vault();
    let fare = category(&v, "Transportation");
    v.save_rule(Rule {
        id: 0,
        priority: 1,
        field: "description".into(),
        pattern: "shuttle".into(),
        account_id: None,
        category_id: Some(fare),
        merchant: None,
        month_day: None,
    })
    .unwrap();
    v.import(&batch(vec![
        txn("chk", "one", "2024-02-01", -501, "Shuttle outbound"),
        txn("chk", "two", "2024-02-02", -502, "Shuttle return"),
    ]))
    .unwrap();
    let assigned = TransactionFilter {
        category_id: Some(fare),
        ..Default::default()
    };
    let before = v.transactions(&assigned).unwrap();
    assert_eq!(before.total, 2);
    let cleared = &before.rows[0];
    assert_eq!(cleared.category_by.as_deref(), Some("rule"));
    v.update_transaction(
        cleared.id,
        TransactionUpdate {
            clear_category: true,
            ..Default::default()
        },
    )
    .unwrap();
    v.run_rules(true).unwrap();

    let open = v
        .transactions(&TransactionFilter {
            uncategorized: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!((open.total, open.sum), (1, Cents(-502)));
    let row = &open.rows[0];
    assert_eq!(row.id, cleared.id);
    assert_eq!(row.category_id, None);
    assert_eq!(row.category, None);
    assert_eq!(row.category_by.as_deref(), Some("user"));
    let remaining = v.transactions(&assigned).unwrap();
    assert_eq!((remaining.total, remaining.sum), (1, Cents(-501)));
}

#[test]
fn deleting_a_parent_clears_its_split_part_and_promotes_its_child() {
    let (_dir, mut v) = vault();
    let bank = account(&mut v, "Checking", "checking");
    let trips = v.add_category("Day trips", None, "expense").unwrap();
    let ferry = v.add_category("Ferry", Some(trips), "expense").unwrap();
    let id = post(&mut v, bank, "2024-02-29", -1_234, None, "Day ticket");
    split(&mut v, id, &[(trips, -234), (ferry, -1_000)]);
    let open = TransactionFilter {
        uncategorized: true,
        ..Default::default()
    };
    assert_eq!(v.transactions(&open).unwrap().total, 0);

    v.delete_category(trips).unwrap();
    assert_eq!(category(&v, "Ferry"), ferry);
    let page = v.transactions(&open).unwrap();
    assert_eq!(
        (page.total, page.sum, page.rows[0].id),
        (1, Cents(-1_234), id)
    );
    assert_eq!(
        page.rows[0]
            .splits
            .iter()
            .map(|s| (s.category_id, s.amount))
            .collect::<Vec<_>>(),
        [(None, Cents(-234)), (Some(ferry), Cents(-1_000))]
    );
    let flow = &v.cash_flow("2024-02", "2024-02").unwrap()[0];
    assert_eq!(
        (flow.expenses, flow.uncategorized_out, flow.net),
        (Cents(1_000), Cents(234), Cents(-1_234))
    );
}

#[test]
fn category_cash_flow_and_budget_totals_reconcile_to_the_cent() {
    let (_dir, mut v) = vault();
    let bank = account(&mut v, "Checking", "checking");
    let food = category(&v, "Food");
    let groceries = category(&v, "Food / Groceries");
    let dining = category(&v, "Food / Restaurants");
    let pay = category(&v, "Income / Paycheck");
    let transfer = category(&v, "Transfers / Between accounts");
    post(&mut v, bank, "2024-01-31", -99_999, Some(food), "January");
    post(&mut v, bank, "2024-02-01", 20_000, Some(pay), "Pay");
    let mixed = post(&mut v, bank, "2024-02-10", -10_001, Some(food), "Market");
    split(&mut v, mixed, &[(groceries, -6_001), (dining, -4_000)]);
    post(&mut v, bank, "2024-02-14", -300, Some(food), "Snack");
    post(&mut v, bank, "2024-02-20", 701, None, "Deposit");
    post(&mut v, bank, "2024-02-29", -402, None, "Debit");
    post(&mut v, bank, "2024-02-29", -801, Some(transfer), "Savings");
    post(&mut v, bank, "2024-03-01", 99_999, Some(pay), "March");
    v.set_budget(groceries, "2024-02", Cents(7_000), false)
        .unwrap();

    for refund in [1_001, 6_001, 10_301, 12_001] {
        let credit = post(
            &mut v,
            bank,
            "2024-02-12",
            refund,
            Some(groceries),
            "Refund",
        );
        let grocery_net = Cents(refund - 6_001);
        let food_net = grocery_net - Cents(4_000 + 300);

        let totals = v.category_totals("2024-02-01", "2024-02-29").unwrap();
        let food_total = totals.iter().find(|t| t.category_id == Some(food)).unwrap();
        assert_eq!(food_total.total, food_net);
        let children: BTreeMap<_, _> = food_total
            .children
            .iter()
            .map(|t| (t.category_id, t.total))
            .collect();
        assert_eq!(
            children,
            BTreeMap::from([
                (Some(groceries), grocery_net),
                (Some(dining), Cents(-4_000)),
            ])
        );
        assert_eq!(
            totals.iter().find(|t| t.kind == "transfer").unwrap().total,
            Cents(-801)
        );
        let cash = &v.cash_flow("2024-02", "2024-02").unwrap()[0];
        assert_eq!(
            (cash.income, cash.uncategorized_in, cash.uncategorized_out),
            (Cents(20_000), Cents(701), Cents(402))
        );
        let non_transfers: Cents = totals
            .iter()
            .filter(|t| t.kind != "transfer")
            .map(|t| t.total)
            .sum();
        assert_eq!(cash.net, Cents(20_000 + 701 - 402) + food_net);
        assert_eq!(non_transfers, cash.net);

        let budget = v.budget_report("2024-02").unwrap();
        assert_eq!(budget.total_spent, -grocery_net);
        assert_eq!(budget.unbudgeted_spent, Cents(4_300));
        assert_eq!(budget.total_spent + budget.unbudgeted_spent, cash.expenses);
        v.delete_transaction(credit).unwrap();
    }
}

#[test]
fn copying_budgets_preserves_overrides_and_rollover_stops_at_a_gap() {
    let (_dir, mut v) = vault();
    let bank = account(&mut v, "Checking", "checking");
    let food = category(&v, "Food");
    let housing = category(&v, "Housing");
    v.set_budget(food, "2025-12", Cents(1_000), true).unwrap();
    v.set_budget(housing, "2025-12", Cents(700), true).unwrap();
    post(&mut v, bank, "2025-12-31", -1_501, Some(food), "Market");
    v.set_budget(food, "2026-01", Cents(1_500), false).unwrap();

    assert_eq!(v.copy_budgets("2025-12", "2026-01").unwrap(), 1);
    assert_eq!(v.copy_budgets("2025-12", "2026-01").unwrap(), 0);
    let jan = v.budget_report("2026-01").unwrap();
    let line = jan.lines.iter().find(|l| l.category_id == food).unwrap();
    assert_eq!(line.budgeted, Cents(1_500));
    assert_eq!(line.carried_in, Cents(-501));
    assert_eq!(line.remaining, Cents(999));
    assert!(!line.rollover);
    let copied = jan.lines.iter().find(|l| l.category_id == housing).unwrap();
    assert_eq!(
        (copied.budgeted, copied.carried_in, copied.rollover),
        (Cents(700), Cents(700), true)
    );

    v.set_budget(food, "2026-02", Cents(2_000), true).unwrap();
    assert_eq!(
        v.budget_report("2026-02").unwrap().lines[0].carried_in,
        Cents::ZERO
    );
    v.set_budget(food, "2026-04", Cents(2_000), true).unwrap();
    assert_eq!(
        v.budget_report("2026-04").unwrap().lines[0].carried_in,
        Cents::ZERO
    );
}

#[test]
fn overview_groups_small_expenses_in_other_and_nets_refund_only_categories() {
    let (_dir, mut v) = vault();
    let bank = account(&mut v, "Checking", "checking");
    for n in 1..=10 {
        let cat = v
            .add_category(&format!("Expense {n}"), None, "expense")
            .unwrap();
        post(&mut v, bank, "2024-02-01", -n * 100, Some(cat), "Purchase");
    }
    let returned = v.add_category("Returned goods", None, "expense").unwrap();
    post(&mut v, bank, "2024-02-29", 150, Some(returned), "Refund");

    let flow = v.money_flow("2024-02").unwrap();
    let (other, largest) = flow.everyday_categories.split_last().unwrap();
    let expected: Vec<_> = (3..=10)
        .rev()
        .map(|n| FlowItem {
            name: format!("Expense {n}"),
            amount: Cents(n * 100),
        })
        .collect();
    assert_eq!(largest, expected);
    assert_eq!((other.name.as_str(), other.amount), ("Other", Cents(300)));
    assert_eq!(
        (flow.everyday, flow.left_over),
        (Cents(5_350), Cents(-5_350))
    );
}

#[test]
fn summary_totals_only_the_latest_balance_of_each_open_account() {
    let (_dir, mut v) = vault();
    let bank = account(&mut v, "Checking", "checking");
    let card = account(&mut v, "Card", "credit_card");
    let closed = account(&mut v, "Closed", "savings");
    account(&mut v, "Unknown", "property");
    v.set_balance(bank, "2024-02-20", Cents(12_000)).unwrap();
    v.set_balance(bank, "2024-02-01", Cents(10_000)).unwrap();
    v.set_balance(bank, "2024-02-20", Cents(12_001)).unwrap();
    v.set_balance(card, "2024-02-18", Cents(-2_301)).unwrap();
    v.set_balance(closed, "2024-02-20", Cents(90_000)).unwrap();
    v.update_account(
        closed,
        AccountUpdate {
            archived: Some(true),
            ..Default::default()
        },
    )
    .unwrap();

    let report = v.household_summary("2024-02-29").unwrap();
    let balances: Vec<_> = report
        .accounts
        .iter()
        .map(|a| (a.name.as_str(), a.balance, a.balance_as_of.as_deref()))
        .collect();
    assert_eq!(
        balances,
        [
            ("Card", Some(Cents(-2_301)), Some("2024-02-18")),
            ("Checking", Some(Cents(12_001)), Some("2024-02-20")),
            ("Unknown", None, None),
        ]
    );
    assert_eq!(report.total, Cents(9_700));

    v.delete_balance(bank, "2024-02-20").unwrap();
    assert_eq!(v.account(bank).unwrap().balance, Some(Cents(10_000)));
    assert_eq!(
        v.household_summary("2024-02-29").unwrap().total,
        Cents(7_699)
    );
}

#[test]
fn summary_averages_include_quiet_months_after_spending_starts() {
    let (_dir, mut v) = vault();
    let bank = account(&mut v, "Checking", "checking");
    let food = category(&v, "Food");
    post(
        &mut v,
        bank,
        "2023-04-30",
        -90_000,
        Some(food),
        "Outside the year",
    );
    post(&mut v, bank, "2024-01-01", -900, Some(food), "Market");
    let event = post(&mut v, bank, "2024-03-31", -604, Some(food), "Banquet");
    v.set_transaction_big_ticket(event, Some(true)).unwrap();

    let monthly = v.household_summary("2024-04-30").unwrap().monthly;
    assert_eq!(monthly.months, 4);
    assert_eq!(
        (monthly.everyday, monthly.big_ticket),
        (Cents(225), Cents(151))
    );
}

#[test]
fn first_large_charges_are_new_only_after_the_seen_date() {
    let (_dir, mut v) = vault();
    let bank = account(&mut v, "Checking", "checking");
    let food = category(&v, "Food");
    for (date, cents, merchant) in [
        ("2024-02-25", -50_000, "First store"),
        ("2024-02-26", -50_001, "Second store"),
        ("2024-02-27", -49_999, "Third store"),
    ] {
        post(&mut v, bank, date, cents, Some(food), merchant);
    }
    v.mark_changes_seen("2024-02-25").unwrap();
    let changes = v.what_changed("2024-02-29").unwrap();
    assert_eq!(changes.new_count, 1);
    let charges: Vec<_> = changes
        .items
        .iter()
        .filter(|i| i.kind == "unusual")
        .map(|i| (i.date.as_deref(), i.new))
        .collect();
    assert_eq!(
        charges,
        [(Some("2024-02-26"), true), (Some("2024-02-25"), false)]
    );
}

#[test]
fn budget_health_requires_more_than_a_quarter_off_in_each_full_month() {
    let (_dir, mut v) = vault();
    let bank = account(&mut v, "Checking", "checking");
    let food = category(&v, "Food");
    for month in ["2025-11", "2025-12", "2026-01"] {
        v.set_budget(food, month, Cents(10_000), true).unwrap();
        post(
            &mut v,
            bank,
            &format!("{month}-01"),
            -12_501,
            Some(food),
            "Market",
        );
    }
    let refund = post(&mut v, bank, "2025-12-31", 1, Some(food), "Refund");
    post(
        &mut v,
        bank,
        "2026-02-01",
        -80_000,
        Some(food),
        "This month",
    );
    let month = "2026-02";
    let key = format!("budget:{food}:{month}");
    assert!(
        v.category_health(month)
            .unwrap()
            .iter()
            .all(|p| p.key != key)
    );

    v.delete_transaction(refund).unwrap();
    let proposals = v.category_health(month).unwrap();
    let proposal = proposals.iter().find(|p| p.key == key).unwrap();
    assert_eq!(proposal.amount, Some(Cents(13_000)));
    v.accept_health_proposal(&key, month, &Default::default())
        .unwrap();
    let report = v.budget_report(month).unwrap();
    let line = &report.lines[0];
    assert_eq!(
        (line.category_id, line.budgeted, line.rollover),
        (food, Cents(13_000), true)
    );
}
