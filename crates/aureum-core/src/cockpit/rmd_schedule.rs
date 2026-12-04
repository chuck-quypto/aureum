//! A calendar-year projection of the primary owner's pre-tax distributions.

use crate::{
    Cents,
    federal_tax::qcd_limit,
    retirement::{Bucket, Plan, Result, rmd_age},
    tax_year::rmd_required,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const AMOUNT_ERROR: &str = "The balances are too large for the RMD schedule.";

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RmdScheduleRequest {
    pub horizon_years: u32,
    pub planned_annual_qcd_cents: Cents,
    pub planned_annual_roth_conversion_cents: Cents,
    pub expected_growth_bps: i32,
    pub ytd_rmd_taken_cents: Cents,
}

impl Default for RmdScheduleRequest {
    fn default() -> Self {
        Self {
            horizon_years: 10,
            planned_annual_qcd_cents: Cents::ZERO,
            planned_annual_roth_conversion_cents: Cents::ZERO,
            expected_growth_bps: 500,
            ytd_rmd_taken_cents: Cents::ZERO,
        }
    }
}

impl RmdScheduleRequest {
    pub fn validate(self) -> Result<()> {
        if !(1..=15).contains(&self.horizon_years) {
            return Err("Choose between 1 and 15 years for the RMD schedule.".into());
        }
        if !(0..=20_000_000).contains(&self.planned_annual_qcd_cents.0) {
            return Err("The planned annual QCD must be between $0 and $200,000.".into());
        }
        if !(0..=50_000_000).contains(&self.planned_annual_roth_conversion_cents.0) {
            return Err(
                "The planned annual Roth conversion must be between $0 and $500,000.".into(),
            );
        }
        if !(-500..=1200).contains(&self.expected_growth_bps) {
            return Err("Expected growth must be between -5% and 12%.".into());
        }
        if !(0..=100_000_000).contains(&self.ytd_rmd_taken_cents.0) {
            return Err("The RMD taken so far must be between $0 and $1,000,000.".into());
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Serialize)]
pub struct RmdScheduleYearRow {
    pub year: i32,
    pub owner_age: Option<u32>,
    pub start_pretax_cents: Cents,
    pub rmd_required_cents: Cents,
    pub qcd_applied_cents: Cents,
    pub taxable_rmd_cents: Cents,
    pub roth_conversion_cents: Cents,
    pub end_pretax_cents: Cents,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct RmdScheduleReport {
    pub as_of_year: i32,
    /// The SECURE 2.0 reference age. Earlier cohorts use their historical RMD rules in the schedule.
    pub rmd_start_age: u32,
    pub current_owner_age: Option<u32>,
    pub starting_pretax_cents: Cents,
    pub current_year_rmd_required_cents: Cents,
    pub current_year_rmd_taken_cents: Cents,
    pub current_year_rmd_remaining_cents: Cents,
    pub potential_penalty_25pct_cents: Cents,
    pub corrected_penalty_10pct_cents: Cents,
    pub total_baseline_rmd_cents: Cents,
    pub total_planned_rmd_cents: Cents,
    pub total_qcd_applied_cents: Cents,
    pub total_taxable_rmd_cents: Cents,
    pub taxable_rmd_reduction_cents: Cents,
    pub rows: Vec<RmdScheduleYearRow>,
    pub summary_note: String,
}

fn scale(amount: Cents, bps: i32) -> Result<Cents> {
    let rounded = (i128::from(amount.0) * i128::from(bps) + 5_000) / 10_000;
    Ok(Cents(i64::try_from(rounded).map_err(|_| AMOUNT_ERROR)?))
}

/// Project from balances at the previous year-end (or estimates of those balances).
pub fn rmd_schedule(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    as_of_year: i32,
    request: RmdScheduleRequest,
) -> Result<RmdScheduleReport> {
    request.validate()?;
    if !(1900..=2200).contains(&as_of_year) {
        return Err("The RMD schedule year is out of range.".into());
    }
    let owner = plan.people.first();
    let birth_year = owner.map(|p| p.birth_year);
    if birth_year.is_some_and(|born| !(1900..=2200).contains(&born)) {
        return Err("Enter a valid birth year for the plan's primary owner.".into());
    }
    let starting_pretax_cents = plan
        .accounts
        .iter()
        .filter(|a| a.bucket == Bucket::Traditional && owner.is_none_or(|p| a.owner == p.id))
        .map(|a| a.opening_balance(balances))
        .try_fold(Cents::ZERO, Cents::checked_add)
        .ok_or(AMOUNT_ERROR)?;
    let age_at = |year: i32| birth_year.and_then(|born| u32::try_from(year - born).ok());
    let required = |year, balance| {
        birth_year.map_or(Ok(Cents::ZERO), |born| rmd_required(born, year, balance))
    };
    let current_owner_age = age_at(as_of_year);
    let current_year_rmd_required_cents = required(as_of_year, starting_pretax_cents)?;
    let current_year_rmd_remaining_cents = current_year_rmd_required_cents
        .checked_sub(request.ytd_rmd_taken_cents)
        .ok_or(AMOUNT_ERROR)?
        .max(Cents::ZERO);

    let growth = 10_000 + request.expected_growth_bps;
    let mut baseline = starting_pretax_cents;
    let mut planned = starting_pretax_cents;
    let mut total_baseline_rmd_cents = Cents::ZERO;
    let mut total_planned_rmd_cents = Cents::ZERO;
    let mut total_qcd_applied_cents = Cents::ZERO;
    let mut rows = Vec::with_capacity(request.horizon_years as usize);
    for year in as_of_year..as_of_year + request.horizon_years as i32 {
        let baseline_rmd = required(year, baseline)?;
        let rmd = required(year, planned)?;
        let owner_age = age_at(year);
        let qcd_room = if year == as_of_year {
            current_year_rmd_remaining_cents
        } else {
            rmd
        };
        let qcd_applied_cents = if owner_age.is_some_and(|age| age >= 71) {
            request
                .planned_annual_qcd_cents
                .min(qcd_limit(year))
                .min(qcd_room)
        } else {
            Cents::ZERO
        };
        let after_rmd = planned.checked_sub(rmd).ok_or(AMOUNT_ERROR)?;
        let roth_conversion_cents = request.planned_annual_roth_conversion_cents.min(after_rmd);
        let end_pretax_cents = scale(
            after_rmd
                .checked_sub(roth_conversion_cents)
                .ok_or(AMOUNT_ERROR)?,
            growth,
        )?;
        rows.push(RmdScheduleYearRow {
            year,
            owner_age,
            start_pretax_cents: planned,
            rmd_required_cents: rmd,
            qcd_applied_cents,
            taxable_rmd_cents: rmd.checked_sub(qcd_applied_cents).ok_or(AMOUNT_ERROR)?,
            roth_conversion_cents,
            end_pretax_cents,
        });
        baseline = scale(
            baseline.checked_sub(baseline_rmd).ok_or(AMOUNT_ERROR)?,
            growth,
        )?;
        planned = end_pretax_cents;
        total_baseline_rmd_cents = total_baseline_rmd_cents
            .checked_add(baseline_rmd)
            .ok_or(AMOUNT_ERROR)?;
        total_planned_rmd_cents = total_planned_rmd_cents
            .checked_add(rmd)
            .ok_or(AMOUNT_ERROR)?;
        total_qcd_applied_cents = total_qcd_applied_cents
            .checked_add(qcd_applied_cents)
            .ok_or(AMOUNT_ERROR)?;
    }
    let total_taxable_rmd_cents = total_planned_rmd_cents
        .checked_sub(total_qcd_applied_cents)
        .ok_or(AMOUNT_ERROR)?;
    let taxable_rmd_reduction_cents = total_baseline_rmd_cents
        .checked_sub(total_taxable_rmd_cents)
        .ok_or(AMOUNT_ERROR)?;

    let mut summary_note = owner.map_or_else(
        || "Add the primary owner's birth year to estimate RMDs.".into(),
        |p| {
            format!(
                "This schedule covers the pre-tax accounts assigned to {}.",
                p.name
            )
        },
    );
    if starting_pretax_cents == Cents::ZERO {
        summary_note.push_str(" The starting pre-tax balance is $0.00.");
    }
    if let Some(born) = birth_year {
        let start_age = rmd_age(born);
        let first_year = born + start_age;
        if as_of_year < first_year {
            summary_note.push_str(&format!(" RMDs start at age {start_age} in {first_year}."));
        } else if as_of_year == first_year && current_year_rmd_remaining_cents > Cents::ZERO {
            summary_note.push_str(&format!(
                " The first IRA RMD generally can be taken by April 1, {}.",
                first_year + 1
            ));
        }
    }
    Ok(RmdScheduleReport {
        as_of_year,
        rmd_start_age: birth_year.map_or(73, |born| rmd_age(born).max(73) as u32),
        current_owner_age,
        starting_pretax_cents,
        current_year_rmd_required_cents,
        current_year_rmd_taken_cents: request.ytd_rmd_taken_cents,
        current_year_rmd_remaining_cents,
        potential_penalty_25pct_cents: scale(current_year_rmd_remaining_cents, 2500)?,
        corrected_penalty_10pct_cents: scale(current_year_rmd_remaining_cents, 1000)?,
        total_baseline_rmd_cents,
        total_planned_rmd_cents,
        total_qcd_applied_cents,
        total_taxable_rmd_cents,
        taxable_rmd_reduction_cents,
        rows,
        summary_note,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cockpit::{CheckInRequest, CheckInSnapshots, checkin_packet};
    use crate::retirement::PlanAccount;

    fn plan(birth_year: i32) -> Plan {
        let mut plan = crate::retirement::tests::plan();
        plan.people.truncate(1);
        plan.people[0].birth_year = birth_year;
        plan.accounts.push(PlanAccount {
            account_id: 1,
            name: "Synthetic IRA".into(),
            owner: plan.people[0].id.clone(),
            bucket: Bucket::Traditional,
            stocks_percent: 0.0,
            gain_percent: None,
            inherited: false,
        });
        plan
    }

    #[test]
    fn secure_2_cohorts_start_at_73_and_75() {
        // Each test balance is ten times the first applicable divisor in tenths.
        for (birth_year, age, balance) in [(1959, 73, 2_650), (1960, 75, 2_460)] {
            let report = rmd_schedule(
                &plan(birth_year),
                &BTreeMap::from([(1, Cents(balance))]),
                birth_year + age - 1,
                RmdScheduleRequest {
                    horizon_years: 2,
                    expected_growth_bps: 0,
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(report.rmd_start_age, age as u32);
            assert_eq!(report.current_owner_age, Some(age as u32 - 1));
            assert_eq!(report.current_year_rmd_required_cents, Cents::ZERO);
            assert_eq!(report.rows[1].owner_age, Some(age as u32));
            assert_eq!(report.rows[1].rmd_required_cents, Cents(100));
            assert!(
                report
                    .summary_note
                    .contains(&format!("RMDs start at age {age}"))
            );
        }
    }

    #[test]
    fn qcds_start_with_the_rmd_and_use_each_years_statutory_cap() {
        let plan = plan(1953);
        // Enough synthetic IRA dollars to exceed both statutory caps at age 73 and 74.
        let balances = BTreeMap::from([(1, Cents(265 * 1_000_000))]);
        let report = rmd_schedule(
            &plan,
            &balances,
            2023,
            RmdScheduleRequest {
                horizon_years: 5,
                expected_growth_bps: 500,
                planned_annual_qcd_cents: Cents(20_000_000),
                ..Default::default()
            },
        )
        .unwrap();
        for (row, age) in report.rows[..3].iter().zip(70..=72) {
            assert_eq!(row.owner_age, Some(age));
            assert_eq!(row.qcd_applied_cents, Cents::ZERO);
        }
        assert_eq!(report.rows[3].qcd_applied_cents, Cents(11_100_000));
        assert_eq!(report.rows[4].qcd_applied_cents, Cents(11_400_000));
        assert_eq!(report.total_qcd_applied_cents, Cents(22_500_000));
        assert_eq!(
            report.total_baseline_rmd_cents,
            report.total_planned_rmd_cents
        );
        assert_eq!(
            report.taxable_rmd_reduction_cents,
            report.total_qcd_applied_cents
        );
    }

    #[test]
    fn remaining_rmd_drives_the_rounded_penalties_and_current_year_qcd_room() {
        let plan = plan(1953);
        let balances = BTreeMap::from([(1, Cents(2_703))]);
        for (taken, remaining, penalty_25, penalty_10) in
            [(0, 102, 26, 10), (37, 65, 16, 7), (200, 0, 0, 0)]
        {
            let report = rmd_schedule(
                &plan,
                &balances,
                2026,
                RmdScheduleRequest {
                    horizon_years: 1,
                    planned_annual_qcd_cents: Cents(1_000),
                    ytd_rmd_taken_cents: Cents(taken),
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(report.current_year_rmd_required_cents, Cents(102));
            assert_eq!(report.current_year_rmd_taken_cents, Cents(taken));
            assert_eq!(report.current_year_rmd_remaining_cents, Cents(remaining));
            assert_eq!(report.potential_penalty_25pct_cents, Cents(penalty_25));
            assert_eq!(report.corrected_penalty_10pct_cents, Cents(penalty_10));
            assert_eq!(report.rows[0].qcd_applied_cents, Cents(remaining));
            assert_eq!(report.total_taxable_rmd_cents, Cents(taken.min(102)));
        }
    }

    #[test]
    fn conversion_comes_after_the_rmd_and_reduces_future_rmds() {
        let mut plan = plan(1953);
        plan.people
            .push(crate::retirement::tests::plan().people[1].clone());
        plan.accounts.extend([
            PlanAccount {
                account_id: 2,
                name: "Synthetic Roth".into(),
                bucket: Bucket::Roth,
                ..plan.accounts[0].clone()
            },
            PlanAccount {
                account_id: 3,
                name: "Synthetic second IRA".into(),
                owner: plan.people[1].id.clone(),
                ..plan.accounts[0].clone()
            },
        ]);
        let balances = BTreeMap::from([(1, Cents(2_650)), (2, Cents(2_650)), (3, Cents(2_650))]);
        let request = RmdScheduleRequest {
            horizon_years: 2,
            planned_annual_roth_conversion_cents: Cents(255),
            expected_growth_bps: -500,
            ..Default::default()
        };
        let report = rmd_schedule(&plan, &balances, 2026, request).unwrap();
        assert_eq!(report.starting_pretax_cents, Cents(2_650));
        assert_eq!(report.rows[0].rmd_required_cents, Cents(100));
        assert_eq!(report.rows[0].roth_conversion_cents, Cents(255));
        assert_eq!(report.rows[0].end_pretax_cents, Cents(2_180));
        assert_eq!(report.rows[1].start_pretax_cents, Cents(2_180));
        assert_eq!(report.rows[1].rmd_required_cents, Cents(86));
        assert_eq!(report.total_baseline_rmd_cents, Cents(196));
        assert_eq!(report.total_planned_rmd_cents, Cents(186));
        assert_eq!(report.taxable_rmd_reduction_cents, Cents(10));

        let depleted = rmd_schedule(
            &plan,
            &balances,
            2026,
            RmdScheduleRequest {
                planned_annual_roth_conversion_cents: Cents(2_650),
                ..request
            },
        )
        .unwrap();
        assert_eq!(depleted.rows[0].roth_conversion_cents, Cents(2_550));
        assert_eq!(depleted.rows[0].end_pretax_cents, Cents::ZERO);
        assert_eq!(depleted.rows[1].rmd_required_cents, Cents::ZERO);
    }

    #[test]
    fn missing_birth_year_and_zero_pretax_balance_are_explained() {
        let mut plan = plan(1953);
        let report =
            rmd_schedule(&plan, &BTreeMap::new(), 2026, RmdScheduleRequest::default()).unwrap();
        assert_eq!(report.rows.len(), 10);
        assert_eq!(report.rows.last().unwrap().year, 2035);
        assert_eq!(report.current_year_rmd_remaining_cents, Cents::ZERO);
        assert_eq!(report.total_baseline_rmd_cents, Cents::ZERO);
        assert!(
            report
                .summary_note
                .contains("starting pre-tax balance is $0.00")
        );

        plan.people.clear();
        let report = rmd_schedule(
            &plan,
            &BTreeMap::from([(1, Cents(2_650))]),
            2026,
            RmdScheduleRequest::default(),
        )
        .unwrap();
        assert_eq!(report.rmd_start_age, 73);
        assert_eq!(report.current_owner_age, None);
        assert!(report.rows.iter().all(|row| row.owner_age.is_none()));
        assert_eq!(report.total_planned_rmd_cents, Cents::ZERO);
        assert!(report.summary_note.contains("birth year"));
    }

    #[test]
    fn request_defaults_and_bounds_are_enforced() {
        use serde_json::{from_value, json};

        let request: RmdScheduleRequest = from_value(json!({})).unwrap();
        assert_eq!(request.horizon_years, 10);
        assert_eq!(request.expected_growth_bps, 500);
        assert_eq!(request.planned_annual_qcd_cents, Cents::ZERO);
        assert_eq!(request.planned_annual_roth_conversion_cents, Cents::ZERO);
        assert_eq!(request.ytd_rmd_taken_cents, Cents::ZERO);
        from_value::<RmdScheduleRequest>(json!({
            "horizon_years": 15,
            "planned_annual_qcd_cents": "200000.00",
            "planned_annual_roth_conversion_cents": "500000.00",
            "expected_growth_bps": 1200,
            "ytd_rmd_taken_cents": "1000000.00"
        }))
        .unwrap()
        .validate()
        .unwrap();
        for (field, below, above) in [
            ("horizon_years", json!(0), json!(16)),
            (
                "planned_annual_qcd_cents",
                json!("-0.01"),
                json!("200000.01"),
            ),
            (
                "planned_annual_roth_conversion_cents",
                json!("-0.01"),
                json!("500000.01"),
            ),
            ("expected_growth_bps", json!(-501), json!(1201)),
            ("ytd_rmd_taken_cents", json!("-0.01"), json!("1000000.01")),
        ] {
            for value in [below, above] {
                let request = from_value(json!({ field: value })).unwrap();
                assert!(
                    rmd_schedule(&plan(1953), &BTreeMap::new(), 2026, request).is_err(),
                    "{field}"
                );
            }
        }
        for invalid in [
            json!({ "unexpected": 0 }),
            json!({ "planned_annual_qcd_cents": 0 }),
            json!({ "planned_annual_qcd_cents": "0.001" }),
            json!({ "horizon_years": 1.5 }),
        ] {
            assert!(from_value::<RmdScheduleRequest>(invalid).is_err());
        }
        assert!(
            from_value::<CheckInRequest>(json!({ "rmd_schedule": { "unexpected": 0 } })).is_err()
        );
    }

    #[test]
    fn rejects_balances_that_overflow_the_opening_total_or_projected_growth() {
        let mut plan = plan(1965);
        let balances = BTreeMap::from([(1, Cents(i64::MAX)), (2, Cents(1))]);
        let request = RmdScheduleRequest::default();
        assert_eq!(
            rmd_schedule(&plan, &balances, 2026, request).unwrap_err(),
            AMOUNT_ERROR
        );
        plan.accounts.push(PlanAccount {
            account_id: 2,
            ..plan.accounts[0].clone()
        });
        assert_eq!(
            rmd_schedule(&plan, &balances, 2026, request).unwrap_err(),
            AMOUNT_ERROR
        );
    }

    #[test]
    fn checkin_includes_the_calendar_year_schedule_and_escapes_the_owner() {
        let mut plan = plan(1953);
        plan.people[0].name = "Sample <script> & \" ' https://example.invalid".into();
        plan.accounts.push(PlanAccount {
            account_id: 2,
            name: "Synthetic cash".into(),
            bucket: Bucket::Cash,
            ..plan.accounts[0].clone()
        });
        let prior_year = BTreeMap::from([(1, Cents(26_500))]);
        let latest = BTreeMap::from([(1, Cents(53_000))]);
        let packet = |rmd_schedule| {
            checkin_packet(
                &plan,
                &latest,
                &BTreeMap::new(),
                2027,
                "2026-12-01",
                CheckInRequest {
                    rmd_schedule,
                    ..Default::default()
                },
                CheckInSnapshots {
                    rmd_balances: Some(&prior_year),
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let included = packet(Some(RmdScheduleRequest {
            horizon_years: 2,
            ytd_rmd_taken_cents: Cents(100),
            ..Default::default()
        }));
        assert!(included.markdown.contains("## RMD & QCD Schedule"));
        assert!(
            included
                .markdown
                .contains("| 2026 | 73 | $265.00 | $10.00 |")
        );
        assert!(included.markdown.contains("$9.00"));
        assert!(included.markdown.contains("$2.25"));
        assert!(included.markdown.contains("$0.90"));
        assert!(included.html.contains("<h2>RMD &amp; QCD Schedule</h2>"));
        assert!(
            included
                .html
                .contains("Sample &lt;script&gt; &amp; &quot; &#39; https&#58;//example.invalid")
        );
        for tag in ["<script", "<a ", "href=", "https://"] {
            assert!(!included.html.contains(tag));
        }
        assert!(!packet(None).markdown.contains("QCD Schedule"));
    }
}
