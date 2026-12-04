//! The survivor view: the newest plan beside the same plan with either
//! spouse dying at the end of this year. The survivor keeps the larger
//! Social Security benefit, files single from the next year, keeps every
//! pension and payout (they pay a survivor in full), takes over the
//! traditional accounts and spends the plan's survivor share.

use crate::Result;
use aureum_core::{Cents, retirement::Plan};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SurvivorYear {
    pub year: i32,
    /// Social Security and every other income stream.
    pub income: Cents,
    /// Everyday spending: the last twelve months, grown by the plan's
    /// inflation, at the survivor share once one spouse has died.
    pub everyday: Cents,
    /// `income` over `everyday`, in percent.
    pub coverage_percent: Option<f64>,
    /// Federal and state income tax.
    pub income_tax: Cents,
    pub joint: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SurvivorScenario {
    /// "Current plan" or "If Alex dies in 2026".
    pub label: String,
    /// The person who dies; none for the current plan.
    pub dies: Option<String>,
    pub years: Vec<SurvivorYear>,
    /// First year spending could not be fully paid.
    pub runs_short: Option<i32>,
    /// Balance at the plan's end, in today's dollars.
    pub ending_today: Cents,
    pub lifetime_tax: Cents,
    /// Income lost the first year alone, against the current plan.
    pub income_lost: Cents,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SurvivorView {
    pub plan_name: String,
    /// The year of the death in each scenario; the survivor is alone from
    /// the year after.
    pub death_year: i32,
    pub scenarios: Vec<SurvivorScenario>,
    pub notes: Vec<String>,
}

/// Years shown from the first year alone.
const YEARS_SHOWN: i32 = 10;

impl crate::Vault {
    pub fn survivor_view(&self, today: &str) -> Result<SurvivorView> {
        crate::check_date(today)?;
        let year: i32 = today[..4].parse().unwrap_or(2026);
        let (plan, mut notes) = self.plan_for_tax_year()?;
        let household = self.household()?;
        let death_year = year.max(plan.dollars_year);
        let shown = (death_year + 1)..=(death_year + YEARS_SHOWN);
        let inflation = plan.assumptions.inflation_percent / 100.0;
        let this_month = &today[..7];
        let everyday_now = self
            .tier_report(
                &crate::next_month(&format!("{}-{}", year - 1, &this_month[5..])),
                this_month,
            )?
            .total
            .everyday
            .0;
        let name = |id: &str, fallback: &str| {
            household
                .people
                .iter()
                .find(|h| h.id == id)
                .map(|h| h.name.clone())
                .unwrap_or_else(|| fallback.to_owned())
        };

        let run = |p: &Plan, label: String, dies: Option<String>| -> Result<SurvivorScenario> {
            let projection = self.retirement_projection(p)?;
            let years = projection
                .years
                .iter()
                .filter(|r| shown.contains(&r.year))
                .map(|r| {
                    let alone = r.ages.len() < p.people.len();
                    let mut grown = everyday_now as f64 * (1.0 + inflation).powi(r.year - year);
                    if alone {
                        grown *= p.survivor_spending_percent / 100.0;
                    }
                    let grown = grown.round() as i64;
                    let income = r.social_security.0 + r.other_income.0;
                    SurvivorYear {
                        year: r.year,
                        income: Cents(income),
                        everyday: Cents(grown),
                        coverage_percent: (grown > 0)
                            .then(|| (income as f64 / grown as f64 * 1000.0).round() / 10.0),
                        income_tax: r.income_tax,
                        joint: !alone && p.joint(),
                    }
                })
                .collect();
            Ok(SurvivorScenario {
                label,
                dies,
                years,
                runs_short: projection.runs_short,
                // In this year's dollars rather than the plan's `dollars_year`'s.
                ending_today: Cents(
                    (projection
                        .years
                        .last()
                        .map_or(0, |r| r.ending_total_today.0) as f64
                        * (1.0 + inflation).powi(year - p.dollars_year))
                    .round() as i64,
                ),
                lifetime_tax: projection.lifetime_tax,
                income_lost: Cents::ZERO,
            })
        };

        let mut scenarios = vec![run(&plan, "Current plan".to_owned(), None)?];
        if plan.people.len() < 2 {
            notes.push("The plan has one person, so there is no survivor to show.".into());
        } else {
            for i in 0..plan.people.len() {
                let mut p = plan.clone();
                for (j, person) in p.people.iter_mut().enumerate() {
                    person.through_age = (i == j).then(|| death_year - person.birth_year);
                }
                let who = name(&plan.people[i].id, &plan.people[i].name);
                match run(
                    &p,
                    format!("If {who} dies in {death_year}"),
                    Some(plan.people[i].id.clone()),
                ) {
                    Ok(s) => scenarios.push(s),
                    Err(e) => notes.push(format!("If {who} dies in {death_year}: {e}")),
                }
            }
            if plan.people.iter().any(|p| p.through_age.is_some()) {
                notes.push("The current plan ends someone's life early; each survivor case plans the survivor's life through the plan's end.".into());
            }
        }
        let first = |s: &SurvivorScenario| s.years.first().map_or(0, |y| y.income.0);
        let base = first(&scenarios[0]);
        for s in scenarios.iter_mut().skip(1) {
            s.income_lost = Cents((base - first(s)).max(0));
        }
        notes.push("Pensions and deferred compensation keep paying the survivor in full; check each plan's survivor terms.".into());
        if household.people.iter().any(|p| p.birth_date.is_none()) {
            notes.push(
                "A birth date is missing under Household, so ages and RMDs are guesses.".into(),
            );
        }
        Ok(SurvivorView {
            plan_name: plan.name,
            death_year,
            scenarios,
            notes,
        })
    }
}
