use super::{PASS, category, vault};
use aureum_core::{
    Cents,
    cockpit::{self, WhatIf},
    retirement::{IncomeKind, Stream},
};
use aureum_vault::{
    Error, NewAccount, NewTransaction, RmdFigures, SplitInput, Vault, VirtualSchedule,
    tax_projection,
};
use serde_json::{Value, json};

fn add_account(v: &mut Vault, name: &str, kind: &str) -> i64 {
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
    account: i64,
    date: &str,
    description: &str,
    cents: i64,
    category: i64,
) -> i64 {
    v.add_transaction(NewTransaction {
        account_id: account,
        date: date.into(),
        description: description.into(),
        amount: Cents(cents),
        category_id: Some(category),
        note: None,
    })
    .unwrap()
}

fn part(category: i64, cents: i64) -> SplitInput {
    SplitInput {
        category_id: Some(category),
        amount: Cents(cents),
        note: None,
    }
}

fn tax_facts() -> Value {
    let assumptions: Value =
        serde_json::from_str(include_str!("../../../../fixtures/federal-tax-2026.json")).unwrap();
    json!({
        "assumptions": assumptions,
        "people": [{"id": "owner", "name": "Synthetic adult", "age_months": 720}]
    })
}

#[test]
fn saved_withholding_moves_from_owing_a_cent_to_a_cent_refund() {
    let (dir, mut v) = vault();
    assert_eq!(v.tax_facts().unwrap(), None);
    let mut facts = tax_facts();
    // The fixture owes $6,491.50 before payments.
    for (withholding, balance) in [("6491.49", "1"), ("6491.50", "0"), ("6491.51", "-1")] {
        facts["payments"] = json!({"federal_withholding": withholding});
        v.save_tax_facts(&facts).unwrap();
        let saved = v.tax_facts().unwrap().unwrap();
        let outcome = tax_projection(&saved).unwrap().federal_outcome.unwrap();
        assert_eq!(outcome.balance.cents, balance);
    }
    drop(v);
    let reopened = Vault::open(&dir.path().join("vault"), PASS).unwrap();
    assert_eq!(reopened.tax_facts().unwrap(), Some(facts));
}

#[test]
fn malformed_tax_form_sections_identify_the_field_to_correct() {
    for (field, value, diagnostic) in [
        ("assumptions", json!({}), "tax facts"),
        ("people", json!({"id": "owner"}), "people list"),
        ("payments", json!({"federal_withholding": true}), "payments"),
    ] {
        let mut facts = tax_facts();
        facts[field] = value;
        assert!(
            matches!(tax_projection(&facts), Err(Error::Invalid(msg)) if msg.contains(diagnostic)),
            "{field}"
        );
    }
}

#[test]
fn a_saved_retirement_plan_projects_from_the_latest_balance_after_an_invalid_edit() {
    let (_dir, mut v) = vault();
    let bank = add_account(&mut v, "Cash", "checking");
    let mut plan = v.retirement_template().unwrap().plan;
    plan.years = 1;
    plan.monthly_spending = Cents(100_00);
    plan.assumptions.cash_return_percent = 0.0;
    plan.assumptions.inflation_percent = 0.0;
    let id = v.save_retirement_plan(0, &plan).unwrap();
    let mut invalid = plan.clone();
    invalid.accounts[0].owner = "unknown".into();
    assert!(matches!(
        v.save_retirement_plan(id, &invalid),
        Err(Error::Invalid(_))
    ));
    let saved = v.active_retirement_plan().unwrap().unwrap();
    assert_eq!(saved.plan, plan);

    for (date, balance, start, end) in [
        ("2025-01-31", 2_000_00, 2_000_00, 800_00),
        ("2025-03-31", 3_500_01, 3_500_01, 2_300_01),
        ("2025-02-28", 1_000_00, 3_500_01, 2_300_01),
    ] {
        v.set_balance(bank, date, Cents(balance)).unwrap();
        let projection = v.retirement_projection(&saved.plan).unwrap();
        assert_eq!(projection.starting_total, Cents(start), "{date}");
        assert_eq!(projection.years[0].ending_total_today, Cents(end), "{date}");
    }
}

