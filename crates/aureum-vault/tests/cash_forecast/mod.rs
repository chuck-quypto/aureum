use super::{account, category, txn, vault};
use aureum_core::{
    Cents,
    ingest::{AccountKind, Batch},
    retirement::{IncomeKind, Stream},
};
use aureum_vault::{
    AccountUpdate, IncomeStream, NewAccount, NewTransaction, SplitInput, TransactionUpdate, Vault,
};

fn new_account(v: &mut Vault, kind: &str, name: &str) -> i64 {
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
    description: &str,
    category_id: i64,
) -> i64 {
    v.add_transaction(NewTransaction {
        account_id,
        date: date.into(),
        amount: Cents(cents),
        description: description.into(),
        category_id: Some(category_id),
        note: None,
    })
    .unwrap()
}

#[test]
fn forecast_counts_scheduled_cash_income_once_and_only_during_its_term() {
    let (_dir, mut v) = vault();
    let checking = new_account(&mut v, "checking", "Checking");
    let pension = category(&v, "Income / Other income");
    post(
        &mut v,
        checking,
        "2027-02-27",
        2_500_00,
        "Sample pension",
        pension,
    );
    v.save_income_stream(IncomeStream {
        id: 0,
        name: "Pension".into(),
        account_id: None,
        account: None,
        payer: "Sample pension".into(),
        min: Cents(2_000_00),
        max: Cents(2_600_00),
        day: 1,
        biweekly_anchor: None,
        window_days: 3,
        category_id: Some(pension),
        category: None,
        start_month: Some("2027-03".into()),
        end_month: Some("2027-04".into()),
    })
    .unwrap();
    let mut plan = v.retirement_template().unwrap().plan;
    plan.income = vec![Stream {
        id: "pension".into(),
        name: "Pension".into(),
        kind: IncomeKind::Pension,
        owner: plan.people[0].id.clone(),
        monthly: Cents(250_000),
        start: "2027-03".into(),
        end: Some("2027-04".into()),
        cola: false,
        earns_percent: None,
        already_paying: None,
    }];
    v.save_retirement_plan(0, &plan).unwrap();
    let forecast = v.cash_forecast("2027-02-28", 90, 0).unwrap();
    assert_eq!(forecast.expected_inflows, Cents(2_500_00));
    let receipts: Vec<_> = forecast
        .events
        .iter()
        .filter(|e| e.kind == "income")
        .map(|e| e.date.as_str())
        .collect();
    assert_eq!(receipts, ["2027-04-01"]);
}

#[test]
fn monthly_bills_follow_settled_expenses_at_both_cadence_limits() {
    let (_dir, mut v) = vault();
    let mut pending = txn("card", "pending", "2027-02-28", -100_00, "CITY POWER 004");
    pending.pending = true;
    v.import(&Batch {
        source: "test".into(),
        accounts: vec![
            account("chk", AccountKind::Checking),
            account("card", AccountKind::CreditCard),
        ],
        transactions: vec![
            txn("card", "1", "2026-12-02", -102_00, "CITY POWER 001"),
            txn("card", "2", "2027-01-06", -100_00, "city power 002"),
            txn("card", "3", "2027-01-31", -106_00, "CITY POWER 003"),
            txn("card", "future", "2027-03-07", -125_00, "CITY POWER 005"),
            txn("card", "refund1", "2026-12-31", 21_00, "POWER REFUND"),
            txn("card", "refund2", "2027-01-31", 21_00, "POWER REFUND"),
            txn("chk", "payment1", "2026-12-31", -200_00, "CARD PAYMENT"),
            txn("chk", "payment2", "2027-01-31", -200_00, "CARD PAYMENT"),
            txn("chk", "transfer1", "2026-12-31", -300_00, "TO SAVINGS"),
            txn("chk", "transfer2", "2027-01-31", -300_00, "TO SAVINGS"),
            txn("chk", "adjust1", "2026-12-31", -20_00, "ADJUSTMENT"),
            txn("chk", "adjust2", "2027-01-31", -20_00, "ADJUSTMENT"),
            txn("chk", "short1", "2027-01-06", -40_00, "SHORT GAP"),
            txn("chk", "short2", "2027-01-30", -40_00, "SHORT GAP"),
            txn("chk", "long1", "2026-12-26", -40_00, "LONG GAP"),
            txn("chk", "long2", "2027-01-31", -40_00, "LONG GAP"),
            pending,
        ],
        ..Default::default()
    })
    .unwrap();
    let utility = category(&v, "Utilities / Electric and gas");
    for row in v.transactions(&Default::default()).unwrap().rows {
        let category_id = match row.description.as_str() {
            "CARD PAYMENT" => category(&v, "Transfers / Credit card payment"),
            "TO SAVINGS" => category(&v, "Transfers / Between accounts"),
            "ADJUSTMENT" => category(&v, "Income / Refunds"),
            _ => utility,
        };
        v.update_transaction(
            row.id,
            TransactionUpdate {
                category_id: Some(category_id),
                ..Default::default()
            },
        )
        .unwrap();
    }

    let watch = v.recurring_bills("2027-03-06").unwrap();
    assert_eq!(watch.as_of, "2027-03-06");
    assert_eq!(watch.monthly_total, Cents(106_00));
    assert_eq!(watch.alerts, 1);
    let [bill] = watch.bills.as_slice() else {
        panic!("Expected one recurring bill: {:?}", watch.bills)
    };
    assert_eq!(bill.name, "CITY POWER 003");
    assert_eq!(bill.category_id, utility);
    assert_eq!(bill.category, "Utilities / Electric and gas");
    assert_eq!(bill.account, "Account card");
    assert_eq!(bill.last_date, "2027-01-31");
    assert_eq!(bill.last_amount, Cents(106_00));
    assert_eq!(bill.previous_amount, Cents(100_00));
    assert_eq!(bill.expected_amount, Cents(106_00));
    assert_eq!(bill.next_due_date, "2027-02-28");
    assert_eq!(bill.times_seen, 3);
    assert_eq!(bill.status, "overdue");
    assert!(bill.explanation.contains("2027-02-28"));
    assert_eq!(
        v.recurring_bills("2027-03-05").unwrap().bills[0].status,
        "on_track"
    );
    let forecast = v.cash_forecast("2027-03-06", 30, 0).unwrap();
    assert_eq!(forecast.events.len(), 1);
    assert_eq!(forecast.events[0].date, "2027-03-31");
    assert!(v.recurring_bills("2027-09-01").unwrap().bills.is_empty());
}

