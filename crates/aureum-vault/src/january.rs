//! The January review: last year's spending, income and investment return
//! beside the plan, the spending guardrails applied to this year, and this
//! year's everyday budget and big-ticket allowance set from one screen.

use crate::Result;
use aureum_core::{Cents, retirement::Bucket};
use serde::{Deserialize, Serialize};

fn key(year: i32) -> String {
    format!("january_review:{year}")
}

/// What the owner sets for a year, saved with the withdrawal rate it was
/// set at so later years have a starting rate to hold the guardrails to.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReviewTargets {
    pub everyday_monthly: Cents,
    pub big_ticket_yearly: Cents,
    /// Spending less income over the portfolio, in percent, when saved.
    /// Kept from before the two budgets; the guardrails use `decum_rate`.
    pub withdrawal_rate: Option<f64>,
    /// The Decum budget over the plan's investment accounts, in percent,
    /// when saved.
    #[serde(default)]
    pub decum_rate: Option<f64>,
    pub saved_on: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ReviewLine {
    pub label: String,
    pub actual: Cents,
    /// None where the plan says nothing.
    pub plan: Option<Cents>,
}

/// A Decum recommendation is available once the loss-year rule can be applied.
#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(transparent)]
pub struct DecumSuggestion(pub Option<Cents>);

impl PartialEq<Cents> for DecumSuggestion {
    fn eq(&self, amount: &Cents) -> bool {
        self.0 == Some(*amount)
    }
}