#[test]
fn cockpit_preview_leaves_the_vault_alone_and_a_confirmed_save_rejects_a_stale_plan() {
    let (dir, mut v) = vault();
    let bank = add_account(&mut v, "Cash", "checking");
    v.set_balance(bank, "2026-01-31", Cents(5_000_000)).unwrap();
    let mut plan = v.retirement_template().unwrap().plan;
    plan.monthly_spending = Cents(200_000);
    plan.assumptions.inflation_percent = 0.0;
    let id = v.save_retirement_plan(0, &plan).unwrap();
    let before = v.active_retirement_plan().unwrap().unwrap().plan;
    let overrides = WhatIf {
        spending_delta_percent: 10.0,
        ..WhatIf::default()
    };
    let upcoming = before.first_year;
    let preview = cockpit::project(
        &before,
        &v.latest_balances().unwrap(),
        upcoming,
        Some(overrides),
    )
    .unwrap();
    assert_eq!(
        preview
            .paycheck
            .lines
            .iter()
            .find(|line| line.id == "target")
            .unwrap()
            .monthly,
        Cents(220_000)
    );
    assert_eq!(v.active_retirement_plan().unwrap().unwrap().plan, before);

    let saved = v
        .apply_decumulation_cockpit(id, &before, upcoming, overrides)
        .unwrap();
    assert_eq!(saved.monthly_spending, Cents(220_000));
    assert!(matches!(
        v.apply_decumulation_cockpit(id, &before, upcoming, overrides),
        Err(Error::Invalid(_))
    ));
    drop(v);
    let reopened = Vault::open(&dir.path().join("vault"), PASS).unwrap();
    assert_eq!(
        reopened.active_retirement_plan().unwrap().unwrap().plan,
        saved
    );
}

#[test]
fn only_the_transfer_part_paid_by_april_first_carries_back_to_the_first_rmd() {
    let (_dir, mut v) = vault();
    add_account(&mut v, "Cash", "checking");
    let ira = add_account(&mut v, "IRA", "retirement");
    v.set_balance(ira, "2025-12-31", Cents(265_000_00)).unwrap();
    v.set_balance(ira, "2026-12-31", Cents(255_000_00)).unwrap();
    let mut household = v.household().unwrap();
    household.people[0].birth_date = Some("1953-03-01".into());
    v.save_household(&household).unwrap();
    let transfer = category(&v, "Transfers / Between accounts");
    let fees = category(&v, "Fees and charges");
    post(
        &mut v,
        ira,
        "2026-12-31",
        "Distribution",
        -4_000_00,
        transfer,
    );
    let payout = post(
        &mut v,
        ira,
        "2027-04-01",
        "Distribution and fee",
        -4_050_00,
        transfer,
    );
    v.set_splits(payout, vec![part(transfer, -4_000_00), part(fees, -50_00)])
        .unwrap();
    post(
        &mut v,
        ira,
        "2027-04-02",
        "Distribution",
        -3_000_00,
        transfer,
    );

    let first = v.rmd_tracker(2026, "2027-04-02").unwrap();
    let a = &first.accounts[0];
    assert_eq!(
        (a.required, a.taken, a.remaining),
        (Cents(10_000_00), Cents(8_000_00), Cents(2_000_00))
    );

    // With $2,000 owed last year, half of the April 1 distribution counts this year.
    // Clearing the custodian's figures restores the $6,000 owed at year end.
    let entered = RmdFigures {
        required: Some(Cents(7_000_00)),
        taken: Some(Cents(5_000_00)),
    };
    for (prior, taken, remaining) in [
        (entered, 5_000_00, 5_000_00),
        (RmdFigures::default(), 3_000_00, 7_000_00),
    ] {
        v.save_rmd_figures(2026, ira, prior).unwrap();
        let next = v.rmd_tracker(2027, "2027-04-02").unwrap();
        let a = &next.accounts[0];
        assert_eq!(a.required, Cents(10_000_00));
        assert_eq!((a.taken, a.remaining), (Cents(taken), Cents(remaining)));
    }
}

#[test]
fn overpaying_one_401k_leaves_the_other_401ks_shortfall_due() {
    let (_dir, mut v) = vault();
    add_account(&mut v, "Cash", "checking");
    let first = add_account(&mut v, "First 401(k)", "retirement");
    let second = add_account(&mut v, "Second 401(k)", "retirement");
    for account in [first, second] {
        v.set_balance(account, "2025-12-31", Cents(1_000_00))
            .unwrap();
    }
    let mut plan = v.retirement_template().unwrap().plan;
    plan.people[0].birth_year = 1950;
    v.save_retirement_plan(0, &plan).unwrap();

    // Distribute a $200 payment between two plans that each require $100.
    for shift in -5_i64..=5 {
        for (account, taken) in [(first, 100_00 + shift), (second, 100_00 - shift)] {
            v.save_rmd_figures(
                2026,
                account,
                RmdFigures {
                    required: Some(Cents(100_00)),
                    taken: Some(Cents(taken)),
                },
            )
            .unwrap();
        }
        let tracker = v.rmd_tracker(2026, "2026-12-31").unwrap();
        let owner = tracker
            .people
            .iter()
            .find(|p| p.id == plan.people[0].id)
            .unwrap();
        assert_eq!(
            (owner.required, owner.taken),
            (Cents(200_00), Cents(200_00))
        );
        assert_eq!(owner.remaining, Cents(shift.abs()), "{shift} cents shifted");
    }
}