#[test]
fn monthly_bills_report_a_changed_amount_from_two_split_payments() {
    let (_dir, mut v) = vault();
    let account_id = new_account(&mut v, "checking", "Checking");
    let utility = category(&v, "Utilities / Internet and phone");
    let transfer = category(&v, "Transfers / Between accounts");
    for (date, cents) in [("2027-03-15", -70_00), ("2027-04-15", -84_00)] {
        let id = post(&mut v, account_id, date, cents - 20_00, "INTERNET", utility);
        v.set_splits(
            id,
            vec![
                SplitInput {
                    category_id: Some(utility),
                    amount: Cents(-30_00),
                    note: None,
                },
                SplitInput {
                    category_id: Some(utility),
                    amount: Cents(cents + 30_00),
                    note: None,
                },
                SplitInput {
                    category_id: Some(transfer),
                    amount: Cents(-20_00),
                    note: None,
                },
            ],
        )
        .unwrap();
    }
    let watch = v.recurring_bills("2027-04-20").unwrap();
    let [bill] = watch.bills.as_slice() else {
        panic!("Expected one split bill")
    };
    assert_eq!(bill.times_seen, 2);
    assert_eq!(bill.last_amount, Cents(84_00));
    assert_eq!(bill.previous_amount, Cents(70_00));
    assert_eq!(bill.expected_amount, Cents(84_00));
    assert_eq!(bill.status, "changed");
    assert!(bill.explanation.contains("rose by $14.00"));
    assert_eq!(watch.alerts, 1);
}

