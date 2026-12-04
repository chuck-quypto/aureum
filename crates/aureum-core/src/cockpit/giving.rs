//! Tax and Medicare comparisons on the saved retirement forecast.

use super::plan_for_paycheck;
use crate::{
    Cents,
    federal_tax::qcd_limit,
    retirement::{self, GivingDeduction, Plan, Result, Tables, TaxResult, YearRow},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const AMOUNT_ERROR: &str = "The plan's amounts are too large to compare giving and capital gains.";
const MAX_ANNUAL_GIVING: Cents = Cents(200_000_000);
const MAX_EXTRA_HARVEST: Cents = Cents(500_000_000);

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct GivingCapGainsRequest {
    pub annual_giving: Cents,
    pub bunch_years: u32,
    pub use_qcd: bool,
    pub extra_ltcg_harvest: Cents,
}

impl Default for GivingCapGainsRequest {
    fn default() -> Self {
        Self {
            annual_giving: Cents::ZERO,
            bunch_years: 3,
            use_qcd: true,
            extra_ltcg_harvest: Cents::ZERO,
        }
    }
}

impl GivingCapGainsRequest {
    pub fn validate(&self) -> Result<()> {
        if !(Cents::ZERO..=MAX_ANNUAL_GIVING).contains(&self.annual_giving) {
            return Err("Annual giving must be between $0 and $2,000,000.".into());
        }
        if !(1..=5).contains(&self.bunch_years) {
            return Err("Choose between one and five DAF bunching years.".into());
        }
        if !(Cents::ZERO..=MAX_EXTRA_HARVEST).contains(&self.extra_ltcg_harvest) {
            return Err("Extra long-term gains must be between $0 and $5,000,000.".into());
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct GivingCapGainsReport {
    pub plan_year: i32,
    pub filing_joint: bool,
    pub qcd_eligible: bool,
    pub baseline_magi: Cents,
    pub ltcg_zero_headroom: Cents,
    /// Total additional gains through the top of the 15% bracket.
    pub ltcg_fifteen_headroom: Cents,
    pub next_irmaa_cliff: Option<Cents>,
    /// Additional MAGI that stays below the first cent of the next tier.
    pub irmaa_headroom: Option<Cents>,
    pub strategies: Vec<GivingStrategySummary>,
    pub cap_gain_preview: CapGainHarvestPreview,
}

#[derive(Debug, Serialize)]
pub struct GivingStrategySummary {
    pub id: String,
    pub label: String,
    pub eligible: bool,
    pub total_gift_over_window: Cents,
    pub tax_savings_vs_annual: Cents,
    pub irmaa_savings_vs_annual: Cents,
    pub net_after_tax_cost: Cents,
    pub note: String,
}

#[derive(Debug, Serialize)]
pub struct CapGainHarvestPreview {
    pub harvest_amount: Cents,
    pub tax_added: Cents,
    pub effective_rate_bps: i32,
    pub crosses_zero_bracket: bool,
    pub crosses_irmaa_cliff: bool,
}

fn add(left: Cents, right: Cents) -> Result<Cents> {
    left.checked_add(right).ok_or_else(|| AMOUNT_ERROR.into())
}

fn subtract(left: Cents, right: Cents) -> Result<Cents> {
    left.checked_sub(right).ok_or_else(|| AMOUNT_ERROR.into())
}

/// Last cent in a range for a test that becomes false as the amount rises.
fn last_fitting(upper: Cents, fits: impl Fn(Cents) -> Result<bool>) -> Result<Cents> {
    let mut low = 0;
    let mut high = upper.0;
    while low < high {
        let candidate = high - (high - low) / 2;
        if fits(Cents(candidate))? {
            low = candidate;
        } else {
            high = candidate - 1;
        }
    }
    Ok(Cents(low))
}

fn capital_gain_headroom(
    ceiling: Cents,
    baseline: &TaxResult,
    gains: Cents,
    quote: &impl Fn(Cents) -> Result<TaxResult>,
) -> Result<Cents> {
    if baseline.taxable > ceiling.0 {
        return Ok(Cents::ZERO);
    }
    // Beyond this point, the gains alone exceed the ceiling plus the starting deduction.
    let limit = subtract(add(ceiling, Cents(baseline.deduction))?, gains)?;
    last_fitting(limit, |extra| Ok(quote(extra)?.taxable <= ceiling.0))
}

fn daf_note(plan: &Plan, tables: &Tables, row: &YearRow, total_gift: Cents) -> Result<String> {
    let quote = |cash| {
        tables.preview_tax(
            plan,
            row,
            Cents::ZERO,
            Cents::ZERO,
            GivingDeduction::DafCash(cash),
        )
    };
    let standard = quote(Cents::ZERO)?.deduction;
    // A cash deduction cannot exceed AGI. Find the smallest gift that beats the standard deduction.
    let limit = row.agi.max(Cents::ZERO);
    if quote(limit)?.deduction <= standard {
        return Ok(
            "The cash deduction limit keeps the standard deduction in effect at this income."
                .into(),
        );
    }
    let last_standard = last_fitting(limit, |gift| Ok(quote(gift)?.deduction <= standard))?;
    let itemize_at = add(last_standard, Cents(1))?;
    let outcome = if total_gift >= itemize_at {
        "Uses itemized deductions."
    } else {
        "Uses the standard deduction."
    };
    Ok(format!(
        "{outcome} At least ${itemize_at} in DAF cash gifts is needed to itemize in {}.",
        row.year
    ))
}

/// The plan stores birth years only. Someone turns 70½ by July 1 of the year
/// they turn 71 whatever their birthday, so that is the first year a QCD is
/// certain to qualify. In the year they turn 70 it depends on the birthday
/// and transfer date, which the plan does not know.
const QCD_CERTAIN_AGE: i32 = 71;

fn qcd_age_certain(person: &retirement::Person, year: i32) -> bool {
    year - person.birth_year >= QCD_CERTAIN_AGE
}

/// People whose QCD eligibility this year turns on a birthday the plan lacks.
fn qcd_unverified(plan: &Plan, year: i32) -> impl Iterator<Item = &str> {
    plan.people
        .iter()
        .filter(move |p| year - p.birth_year == QCD_CERTAIN_AGE - 1 && retirement::lives(p, year))
        .map(|p| p.name.as_str())
}

fn qcd_room(plan: &Plan, row: &YearRow) -> Result<(Cents, Cents)> {
    let draws = &row
        .paycheck
        .as_ref()
        .expect("giving projection captures the window")
        .traditional;
    let cap = qcd_limit(row.year);
    let mut room = Cents::ZERO;
    let mut taxable_room = Cents::ZERO;
    for (person, draw) in plan.people.iter().zip(draws) {
        if !qcd_age_certain(person, row.year) || !retirement::lives(person, row.year) {
            continue;
        }
        let mut opening = draw.opening;
        let mut taxable = draw.taxable;
        // The retirement projection assigns a late spouse's IRA and RMD to the survivor.
        for (_, draw) in plan
            .people
            .iter()
            .zip(draws)
            .filter(|(other, _)| !retirement::lives(other, row.year))
        {
            opening = add(opening, draw.opening)?;
            taxable = add(taxable, draw.taxable)?;
        }
        let person_room = opening.min(cap);
        room = add(room, person_room)?;
        taxable_room = add(taxable_room, taxable.min(person_room))?;
    }
    Ok((room, taxable_room))
}

fn giving_strategies(
    plan: &Plan,
    tables: &Tables,
    rows: &[YearRow],
    request: GivingCapGainsRequest,
) -> Result<(bool, Vec<GivingStrategySummary>)> {
    let first = &rows[0];
    let qcd_eligible = qcd_room(plan, first)?.0 > Cents::ZERO;
    let try_qcd = qcd_eligible && request.use_qcd;
    let gift = request.annual_giving;
    let total = Cents(
        gift.0
            .checked_mul(i64::from(request.bunch_years))
            .ok_or(AMOUNT_ERROR)?,
    );
    let bunched = tables.preview_tax(
        plan,
        first,
        Cents::ZERO,
        Cents::ZERO,
        GivingDeduction::DafCash(total),
    )?;
    let bunched_tax_saved = subtract(first.federal_tax, Cents(bunched.tax))?;
    let mut annual_tax_saved = Cents::ZERO;
    let mut qcd_tax_saved = Cents::ZERO;
    let mut qcd_irmaa_saved = Cents::ZERO;
    let mut first_qcd = Cents::ZERO;
    let mut first_magi_reduction = Cents::ZERO;
    for row in rows {
        let annual = tables.preview_tax(
            plan,
            row,
            Cents::ZERO,
            Cents::ZERO,
            GivingDeduction::DirectCash(gift),
        )?;
        annual_tax_saved = add(
            annual_tax_saved,
            subtract(row.federal_tax, Cents(annual.tax))?,
        )?;
        if try_qcd {
            let (room, taxable_room) = qcd_room(plan, row)?;
            let qcd = gift.min(room);
            let quote = tables.preview_tax(
                plan,
                row,
                qcd.min(taxable_room),
                Cents::ZERO,
                GivingDeduction::DirectCash(subtract(gift, qcd)?),
            )?;
            let state_tax = retirement::state_tax(plan, row.year, &quote, row.social_security.0);
            let tax = add(Cents(quote.tax), Cents(state_tax))?;
            qcd_tax_saved = add(qcd_tax_saved, subtract(row.income_tax, tax)?)?;
            let irmaa = |magi| tables.irmaa_for_income_year(plan, row.year, magi);
            qcd_irmaa_saved = add(
                qcd_irmaa_saved,
                subtract(irmaa(row.agi), irmaa(Cents(quote.agi)))?,
            )?;
            if row.year == first.year {
                first_qcd = qcd;
                first_magi_reduction = subtract(row.agi, Cents(quote.agi))?;
            }
        }
    }

    let strategy = |id: &str, label: &str, eligible, tax_saved, irmaa_saved, note| {
        Ok::<_, String>(GivingStrategySummary {
            id: id.into(),
            label: label.into(),
            eligible,
            total_gift_over_window: total,
            tax_savings_vs_annual: if eligible {
                subtract(tax_saved, annual_tax_saved)?
            } else {
                Cents::ZERO
            },
            irmaa_savings_vs_annual: irmaa_saved,
            net_after_tax_cost: subtract(subtract(total, tax_saved)?, irmaa_saved)?,
            note,
        })
    };
    let qcd_note = if try_qcd {
        format!(
            "First year models ${first_qcd} through QCDs. MAGI falls by ${first_magi_reduction}. Any remainder is a direct cash gift. QCDs require an eligible IRA and age 70½ on the transfer date."
        )
    } else if !qcd_eligible {
        let unverified: Vec<_> = qcd_unverified(plan, first.year).collect();
        if unverified.is_empty() {
            "A modeled person must turn 71 or older in the first year, so age 70½ is certain by July 1, and have a Traditional balance.".into()
        } else {
            format!(
                "QCD eligibility is unverified for {}: they turn 70 in {}, and with only a birth year Aureum can't confirm age 70½ on a transfer date, so QCDs are left out of this comparison. From {}, a transfer on or after July 1 qualifies for any birthday.",
                unverified.join(" and "),
                first.year,
                first.year + 1
            )
        }
    } else {
        "QCD modeling is turned off.".into()
    };
    Ok((qcd_eligible, vec![
        strategy("annual_standard", "Annual cash giving", true, annual_tax_saved, Cents::ZERO,
            "Uses the standard deduction and the applicable federal deduction for eligible direct cash gifts.".into())?,
        strategy("daf_bunched", "DAF bunching", true, bunched_tax_saved, Cents::ZERO,
            daf_note(plan, tables, first, total)?)?,
        strategy("qcd_direct", "Direct QCD", try_qcd, qcd_tax_saved, qcd_irmaa_saved, qcd_note)?,
    ]))
}

pub fn giving_capgains(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    upcoming_year: i32,
    request: GivingCapGainsRequest,
) -> Result<GivingCapGainsReport> {
    request.validate()?;
    let scenario = plan_for_paycheck(plan, upcoming_year, 0)?;
    if request.bunch_years > scenario.years {
        return Err("Choose a bunching window within the remaining plan years.".into());
    }
    let projection = retirement::giving_projection(&scenario, balances, request.bunch_years)?;
    let row = &projection.years[0];
    let tables = Tables::load()?;
    let year = row.year;
    let quote = |extra_gains| {
        tables.preview_tax(
            &scenario,
            row,
            Cents::ZERO,
            extra_gains,
            GivingDeduction::Standard,
        )
    };
    let baseline = quote(Cents::ZERO)?;
    let harvest = quote(request.extra_ltcg_harvest)?;
    let [zero_ceiling, fifteen_ceiling] = tables.capital_gain_ceilings(&scenario, year);
    let next_irmaa_cliff = tables.next_irmaa_cliff(&scenario, year, row.agi);
    let irmaa_headroom = next_irmaa_cliff
        .map(|cliff| subtract(subtract(cliff, row.agi)?, Cents(1)))
        .transpose()?;
    let harvest_tax = add(
        Cents(harvest.tax),
        Cents(retirement::state_tax(
            &scenario,
            year,
            &harvest,
            row.social_security.0,
        )),
    )?;
    let tax_added = subtract(harvest_tax, row.income_tax)?;
    let amount = i128::from(request.extra_ltcg_harvest.0);
    let numerator = i128::from(tax_added.0) * 10_000;
    let rate = (numerator + numerator.signum() * (amount / 2))
        .checked_div(amount)
        .unwrap_or(0);
    let (qcd_eligible, strategies) = giving_strategies(
        &scenario,
        &tables,
        &projection.years[..request.bunch_years as usize],
        request,
    )?;

    Ok(GivingCapGainsReport {
        plan_year: year,
        filing_joint: scenario.joint_in(year),
        qcd_eligible,
        baseline_magi: row.agi,
        ltcg_zero_headroom: capital_gain_headroom(
            zero_ceiling,
            &baseline,
            row.capital_gains,
            &quote,
        )?,
        ltcg_fifteen_headroom: capital_gain_headroom(
            fifteen_ceiling,
            &baseline,
            row.capital_gains,
            &quote,
        )?,
        next_irmaa_cliff,
        irmaa_headroom,
        strategies,
        cap_gain_preview: CapGainHarvestPreview {
            harvest_amount: request.extra_ltcg_harvest,
            tax_added,
            effective_rate_bps: i32::try_from(rate).map_err(|_| AMOUNT_ERROR)?,
            crosses_zero_bracket: baseline.taxable <= zero_ceiling.0
                && harvest.taxable > zero_ceiling.0,
            crosses_irmaa_cliff: next_irmaa_cliff.is_some_and(|cliff| Cents(harvest.agi) >= cliff),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retirement::{Bucket, IncomeKind, PlanAccount, Stream, tests::plan};

    fn cash_plan() -> Plan {
        let mut plan = plan();
        plan.accounts.push(PlanAccount {
            account_id: 1,
            name: "Test cash".into(),
            owner: plan.people[0].id.clone(),
            bucket: Bucket::Cash,
            stocks_percent: 0.0,
            gain_percent: None,
            inherited: false,
        });
        plan
    }

    fn pension(plan: &mut Plan, annual: Cents) {
        plan.income.push(Stream {
            id: "test-pension".into(),
            name: "Test pension".into(),
            kind: IncomeKind::Pension,
            owner: plan.people[0].id.clone(),
            monthly: Cents(annual.0 / 12),
            start: format!("{}-01", plan.first_year),
            end: None,
            cola: false,
            earns_percent: None,
            already_paying: None,
        });
    }

    #[test]
    fn capital_gain_room_includes_unused_deductions_for_both_filing_statuses() {
        let rules = crate::federal_tax::rules().unwrap();
        for joint in [false, true] {
            let mut plan = cash_plan();
            plan.first_year = rules.tax_year as i32;
            plan.people.truncate(if joint { 2 } else { 1 });
            for person in &mut plan.people {
                person.birth_year = plan.first_year - 60;
            }
            let filing = if joint {
                &rules.married_filing_jointly
            } else {
                &rules.single
            };
            let through_zero = Cents(((filing.standard + filing.capital_zero) * 100) as i64);
            let through_fifteen = Cents(((filing.standard + filing.capital_fifteen) * 100) as i64);
            let run = |extra_ltcg_harvest| {
                giving_capgains(
                    &plan,
                    &BTreeMap::new(),
                    plan.first_year,
                    GivingCapGainsRequest {
                        extra_ltcg_harvest,
                        ..Default::default()
                    },
                )
                .unwrap()
            };

            let report = run(through_zero);
            assert_eq!(report.filing_joint, joint);
            assert_eq!(report.baseline_magi, Cents::ZERO);
            assert_eq!(report.ltcg_zero_headroom, through_zero);
            assert_eq!(report.ltcg_fifteen_headroom, through_fifteen);
            assert_eq!(report.cap_gain_preview.tax_added, Cents::ZERO);
            assert!(!report.cap_gain_preview.crosses_zero_bracket);
            assert_eq!(report.irmaa_headroom, None);

            let above = run(through_zero + Cents(100));
            assert!(above.cap_gain_preview.crosses_zero_bracket);
            assert_eq!(above.cap_gain_preview.tax_added, Cents(15));
            assert_eq!(
                run(through_fifteen + Cents(100)).cap_gain_preview.tax_added
                    - run(through_fifteen).cap_gain_preview.tax_added,
                Cents(24)
            );
        }
    }

    #[test]
    fn irmaa_headroom_keeps_the_last_safe_cent_and_uses_the_lookback_year() {
        let mut plan = cash_plan();
        plan.people.truncate(1);
        plan.people[0].birth_year = plan.first_year + retirement::IRMAA_LOOKBACK_YEARS - 65;
        let tables = Tables::load().unwrap();
        let cliff = tables.irmaa_tiers(&plan, plan.first_year).next().unwrap();
        pension(&mut plan, Cents(cliff - 100));
        let run = |extra_ltcg_harvest| {
            giving_capgains(
                &plan,
                &BTreeMap::new(),
                plan.first_year,
                GivingCapGainsRequest {
                    extra_ltcg_harvest,
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let report = run(Cents::ZERO);
        assert_eq!(report.next_irmaa_cliff, Some(Cents(cliff)));
        let headroom = Cents(cliff - 1) - report.baseline_magi;
        assert_eq!(report.irmaa_headroom, Some(headroom));
        assert!(!run(headroom).cap_gain_preview.crosses_irmaa_cliff);
        assert!(
            run(headroom + Cents(1))
                .cap_gain_preview
                .crosses_irmaa_cliff
        );
    }

    #[test]
    fn qcd_lowers_magi_and_irmaa_while_bunching_only_lowers_tax() {
        let mut plan = cash_plan();
        plan.people[0].birth_year = plan.first_year - 77;
        let owner = plan.people[0].id.clone();
        plan.accounts.push(PlanAccount {
            account_id: 2,
            name: "Test IRA".into(),
            owner,
            bucket: Bucket::Traditional,
            stocks_percent: 0.0,
            gain_percent: None,
            inherited: false,
        });
        let tables = Tables::load().unwrap();
        let annual_giving = Cents((tables.federal.standard * 100 / 2) as i64);
        let divisor = crate::rmd::rules().unwrap().uniform_lifetime_tenths["77"] as i64;
        let rmd = annual_giving + annual_giving;
        let balances = BTreeMap::from([(2, Cents(rmd.0 * divisor / 10))]);
        let first_cliff = tables.irmaa_tiers(&plan, plan.first_year).next().unwrap();
        pension(&mut plan, Cents(first_cliff + annual_giving.0 / 2) - rmd);
        let run = |plan: &Plan, use_qcd| {
            giving_capgains(
                plan,
                &balances,
                plan.first_year,
                GivingCapGainsRequest {
                    annual_giving,
                    use_qcd,
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let report = run(&plan, true);
        let [annual, bunched, qcd] = report.strategies.as_slice() else {
            panic!("expected three strategies")
        };
        assert!(report.qcd_eligible);
        assert_eq!(annual.id, "annual_standard");
        assert_eq!(bunched.id, "daf_bunched");
        assert_eq!(qcd.id, "qcd_direct");
        for strategy in &report.strategies {
            assert!(strategy.eligible);
            assert_eq!(strategy.total_gift_over_window, Cents(annual_giving.0 * 3));
        }
        assert_eq!(annual.tax_savings_vs_annual, Cents::ZERO);
        assert!(bunched.tax_savings_vs_annual > Cents::ZERO);
        assert_eq!(bunched.irmaa_savings_vs_annual, Cents::ZERO);
        assert!(qcd.tax_savings_vs_annual > bunched.tax_savings_vs_annual);
        assert!(qcd.irmaa_savings_vs_annual > Cents::ZERO);
        assert!(
            qcd.note
                .contains(&format!("MAGI falls by ${annual_giving}"))
        );
        assert_eq!(
            qcd.net_after_tax_cost,
            annual.net_after_tax_cost - qcd.tax_savings_vs_annual - qcd.irmaa_savings_vs_annual
        );

        let disabled = run(&plan, false);
        assert!(disabled.qcd_eligible);
        assert!(!disabled.strategies[2].eligible);
        assert!(disabled.strategies[2].note.contains("turned off"));
        plan.people[0].birth_year = plan.first_year - 69;
        let ineligible = run(&plan, true);
        assert!(!ineligible.qcd_eligible);
        assert!(!ineligible.strategies[2].eligible);
        assert!(ineligible.strategies[2].note.contains("Traditional"));
    }

    #[test]
    fn qcd_caps_apply_per_owner_and_pre_rmd_gifts_do_not_reduce_existing_magi() {
        let mut plan = cash_plan();
        let cap = qcd_limit(plan.first_year);
        let mut balances = BTreeMap::new();
        for (i, person) in plan.people.iter_mut().enumerate() {
            person.birth_year = plan.first_year - 71;
            let id = i as i64 + 2;
            plan.accounts.push(PlanAccount {
                account_id: id,
                name: "Synthetic IRA".into(),
                owner: person.id.clone(),
                bucket: Bucket::Traditional,
                stocks_percent: 0.0,
                gain_percent: None,
                inherited: false,
            });
            balances.insert(id, cap + cap);
        }
        let run = |balances: &BTreeMap<_, _>| {
            giving_capgains(
                &plan,
                balances,
                plan.first_year,
                GivingCapGainsRequest {
                    annual_giving: cap + cap + cap,
                    bunch_years: 1,
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let report = run(&balances);
        assert!(report.qcd_eligible);
        assert!(
            report.strategies[2]
                .note
                .contains(&format!("${} through QCDs", cap + cap))
        );
        assert!(report.strategies[2].note.contains("MAGI falls by $0.00"));
        assert!(!run(&BTreeMap::new()).qcd_eligible);
    }

    #[test]
    fn turning_70_leaves_qcds_unverified_until_the_year_age_70_and_a_half_is_certain() {
        // Born in October: 70 in the first year, 70½ the next April.
        let mut plan = cash_plan();
        plan.people.truncate(1);
        plan.people[0].birth_year = plan.first_year - 70;
        plan.accounts.push(PlanAccount {
            account_id: 2,
            name: "Synthetic IRA".into(),
            owner: plan.people[0].id.clone(),
            bucket: Bucket::Traditional,
            stocks_percent: 0.0,
            gain_percent: None,
            inherited: false,
        });
        let cap = qcd_limit(plan.first_year);
        let balances = BTreeMap::from([(2, cap)]);
        let run = |upcoming_year| {
            giving_capgains(
                &plan,
                &balances,
                upcoming_year,
                GivingCapGainsRequest {
                    annual_giving: Cents(1_000_000),
                    bunch_years: 1,
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let boundary = run(plan.first_year);
        assert!(!boundary.qcd_eligible);
        let qcd = &boundary.strategies[2];
        assert!(!qcd.eligible);
        assert_eq!(qcd.tax_savings_vs_annual, Cents::ZERO);
        assert!(qcd.note.contains("unverified"), "{}", qcd.note);
        assert!(qcd.note.contains(&plan.people[0].name), "{}", qcd.note);

        let next = run(plan.first_year + 1);
        assert!(next.qcd_eligible);
        assert!(next.strategies[2].eligible);
    }

    #[test]
    fn validates_bounds_and_rejects_unknown_or_non_decimal_fields() {
        for malformed in [
            r#"{"bonus":true}"#,
            r#"{"annual_giving":12}"#,
            r#"{"extra_ltcg_harvest":"0.001"}"#,
            r#"{"bunch_years":-1}"#,
            r#"{"use_qcd":"true"}"#,
        ] {
            assert!(
                serde_json::from_str::<GivingCapGainsRequest>(malformed).is_err(),
                "{malformed}"
            );
        }
        let default = serde_json::from_str::<GivingCapGainsRequest>("{}").unwrap();
        assert_eq!(default.bunch_years, 3);
        assert!(default.use_qcd);
        assert_eq!(default.annual_giving, Cents::ZERO);
        assert_eq!(default.extra_ltcg_harvest, Cents::ZERO);
        for invalid in [
            GivingCapGainsRequest {
                annual_giving: Cents(-1),
                ..default
            },
            GivingCapGainsRequest {
                annual_giving: MAX_ANNUAL_GIVING + Cents(1),
                ..default
            },
            GivingCapGainsRequest {
                bunch_years: 0,
                ..default
            },
            GivingCapGainsRequest {
                bunch_years: 6,
                ..default
            },
            GivingCapGainsRequest {
                extra_ltcg_harvest: Cents(-1),
                ..default
            },
            GivingCapGainsRequest {
                extra_ltcg_harvest: MAX_EXTRA_HARVEST + Cents(1),
                ..default
            },
        ] {
            let plan = cash_plan();
            assert!(giving_capgains(&plan, &BTreeMap::new(), plan.first_year, invalid).is_err());
        }
        let mut plan = cash_plan();
        plan.years = 5;
        let report = giving_capgains(
            &plan,
            &BTreeMap::new(),
            plan.first_year,
            GivingCapGainsRequest {
                annual_giving: MAX_ANNUAL_GIVING,
                bunch_years: 5,
                extra_ltcg_harvest: MAX_EXTRA_HARVEST,
                ..default
            },
        )
        .unwrap();
        assert_eq!(
            report.strategies[1].total_gift_over_window,
            Cents(MAX_ANNUAL_GIVING.0 * 5)
        );
    }

    #[test]
    fn daf_itemizing_threshold_requires_one_cent_above_the_standard_deduction_and_floor() {
        let mut plan = cash_plan();
        plan.people.truncate(1);
        plan.people[0].birth_year = plan.first_year - 60;
        let rules = crate::federal_tax::rules().unwrap();
        let standard = Cents((rules.single.standard * 100) as i64);
        pension(&mut plan, Cents(standard.0 * 4));
        let magi = plan.income[0].monthly.0 * 12;
        let threshold = standard + Cents(magi / 200 + 1);
        let run = |annual_giving| {
            giving_capgains(
                &plan,
                &BTreeMap::new(),
                plan.first_year,
                GivingCapGainsRequest {
                    annual_giving,
                    bunch_years: 1,
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let at_standard = run(threshold - Cents(1));
        assert!(
            at_standard.strategies[1]
                .note
                .contains("Uses the standard deduction.")
        );
        assert!(at_standard.strategies[1].tax_savings_vs_annual < Cents::ZERO);
        let itemizes = run(threshold);
        assert!(
            itemizes.strategies[1]
                .note
                .contains("Uses itemized deductions.")
        );
        assert!(
            itemizes.strategies[1]
                .note
                .contains(&format!("${threshold}"))
        );
    }

    #[test]
    fn harvest_in_the_federal_zero_bracket_can_add_state_tax() {
        let mut plan = cash_plan();
        plan.state = Some("VA".into());
        plan.state_tax_override_bps = Some(321);
        let gains = Cents((crate::federal_tax::rules().unwrap().single.standard * 100 / 2) as i64);
        let report = giving_capgains(
            &plan,
            &BTreeMap::new(),
            plan.first_year,
            GivingCapGainsRequest {
                extra_ltcg_harvest: gains,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(report.ltcg_zero_headroom > gains);
        assert_eq!(report.cap_gain_preview.effective_rate_bps, 321);
    }
}