/// The guardrails on the Decum budget. The Decum rate is the Decum budget
/// over the plan's investment accounts when the year begins.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Guardrails {
    pub portfolio: Cents,
    /// Last year's Decum budget, or its spending when none was set.
    pub last_budget: Cents,
    /// `last_budget` raised by inflation.
    pub inflated: Cents,
    /// The Decum rate of `suggested`, in percent.
    pub rate: Option<f64>,
    /// The rate the guardrails are held to: the first saved review's.
    pub start_rate: Option<f64>,
    pub band_percent: f64,
    pub adjust_percent: f64,
    pub floor: Option<Cents>,
    pub ceiling: Option<Cents>,
    /// How the suggestion was reached, one plain sentence a step.
    pub steps: Vec<String>,
    /// The Decum budget the guardrails suggest.
    pub suggested: DecumSuggestion,
    pub verdict: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct JanuaryReview {
    pub year: i32,
    pub plan_name: Option<String>,
    /// Months of last year with history; spending and income are scaled
    /// to twelve when fewer.
    pub months: usize,
    pub spending: Vec<ReviewLine>,
    pub income: ReviewLine,
    /// Time-weighted, in percent.
    pub return_percent: Option<f64>,
    /// The plan's expected return on today's mix, in percent.
    pub plan_return_percent: Option<f64>,
    pub guardrails: Option<Guardrails>,
    pub suggested_everyday_monthly: Cents,
    pub suggested_big_ticket_yearly: DecumSuggestion,
    pub saved: Option<ReviewTargets>,
    /// This year's recurring income from the plan, a month.
    pub income_monthly: Option<Cents>,
    /// What the active retirement plan says the portfolio pays for this year.
    pub plan_decum: Option<crate::PlanDecum>,
    /// This year so far, when the year has begun.
    pub so_far: Option<SoFar>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SoFar {
    pub months: usize,
    pub everyday: Cents,
    pub big_ticket: Cents,
    /// The saved or suggested everyday budget for those months.
    pub everyday_budget: Cents,
}

fn scale(cents: i64, months: usize) -> i64 {
    if months == 0 {
        0
    } else {
        (cents as f64 * 12.0 / months as f64).round() as i64
    }
}

impl crate::Vault {
    pub fn review_targets(&self, year: i32) -> Result<Option<ReviewTargets>> {
        Ok(self
            .meta_get(&key(year))?
            .and_then(|json| serde_json::from_str(&json).ok()))
    }

    /// Saves this year's everyday budget and Decum budget.
    pub fn save_review_targets(
        &mut self,
        year: i32,
        everyday_monthly: Cents,
        big_ticket_yearly: Cents,
        today: &str,
    ) -> Result<()> {
        crate::check_date(today)?;
        if everyday_monthly.0 < 0 || big_ticket_yearly.0 < 0 {
            return crate::invalid("Budgets can't be negative.");
        }
        let review = self.january_review(year, today)?;
        let targets = ReviewTargets {
            everyday_monthly,
            big_ticket_yearly,
            withdrawal_rate: None,
            // The Decum rate of the budget chosen, so later years have a
            // starting rate to hold the guardrails to.
            decum_rate: review
                .guardrails
                .and_then(|g| crate::decum::rate(big_ticket_yearly.0, g.portfolio.0)),
            saved_on: today.to_owned(),
        };
        let json =
            serde_json::to_string(&targets).map_err(|e| crate::Error::Invalid(e.to_string()))?;
        self.meta_set(&key(year), &json)
    }

    /// The first saved review's Decum rate before `year`.
    fn start_rate(&self, year: i32) -> Result<Option<f64>> {
        for y in (year - 30)..year {
            if let Some(rate) = self.review_targets(y)?.and_then(|t| t.decum_rate) {
                return Ok(Some(rate));
            }
        }
        Ok(None)
    }

    pub fn january_review(&self, year: i32, today: &str) -> Result<JanuaryReview> {
        crate::check_date(today)?;
        if !(1900..=2200).contains(&year) {
            return crate::invalid("That isn't a year.");
        }
        let last = year - 1;
        let this_month = &today[..7];
        let mut notes = Vec::new();

        // Last year, through this month if it hasn't ended.
        let last_to = format!("{last}-12").min(this_month.to_owned());
        if last_to.as_str() < format!("{last}-01").as_str() {
            return crate::invalid(format!("{last} hasn't started yet."));
        }
        let report = self.tier_report(&format!("{last}-01"), &last_to)?;
        // Months from the first with history to the last: empty months at
        // either end are before or after the imports, not months of zero.
        let has = |m: &&crate::TierMonth| {
            m.recurring_income.0 != 0 || m.everyday.0 != 0 || m.big_ticket.0 != 0
        };
        let months = match (
            report.months.iter().position(|m| has(&m)),
            report.months.iter().rposition(|m| has(&m)),
        ) {
            (Some(first), Some(last)) => last - first + 1,
            _ => 0,
        };
        if months < 12 {
            notes.push(if months == 0 {
                format!("There's no spending or income for {last} yet.")
            } else {
                format!(
                    "{last} has {months} months of history; its totals are scaled up to a year."
                )
            });
        }
        let everyday = scale(report.total.everyday.0, months);
        let big_ticket = scale(report.total.big_ticket.0, months);
        let income_actual = scale(report.total.recurring_income.0, months);

        let plan = match self.plan_for_tax_year() {
            Ok((p, warnings)) => {
                notes.extend(warnings);
                Some(p)
            }
            Err(e) => {
                notes.push(format!("There's no retirement plan to compare with: {e}"));
                None
            }
        };
        let inflation = plan
            .as_ref()
            .map_or(2.5, |p| p.assumptions.inflation_percent)
            / 100.0;
        let grow = |c: i64, years: i32| (c as f64 * (1.0 + inflation).powi(years)).round() as i64;
        let plan_income = |y: i32| -> Option<i64> {
            plan.as_ref().map(|p| {
                p.income
                    .iter()
                    .map(|s| {
                        let (got, coming) = crate::tax_year::stream_payments(p, s, y, 0);
                        got + coming
                    })
                    .sum()
            })
        };
        let plan_spending = plan
            .as_ref()
            .map(|p| grow(p.monthly_spending.0, last - p.dollars_year) * 12);

        let spending = vec![
            ReviewLine {
                label: "Everyday".into(),
                actual: Cents(everyday),
                plan: None,
            },
            ReviewLine {
                label: "Big-ticket".into(),
                actual: Cents(big_ticket),
                plan: None,
            },
            ReviewLine {
                label: "All spending".into(),
                actual: Cents(everyday + big_ticket),
                plan: plan_spending.map(Cents),
            },
        ];
        let income = ReviewLine {
            label: "Recurring income".into(),
            actual: Cents(income_actual),
            plan: plan_income(last).map(Cents),
        };

        // A finished year closes in its December; one still running closes
        // at a snapshot from last month or this one.
        let year_end = format!("{last}-12-31");
        let (closing_from, return_to) = if today >= year_end.as_str() {
            (format!("{last}-12-01"), year_end)
        } else {
            let (y, m): (i32, u32) = (
                today[..4].parse().unwrap_or(last),
                today[5..7].parse().unwrap_or(1),
            );
            let (py, pm) = if m == 1 { (y - 1, 12) } else { (y, m - 1) };
            (format!("{py}-{pm:02}-01"), today.to_owned())
        };
        let measured = self.household_return(
            (
                &format!("{}-12-01", last - 1),
                &format!("{}-12-31", last - 1),
            ),
            (&closing_from, &return_to),
        )?;
        if let Some((_, _, n)) = measured.as_ref().filter(|m| m.2 > 0) {
            notes.push(format!(
                "{n} investment transaction{} in {last} {} no category, so a contribution or withdrawal may be counted as return. Categorize them under Review before relying on the guardrails.",
                if *n == 1 { "" } else { "s" },
                if *n == 1 { "has" } else { "have" },
            ));
        }
        if let Some((_, through, _)) = &measured
            && through.as_str() < format!("{last}-12-01").as_str()
        {
            notes.push(format!("{last}'s return is so far, through {through}."));
        }
        let return_percent = measured.map(|(p, ..)| p);
        if return_percent.is_none() {
            if self.meta_exists(crate::returns::LEGACY_REVIEW)? {
                notes.push("Confirm the investment transfer history on Investments to see returns in the January review.".into());
            } else {
                notes.push(format!(
                    "There are no balances from the start of {last} to measure its return."
                ));
            }
        }

        let balances = self.latest_balances()?;
        let plan_return_percent = plan.as_ref().and_then(|p| {
            let a = &p.assumptions;
            let (mut weighted, mut total) = (0.0, 0.0);
            for acct in &p.accounts {
                let b = balances.get(&acct.account_id).map_or(0, |c| c.0) as f64;
                let r = if acct.bucket == Bucket::Cash {
                    a.cash_return_percent
                } else {
                    let s = acct.stocks_percent / 100.0;
                    s * a.stocks_return_percent + (1.0 - s) * a.bonds_return_percent
                };
                weighted += b * r;
                total += b;
            }
            (total > 0.0).then(|| (weighted / total * 100.0).round() / 100.0)
        });

        // The guardrails act on Decum alone: everyday spending is paid by
        // recurring income and is not cut in a bad year.
        let start_rate = self.start_rate(year)?;
        let limits = self.decum_limits()?;
        let last_year = self.two_budgets(last, today)?;
        let (last_budget, last_budget_from) = match last_year.budget {
            Some(b) if last_year.budget_from == "january_review" => {
                (b.0, "the budget saved in last year's January review")
            }
            Some(b) => (b.0, "last year's projects as planned"),
            None => (
                scale(last_year.spent.0, months.max(1)),
                "last year's Decum spending",
            ),
        };
        let mut plan_notes = Vec::new();
        let plan_decum = self.plan_decum(year, &mut plan_notes)?;
        notes.extend(plan_notes);
        let guardrails = match &plan {
            None => None,
            Some(p) => {
                let portfolio = self.invested_portfolio(p)?.0;
                let rate_on = |spend: i64| crate::decum::rate(spend, portfolio);
                let band = p.spending.guardrail_percent;
                let adjust = p.spending.adjust_percent;
                let inflated = grow(last_budget, 1);
                let lost = return_percent.is_some_and(|x| x < 0.0);
                let loss_rule_applies = rate_on(last_budget)
                    .zip(start_rate)
                    .is_some_and(|(rate, start)| rate > start);
                let waiting_for_return =
                    return_percent.is_none() && loss_rule_applies && inflated != last_budget;
                let mut steps = vec![format!(
                    "Start from {} ({}) raised {:.1}% for inflation: {}.",
                    crate::decum::usd(last_budget),
                    last_budget_from,
                    inflation * 100.0,
                    crate::decum::usd(inflated)
                )];
                let mut spending = inflated;
                let verdict;
                match (rate_on(inflated), start_rate) {
                    _ if waiting_for_return => {
                        steps.clear();
                        verdict = format!(
                            "The Decum suggestion is waiting for the {last} investment return to apply the loss-year rule."
                        );
                    }
                    (None, _) => {
                        verdict = "There are no balances for the plan's investment accounts, so Decum simply rises with inflation.".to_owned();
                    }
                    (Some(_), None) => {
                        if let Some(d) = &plan_decum {
                            spending = d.decum.0;
                            steps.push(format!(
                                "This is the first review, so start from the active plan instead: {}.",
                                crate::decum::usd(spending)
                            ));
                        }
                        verdict = "This is the first review: the Decum rate you save now becomes the starting rate later years are held to.".to_owned();
                    }
                    (Some(_), Some(s)) => {
                        if lost && loss_rule_applies {
                            spending = last_budget;
                            steps.push(format!(
                                "{last} lost money and the rate is above where it started, so skip the inflation raise: {}.",
                                crate::decum::usd(spending)
                            ));
                        }
                        let r = rate_on(spending).unwrap_or(s);
                        let (upper, lower) = (s * (1.0 + band / 100.0), s * (1.0 - band / 100.0));
                        if r > upper {
                            spending = (spending as f64 * (1.0 - adjust / 100.0)).round() as i64;
                            steps.push(format!(
                                "A {r}% rate is above the upper guardrail of {upper:.2}%, so cut {adjust}%: {}.",
                                crate::decum::usd(spending)
                            ));
                            verdict = "Markets have shrunk the portfolio against Decum, so Decum comes down.".to_owned();
                        } else if r < lower {
                            spending = (spending as f64 * (1.0 + adjust / 100.0)).round() as i64;
                            steps.push(format!(
                                "A {r}% rate is below the lower guardrail of {lower:.2}%, so raise {adjust}%: {}.",
                                crate::decum::usd(spending)
                            ));
                            verdict = "The portfolio has grown against Decum, so Decum goes up."
                                .to_owned();
                        } else {
                            steps.push(format!(
                                "A {r}% rate is inside the guardrails ({lower:.2}% to {upper:.2}%), so no change."
                            ));
                            verdict = "Decum keeps pace with inflation.".to_owned();
                        }
                    }
                }
                if !waiting_for_return {
                    if let Some(f) = limits.floor.filter(|f| spending < f.0) {
                        spending = f.0;
                        steps.push(format!(
                            "Raise to your floor: {}.",
                            crate::decum::usd(spending)
                        ));
                    }
                    if let Some(c) = limits.ceiling.filter(|c| spending > c.0) {
                        spending = c.0;
                        steps.push(format!(
                            "Lower to your ceiling: {}.",
                            crate::decum::usd(spending)
                        ));
                    }
                }
                Some(Guardrails {
                    portfolio: Cents(portfolio),
                    last_budget: Cents(last_budget),
                    inflated: Cents(inflated),
                    rate: (!waiting_for_return).then(|| rate_on(spending)).flatten(),
                    start_rate,
                    band_percent: band,
                    adjust_percent: adjust,
                    floor: limits.floor,
                    ceiling: limits.ceiling,
                    steps,
                    suggested: DecumSuggestion((!waiting_for_return).then_some(Cents(spending))),
                    verdict,
                })
            }
        };
        let suggested_everyday_monthly = Cents((grow(everyday, 1) as f64 / 12.0).round() as i64);
        let suggested_big_ticket_yearly = guardrails
            .as_ref()
            .map_or(DecumSuggestion(Some(Cents(grow(last_budget, 1)))), |g| {
                g.suggested
            });
        let income_monthly = plan_income(year).map(|c| Cents((c as f64 / 12.0).round() as i64));

        let saved = self.review_targets(year)?;
        let so_far = (this_month >= format!("{year}-01").as_str()).then(|| -> Result<SoFar> {
            let to = format!("{year}-12").min(this_month.to_owned());
            let r = self.tier_report(&format!("{year}-01"), &to)?;
            let monthly = saved
                .as_ref()
                .map_or(suggested_everyday_monthly, |s| s.everyday_monthly);
            Ok(SoFar {
                months: r.months.len(),
                everyday: r.total.everyday,
                big_ticket: r.total.big_ticket,
                everyday_budget: Cents(monthly.0 * r.months.len() as i64),
            })
        });
        let so_far = so_far.transpose()?;

        Ok(JanuaryReview {
            year,
            plan_name: plan.as_ref().map(|p| p.name.clone()),
            months,
            spending,
            income,
            return_percent,
            plan_return_percent,
            guardrails,
            suggested_everyday_monthly,
            suggested_big_ticket_yearly,
            saved,
            income_monthly,
            plan_decum,
            so_far,
            notes,
        })
    }
}