#[test]
fn forecast_repeats_monthly_income_and_bills_with_a_lumpy_bill_collision() {
    let (_dir, mut v) = vault();
    let today = "2027-01-31";
    let checking = new_account(&mut v, "checking", "Checking");
    let savings = new_account(&mut v, "savings", "Savings");
    let cash = new_account(&mut v, "cash", "Cash");
    let card = new_account(&mut v, "credit_card", "Card");
    let brokerage = new_account(&mut v, "brokerage", "Brokerage");
    let closed = new_account(&mut v, "checking", "Closed checking");
    for (id, amount) in [
        (checking, 120_00),
        (savings, 35_00),
        (cash, 5_00),
        (card, -1_000_00),
        (brokerage, 15_000_00),
        (closed, 10_000_00),
    ] {
        v.set_balance(id, today, Cents(amount)).unwrap();
    }
    v.set_balance(checking, "2026-12-31", Cents(50_00)).unwrap();
    v.set_balance(checking, "2027-02-01", Cents(9_999_00))
        .unwrap();
    v.update_account(
        closed,
        AccountUpdate {
            archived: Some(true),
            ..Default::default()
        },
    )
    .unwrap();

    let income = category(&v, "Income / Other income");
    let utility = category(&v, "Utilities / Water");
    let insurance = category(&v, "Insurance");
    for date in ["2026-11-30", "2026-12-31", today] {
        let amount = if date == today { 30_00 } else { 29_50 };
        post(&mut v, checking, date, amount, "Pension", income);
        post(&mut v, card, date, -110_00, "Water bill", utility);
    }
    for date in ["2026-10-15", "2026-11-15", "2026-12-15"] {
        post(&mut v, checking, date, 55_00, "Late payout", income);
    }
    for date in ["2026-08-30", "2026-11-29"] {
        post(&mut v, checking, date, -90_00, "Quarterly cover", insurance);
    }
    // A transaction after the forecast date cannot move the next expected bill.
    post(
        &mut v,
        checking,
        "2027-02-28",
        -90_00,
        "Quarterly cover",
        insurance,
    );
    let mut plan = v.retirement_template().unwrap().plan;
    plan.income = vec![Stream {
        id: "new".into(),
        name: "New payout".into(),
        kind: IncomeKind::Pension,
        owner: plan.people[0].id.clone(),
        monthly: Cents(100_00),
        start: "2027-04".into(),
        end: Some("2027-04".into()),
        cola: false,
        earns_percent: None,
        already_paying: None,
    }];
    v.save_retirement_plan(0, &plan).unwrap();

    let forecast = v.cash_forecast(today, 90, 50_00).unwrap();
    assert_eq!(forecast.starting_balance, Cents(160_00));
    assert_eq!(forecast.ending_balance, Cents(-70_00));
    assert_eq!(forecast.lowest_balance, Cents(-90_00));
    assert_eq!(forecast.lowest_date, "2027-03-31");
    assert_eq!(forecast.below_cushion_days, 63);
    assert_eq!(
        forecast.first_below_cushion_date.as_deref(),
        Some("2027-02-28")
    );
    assert_eq!(forecast.expected_inflows, Cents(190_00));
    assert_eq!(forecast.expected_outflows, Cents(420_00));
    assert_eq!(forecast.net_change, Cents(-230_00));
    assert_eq!(forecast.daily_points.len(), 90);
    assert_eq!(forecast.daily_points[0].date, "2027-02-01");
    assert_eq!(forecast.daily_points[0].delta, Cents::ZERO);
    assert_eq!(forecast.daily_points[27].date, "2027-02-28");
    assert_eq!(forecast.daily_points[27].delta, Cents(-170_00));
    assert_eq!(forecast.daily_points[27].balance, Cents(-10_00));
    assert_eq!(forecast.daily_points[89].date, "2027-05-01");
    assert_eq!(forecast.daily_points[89].balance, Cents(-70_00));
    let events: Vec<_> = forecast
        .events
        .iter()
        .map(|e| {
            (
                e.date.as_str(),
                e.kind.as_str(),
                e.name.as_str(),
                e.amount_cents,
                e.running_balance,
            )
        })
        .collect();
    assert_eq!(
        events,
        [
            (
                "2027-02-28",
                "income",
                "Pension",
                Cents(30_00),
                Cents(190_00)
            ),
            (
                "2027-02-28",
                "monthly_bill",
                "Water bill",
                Cents(-110_00),
                Cents(80_00)
            ),
            (
                "2027-02-28",
                "lumpy_bill",
                "Quarterly cover",
                Cents(-90_00),
                Cents(-10_00)
            ),
            (
                "2027-03-31",
                "income",
                "Pension",
                Cents(30_00),
                Cents(20_00)
            ),
            (
                "2027-03-31",
                "monthly_bill",
                "Water bill",
                Cents(-110_00),
                Cents(-90_00)
            ),
            (
                "2027-04-01",
                "income",
                "New payout",
                Cents(100_00),
                Cents(10_00)
            ),
            (
                "2027-04-30",
                "income",
                "Pension",
                Cents(30_00),
                Cents(40_00)
            ),
            (
                "2027-04-30",
                "monthly_bill",
                "Water bill",
                Cents(-110_00),
                Cents(-70_00)
            ),
        ]
    );
    assert!(
        forecast
            .warnings
            .iter()
            .any(|w| w.contains("safety cushion") && w.contains("63 days"))
    );
    assert!(
        forecast
            .warnings
            .iter()
            .any(|w| w.contains("below $0") && w.contains("2027-02-28"))
    );
}

#[test]
fn empty_forecast_stays_flat_and_validates_inputs() {
    let (_dir, v) = vault();
    let forecast = v.cash_forecast("2028-02-28", 2, 0).unwrap();
    assert_eq!(forecast.as_of, "2028-02-28");
    assert_eq!(forecast.horizon_days, 2);
    assert_eq!(forecast.cushion, Cents::ZERO);
    assert_eq!(forecast.starting_balance, Cents::ZERO);
    assert_eq!(forecast.lowest_balance, Cents::ZERO);
    assert_eq!(forecast.lowest_date, "2028-02-29");
    assert_eq!(forecast.below_cushion_days, 0);
    assert_eq!(forecast.first_below_cushion_date, None);
    assert_eq!(forecast.daily_points[1].date, "2028-03-01");
    assert!(forecast.events.is_empty());
    assert!(
        forecast
            .warnings
            .iter()
            .any(|w| w.contains("No recurring income"))
    );
    assert!(
        forecast
            .warnings
            .iter()
            .any(|w| w.contains("No recurring bills"))
    );
    assert!(v.cash_forecast("2027-02-29", 90, 0).is_err());
    assert!(v.cash_forecast("2027-02-28", 0, 0).is_err());
    assert!(v.cash_forecast("2027-02-28", 366, 0).is_err());
    assert!(v.cash_forecast("2027-02-28", 90, -1).is_err());
    assert!(v.cash_forecast("9999-12-31", 1, 0).is_err());
}
