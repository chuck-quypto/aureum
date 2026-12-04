use super::plan_for_paycheck;
use crate::{
    Cents,
    retirement::{self, Bucket, GivingDeduction, Plan, Result, Tables, YearRow},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const SURVIVOR_AMOUNT_ERROR: &str = "The survivor amounts are too large to calculate.";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SurvivorPenaltyRequest {
    pub survivor_spending_ratio_bps: i32,
    pub pre_transition_roth_conversion_cents: Cents,
    pub withdrawal_rate_bps: i32,
}

impl Default for SurvivorPenaltyRequest {
    fn default() -> Self {
        Self {
            survivor_spending_ratio_bps: 8_000,
            pre_transition_roth_conversion_cents: Cents::ZERO,
            withdrawal_rate_bps: 400,
        }
    }
}

impl SurvivorPenaltyRequest {
    pub fn validate(self) -> Result<()> {
        if !(5_000..=10_000).contains(&self.survivor_spending_ratio_bps) {
            return Err("Set survivor spending between 50% and 100% of joint spending.".into());
        }
        if !(0..=50_000_000).contains(&self.pre_transition_roth_conversion_cents.0) {
            return Err("Set the pre-transition Roth conversion between $0 and $500,000.".into());
        }
        if !(100..=1_000).contains(&self.withdrawal_rate_bps) {
            return Err("Set the assumed withdrawal rate between 1% and 10%.".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SurvivorConversionMitigation {
    pub applied_conversion_cents: Cents,
    pub estimated_annual_taxable_reduction_cents: Cents,
    pub mitigated_survivor_tax_cents: Cents,
    pub mitigated_survivor_irmaa_cents: Cents,
    pub annual_tax_and_irmaa_saved_cents: Cents,
    pub summary_note: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SurvivorPenaltyReport {
    pub as_of_year: i32,
    pub is_joint_plan: bool,
    pub joint_spending_cents: Cents,
    pub survivor_spending_cents: Cents,
    pub joint_ss_income_cents: Cents,
    pub survivor_ss_income_cents: Cents,
    pub ss_income_drop_cents: Cents,
    pub joint_federal_tax_cents: Cents,
    pub survivor_federal_tax_cents: Cents,
    pub federal_tax_delta_cents: Cents,
    pub joint_irmaa_cents: Cents,
    pub survivor_irmaa_cents: Cents,
    pub irmaa_delta_cents: Cents,
    pub total_tax_and_irmaa_jump_cents: Cents,
    pub survivor_net_annual_gap_cents: Cents,
    pub conversion_mitigation: Option<SurvivorConversionMitigation>,
    pub summary_note: String,
}

pub fn survivor_penalty(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    upcoming_year: i32,
    request: SurvivorPenaltyRequest,
) -> Result<SurvivorPenaltyReport> {
    request.validate()?;
    let joint_plan = plan_for_paycheck(plan, upcoming_year, 0)?;
    let as_of_year = joint_plan.first_year;
    let joint_row = first_year(&joint_plan, balances)?;
    let is_joint_plan = joint_plan.joint_in(as_of_year);

    let mut survivor_plan = joint_plan.clone();
    let survivor_row = if is_joint_plan {
        if survivor_plan.people.len() != 2 {
            return Err(
                "Add both spouses to model the transition from joint to single filing.".into(),
            );
        }
        let survivor = retirement::higher_social_security_person(&survivor_plan, as_of_year)?;
        let deceased = survivor_plan
            .people
            .iter_mut()
            .enumerate()
            .find(|(index, _)| *index != survivor)
            .map(|(_, person)| person)
            .ok_or("A joint plan needs two people to model a survivor.")?;
        let last_alive_year = as_of_year - 1;
        if last_alive_year < deceased.birth_year {
            return Err(format!("Check {}'s birth year.", deceased.name));
        }
        deceased.through_age = Some(last_alive_year - deceased.birth_year);
        survivor_plan.survivor_spending_percent =
            f64::from(request.survivor_spending_ratio_bps) / 100.0;
        retirement::survivor_paycheck_projection(&joint_plan, &survivor_plan, balances)?
            .years
            .into_iter()
            .next()
            .ok_or("The survivor projection has no modeled year.")?
    } else {
        joint_row.clone()
    };

    let tables = Tables::load()?;
    let joint_irmaa = tables.irmaa_for_income_year(&joint_plan, as_of_year, joint_row.agi);
    let survivor_irmaa = tables.irmaa_for_income_year(&survivor_plan, as_of_year, survivor_row.agi);
    let federal_tax_delta = delta(survivor_row.federal_tax, joint_row.federal_tax)?;
    let irmaa_delta = delta(survivor_irmaa, joint_irmaa)?;
    let total_tax_and_irmaa = federal_tax_delta
        .checked_add(irmaa_delta)
        .ok_or(SURVIVOR_AMOUNT_ERROR)?;
    let ss_drop = delta(joint_row.social_security, survivor_row.social_security)?;
    let spending_gap = i128::from(survivor_row.spending.0) - i128::from(joint_row.spending.0)
        + i128::from(ss_drop.0)
        + i128::from(total_tax_and_irmaa.0);
    let survivor_net_annual_gap =
        Cents(i64::try_from(spending_gap).map_err(|_| SURVIVOR_AMOUNT_ERROR)?);

    let conversion_mitigation = if request.pre_transition_roth_conversion_cents > Cents::ZERO {
        mitigation(
            &tables,
            &survivor_plan,
            &survivor_row,
            balances,
            request,
            survivor_irmaa,
        )?
    } else {
        None
    };
    let summary_note = if is_joint_plan {
        format!(
            "The {as_of_year} comparison models joint filing against one surviving spouse filing Single. IRMAA uses this year's income and estimates premiums two years later."
        )
    } else {
        format!(
            "The plan already files Single in {as_of_year}; no joint-to-single transition or Social Security survivor drop is modeled."
        )
    };

    Ok(SurvivorPenaltyReport {
        as_of_year,
        is_joint_plan,
        joint_spending_cents: joint_row.spending,
        survivor_spending_cents: survivor_row.spending,
        joint_ss_income_cents: joint_row.social_security,
        survivor_ss_income_cents: survivor_row.social_security,
        ss_income_drop_cents: ss_drop,
        joint_federal_tax_cents: joint_row.federal_tax,
        survivor_federal_tax_cents: survivor_row.federal_tax,
        federal_tax_delta_cents: federal_tax_delta,
        joint_irmaa_cents: joint_irmaa,
        survivor_irmaa_cents: survivor_irmaa,
        irmaa_delta_cents: irmaa_delta,
        total_tax_and_irmaa_jump_cents: total_tax_and_irmaa,
        survivor_net_annual_gap_cents: survivor_net_annual_gap,
        conversion_mitigation,
        summary_note,
    })
}

fn first_year(plan: &Plan, balances: &BTreeMap<i64, Cents>) -> Result<YearRow> {
    retirement::paycheck_projection(plan, balances, 0.0)?
        .years
        .into_iter()
        .next()
        .ok_or_else(|| "The survivor projection has no modeled year.".into())
}

fn mitigation(
    tables: &Tables,
    plan: &Plan,
    row: &YearRow,
    balances: &BTreeMap<i64, Cents>,
    request: SurvivorPenaltyRequest,
    baseline_irmaa: Cents,
) -> Result<Option<SurvivorConversionMitigation>> {
    let pre_tax_balance = plan
        .accounts
        .iter()
        .filter(|account| account.bucket == Bucket::Traditional)
        .try_fold(0i128, |total, account| {
            total.checked_add(i128::from(account.opening_balance(balances).0))
        })
        .ok_or(SURVIVOR_AMOUNT_ERROR)?;
    if pre_tax_balance == 0 {
        return Ok(None);
    }
    let applied = Cents(
        i64::try_from(
            i128::from(request.pre_transition_roth_conversion_cents.0).min(pre_tax_balance),
        )
        .map_err(|_| SURVIVOR_AMOUNT_ERROR)?,
    );
    let assumed_reduction =
        i64::try_from(i128::from(applied.0) * i128::from(request.withdrawal_rate_bps) / 10_000)
            .map_err(|_| SURVIVOR_AMOUNT_ERROR)?;
    let taxable_pre_tax_income = i128::from(row.rmd.0)
        + i128::from(row.conversions.0)
        + i128::from(
            row.withdrawals
                .get(&Bucket::Traditional)
                .copied()
                .unwrap_or_default()
                .0,
        );
    let reduction = Cents(
        i64::try_from(i128::from(assumed_reduction).min(taxable_pre_tax_income.max(0)))
            .map_err(|_| SURVIVOR_AMOUNT_ERROR)?,
    );
    let mut reduced_row = row.clone();
    reduce_pre_tax_income(&mut reduced_row, reduction)?;
    let tax = tables.preview_tax(
        plan,
        &reduced_row,
        Cents::ZERO,
        Cents::ZERO,
        GivingDeduction::Standard,
    )?;
    let mitigated_tax = Cents(tax.tax);
    let mitigated_irmaa = tables.irmaa_for_income_year(plan, row.year, Cents(tax.agi));
    let before = row
        .federal_tax
        .checked_add(baseline_irmaa)
        .ok_or(SURVIVOR_AMOUNT_ERROR)?;
    let after = mitigated_tax
        .checked_add(mitigated_irmaa)
        .ok_or(SURVIVOR_AMOUNT_ERROR)?;
    let saved = delta(before, after)?;
    Ok(Some(SurvivorConversionMitigation {
        applied_conversion_cents: applied,
        estimated_annual_taxable_reduction_cents: reduction,
        mitigated_survivor_tax_cents: mitigated_tax,
        mitigated_survivor_irmaa_cents: mitigated_irmaa,
        annual_tax_and_irmaa_saved_cents: saved,
        summary_note: format!(
            "An estimated {} annual reduction in taxable pre-tax withdrawals saves {} in federal tax and IRMAA; this excludes tax paid on the conversion itself.",
            reduction, saved
        ),
    }))
}

fn reduce_pre_tax_income(row: &mut YearRow, reduction: Cents) -> Result<()> {
    let mut remaining = reduction.0;
    for income in [
        &mut row.rmd,
        &mut row.conversions,
        row.withdrawals.entry(Bucket::Traditional).or_default(),
    ] {
        let amount = income.0.min(remaining);
        income.0 = income.0.checked_sub(amount).ok_or(SURVIVOR_AMOUNT_ERROR)?;
        remaining = remaining.checked_sub(amount).ok_or(SURVIVOR_AMOUNT_ERROR)?;
    }
    if remaining != 0 {
        return Err(SURVIVOR_AMOUNT_ERROR.into());
    }
    Ok(())
}

fn delta(after: Cents, before: Cents) -> Result<Cents> {
    i64::try_from(i128::from(after.0) - i128::from(before.0))
        .map(Cents)
        .map_err(|_| SURVIVOR_AMOUNT_ERROR.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retirement::{Assumptions, IncomeKind, Person, PlanAccount, Stream, Tables};

    fn plan() -> (Plan, BTreeMap<i64, Cents>) {
        let plan = Plan {
            name: "Synthetic survivor test".into(),
            dollars_year: 2026,
            first_year: 2027,
            years: 10,
            people: vec![
                Person {
                    id: "a".into(),
                    name: "Person A".into(),
                    birth_year: 1958,
                    through_age: None,
                },
                Person {
                    id: "b".into(),
                    name: "Person B".into(),
                    birth_year: 1960,
                    through_age: None,
                },
            ],
            accounts: vec![
                PlanAccount {
                    account_id: 1,
                    name: "Synthetic pre-tax".into(),
                    owner: "a".into(),
                    bucket: Bucket::Traditional,
                    stocks_percent: 50.0,
                    gain_percent: None,
                    inherited: false,
                },
                PlanAccount {
                    account_id: 2,
                    name: "Synthetic Roth".into(),
                    owner: "a".into(),
                    bucket: Bucket::Roth,
                    stocks_percent: 50.0,
                    gain_percent: None,
                    inherited: false,
                },
                PlanAccount {
                    account_id: 3,
                    name: "Synthetic cash".into(),
                    owner: "a".into(),
                    bucket: Bucket::Cash,
                    stocks_percent: 0.0,
                    gain_percent: None,
                    inherited: false,
                },
            ],
            income: vec![
                Stream {
                    id: "ss-a".into(),
                    name: "Social Security A".into(),
                    kind: IncomeKind::SocialSecurity,
                    owner: "a".into(),
                    monthly: Cents(350_000),
                    start: "2026-01".into(),
                    end: None,
                    cola: false,
                    earns_percent: None,
                    already_paying: None,
                },
                Stream {
                    id: "ss-b".into(),
                    name: "Social Security B".into(),
                    kind: IncomeKind::SocialSecurity,
                    owner: "b".into(),
                    monthly: Cents(180_000),
                    start: "2026-01".into(),
                    end: None,
                    cola: false,
                    earns_percent: None,
                    already_paying: None,
                },
                Stream {
                    id: "pension-a".into(),
                    name: "Synthetic pension".into(),
                    kind: IncomeKind::Pension,
                    owner: "a".into(),
                    monthly: Cents(600_000),
                    start: "2026-01".into(),
                    end: None,
                    cola: false,
                    earns_percent: None,
                    already_paying: None,
                },
            ],
            monthly_spending: Cents(1_750_000),
            assumptions: Assumptions::default(),
            withdrawal_order: Bucket::DEFAULT_ORDER.to_vec(),
            roth_conversions: vec![],
            state: None,
            state_tax_override_bps: None,
            filing_status: None,
            survivor_spending_percent: 80.0,
            spending: Default::default(),
            part_b_monthly: None,
            two_budgets: None,
        };
        (
            plan,
            BTreeMap::from([
                (1, Cents(100_000_000)),
                (2, Cents(20_000_000)),
                (3, Cents::ZERO),
            ]),
        )
    }

    #[test]
    fn joint_to_single_uses_compressed_federal_deduction_and_brackets() {
        let (plan, balances) = plan();
        let report =
            survivor_penalty(&plan, &balances, 2027, SurvivorPenaltyRequest::default()).unwrap();
        let tables = Tables::load().unwrap();
        assert!(report.is_joint_plan);
        assert!(report.survivor_federal_tax_cents > report.joint_federal_tax_cents);
        assert!(tables.federal.standard > tables.single.standard);
        assert!(report.federal_tax_delta_cents > Cents::ZERO);
    }

    #[test]
    fn irmaa_threshold_compresses_and_the_higher_social_security_benefit_remains() {
        let (mut plan, balances) = plan();
        let tables = Tables::load().unwrap();
        let single = tables.irmaa.single_thresholds[0] * 100;
        let joint = tables.irmaa.joint_thresholds[0] * 100;
        let pension_annual = single + (joint - single) / 4;
        plan.income[2].monthly = Cents(pension_annual / 12);
        let report =
            survivor_penalty(&plan, &balances, 2027, SurvivorPenaltyRequest::default()).unwrap();
        assert_eq!(report.joint_ss_income_cents, Cents(6_360_000));
        assert_eq!(report.survivor_ss_income_cents, Cents(4_200_000));
        assert_eq!(report.ss_income_drop_cents, Cents(2_160_000));
        assert!(report.survivor_irmaa_cents > report.joint_irmaa_cents);
        assert!(report.irmaa_delta_cents > Cents::ZERO);
    }

    #[test]
    fn survivor_spending_uses_the_requested_ratio() {
        let (plan, balances) = plan();
        let report = survivor_penalty(
            &plan,
            &balances,
            2027,
            SurvivorPenaltyRequest {
                survivor_spending_ratio_bps: 6_500,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            report.survivor_spending_cents,
            Cents((i128::from(report.joint_spending_cents.0) * 6_500 / 10_000) as i64)
        );
    }

    #[test]
    fn roth_conversion_estimates_and_caps_annual_taxable_income_reduction() {
        let (plan, balances) = plan();
        let report = survivor_penalty(
            &plan,
            &balances,
            2027,
            SurvivorPenaltyRequest {
                pre_transition_roth_conversion_cents: Cents(10_000_000),
                withdrawal_rate_bps: 1_000,
                ..Default::default()
            },
        )
        .unwrap();
        let mitigation = report.conversion_mitigation.unwrap();
        assert_eq!(mitigation.applied_conversion_cents, Cents(10_000_000));
        assert_eq!(
            mitigation.estimated_annual_taxable_reduction_cents,
            Cents(1_000_000)
        );
        assert!(mitigation.mitigated_survivor_tax_cents < report.survivor_federal_tax_cents);
        assert!(mitigation.annual_tax_and_irmaa_saved_cents > Cents::ZERO);

        let capped = survivor_penalty(
            &plan,
            &balances,
            2027,
            SurvivorPenaltyRequest {
                pre_transition_roth_conversion_cents: Cents(50_000_000),
                ..Default::default()
            },
        )
        .unwrap()
        .conversion_mitigation
        .unwrap();
        assert_eq!(capped.applied_conversion_cents, Cents(50_000_000));
        assert!(capped.estimated_annual_taxable_reduction_cents <= Cents(2_000_000));

        let limited_balance = BTreeMap::from([
            (1, Cents(2_000_000)),
            (2, Cents(20_000_000)),
            (3, Cents::ZERO),
        ]);
        let capped = survivor_penalty(
            &plan,
            &limited_balance,
            2027,
            SurvivorPenaltyRequest {
                pre_transition_roth_conversion_cents: Cents(50_000_000),
                ..Default::default()
            },
        )
        .unwrap()
        .conversion_mitigation
        .unwrap();
        assert_eq!(capped.applied_conversion_cents, Cents(2_000_000));

        let no_pre_tax_balance =
            BTreeMap::from([(1, Cents::ZERO), (2, Cents(20_000_000)), (3, Cents::ZERO)]);
        let report = survivor_penalty(
            &plan,
            &no_pre_tax_balance,
            2027,
            SurvivorPenaltyRequest {
                pre_transition_roth_conversion_cents: Cents(50_000_000),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(report.conversion_mitigation.is_none());
    }

    #[test]
    fn an_already_single_plan_reports_no_transition() {
        let (mut plan, balances) = plan();
        plan.filing_status = Some("single".into());
        let report =
            survivor_penalty(&plan, &balances, 2027, SurvivorPenaltyRequest::default()).unwrap();
        assert!(!report.is_joint_plan);
        assert_eq!(report.ss_income_drop_cents, Cents::ZERO);
        assert_eq!(report.federal_tax_delta_cents, Cents::ZERO);
        assert!(report.summary_note.contains("already files Single"));
    }

    #[test]
    fn request_defaults_and_bounds_are_strict() {
        assert_eq!(
            serde_json::from_str::<SurvivorPenaltyRequest>("{}").unwrap(),
            SurvivorPenaltyRequest::default()
        );
        for request in [
            SurvivorPenaltyRequest {
                survivor_spending_ratio_bps: 4_999,
                ..Default::default()
            },
            SurvivorPenaltyRequest {
                survivor_spending_ratio_bps: 10_001,
                ..Default::default()
            },
            SurvivorPenaltyRequest {
                pre_transition_roth_conversion_cents: Cents(-1),
                ..Default::default()
            },
            SurvivorPenaltyRequest {
                pre_transition_roth_conversion_cents: Cents(50_000_001),
                ..Default::default()
            },
            SurvivorPenaltyRequest {
                withdrawal_rate_bps: 99,
                ..Default::default()
            },
            SurvivorPenaltyRequest {
                withdrawal_rate_bps: 1_001,
                ..Default::default()
            },
        ] {
            assert!(request.validate().is_err());
        }
        assert!(serde_json::from_str::<SurvivorPenaltyRequest>(r#"{"unexpected":true}"#).is_err());
    }

    #[test]
    fn checkin_packet_includes_survivor_and_escapes_user_text() {
        let (mut plan, balances) = plan();
        plan.name = "<script src=\"https://example.invalid\"></script>".into();
        let packet = crate::cockpit::checkin_packet(
            &plan,
            &balances,
            &BTreeMap::new(),
            2027,
            "2026-12-02",
            crate::cockpit::CheckInRequest {
                survivor: Some(SurvivorPenaltyRequest::default()),
                ..Default::default()
            },
            crate::cockpit::CheckInSnapshots::default(),
        )
        .unwrap();
        assert!(packet.markdown.contains("Survivor / Widow's Tax Penalty"));
        assert!(packet.html.contains("&lt;script"));
        assert!(!packet.html.contains("<script"));
        assert!(!packet.html.contains("<a "));
        assert!(!packet.html.contains("href="));
        assert!(!packet.html.contains("https://"));
    }

    #[test]
    fn survivor_penalty_allows_future_roth_conversions_and_dollars_year_transition() {
        let (mut plan, balances) = plan();
        plan.first_year = plan.dollars_year;
        plan.roth_conversions.push(crate::retirement::Conversion {
            year: plan.first_year + 2,
            amount: Cents(2_500_000),
        });
        let report = survivor_penalty(
            &plan,
            &balances,
            plan.first_year,
            SurvivorPenaltyRequest::default(),
        )
        .unwrap();
        assert!(report.is_joint_plan);
        assert_eq!(report.as_of_year, plan.dollars_year);
        assert!(report.ss_income_drop_cents > Cents::ZERO);
        assert!(report.survivor_spending_cents < report.joint_spending_cents);
        assert!(report.federal_tax_delta_cents != Cents::ZERO);
    }

    #[test]
    fn survivor_penalty_preserves_multi_year_two_budgets_spend_down() {
        let (mut plan, balances) = plan();
        plan.two_budgets = Some(crate::retirement::TwoBudgetPlan {
            everyday_monthly: Cents(400_000),
            decum_rate_percent: 4.0,
            projects: Vec::new(),
            spend_down: true,
        });
        let report =
            survivor_penalty(&plan, &balances, 2027, SurvivorPenaltyRequest::default()).unwrap();
        let total_balance: i64 = balances.values().map(|c| c.0).sum();
        assert!(
            report.joint_spending_cents.0 < total_balance / 2,
            "multi-year spend_down should not liquidate the entire portfolio in year 1: {}",
            report.joint_spending_cents
        );
    }
}