#[test]
fn survivor_spending_uses_the_last_twelve_months_then_inflation_and_the_survivor_share() {
    let (_dir, mut v) = vault();
    let bank = add_account(&mut v, "Cash", "checking");
    let groceries = category(&v, "Food / Groceries");
    for (date, cents) in [
        ("2025-06-30", -900_00),
        ("2025-07-01", -600_00),
        ("2026-06-30", -400_00),
        ("2026-07-01", -800_00),
    ] {
        post(&mut v, bank, date, "Groceries", cents, groceries);
    }
    let mut plan = v.retirement_template().unwrap().plan;
    plan.dollars_year = 2026;
    plan.first_year = 2027;
    plan.years = 2;
    plan.people[0].birth_year = 1960;
    plan.people[1].birth_year = 1962;
    plan.assumptions.inflation_percent = 10.0;
    plan.survivor_spending_percent = 60.0;
    plan.income = vec![Stream {
        id: "pension".into(),
        name: "Pension".into(),
        owner: plan.people[0].id.clone(),
        kind: IncomeKind::Pension,
        monthly: Cents(100_00),
        start: "2026-01".into(),
        end: None,
        cola: false,
        earns_percent: None,
        already_paying: None,
    }];
    v.save_retirement_plan(0, &plan).unwrap();

    let view = v.survivor_view("2026-06-30").unwrap();
    let [base, first, second] = view.scenarios.as_slice() else {
        panic!(
            "expected the current plan and both survivors: {:?}",
            view.notes
        );
    };
    assert_eq!(base.years[0].everyday, Cents(1_100_00));
    assert_eq!(base.years[0].coverage_percent, Some(109.1));
    assert_eq!(base.years[1].everyday, Cents(1_210_00));
    for scenario in [first, second] {
        assert_eq!(scenario.years[0].everyday, Cents(660_00));
        assert_eq!(scenario.years[0].coverage_percent, Some(181.8));
        assert_eq!(scenario.years[1].everyday, Cents(726_00));
    }
}

#[test]
fn a_single_person_household_shows_only_the_current_plan() {
    let (_dir, mut v) = vault();
    add_account(&mut v, "Cash", "checking");
    let original = v.household().unwrap();
    let mut single = original.clone();
    single.people.truncate(1);
    assert!(matches!(v.save_household(&single), Err(Error::Invalid(_))));
    assert_eq!(v.household().unwrap(), original);

    single.filing_status = "single".into();
    single.people[0].birth_date = Some("1962-06-01".into());
    v.save_household(&single).unwrap();
    let mut plan = v.retirement_template().unwrap().plan;
    plan.dollars_year = 2026;
    plan.first_year = 2027;
    plan.years = 1;
    v.save_retirement_plan(0, &plan).unwrap();
    let view = v.survivor_view("2025-12-31").unwrap();
    assert_eq!(view.death_year, 2026);
    let [base] = view.scenarios.as_slice() else {
        panic!("expected one scenario")
    };
    assert_eq!(base.dies, None);
    assert!(!base.years[0].joint);
    assert_eq!(base.years[0].coverage_percent, None);
}

#[test]
fn a_split_purchase_follows_its_categories_again_after_a_tier_override_is_cleared() {
    let (_dir, mut v) = vault();
    let bank = add_account(&mut v, "Cash", "checking");
    let food = category(&v, "Food / Groceries");
    let repairs = category(&v, "Housing / Maintenance");
    v.set_category_tier(category(&v, "Housing"), Some("big_ticket"))
        .unwrap();
    let date = "2025-01-31";
    let mixed = post(&mut v, bank, date, "Mixed purchase", -100_00, food);
    v.set_splits(mixed, vec![part(food, -29_99), part(repairs, -70_01)])
        .unwrap();
    let exact = post(&mut v, bank, date, "At threshold", -50_00, food);
    post(&mut v, bank, date, "Below threshold", -49_99, food);
    let candidates = v.big_ticket_candidates(date, date, Cents(50_00)).unwrap();
    assert_eq!(
        candidates
            .iter()
            .map(|c| c.transaction_id)
            .collect::<Vec<_>>(),
        [exact]
    );

    for (override_tier, everyday, big_ticket) in [
        (None, 129_98, 70_01),
        (Some(true), 99_99, 100_00),
        (Some(false), 199_99, 0),
        (None, 129_98, 70_01),
    ] {
        v.set_transaction_big_ticket(mixed, override_tier).unwrap();
        let total = v.tier_report("2025-01", "2025-01").unwrap().total;
        assert_eq!(
            (total.everyday, total.big_ticket),
            (Cents(everyday), Cents(big_ticket)),
            "{override_tier:?}"
        );
    }
}

