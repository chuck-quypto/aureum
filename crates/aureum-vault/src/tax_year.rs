//! This tax year from the owner's data: income so far and expected by
//! 31 December, the room left under each threshold, and the Roth
//! conversion and share-sale options compared with their lifetime effect.
//!
//! Retirement income comes from the newest saved retirement plan (or the
//! plan Aureum drafts from the data), because its income streams already
//! know each Social Security benefit, pension and payout. Interest and
//! dividends come from categorized transactions in taxable accounts. The
//! owner can replace any line's full-year total.

use crate::{Result, Vault};
use aureum_core::{
    Cents,
    retirement::{Bucket, Conversion, IncomeKind, Plan},
    tax_year::{
        self, Choice, Engine, Headroom, Holding, Household, Income, Outcome, PlanYear, ScheduleYear,
    },
};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Settings from before they were kept per year; they were all for 2026.
const SETTINGS_KEY: &str = "tax_year";
const UNDATED_SETTINGS_YEAR: i32 = 2026;

fn check_year(year: i32) -> Result<()> {
    if (2000..=2100).contains(&year) {
        Ok(())
    } else {
        crate::invalid("The year must be 2000 to 2100.")
    }
}

fn settings_key(year: i32) -> String {
    format!("tax_year:{year}")
}
/// Share of taxable-account dividends assumed qualified until the owner says otherwise.
const DEFAULT_QUALIFIED_PERCENT: f64 = 80.0;
/// A holding bigger than this share of investments is worth selling down.
const DEFAULT_TARGET_PERCENT: f64 = 10.0;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TaxYearSettings {
    /// Full-year totals the owner typed, by line key.
    #[serde(default)]
    pub overrides: BTreeMap<String, Cents>,
    #[serde(default)]
    pub qualified_percent: Option<f64>,
    /// The holding to sell down; the largest taxable holding when unset.
    #[serde(default)]
    pub focus_symbol: Option<String>,
    /// What the focus holding should come down to, as a share of all investments.
    #[serde(default)]
    pub target_percent: Option<f64>,
    /// A move of the owner's own to compare.
    #[serde(default)]
    pub custom_conversion: Option<Cents>,
    #[serde(default)]
    pub custom_sale: Option<Cents>,
    /// Withholding, estimates and last year's figures; until set, those
    /// saved with the typed tax figures.
    #[serde(default)]
    pub payments: Option<aureum_core::tax_projection::Payments>,
    /// The tax year these are for.
    #[serde(default)]
    pub year: Option<i32>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IncomeLine {
    pub key: String,
    pub label: String,
    /// `social_security`, `ordinary`, `qualified_dividends` or `capital_gains`.
    pub taxed_as: String,
    pub so_far: Cents,
    pub rest_of_year: Cents,
    pub total: Cents,
    /// Where the figure comes from.
    pub source: String,
    /// The total is the owner's.
    pub overridden: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LifetimeEffect {
    /// Federal and state tax over the plan, this year's included, less the
    /// same without the conversion (a sale in the same move is left out).
    /// Negative saves tax.
    pub lifetime_tax_change: Cents,
    /// Change in what is left at the end of the plan, in today's dollars.
    pub ending_change: Cents,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TaxYearChoice {
    #[serde(flatten)]
    pub choice: Choice,
    /// For conversions, from the retirement plan; none for sales.
    pub lifetime: Option<LifetimeEffect>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Focus {
    pub symbol: String,
    pub accounts: Vec<String>,
    pub value: Cents,
    pub basis: Option<Cents>,
    /// Share of all investments, in percent.
    pub share_percent: f64,
    pub target_percent: f64,
    pub target_value: Cents,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TaxYear {
    pub year: i32,
    pub as_of: String,
    pub plan_name: String,
    pub lines: Vec<IncomeLine>,
    pub income: Income,
    pub outcome: Outcome,
    pub headroom: Headroom,
    pub choices: Vec<TaxYearChoice>,
    pub recommended: Option<String>,
    pub recommendation: String,
    pub focus: Option<Focus>,
    /// Taxable holdings the owner can pick as the focus.
    pub taxable_symbols: Vec<String>,
    pub schedule: Vec<ScheduleYear>,
    /// What is owed after withholding and the January estimated payment.
    pub federal_payments: aureum_core::tax_projection::Outcome,
    pub virginia_payments: Option<aureum_core::tax_projection::Outcome>,
    pub settings: TaxYearSettings,
    pub notes: Vec<String>,
    /// Who files, as the figures above assume.
    pub household: Household,
    /// Taxable holdings by symbol, all accounts together.
    pub taxable: Vec<Holding>,
}

pub(crate) fn month_number(month: &str) -> Option<i64> {
    let y: i64 = month.get(..4)?.parse().ok()?;
    let m: i64 = month.get(5..7)?.parse().ok()?;
    Some(y * 12 + m - 1)
}

fn line(
    key: &str,
    label: &str,
    taxed_as: &str,
    so_far: i64,
    rest: i64,
    source: String,
) -> IncomeLine {
    IncomeLine {
        key: key.into(),
        label: label.into(),
        taxed_as: taxed_as.into(),
        so_far: Cents(so_far),
        rest_of_year: Cents(rest),
        total: Cents(so_far + rest),
        source,
        overridden: false,
    }
}

/// Nets short- and long-term gains as Schedule D does: (short-term gain
/// taxed as ordinary income, net long-term gain or overall net loss, which
/// the engine limits to $3,000).
pub(crate) fn net_gains(short: Cents, long: Cents) -> (Cents, Cents) {
    let (s, l) = (short.0, long.0);
    if s >= 0 && l >= 0 {
        (short, long)
    } else if s > 0 && s + l >= 0 {
        (Cents(s + l), Cents::ZERO)
    } else {
        (Cents::ZERO, Cents(s + l))
    }
}

/// The stream's payment in month `m` (a month number) of `year`: COLA
/// streams grow from `dollars_year`, payouts that earn interest grow from
/// their first payment.
pub(crate) fn stream_monthly(
    plan: &Plan,
    s: &aureum_core::retirement::Stream,
    year: i32,
    m: i64,
) -> i64 {
    let start = month_number(&s.start).unwrap_or(m);
    let cola = if s.cola && year > plan.dollars_year {
        aureum_core::retirement::cola_factor(plan, year)
    } else {
        1.0
    };
    let growth = s
        .earns_percent
        .map_or(1.0, |r| (1.0 + r / 100.0 / 12.0).powi((m - start) as i32));
    (s.monthly.0 as f64 * growth * cola).round() as i64
}

/// Each stream's payments in `year`: (received before `this_month`, still to come).
pub(crate) fn stream_payments(
    plan: &Plan,
    s: &aureum_core::retirement::Stream,
    year: i32,
    this_month: i64,
) -> (i64, i64) {
    let (Some(start), first, last) = (
        month_number(&s.start),
        i64::from(year) * 12,
        i64::from(year) * 12 + 11,
    ) else {
        return (0, 0);
    };
    let end = s.end.as_deref().and_then(month_number).unwrap_or(i64::MAX);
    // A payout already running is drafted from its next payment, so its
    // earlier payments this year are worked back from that one.
    let running = s.earns_percent.is_some() && s.already_paying == Some(true) && start > first;
    let from = if running { first } else { first.max(start) };
    let (mut got, mut coming) = (0i64, 0i64);
    for m in from..=last.min(end) {
        let amount = stream_monthly(plan, s, year, m);
        if m < this_month {
            got += amount
        } else {
            coming += amount
        }
    }
    (got, coming)
}

impl Vault {
    /// This year's settings.
    pub fn tax_year_settings(&self) -> Result<TaxYearSettings> {
        self.tax_year_settings_for(crate::today()[..4].parse().unwrap_or(UNDATED_SETTINGS_YEAR))
    }

    fn stored_tax_year_settings(&self, year: i32) -> Result<Option<TaxYearSettings>> {
        let read = |key: &str| -> Result<Option<TaxYearSettings>> {
            Ok(self
                .meta_get(key)?
                .and_then(|json| serde_json::from_str(&json).ok()))
        };
        if let Some(s) = read(&settings_key(year))? {
            return Ok(Some(s));
        }
        Ok(read(SETTINGS_KEY)?
            .filter(|s: &TaxYearSettings| s.year.unwrap_or(UNDATED_SETTINGS_YEAR) == year))
    }

    /// The settings saved for `year`. A year with none starts from the
    /// year before's preferences, without its typed figures.
    pub fn tax_year_settings_for(&self, year: i32) -> Result<TaxYearSettings> {
        check_year(year)?;
        let mut settings = match self.stored_tax_year_settings(year)? {
            Some(s) => s,
            None => {
                let before = self.stored_tax_year_settings(year - 1)?.unwrap_or_default();
                TaxYearSettings {
                    qualified_percent: before.qualified_percent,
                    focus_symbol: before.focus_symbol,
                    target_percent: before.target_percent,
                    ..Default::default()
                }
            }
        };
        settings.year = Some(year);
        Ok(settings)
    }

    /// The year's settings take precedence over typed tax facts for the same year.
    pub(crate) fn payments_for(
        &self,
        year: i32,
        settings: &TaxYearSettings,
    ) -> Result<aureum_core::tax_projection::Payments> {
        if let Some(payments) = &settings.payments {
            return Ok(payments.clone());
        }
        Ok(self
            .tax_facts()?
            .filter(|f| {
                f.pointer("/assumptions/tax_year").and_then(|y| y.as_i64()) == Some(year.into())
            })
            .and_then(|f| f.get("payments").cloned())
            .and_then(|p| serde_json::from_value(p).ok())
            .unwrap_or_default())
    }

    /// Saves the settings for the year they carry, this year when none.
    pub fn save_tax_year_settings(&mut self, settings: &TaxYearSettings) -> Result<()> {
        let year = settings
            .year
            .unwrap_or_else(|| crate::today()[..4].parse().unwrap_or(UNDATED_SETTINGS_YEAR));
        check_year(year)?;
        if let Some(payments) = &settings.payments {
            // Check both returns even if Virginia payments are currently hidden.
            aureum_core::tax_projection::payments_outcome(0, Some(0), payments)
                .map_err(crate::Error::Invalid)?;
        }
        let mut settings = settings.clone();
        settings.year = Some(year);
        let json =
            serde_json::to_string(&settings).map_err(|e| crate::Error::Invalid(e.to_string()))?;
        self.meta_set(&settings_key(year), &json)
    }

    /// Income categorized as interest or dividends in taxable accounts,
    /// split into interest (bank accounts, or described or categorized as
    /// interest) and dividends.
    fn interest_and_dividends(&self, from: &str, to: &str) -> Result<(i64, i64)> {
        let mut stmt = self.conn.prepare(
            "SELECT a.kind IN ('checking', 'savings')
                    OR lower(t.description) LIKE '%interest%'
                    OR (lower(c.name) LIKE '%interest%' AND lower(c.name) NOT LIKE '%dividend%'),
                    COALESCE(SUM(t.amount_cents), 0)
             FROM transactions t
             JOIN accounts a ON a.id = t.account_id
             JOIN categories c ON c.id = t.category_id
             LEFT JOIN categories p ON p.id = c.parent_id
             WHERE a.tax_treatment = 'taxable' AND a.kind != 'income_stream'
               AND c.kind = 'income' AND t.pending = 0
               AND (lower(c.name) LIKE '%interest%' OR lower(c.name) LIKE '%dividend%')
               AND t.date >= ?1 AND t.date <= ?2
             GROUP BY 1",
        )?;
        let (mut interest, mut dividends) = (0, 0);
        for row in stmt.query_map(params![from, to], |r| {
            Ok((r.get::<_, bool>(0)?, r.get::<_, i64>(1)?))
        })? {
            let (bank, cents) = row?;
            if bank {
                interest += cents
            } else {
                dividends += cents
            }
        }
        Ok((interest, dividends))
    }

    /// The plan this year's income streams come from: the newest saved one,
    /// or the one Aureum drafts from the data.
    pub(crate) fn plan_for_tax_year(&self) -> Result<(Plan, Vec<String>)> {
        match self.active_retirement_plan()? {
            Some(p) => Ok((p.plan, vec![])),
            None => {
                let t = self.retirement_draft()?;
                Ok((t.plan, vec!["No retirement plan is saved, so income streams come from the plan Aureum drafts from your deposits. Save a plan on the Retirement page to correct them.".into()]))
            }
        }
    }

    pub fn tax_year(&self) -> Result<TaxYear> {
        let today = crate::today();
        let year: i32 = today[..4].parse().unwrap_or(2026);
        let this_month = month_number(&today[..7]).unwrap_or(0);
        let settings = self.tax_year_settings_for(year)?;
        let (plan, mut notes) = self.plan_for_tax_year()?;
        let household = self.household()?;
        let joint = household.filing_status == "married_filing_jointly";
        let birth_years: Vec<i32> = plan.people.iter().map(|p| p.birth_year).collect();
        let h = Household {
            joint,
            ages: birth_years.iter().map(|b| year - b).collect(),
            birth_years: birth_years.clone(),
            state: household
                .state
                .as_deref()
                .and_then(aureum_core::state_tax::code)
                .map(str::to_owned),
            state_tax_override_bps: household.state_tax_override_bps,
        };
        if household.people.iter().any(|p| p.birth_date.is_none()) {
            notes.push("A birth date is missing under Household, so ages, the senior deduction and RMDs are guesses.".into());
        }

        let mut lines = Vec::new();
        // Retirement income from the plan's streams.
        for s in &plan.income {
            let (got, coming) = stream_payments(&plan, s, year, this_month);
            if got + coming == 0 {
                continue;
            }
            let (taxed_as, kind) = match s.kind {
                IncomeKind::SocialSecurity => ("social_security", "Social Security"),
                IncomeKind::Pension => ("ordinary", "Pension"),
                IncomeKind::DeferredComp => ("ordinary", "Deferred compensation"),
                IncomeKind::Other => ("ordinary", "Other income"),
            };
            let source = if s.kind == IncomeKind::SocialSecurity && plan.part_b_monthly.is_some() {
                format!(
                    "{kind} in the plan \"{}\", before Medicare premiums",
                    plan.name
                )
            } else {
                format!("{kind} in the plan \"{}\"", plan.name)
            };
            lines.push(line(&s.id, &s.name, taxed_as, got, coming, source));
        }

        // Interest and dividends: this year so far, and the rest of the year
        // as it went last year (dividends bunch up in December).
        let start = format!("{year}-01-01");
        let last_year_today = format!("{}{}", year - 1, &today[4..]);
        let (interest, dividends) = self.interest_and_dividends(&start, &today)?;
        let (interest_rest, dividends_rest) =
            self.interest_and_dividends(&last_year_today, &format!("{}-12-31", year - 1))?;
        let qualified = settings
            .qualified_percent
            .unwrap_or(DEFAULT_QUALIFIED_PERCENT)
            .clamp(0.0, 100.0)
            / 100.0;
        let rest_source = "so far from categorized transactions in taxable accounts; the rest of the year as it went last year";
        lines.push(line(
            "interest",
            "Interest",
            "ordinary",
            interest,
            interest_rest,
            format!("Bank interest {rest_source}"),
        ));
        let q = |c: i64| (c as f64 * qualified).round() as i64;
        lines.push(line(
            "qualified_dividends",
            "Qualified dividends",
            "qualified_dividends",
            q(dividends),
            q(dividends_rest),
            format!(
                "{}% of investment-account dividends, {rest_source}",
                (qualified * 100.0).round()
            ),
        ));
        lines.push(line(
            "ordinary_dividends",
            "Nonqualified dividends",
            "ordinary",
            dividends - q(dividends),
            dividends_rest - q(dividends_rest),
            format!(
                "The other {}% of investment-account dividends",
                100 - (qualified * 100.0).round() as i64
            ),
        ));

        // RMDs, counted as taken by 31 December.
        let mut rmd = 0;
        for a in &plan.accounts {
            if a.bucket != Bucket::Traditional {
                continue;
            }
            let Some(owner) = plan.people.iter().find(|p| p.id == a.owner) else {
                continue;
            };
            let account = self.account(a.account_id)?;
            let kind = aureum_core::ingest::AccountKind::parse(&account.kind)
                .unwrap_or(aureum_core::ingest::AccountKind::Other);
            let balance =
                match self.balance_on(a.account_id, kind, &format!("{}-12-31", year - 1))? {
                    Some(b) => b,
                    None => account.balance.unwrap_or(Cents::ZERO),
                };
            rmd += tax_year::rmd_required(owner.birth_year, year, balance)
                .map_err(crate::Error::Invalid)?
                .0;
        }
        lines.push(line(
            "rmd", "IRA withdrawals and RMDs", "ordinary", 0, rmd,
            if rmd > 0 {
                "Required minimum distributions from each traditional account's balance at the end of last year, counted as taken by 31 December. Enter the year's total if you have taken more.".into()
            } else {
                "No RMDs are due this year. Enter any IRA or 401(k) withdrawals you have taken.".into()
            },
        ));
        lines.push(line(
            "realized_gains",
            "Long-term gains realized so far",
            "capital_gains",
            0,
            0,
            "Enter from your brokerages' realized gain and loss pages; negative for a net loss."
                .into(),
        ));
        lines.push(line(
            "short_term_gains",
            "Short-term gains realized so far",
            "short_term_gains",
            0,
            0,
            "Gains on shares held a year or less, taxed as ordinary income; negative for a net loss."
                .into(),
        ));
        lines.push(line(
            "other_ordinary",
            "Other taxable income",
            "ordinary",
            0,
            0,
            "Anything else taxable, such as a one-time payment.".into(),
        ));
        for l in &mut lines {
            if let Some(total) = settings.overrides.get(&l.key) {
                l.total = *total;
                l.rest_of_year = Cents(total.0 - l.so_far.0);
                l.overridden = true;
            }
        }
        let sum = |taxed_as: &str| {
            Cents(
                lines
                    .iter()
                    .filter(|l| l.taxed_as == taxed_as)
                    .map(|l| l.total.0)
                    .sum(),
            )
        };
        let (short_term_ordinary, capital_gains) =
            net_gains(sum("short_term_gains"), sum("capital_gains"));
        let income = Income {
            social_security: sum("social_security"),
            ordinary: Cents(sum("ordinary").0 + short_term_ordinary.0),
            qualified_dividends: sum("qualified_dividends"),
            capital_gains,
        };

        // The holding to sell down.
        let report = self.investment_report()?;
        let investments = &report.summary;
        let mut by_symbol: BTreeMap<String, (i64, i64, bool, Vec<String>)> = BTreeMap::new();
        for hold in investments
            .holdings
            .iter()
            .filter(|x| x.tax_treatment == "taxable" && x.value.0 > 0)
        {
            let e = by_symbol.entry(hold.symbol.to_uppercase()).or_default();
            e.0 += hold.value.0;
            match hold.cost_basis {
                Some(b) => e.1 += b.0,
                None => e.2 = true,
            }
            if !e.3.contains(&hold.account) {
                e.3.push(hold.account.clone());
            }
        }
        let cash_like =
            |s: &str| s.contains("CASH") || s.ends_with("XX") || s == "SPAXX" || s == "VMFXX";
        let mut taxable_symbols: Vec<(String, i64)> = by_symbol
            .iter()
            .filter(|(s, _)| !cash_like(s))
            .map(|(s, v)| (s.clone(), v.0))
            .collect();
        taxable_symbols.sort_by_key(|s| std::cmp::Reverse(s.1));
        let taxable: Vec<Holding> = by_symbol
            .iter()
            .map(|(symbol, (value, basis, missing, accounts))| Holding {
                account: accounts.join(", "),
                symbol: if cash_like(symbol) {
                    format!("{symbol} (cash)")
                } else {
                    symbol.clone()
                },
                value: Cents(*value),
                // Cash has no gain; anything else without a basis is all gain.
                basis: if cash_like(symbol) {
                    Some(Cents(*value))
                } else {
                    (!missing).then_some(Cents(*basis))
                },
            })
            .collect();
        let focus_symbol = settings
            .focus_symbol
            .clone()
            .map(|s| s.to_uppercase())
            .filter(|s| by_symbol.contains_key(s))
            .or_else(|| concentrated(&by_symbol, &taxable_symbols, investments.total_value.0))
            .or_else(|| taxable_symbols.first().map(|(s, _)| s.clone()));
        let total_investments = investments.total_value.0.max(1);
        let target_percent = settings.target_percent.unwrap_or(DEFAULT_TARGET_PERCENT);
        let focus = focus_symbol.and_then(|symbol| {
            let (value, basis, missing, accounts) = by_symbol.get(&symbol)?.clone();
            Some(Focus {
                share_percent: (value as f64 / total_investments as f64 * 1000.0).round() / 10.0,
                target_value: Cents(
                    (total_investments as f64 * target_percent / 100.0).round() as i64
                ),
                target_percent,
                basis: (!missing).then_some(Cents(basis)),
                symbol,
                accounts,
                value: Cents(value),
            })
        });
        if let Some(f) = &focus
            && f.basis.is_none()
        {
            if report
                .basis_estimates
                .iter()
                .any(|h| h.symbol.eq_ignore_ascii_case(&f.symbol))
            {
                notes.push(format!("The share count changed for {}. Until you confirm the basis in Investments, every dollar sold is counted as gain.", f.symbol));
            } else {
                notes.push(format!("{} has no cost basis recorded, so every dollar sold is counted as gain. Enter its basis on the Investments page if you know it.", f.symbol));
            }
        }
        let holding = focus.as_ref().map(|f| Holding {
            account: f.accounts.join(", "),
            symbol: f.symbol.clone(),
            value: f.value,
            basis: f.basis,
        });

        let engine = Engine::new().map_err(crate::Error::Invalid)?;
        let outcome = engine.evaluate(year, &h, &income, Cents::ZERO, Cents::ZERO);
        let headroom = engine.headroom(year, &h, &income);
        let target_value = focus.as_ref().map_or(Cents::ZERO, |f| f.target_value);
        let mut choices = engine.choices(year, &h, &income, holding.as_ref(), target_value);
        if settings.custom_conversion.is_some() || settings.custom_sale.is_some() {
            let conversion = settings.custom_conversion.unwrap_or(Cents::ZERO);
            let sale = settings
                .custom_sale
                .zip(holding.as_ref())
                .map(|(proceeds, f)| {
                    let proceeds = Cents(proceeds.0.clamp(0, f.value.0));
                    let basis = f.basis.unwrap_or(Cents::ZERO).0.clamp(0, f.value.0);
                    let gain = (proceeds.0 as f64 * (f.value.0 - basis) as f64
                        / f.value.0.max(1) as f64)
                        .round() as i64;
                    aureum_core::tax_year::Sale {
                        account: f.account.clone(),
                        symbol: f.symbol.clone(),
                        proceeds,
                        gain: Cents(gain),
                    }
                });
            let gains = sale.as_ref().map_or(Cents::ZERO, |s| s.gain);
            let o = engine.evaluate(year, &h, &income, conversion, gains);
            let added_tax = Cents(o.total_tax.0 - outcome.total_tax.0);
            let added_irmaa = Cents(o.irmaa_yearly.0 - outcome.irmaa_yearly.0);
            let moved = conversion.0 + gains.0;
            choices.push(Choice {
                key: "custom".into(),
                title: "Your own amounts".into(),
                explanation: "The conversion and sale you entered.".into(),
                conversion,
                sale,
                cost_percent: if moved > 0 {
                    ((added_tax.0 + added_irmaa.0) as f64 / moved as f64 * 1000.0).round() / 10.0
                } else {
                    0.0
                },
                outcome: o,
                added_tax,
                added_irmaa,
            });
        }

        // Lifetime effect of conversions, from the retirement plan.
        let mut base_plan = plan.clone();
        base_plan.roth_conversions.retain(|c| c.year != year);
        let can_project = base_plan.dollars_year == year && base_plan.first_year > year;
        let baseline = if can_project {
            self.retirement_projection(&base_plan).ok()
        } else {
            None
        };
        if !can_project {
            notes.push("The plan does not start next year, so the lifetime effect of conversions is not shown. Make a new plan from your data on the Retirement page.".into());
        }
        if can_project && !plan.accounts.iter().any(|a| a.bucket == Bucket::Roth) {
            notes.push("The retirement plan has no Roth account, so it cannot show what a conversion does over your lifetime. Add the Roth IRA you would convert into.".into());
        }
        let ending = |p: &aureum_core::retirement::Projection| {
            p.years.last().map_or(0, |y| y.ending_total_today.0)
        };
        let choices: Vec<TaxYearChoice> = choices
            .into_iter()
            .map(|c| {
                let lifetime = match (&baseline, c.conversion.0 > 0) {
                    (Some(base), true) => {
                        let mut p = base_plan.clone();
                        p.roth_conversions.push(Conversion {
                            year,
                            amount: c.conversion,
                        });
                        self.retirement_projection(&p)
                            .ok()
                            .filter(|with| with.conversion_before_start.is_some())
                            .map(|with| LifetimeEffect {
                                // This year's tax from the conversion alone,
                                // leaving out any sale in the same move.
                                lifetime_tax_change: Cents(
                                    // The plan's own estimate of this year's
                                    // conversion tax is replaced by this view's.
                                    with.lifetime_tax.0
                                        - with
                                            .conversion_before_start
                                            .as_ref()
                                            .map_or(0, |e| e.added_tax.0)
                                        - base.lifetime_tax.0
                                        + engine
                                            .evaluate(year, &h, &income, c.conversion, Cents::ZERO)
                                            .total_tax
                                            .0
                                        - outcome.total_tax.0,
                                ),
                                ending_change: Cents(ending(&with) - ending(base)),
                            })
                    }
                    _ => None,
                };
                TaxYearChoice {
                    choice: c,
                    lifetime,
                }
            })
            .collect();

        // A multi-year plan to sell the focus holding down.
        let schedule = match (&holding, &focus, &baseline) {
            (Some(hold), Some(f), Some(base)) if f.value.0 > f.target_value.0 => {
                let investment_income = Cents(income.qualified_dividends.0);
                let mut years = vec![PlanYear {
                    year,
                    household: h.clone(),
                    income,
                    index: 1.0,
                }];
                for row in &base.years {
                    let alive: Vec<i32> = row.ages.clone();
                    let traditional = row.withdrawals.get(&Bucket::Traditional).map_or(0, |c| c.0);
                    let index =
                        (1.0 + plan.assumptions.inflation_percent / 100.0).powi(row.year - year);
                    years.push(PlanYear {
                        year: row.year,
                        household: Household {
                            joint: joint && alive.len() > 1,
                            ages: alive,
                            birth_years: birth_years.clone(),
                            state: h.state.clone(),
                            state_tax_override_bps: h.state_tax_override_bps,
                        },
                        income: Income {
                            social_security: row.social_security,
                            ordinary: Cents(
                                row.other_income.0 + row.rmd.0 + row.conversions.0 + traditional,
                            ),
                            qualified_dividends: Cents(
                                (investment_income.0 as f64 * index).round() as i64,
                            ),
                            capital_gains: row.capital_gains,
                        },
                        index,
                    });
                }
                engine.selling_schedule(&years, hold, f.target_value)
            }
            _ => vec![],
        };

        let payments = self.payments_for(year, &settings)?;
        let (federal_payments, virginia_payments) = aureum_core::tax_projection::payments_outcome(
            outcome.federal_tax.0 as i128,
            (h.state.as_deref() == Some("VA") && h.state_tax_override_bps.is_none())
                .then_some(outcome.state_tax.0 as i128),
            &payments,
        )
        .map_err(crate::Error::Invalid)?;
        if payments.prior_year_federal_tax.is_none() {
            notes.push("Last year's federal tax is not entered, so the January payment is worked out from 90% of this year's tax. Enter it under Payments to use the safe harbor.".into());
        }
        let mut settings = settings;
        settings.payments = Some(payments);

        let (recommended, recommendation) = recommend(&choices, focus.as_ref(), &headroom);
        if let Some(note) = h.state.as_deref().and_then(|state| {
            aureum_core::state_tax::planning_note(state, h.state_tax_override_bps)
        }) {
            notes.push(note.into());
        }
        notes.push("Planning estimates, not tax advice. Medicare tiers are this year's, not raised for inflation, so staying under them here is on the safe side.".into());
        Ok(TaxYear {
            year,
            as_of: today,
            plan_name: plan.name.clone(),
            lines,
            income,
            outcome,
            headroom,
            choices,
            recommended,
            recommendation,
            focus,
            taxable_symbols: taxable_symbols.into_iter().map(|(s, _)| s).collect(),
            schedule,
            federal_payments,
            virginia_payments,
            settings,
            notes,
            household: h,
            taxable,
        })
    }
}

/// Picks the option to suggest and says why.
fn recommend(
    choices: &[TaxYearChoice],
    focus: Option<&Focus>,
    room: &Headroom,
) -> (Option<String>, String) {
    let find = |key: &str| choices.iter().find(|c| c.choice.key == key);
    let saves = |c: &TaxYearChoice| {
        c.lifetime
            .as_ref()
            .is_some_and(|l| l.lifetime_tax_change.0 < 0)
    };
    let concentrated = focus.is_some_and(|f| f.value.0 > f.target_value.0);
    let fill = find("fill_bracket").filter(|c| saves(c));
    if concentrated {
        let f = focus.expect("concentrated implies a focus holding");
        if let (Some(_), Some(both)) = (fill, find("both")) {
            return (
                Some(both.choice.key.clone()),
                format!(
                    "{} is {}% of your investments against a target of {}%. Selling some every year under the next Medicare tier brings it down without a surcharge, and a conversion that fills the {}% bracket also lowers your lifetime tax in the plan, so doing both this year uses the room well.",
                    f.symbol, f.share_percent, f.target_percent, room.bracket_percent
                ),
            );
        }
        if let Some(c) = find("sell_to_irmaa").or_else(|| find("sell_zero")) {
            return (
                Some(c.choice.key.clone()),
                format!(
                    "{} is {}% of your investments against a target of {}%. Selling as much as fits under the next Medicare tier each year brings it down steadily, at mostly 15% federal tax and no surcharge. The schedule below shows how many years that takes.",
                    f.symbol, f.share_percent, f.target_percent
                ),
            );
        }
    }
    if let Some(c) = fill {
        return (
            Some(c.choice.key.clone()),
            format!(
                "Converting to the top of the {}% bracket lowers your lifetime tax in the retirement plan, because those dollars would be taxed at a higher rate later.",
                room.bracket_percent
            ),
        );
    }
    (
        Some("nothing".into()),
        "No conversion or sale this year lowers your lifetime tax in the plan enough to recommend it.".into(),
    )
}

/// The taxable holding most worth selling down when the owner has not picked
/// one: of those worth at least 2% of all investments, the one whose value is
/// most gain (a missing basis counts as all gain), the larger on a tie.
fn concentrated(
    by_symbol: &BTreeMap<String, (i64, i64, bool, Vec<String>)>,
    taxable_symbols: &[(String, i64)],
    total_investments: i64,
) -> Option<String> {
    let gain_share = |s: &str| {
        let (value, basis, missing, _) = &by_symbol[s];
        if *missing {
            1.0
        } else {
            (*value - *basis) as f64 / (*value).max(1) as f64
        }
    };
    taxable_symbols
        .iter()
        .filter(|(_, value)| *value * 50 >= total_investments)
        .max_by(|a, b| {
            gain_share(&a.0)
                .total_cmp(&gain_share(&b.0))
                .then(a.1.cmp(&b.1))
        })
        .map(|(s, _)| s.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gains_net_like_schedule_d() {
        let n = |s: i64, l: i64| {
            let (o, c) = net_gains(Cents(s), Cents(l));
            (o.0, c.0)
        };
        assert_eq!(n(700, 5000), (700, 5000));
        // A short-term loss offsets long-term gains, and never ordinary income.
        assert_eq!(n(-2000, 5000), (0, 3000));
        assert_eq!(n(-20000, 0), (0, -20000));
        // A long-term loss offsets short-term gains first.
        assert_eq!(n(5000, -2000), (3000, 0));
        assert_eq!(n(2000, -5000), (0, -3000));
        assert_eq!(n(-1000, -1000), (0, -2000));
    }
}