#[test]
fn quarterly_bills_at_the_threshold_share_one_reserve_to_the_cent() {
    let (_dir, mut v) = vault();
    let bank = add_account(&mut v, "Cash", "checking");
    let insurance = category(&v, "Insurance");
    for (name, first, last) in [
        ("Basic policy", 25_00, 25_00),
        ("Small policy", 24_99, 24_99),
        ("Rider", 50_00, 100_00),
        ("Irregular charge", 50_00, 100_01),
    ] {
        post(&mut v, bank, "2024-10-01", name, -first, insurance);
        post(&mut v, bank, "2025-01-01", name, -last, insurance);
    }
    let mut schedule = VirtualSchedule {
        id: 0,
        name: "Policy reserve".into(),
        kind: "set_aside".into(),
        amount: Cents(125_00),
        day: 1,
        start_month: "2025-02".into(),
        end_month: Some("2025-02".into()),
        category_id: insurance,
        income_category_id: None,
    };
    for (amount, funded) in [(125_00, true), (124_99, false)] {
        schedule.amount = Cents(amount);
        schedule.id = v.save_virtual_schedule(schedule.clone()).unwrap();
        let bills = v.lumpy_bills("2025-02-28").unwrap();
        assert_eq!(
            bills
                .iter()
                .map(|b| (b.name.as_str(), b.period_months, b.monthly))
                .collect::<Vec<_>>(),
            [("Rider", 3, Cents(34_00)), ("Basic policy", 3, Cents(9_00))]
        );
        for bill in bills {
            assert_eq!(bill.reserve, Some(Cents(amount)));
            assert_eq!(bill.reserve_needed, Some(Cents(125_00)));
            assert_eq!(bill.funded, Some(funded));
        }
    }
}

#[test]
fn changing_a_gross_up_to_a_one_month_set_aside_counts_only_that_months_bills_and_refunds() {
    let (_dir, mut v) = vault();
    let bank = add_account(&mut v, "Cash", "checking");
    let expense = category(&v, "Housing / Property tax");
    let income = category(&v, "Income / Other income");
    for (date, cents) in [
        ("2024-12-31", -400_00),
        ("2025-01-01", -30_00),
        ("2025-01-31", 2_00),
        ("2025-02-01", -5_00),
    ] {
        post(&mut v, bank, date, "County adjustment", cents, expense);
    }
    let mut schedule = VirtualSchedule {
        id: 0,
        name: "Monthly adjustment".into(),
        kind: "gross_up".into(),
        amount: Cents(12_34),
        day: 28,
        start_month: "2024-12".into(),
        end_month: Some("2025-02".into()),
        category_id: expense,
        income_category_id: Some(income),
    };
    schedule.id = v.save_virtual_schedule(schedule.clone()).unwrap();
    let entries = v
        .virtual_entries("2024-11-01", "2025-03-31", Some(category(&v, "Income")))
        .unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|e| (e.date.as_str(), e.amount))
            .collect::<Vec<_>>(),
        [
            ("2025-02-28", Cents(12_34)),
            ("2025-01-28", Cents(12_34)),
            ("2024-12-28", Cents(12_34))
        ]
    );
    let reversed = VirtualSchedule {
        end_month: Some("2024-11".into()),
        ..schedule.clone()
    };
    assert!(matches!(
        v.save_virtual_schedule(reversed),
        Err(Error::Invalid(_))
    ));
    assert_eq!(v.virtual_schedules().unwrap()[0].schedule, schedule);

    schedule.kind = "set_aside".into();
    schedule.start_month = "2025-01".into();
    schedule.end_month = Some("2025-01".into());
    assert_eq!(
        v.save_virtual_schedule(schedule.clone()).unwrap(),
        schedule.id
    );
    let rows = v.virtual_schedules().unwrap();
    let [row] = rows.as_slice() else {
        panic!("expected one edited schedule")
    };
    assert_eq!(row.schedule.income_category_id, None);
    assert_eq!(
        (row.charged, row.paid, row.reserve),
        (Cents(12_34), Cents(28_00), Cents(-15_66))
    );
    let entries = v.virtual_entries("2024-11-01", "2025-03-31", None).unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|e| (e.date.as_str(), e.role.as_str(), e.amount))
            .collect::<Vec<_>>(),
        [
            ("2025-01-31", "paid", Cents(-2_00)),
            ("2025-01-28", "charge", Cents(-12_34)),
            ("2025-01-01", "paid", Cents(30_00))
        ]
    );
}
