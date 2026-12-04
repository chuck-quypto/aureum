//! Year-by-year retirement projection for a retired household: income
//! streams (Social Security, deferred compensation, pensions), spending,
//! required minimum distributions, a withdrawal order across account types,
//! Roth conversions and federal and Virginia income tax, with a Monte Carlo
//! run on top.
//!
//! Each year runs in this order: income arrives, RMDs and Roth conversions
//! come out of traditional accounts, the rest of spending and tax is
//! withdrawn in the plan's order, then every account grows for the year.
//! Withdrawing at the start of the year is the cautious choice.
//!
//! Amounts are integer cents. Rates are plain percentages (`6.0` is 6%) and
//! growth is rounded to the cent each year.

use crate::Cents;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type Result<T> = std::result::Result<T, String>;

/// The year the bundled federal brackets belong to; later years scale them
/// with the plan's inflation.
const TAX_RULES_YEAR: i32 = 2026;
/// The enhanced senior deduction runs for tax years 2025 to 2028.
const SENIOR_DEDUCTION_LAST_YEAR: i32 = 2028;
pub(crate) const IRMAA_LOOKBACK_YEARS: i32 = 2;
pub const MONTE_CARLO_PATHS: usize = 2000;
pub const DECUM_TARGET_PERCENT: f64 = 90.0;
const MAX_DECUM_RATE_PERCENT: f64 = 20.0;
const PROJECTION_AMOUNT_ERROR: &str = "The plan's amounts are too large to project.";
// Leave headroom for tax percentage numerators and sums over the full horizon.
pub(crate) const MAX_PROJECTION_CENTS: i64 = i64::MAX / 256;

fn projection_total(amounts: impl IntoIterator<Item = i64>) -> Result<i64> {
    amounts
        .into_iter()
        .try_fold(0i64, i64::checked_add)
        .filter(|&total| total <= MAX_PROJECTION_CENTS)
        .ok_or_else(|| PROJECTION_AMOUNT_ERROR.into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bucket {
    Cash,
    Taxable,
    Traditional,
    Roth,
    Hsa,
}

impl Bucket {
    pub const DEFAULT_ORDER: [Bucket; 5] = [
        Bucket::Cash,
        Bucket::Taxable,
        Bucket::Traditional,
        Bucket::Hsa,
        Bucket::Roth,
    ];
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub birth_year: i32,
    /// Plan this person's life through the year they reach this age; none
    /// means through the plan's end. A surviving spouse files single from
    /// the next year, keeps the larger Social Security benefit and takes
    /// over the traditional accounts.
    #[serde(default)]
    pub through_age: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanAccount {
    pub account_id: i64,
    pub name: String,
    /// The person whose RMDs this account counts toward.
    pub owner: String,
    pub bucket: Bucket,
    /// Share in stocks; the rest is bonds. Cash accounts earn the cash rate.
    pub stocks_percent: f64,
    /// Taxable accounts: the share of today's balance that is unrealized
    /// long-term gain. Withdrawals realize gains in that proportion (average
    /// cost). None means no gain.
    #[serde(default)]
    pub gain_percent: Option<f64>,
    /// An inherited (beneficiary) IRA. Its required distributions follow the
    /// beneficiary rules, which the projection does not model.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inherited: bool,
}

impl PlanAccount {
    pub(crate) fn opening_balance(&self, balances: &BTreeMap<i64, Cents>) -> Cents {
        balances
            .get(&self.account_id)
            .copied()
            .unwrap_or_default()
            .max(Cents::ZERO)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncomeKind {
    SocialSecurity,
    /// Deferred compensation paid out on a fixed schedule; fully taxable.
    DeferredComp,
    Pension,
    Other,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stream {
    pub id: String,
    pub name: String,
    pub kind: IncomeKind,
    pub owner: String,
    /// Monthly amount before tax. With `cola` it is in `dollars_year` dollars.
    pub monthly: Cents,
    /// First month paid, `YYYY-MM`.
    pub start: String,
    /// Last month paid, `YYYY-MM`; none means for life.
    #[serde(default)]
    pub end: Option<String>,
    /// Rises with inflation each year (Social Security does).
    pub cola: bool,
    /// For installment payouts that pay the balance left divided by the
    /// payments left while the balance earns this yearly rate: each payment
    /// is the one before times 1 + rate / 12. `monthly` is the first one.
    #[serde(default)]
    pub earns_percent: Option<f64>,
    /// For a payout drafted from its next payment: it was already paying
    /// before `start`, so earlier payments this year are worked back from
    /// it. None for plans saved before this was recorded.
    #[serde(default)]
    pub already_paying: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Conversion {
    pub year: i32,
    pub amount: Cents,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum RothLadderStrategy {
    FillBracket {
        target_bracket_percent: i64,
        #[serde(default)]
        respect_irmaa_cliff: bool,
    },
    StayBelowIrmaa,
    FixedAnnual {
        annual_cap: Cents,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RothLadderRequest {
    pub start_year: i32,
    pub end_year: i32,
    pub strategy: RothLadderStrategy,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthcareRequest {
    pub pre65_annual_per_person: Cents,
    pub healthcare_excess_inflation_bps: i32,
    pub ltc_start_age: Option<u32>,
    pub ltc_years: u32,
    pub ltc_annual_cost: Cents,
}

impl HealthcareRequest {
    fn validate(self) -> Result<()> {
        if !(0..=25_000_000).contains(&self.pre65_annual_per_person.0) {
            return Err("Set the annual pre-65 cost per person between $0 and $250,000.".into());
        }
        if !(0..=600).contains(&self.healthcare_excess_inflation_bps) {
            return Err(
                "Set excess healthcare inflation between 0 and 6 percentage points.".into(),
            );
        }
        if self.ltc_years > 10 {
            return Err("Set the long-term care duration between 0 and 10 years.".into());
        }
        if self
            .ltc_start_age
            .is_some_and(|age| !(65..=100).contains(&age))
            || (self.ltc_years > 0 && self.ltc_start_age.is_none())
        {
            return Err("Choose a long-term care start age from 65 to 100.".into());
        }
        if !(0..=50_000_000).contains(&self.ltc_annual_cost.0) {
            return Err("Set the annual long-term care cost between $0 and $500,000.".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Assumptions {
    pub inflation_percent: f64,
    pub stocks_return_percent: f64,
    pub bonds_return_percent: f64,
    pub cash_return_percent: f64,
    pub stocks_volatility_percent: f64,
    pub bonds_volatility_percent: f64,
    pub stocks_bonds_correlation: f64,
    /// Social Security's announced raise for the year after `dollars_year`;
    /// later raises follow inflation. None means inflation.
    #[serde(default)]
    pub next_cola_percent: Option<f64>,
}

impl Default for Assumptions {
    fn default() -> Self {
        Assumptions {
            inflation_percent: 2.5,
            stocks_return_percent: 6.0,
            bonds_return_percent: 3.0,
            cash_return_percent: 2.0,
            stocks_volatility_percent: 16.0,
            bonds_volatility_percent: 6.0,
            stocks_bonds_correlation: 0.1,
            next_cola_percent: None,
        }
    }
}

/// How spending changes from year to year after the first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpendingRule {
    /// Raised by inflation every year, whatever the markets do.
    #[default]
    Fixed,
    /// No raise after a year the portfolio lost money; twice the raise
    /// after a year it gained `great_year_percent` or more.
    MarketYears,
    /// Guyton-Klinger: no raise after a losing year while the withdrawal
    /// rate is above where it started; a cut of `adjust_percent` when the
    /// rate is `guardrail_percent` above the starting rate, and a raise of
    /// the same when it is that far below.
    Guardrails,
    /// Vanguard's dynamic spending: the starting withdrawal rate of each
    /// year's portfolio, but never more than `ceiling_percent` above or
    /// `floor_percent` below last year's spending after inflation.
    Dynamic,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Spending {
    pub rule: SpendingRule,
    pub great_year_percent: f64,
    pub guardrail_percent: f64,
    pub adjust_percent: f64,
    pub ceiling_percent: f64,
    pub floor_percent: f64,
}

impl Default for Spending {
    fn default() -> Self {
        Spending {
            rule: SpendingRule::Fixed,
            great_year_percent: 15.0,
            guardrail_percent: 20.0,
            adjust_percent: 10.0,
            ceiling_percent: 5.0,
            floor_percent: 2.5,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub name: String,
    /// The year spending and inflation-linked income are expressed in.
    pub dollars_year: i32,
    pub first_year: i32,
    pub years: u32,
    pub people: Vec<Person>,
    pub accounts: Vec<PlanAccount>,
    pub income: Vec<Stream>,
    /// Monthly spending in `dollars_year` dollars, not counting income tax.
    pub monthly_spending: Cents,
    pub assumptions: Assumptions,
    pub withdrawal_order: Vec<Bucket>,
    #[serde(default)]
    pub roth_conversions: Vec<Conversion>,
    /// Two-letter state for state income tax.
    #[serde(default)]
    pub state: Option<String>,
    /// Provided at projection time by the household.
    #[serde(skip)]
    pub state_tax_override_bps: Option<u32>,
    /// `married_filing_jointly` or `single`; when absent, two people file jointly.
    #[serde(default)]
    pub filing_status: Option<String>,
    /// Spending after one spouse dies, as a share of the couple's.
    #[serde(default = "survivor_spending")]
    pub survivor_spending_percent: f64,
    /// How spending follows the markets; fixed unless chosen.
    #[serde(default)]
    pub spending: Spending,
    /// The standard Medicare Part B premium per person 65 or older, in
    /// `dollars_year` dollars, paid as spending. Set it when Social Security
    /// is entered before the premium is taken out, as it is taxed; none means
    /// Social Security is entered as deposited, with the premium already out.
    #[serde(default)]
    pub part_b_monthly: Option<Cents>,
    /// Spending as two budgets. When set, it replaces `monthly_spending` and
    /// `spending`: everyday follows inflation and is never cut, and Decum is
    /// a rate of the invested portfolio held to guardrails.
    #[serde(default)]
    pub two_budgets: Option<TwoBudgetPlan>,
}

/// Spending as two budgets, in `dollars_year` dollars.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TwoBudgetPlan {
    /// Everyday spending a month, paid by recurring income first.
    pub everyday_monthly: Cents,
    /// The first year's Decum as a share of the invested (not cash)
    /// portfolio, in percent; later years follow the guardrails in `spending`.
    pub decum_rate_percent: f64,
    /// Known future items, such as a car. A year's Decum covers them; one
    /// that costs more than the year's Decum is drawn in full anyway.
    #[serde(default)]
    pub projects: Vec<PlannedProject>,
    /// Instead of guardrails, set each year's Decum so the savings would be
    /// spent to about nothing by the plan's last year at the expected
    /// returns: what's left, paid out evenly in today's dollars over the
    /// years left, less what the year's everyday, Medicare and tax draw.
    #[serde(default)]
    pub spend_down: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlannedProject {
    pub year: i32,
    pub name: String,
    /// In `dollars_year` dollars.
    pub amount: Cents,
}

/// The usual rule of thumb: a survivor spends about 80% of what the couple did.
pub const SURVIVOR_SPENDING_PERCENT: f64 = 80.0;

fn survivor_spending() -> f64 {
    SURVIVOR_SPENDING_PERCENT
}

impl Plan {
    pub(crate) fn effective_withdrawal_order(&self) -> &[Bucket] {
        if self.withdrawal_order.is_empty() {
            &Bucket::DEFAULT_ORDER
        } else {
            &self.withdrawal_order
        }
    }

    pub(crate) fn effective_spending_rule(&self) -> SpendingRule {
        if self.two_budgets.is_some() {
            SpendingRule::Guardrails
        } else {
            self.spending.rule
        }
    }

    pub fn joint(&self) -> bool {
        match self.filing_status.as_deref() {
            Some(status) => status == "married_filing_jointly",
            None => self.people.len() == 2,
        }
    }

    pub(crate) fn joint_in(&self, year: i32) -> bool {
        self.joint() && self.people.iter().all(|person| lives(person, year))
    }

    pub(crate) fn medicare_enrollees(&self, year: i32) -> i64 {
        self.people
            .iter()
            .filter(|person| lives(person, year) && year - person.birth_year >= 65)
            .count() as i64
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct YearRow {
    pub year: i32,
    pub ages: Vec<i32>,
    pub social_security: Cents,
    pub other_income: Cents,
    pub spending: Cents,
    /// With two budgets: Everyday spending, adjusted for the survivor in spend-down mode.
    pub everyday: Cents,
    /// With two budgets: the year's Decum budget from the guardrails.
    pub decum: Cents,
    /// With two budgets: planned projects in the year.
    pub projects: Cents,
    /// Medicare surcharges (IRMAA) for the year, from the AGI two years before.
    pub irmaa: Cents,
    /// Standard Medicare Part B premiums, when the plan pays them.
    pub medicare: Cents,
    #[serde(skip)]
    pub(crate) pre65_bridge: Cents,
    #[serde(skip)]
    pub(crate) ltc_cost: Cents,
    pub rmd: Cents,
    pub conversions: Cents,
    /// Withdrawals beyond RMDs, by bucket.
    pub withdrawals: BTreeMap<Bucket, Cents>,
    /// Sum of `withdrawals`.
    pub withdrawn: Cents,
    pub federal_tax: Cents,
    pub state_tax: Cents,
    /// `federal_tax + state_tax`.
    pub income_tax: Cents,
    /// Adjusted gross income, which is close to the MAGI Medicare uses.
    pub agi: Cents,
    pub taxable_social_security: Cents,
    /// Long-term gains realized by taxable withdrawals.
    pub capital_gains: Cents,
    /// Spending and tax the accounts could not cover.
    pub shortfall: Cents,
    pub ending: BTreeMap<Bucket, Cents>,
    pub ending_total: Cents,
    /// `ending_total` in `dollars_year` dollars.
    pub ending_total_today: Cents,
    /// The accounts' combined market return for the year, in percent.
    pub return_percent: f64,
    #[serde(skip)]
    pub(crate) ordinary_taxable: Cents,
    #[serde(skip)]
    pub(crate) ladder_conversion: Cents,
    #[serde(skip)]
    pub(crate) guardrail_spending_cut: Cents,
    #[serde(skip)]
    pub(crate) full_year_social_security: bool,
    #[serde(skip)]
    pub(crate) largest_monthly_social_security: Cents,
    #[serde(skip)]
    pub(crate) paycheck: Option<PaycheckDetails>,
}

impl YearRow {
    pub(crate) fn gross_cash_flow(&self) -> Cents {
        self.social_security + self.other_income + self.rmd + self.withdrawn
    }

    pub(crate) fn net_spendable(&self) -> Cents {
        self.gross_cash_flow()
            - self.income_tax
            - self.medicare
            - self.irmaa
            - self.pre65_bridge
            - self.ltc_cost
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AccountDraw {
    pub account_id: i64,
    pub name: String,
    pub bucket: Bucket,
    pub rmd: Cents,
    pub withdrawal: Cents,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PaycheckDetails {
    pub(crate) income: ScheduledIncome,
    pub(crate) opening_total: Cents,
    pub(crate) opening_cash: Cents,
    pub(crate) opening_taxable: Cents,
    pub(crate) draws: Vec<AccountDraw>,
    pub(crate) traditional: Vec<TraditionalDraw>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TraditionalDraw {
    pub(crate) opening: Cents,
    pub(crate) taxable: Cents,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct ScheduledIncome {
    pub(crate) social_security: i64,
    pub(crate) social_security_by_person: [i64; 2],
    pub(crate) pension: i64,
    pub(crate) deferred_comp: i64,
    pub(crate) other: i64,
    social_security_months: u8,
    largest_monthly_social_security: i64,
}

impl ScheduledIncome {
    fn totals(self) -> (i64, i64) {
        (
            self.social_security,
            self.pension + self.deferred_comp + self.other,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Projection {
    pub years: Vec<YearRow>,
    pub starting_total: Cents,
    /// First year spending could not be fully paid.
    pub runs_short: Option<i32>,
    /// A Roth conversion in the year before the plan starts (this year).
    pub conversion_before_start: Option<EarlyConversion>,
    /// Federal and state income tax over the plan, in dollars of each year.
    pub lifetime_tax: Cents,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EarlyConversion {
    pub year: i32,
    pub amount: Cents,
    /// Federal and state tax the conversion adds to that year, paid from
    /// the accounts in the withdrawal order, traditional accounts last.
    pub added_tax: Cents,
    /// That year's AGI with the conversion, which sets IRMAA two years later.
    pub agi: Cents,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Band {
    pub year: i32,
    pub ages: Vec<i32>,
    /// Total balance in `dollars_year` dollars at the 10th, 50th and 90th percentiles.
    pub low: Cents,
    pub median: Cents,
    pub high: Cents,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MonteCarlo {
    pub paths: usize,
    /// Share of paths that paid all spending and tax in every year, 0 to 100.
    pub success_percent: f64,
    pub bands: Vec<Band>,
    /// First year the 10th-percentile path is empty.
    pub bad_case_runs_out: Option<i32>,
    pub median_lifetime_tax: Cents,
    /// Yearly spending in `dollars_year` dollars: the median path's average,
    /// and the lowest year of the path 1 in 10 does worse than.
    pub median_spending: Cents,
    pub low_spending: Cents,
    /// With two budgets: each year's Decum budget across the paths, in
    /// `dollars_year` dollars (10th, 50th and 90th percentile).
    pub decum_bands: Vec<Band>,
}

/// Growth of a COLA stream from the plan's `dollars_year` to `year`: the
/// announced raise for the next year, then inflation.
pub fn cola_factor(plan: &Plan, year: i32) -> f64 {
    let a = &plan.assumptions;
    let inflation = 1.0 + a.inflation_percent / 100.0;
    match a.next_cola_percent {
        Some(next) if year > plan.dollars_year => {
            (1.0 + next / 100.0) * inflation.powi(year - plan.dollars_year - 1)
        }
        _ => inflation.powi(year - plan.dollars_year),
    }
}

pub(crate) fn inflation_factor(plan: &Plan, year: i32) -> f64 {
    (1.0 + plan.assumptions.inflation_percent / 100.0).powi(year - plan.dollars_year)
}

/// Whether `person` is alive in `year`; a death is at the end of the year.
pub(crate) fn lives(person: &Person, year: i32) -> bool {
    person
        .through_age
        .is_none_or(|age| year <= person.birth_year + age)
}

pub fn validate(p: &Plan) -> Result<()> {
    let fail = |what: &str| Err(what.to_owned());
    if p.people.is_empty() || p.people.len() > 2 {
        return fail("A plan has one or two people.");
    }
    if p.years == 0 || p.years > 60 {
        return fail("Plan between 1 and 60 years.");
    }
    if !(1900..=2200).contains(&p.first_year) || !(1900..=2200).contains(&p.dollars_year) {
        return fail("The plan's years are out of range.");
    }
    if p.monthly_spending.is_negative() {
        return fail("Spending cannot be negative.");
    }
    if let Some(t) = &p.two_budgets {
        if t.everyday_monthly.is_negative() {
            return fail("Everyday spending cannot be negative.");
        }
        if !(0.0..=MAX_DECUM_RATE_PERCENT).contains(&t.decum_rate_percent) {
            return fail("The Decum rate is between 0% and 20%.");
        }
        if t.projects.iter().any(|x| x.amount.is_negative()) {
            return fail("A planned project cannot cost less than nothing.");
        }
    }
    for person in &p.people {
        if !(1900..=p.first_year).contains(&person.birth_year) {
            return fail(&format!("Check {}'s birth year.", person.name));
        }
        if let Some(age) = person.through_age
            && (age > 120 || person.birth_year + age < p.dollars_year)
        {
            return fail(&format!(
                "{}'s plan-through age must be from this year's age to 120.",
                person.name
            ));
        }
    }
    let last_year = p.first_year + p.years as i32 - 1;
    if !p.people.iter().any(|x| lives(x, last_year)) {
        return fail(
            "Someone must live through the plan's last year; shorten the plan or raise an age.",
        );
    }
    if !(0.0..=200.0).contains(&p.survivor_spending_percent) {
        return fail("Survivor spending must be 0 to 200 percent.");
    }
    let known = |id: &str| p.people.iter().any(|x| x.id == id);
    for a in &p.accounts {
        if !known(&a.owner) {
            return fail(&format!(
                "{} needs an owner from the plan's people.",
                a.name
            ));
        }
        if !(0.0..=100.0).contains(&a.stocks_percent) {
            return fail(&format!("{}'s stock share must be 0 to 100.", a.name));
        }
        if a.gain_percent.is_some_and(|g| !(0.0..=100.0).contains(&g)) {
            return fail(&format!("{}'s gain share must be 0 to 100.", a.name));
        }
    }
    if p.assumptions
        .next_cola_percent
        .is_some_and(|c| !(-10.0..=20.0).contains(&c))
    {
        return fail("The Social Security raise must be -10 to 20%.");
    }
    if p.part_b_monthly.is_some_and(|c| c.is_negative()) {
        return fail("The Medicare premium cannot be negative.");
    }
    let rules = &p.spending;
    for (name, value) in [
        ("great year", rules.great_year_percent),
        ("guardrail", rules.guardrail_percent),
        ("adjustment", rules.adjust_percent),
        ("ceiling", rules.ceiling_percent),
        ("floor", rules.floor_percent),
    ] {
        if !(0.0..=100.0).contains(&value) {
            return fail(&format!("The spending {name} must be 0 to 100%."));
        }
    }
    for s in &p.income {
        if !known(&s.owner) {
            return fail(&format!(
                "{} needs an owner from the plan's people.",
                s.name
            ));
        }
        if s.monthly.is_negative() {
            return fail(&format!("{} cannot be negative.", s.name));
        }
        if s.earns_percent.is_some_and(|r| !(0.0..=20.0).contains(&r)) {
            return fail(&format!("{}'s rate must be 0 to 20.", s.name));
        }
        let start = month(&s.start).ok_or_else(|| format!("{} needs a start month.", s.name))?;
        if let Some(end) = &s.end {
            let end = month(end).ok_or_else(|| format!("{} has an invalid end month.", s.name))?;
            if end < start {
                return fail(&format!("{} ends before it starts.", s.name));
            }
        }
    }
    if !p
        .accounts
        .iter()
        .any(|a| matches!(a.bucket, Bucket::Cash | Bucket::Taxable))
    {
        return fail("Include a cash or taxable account; income beyond spending goes there.");
    }
    if p.joint() && p.people.len() != 2 {
        return fail("Married filing jointly needs two people in the plan.");
    }
    if !matches!(
        p.filing_status.as_deref(),
        None | Some("married_filing_jointly" | "single")
    ) {
        return fail("Filing status must be married filing jointly or single.");
    }
    let mut order = p.effective_withdrawal_order().to_vec();
    order.sort();
    order.dedup();
    if order.len() != p.effective_withdrawal_order().len()
        || order.len() != Bucket::DEFAULT_ORDER.len()
    {
        return fail("The withdrawal order must list each kind of account once.");
    }
    for c in &p.roth_conversions {
        if c.amount.is_negative() {
            return fail("A Roth conversion cannot be negative.");
        }
        // Simulated years, plus this year when the plan starts later.
        let this_year = c.year == p.dollars_year && p.dollars_year < p.first_year;
        if !this_year && (c.year < p.first_year || c.year > last_year) {
            return fail(&format!(
                "A Roth conversion in {} is outside the plan.",
                c.year
            ));
        }
    }
    let a = &p.assumptions;
    for (rate, what) in [
        (a.inflation_percent, "Inflation"),
        (a.stocks_return_percent, "The stock return"),
        (a.bonds_return_percent, "The bond return"),
        (a.cash_return_percent, "The cash return"),
    ] {
        if !(-20.0..=30.0).contains(&rate) {
            return fail(&format!("{what} must be between -20% and 30%."));
        }
    }
    if !(0.0..=80.0).contains(&a.stocks_volatility_percent)
        || !(0.0..=80.0).contains(&a.bonds_volatility_percent)
    {
        return fail("Volatility must be between 0% and 80%.");
    }
    if !(-1.0..=1.0).contains(&a.stocks_bonds_correlation) {
        return fail("The correlation must be between -1 and 1.");
    }
    Ok(())
}

/// Months since year 0 for `YYYY-MM`.
pub(crate) fn month(text: &str) -> Option<i32> {
    let (y, m) = text.split_once('-')?;
    let (y, m): (i32, i32) = (y.parse().ok()?, m.parse().ok()?);
    (text.len() == 7 && (1..=12).contains(&m)).then_some(y * 12 + m - 1)
}

pub(crate) fn scale(cents: i64, factor: f64) -> i64 {
    (cents as f64 * factor).round() as i64
}

/// Market returns for one year, as fractions.
#[derive(Clone, Copy)]
struct Returns {
    stocks: f64,
    bonds: f64,
    cash: f64,
}

#[derive(Clone, Copy)]
pub(crate) struct ShockYear {
    pub(crate) stocks_percent: f64,
    pub(crate) added_inflation_percent: f64,
}

struct StressPath<'a> {
    shocks: &'a [ShockYear],
    baseline: &'a [YearRow],
    cut_bps: i32,
}

fn guardrail_cut(discretionary: i64, cut_bps: i32) -> i64 {
    ((i128::from(discretionary) * i128::from(cut_bps) + 5000) / 10_000) as i64
}

#[derive(Clone, Copy)]
enum YearSpending {
    Fixed {
        total: i64,
        decum: i64,
        cut: i64,
    },
    SpendDown {
        everyday: i64,
        target: i64,
        projects: i64,
        cut_bps: i32,
    },
}

#[derive(Clone, Copy)]
struct YearConditions {
    returns: Returns,
    irmaa_agi: Option<i64>,
    budget: YearSpending,
    income: ScheduledIncome,
}

pub(crate) struct Tables {
    pub(crate) federal: crate::federal_tax::FilingRules,
    pub(crate) single: crate::federal_tax::FilingRules,
    pub(crate) rates: Vec<i128>,
    pub(crate) capital_loss_limit: i64,
    senior_maximum: i64,
    senior_phaseout_percent: i64,
    uniform: BTreeMap<i32, i128>,
    pub(crate) irmaa: Irmaa,
}

/// Medicare income-related surcharges (IRMAA) for `premium_year`.
#[derive(Deserialize)]
pub(crate) struct Irmaa {
    pub(crate) premium_year: i32,
    pub(crate) single_thresholds: Vec<i64>,
    pub(crate) joint_thresholds: Vec<i64>,
    pub(crate) part_b_monthly_cents: Vec<i64>,
    pub(crate) part_d_monthly_cents: Vec<i64>,
}

impl Irmaa {
    /// First cent of MAGI in each tier. The top tier includes its published threshold.
    pub(crate) fn tier_starts(
        &self,
        joint: bool,
        index: f64,
    ) -> impl ExactSizeIterator<Item = i64> + DoubleEndedIterator {
        let thresholds = if joint {
            &self.joint_thresholds
        } else {
            &self.single_thresholds
        };
        thresholds.iter().enumerate().map(move |(i, dollars)| {
            scale(dollars * 100, index).saturating_add(i64::from(i + 1 < thresholds.len()))
        })
    }

    fn annual_surcharge(&self, joint: bool, index: f64, magi: i64, enrollees: i64) -> i64 {
        let Some(tier) = self
            .tier_starts(joint, index)
            .rposition(|start| magi >= start)
        else {
            return 0;
        };
        scale(
            self.part_b_monthly_cents[tier] + self.part_d_monthly_cents[tier],
            index,
        )
        .saturating_mul(12)
        .saturating_mul(enrollees)
    }
}

fn tax_index(plan: &Plan, year: i32) -> f64 {
    (1.0 + plan.assumptions.inflation_percent / 100.0).powi(year - TAX_RULES_YEAR)
}

fn irmaa_index(plan: &Plan, table: &Irmaa, premium_year: i32) -> f64 {
    (1.0 + plan.assumptions.inflation_percent / 100.0).powi(premium_year - table.premium_year)
}

impl Tables {
    pub(crate) fn load() -> Result<Tables> {
        let federal = crate::federal_tax::rules().map_err(str::to_owned)?;
        let rmd = crate::rmd::rules().map_err(str::to_owned)?;
        let uniform = rmd
            .uniform_lifetime_tenths
            .iter()
            .filter_map(|(age, tenths)| Some((age.parse().ok()?, *tenths)))
            .collect();
        Ok(Tables {
            federal: federal.married_filing_jointly,
            single: federal.single,
            rates: federal.ordinary_rates,
            capital_loss_limit: federal.capital_loss_limit as i64 * 100,
            senior_maximum: federal.senior_maximum as i64 * 100,
            senior_phaseout_percent: federal.senior_phaseout_percent as i64,
            uniform,
            irmaa: serde_json::from_str(include_str!("../../../fixtures/us-irmaa-2026.json"))
                .map_err(|e| format!("The bundled IRMAA table is invalid: {e}"))?,
        })
    }

    fn filing_rules(&self, joint: bool) -> &crate::federal_tax::FilingRules {
        if joint { &self.federal } else { &self.single }
    }

    pub(crate) fn ordinary_ceilings(
        &self,
        plan: &Plan,
        year: i32,
    ) -> impl ExactSizeIterator<Item = Cents> + '_ {
        indexed_ordinary_ceilings(
            self.filing_rules(plan.joint_in(year)),
            tax_index(plan, year),
        )
    }

    pub(crate) fn ordinary_bracket(&self, plan: &Plan, year: i32, ordinary: Cents) -> usize {
        self.ordinary_ceilings(plan, year)
            .position(|ceiling| ordinary <= ceiling)
            .unwrap_or(self.rates.len() - 1)
    }

    pub(crate) fn capital_gain_ceilings(&self, plan: &Plan, year: i32) -> [Cents; 2] {
        indexed_capital_gain_ceilings(
            self.filing_rules(plan.joint_in(year)),
            tax_index(plan, year),
        )
        .map(Cents)
    }

    /// Reprice one year's income while holding the projection's cash flows fixed.
    pub(crate) fn preview_tax(
        &self,
        plan: &Plan,
        row: &YearRow,
        qcd_exclusion: Cents,
        extra_gains: Cents,
        giving: GivingDeduction,
    ) -> Result<TaxResult> {
        let traditional = row
            .withdrawals
            .get(&Bucket::Traditional)
            .copied()
            .unwrap_or_default();
        let ordinary = projection_total([
            row.other_income.0,
            row.rmd.0,
            row.conversions.0,
            traditional.0,
        ])?
        .checked_sub(qcd_exclusion.0)
        .ok_or(PROJECTION_AMOUNT_ERROR)?;
        let gains = row
            .capital_gains
            .checked_add(extra_gains)
            .ok_or(PROJECTION_AMOUNT_ERROR)?;
        projection_total([ordinary, gains.0.max(0), row.social_security.0])?;
        let seniors = row.ages.iter().filter(|&&age| age >= 65).count() as i64;
        Ok(federal_tax_with_giving(
            self,
            row.year,
            plan.joint_in(row.year),
            seniors,
            ordinary,
            gains.0,
            row.social_security.0,
            tax_index(plan, row.year),
            giving,
        ))
    }

    pub(crate) fn irmaa_tiers(
        &self,
        plan: &Plan,
        income_year: i32,
    ) -> impl ExactSizeIterator<Item = i64> + DoubleEndedIterator + '_ {
        self.irmaa.tier_starts(
            plan.joint_in(income_year),
            irmaa_index(plan, &self.irmaa, income_year + IRMAA_LOOKBACK_YEARS),
        )
    }

    pub(crate) fn next_irmaa_cliff(&self, plan: &Plan, year: i32, magi: Cents) -> Option<Cents> {
        if plan.medicare_enrollees(year + IRMAA_LOOKBACK_YEARS) == 0 {
            return None;
        }
        self.irmaa_tiers(plan, year)
            .find(|start| *start > magi.0)
            .map(Cents)
    }

    pub(crate) fn irmaa_for_income_year(&self, plan: &Plan, year: i32, magi: Cents) -> Cents {
        let premium_year = year + IRMAA_LOOKBACK_YEARS;
        Cents(self.irmaa.annual_surcharge(
            plan.joint_in(year),
            irmaa_index(plan, &self.irmaa, premium_year),
            magi.0,
            plan.medicare_enrollees(premium_year),
        ))
    }
}

fn indexed_ordinary_ceilings(
    filing: &crate::federal_tax::FilingRules,
    index: f64,
) -> impl ExactSizeIterator<Item = Cents> + '_ {
    filing
        .ordinary_ceilings()
        .map(move |cents| Cents(scale(cents as i64, index)))
}

fn indexed_capital_gain_ceilings(filing: &crate::federal_tax::FilingRules, index: f64) -> [i64; 2] {
    [filing.capital_zero, filing.capital_fifteen].map(|dollars| scale(dollars as i64 * 100, index))
}

/// Age at which RMDs start, by birth year (SECURE 2.0).
/// The age RMDs start under SECURE 2.0.
pub fn rmd_age(birth_year: i32) -> i32 {
    match birth_year {
        ..=1950 => 72,
        1951..=1959 => 73,
        _ => 75,
    }
}

pub struct TaxResult {
    pub tax: i64,
    pub agi: i64,
    pub taxable_ss: i64,
    pub(crate) deduction: i64,
    /// Taxable income after deductions, ordinary and gains together.
    pub taxable: i64,
    /// The ordinary part of `taxable`; gains sit on top of it.
    pub ordinary_taxable: i64,
}

/// Regular federal income tax on ordinary income, long-term gains and Social
/// Security, with the standard deduction, plus the 3.8% net investment income
/// tax on gains. `index` scales the 2026 brackets and deductions; the Social
/// Security and investment income thresholds are fixed in law and are not scaled.
/// Negative `gains` is a net loss.
#[allow(clippy::too_many_arguments)]
pub(crate) fn federal_tax(
    t: &Tables,
    year: i32,
    joint: bool,
    seniors: i64,
    ordinary: i64,
    gains: i64,
    ss: i64,
    index: f64,
) -> TaxResult {
    federal_tax_with_giving(
        t,
        year,
        joint,
        seniors,
        ordinary,
        gains,
        ss,
        index,
        GivingDeduction::Standard,
    )
}

#[derive(Clone, Copy)]
pub(crate) enum GivingDeduction {
    Standard,
    DirectCash(Cents),
    DafCash(Cents),
}

#[allow(clippy::too_many_arguments)]
fn federal_tax_with_giving(
    t: &Tables,
    year: i32,
    joint: bool,
    seniors: i64,
    ordinary: i64,
    gains: i64,
    ss: i64,
    index: f64,
    giving: GivingDeduction,
) -> TaxResult {
    let f = t.filing_rules(joint);
    // A net loss offsets up to $3,000 of ordinary income; the rest is not
    // carried forward.
    let (ordinary, gains) = if gains < 0 {
        (ordinary - (-gains).min(t.capital_loss_limit), 0)
    } else {
        (ordinary, gains)
    };
    let base = f.ss_base as i64 * 100;
    let upper = f.ss_upper as i64 * 100;
    let provisional = ordinary + gains + ss / 2;
    let first = (provisional.min(upper) - base).max(0) / 2;
    let taxable_ss = (ss * 85 / 100)
        .min((ss / 2).min(first) + (provisional - upper).max(0) * 85 / 100)
        .max(0);
    let agi = ordinary + gains + taxable_ss;
    let standard = scale(
        (f.standard + seniors as i128 * f.additional_standard) as i64 * 100,
        index,
    );
    let senior = if year <= SENIOR_DEDUCTION_LAST_YEAR {
        let phaseout =
            (agi - f.senior_phaseout as i64 * 100).max(0) * t.senior_phaseout_percent / 100;
        (t.senior_maximum - phaseout).max(0) * seniors
    } else {
        0
    };
    let deduction = match giving {
        GivingDeduction::DirectCash(cash) if year >= TAX_RULES_YEAR => {
            standard.saturating_add(cash.0.min(f.charity_limit as i64 * 100))
        }
        GivingDeduction::Standard | GivingDeduction::DirectCash(_) => standard,
        GivingDeduction::DafCash(cash) => {
            // Cash to a qualifying public charity. The 2026 floor and §68 limit apply to itemizers.
            let base = agi.max(0);
            let itemized = cash.0.min(base * 60 / 100);
            let itemized = if year >= TAX_RULES_YEAR {
                let above_floor = (itemized - base / 200).max(0);
                let top_bracket = indexed_ordinary_ceilings(f, index)
                    .last()
                    .unwrap_or_default()
                    .0;
                let above_top = (base - senior).saturating_sub(top_bracket).max(0);
                above_floor - above_floor.min(above_top) * 2 / 37
            } else {
                itemized
            };
            standard.max(itemized)
        }
    }
    .saturating_add(senior);
    let all_taxable = agi.saturating_sub(deduction).max(0);
    // Gains sit on top of ordinary income.
    let gains_taxed = gains.min(all_taxable);
    let taxable = all_taxable - gains_taxed;
    let mut tax = 0i128;
    let mut last = 0i64;
    for (rate, ceiling) in t
        .rates
        .iter()
        .zip(indexed_ordinary_ceilings(f, index).chain([Cents(taxable)]))
    {
        let top = ceiling.0.min(taxable);
        tax += (top - last).max(0) as i128 * rate;
        last = top;
        if top == taxable {
            break;
        }
    }
    let [zero_ceiling, fifteen_ceiling] = indexed_capital_gain_ceilings(f, index);
    let zero_top = zero_ceiling.max(taxable);
    let at_zero = gains_taxed.min(zero_top - taxable);
    let fifteen_top = fifteen_ceiling.max(taxable + at_zero);
    let at_fifteen = (gains_taxed - at_zero).min(fifteen_top - taxable - at_zero);
    let at_twenty = gains_taxed - at_zero - at_fifteen;
    tax += at_fifteen as i128 * 15 + at_twenty as i128 * 20;
    let investment = gains.min((agi - f.surtax_threshold as i64 * 100).max(0));
    tax += (investment as i128 * 38 + 5) / 10;
    TaxResult {
        tax: ((tax + 50) / 100) as i64,
        agi,
        taxable_ss,
        deduction,
        taxable: all_taxable,
        ordinary_taxable: taxable,
    }
}

pub(crate) fn state_tax(plan: &Plan, year: i32, federal: &TaxResult, ss: i64) -> i64 {
    let Some(state) = plan.state.as_deref() else {
        return 0;
    };
    let filers: Vec<crate::state_tax::Filer> = plan
        .people
        .iter()
        .filter(|person| lives(person, year))
        .map(|person| crate::state_tax::Filer {
            age: year - person.birth_year,
            blind: false,
            born_on_or_before_1939_01_01: person.birth_year < 1939,
        })
        .collect();
    crate::state_tax::estimate(
        Some(state),
        crate::state_tax::Input {
            year: year as u32,
            joint: plan.joint_in(year),
            filers: &filers,
            agi: i128::from(federal.agi),
            social_security: i128::from(ss),
            taxable_social_security: i128::from(federal.taxable_ss),
            tax_exempt_interest: 0,
            override_bps: plan.state_tax_override_bps,
        },
    )
    .map_or(0, |estimate| estimate.tax as i64)
}

/// Takes up to `amount` from `accounts` (indexes into `balances`),
/// proportionally to their balances. Returns what was taken.
fn take(balances: &mut [i64], accounts: &[usize], amount: i64) -> i64 {
    let total: i64 = accounts.iter().map(|&i| balances[i]).sum();
    let amount = amount.min(total).max(0);
    if amount == 0 {
        return 0;
    }
    let mut left = amount;
    for (n, &i) in accounts.iter().enumerate() {
        let part = if n + 1 == accounts.len() {
            left.min(balances[i])
        } else {
            ((balances[i] as i128 * amount as i128) / total as i128) as i64
        };
        balances[i] -= part;
        left -= part;
    }
    // Rounding leftovers come from whichever account still has money.
    for &i in accounts {
        let part = left.min(balances[i]);
        balances[i] -= part;
        left -= part;
    }
    amount - left
}

struct Engine<'a> {
    plan: &'a Plan,
    tables: Tables,
    by_bucket: BTreeMap<Bucket, Vec<usize>>,
    /// Each person's traditional accounts.
    traditional: Vec<Vec<usize>>,
    roth_target: Option<usize>,
    surplus_target: Option<usize>,
    spending_rule: SpendingRule,
    paycheck_years: u32,
    ladder: Option<RothLadderRequest>,
    stress: Option<StressPath<'a>>,
    healthcare: HealthcareRequest,
}

impl<'a> Engine<'a> {
    fn new(plan: &'a Plan) -> Result<Self> {
        validate(plan)?;
        Self::build(plan)
    }

    fn build(plan: &'a Plan) -> Result<Self> {
        let mut by_bucket = BTreeMap::new();
        for (i, a) in plan.accounts.iter().enumerate() {
            by_bucket.entry(a.bucket).or_insert_with(Vec::new).push(i);
        }
        let traditional = plan
            .people
            .iter()
            .map(|p| {
                (0..plan.accounts.len())
                    .filter(|&i| {
                        plan.accounts[i].bucket == Bucket::Traditional
                            && plan.accounts[i].owner == p.id
                    })
                    .collect()
            })
            .collect();
        let first = |b: Bucket| {
            by_bucket
                .get(&b)
                .and_then(|v: &Vec<usize>| v.first().copied())
        };
        Ok(Engine {
            plan,
            tables: Tables::load()?,
            roth_target: first(Bucket::Roth),
            surplus_target: first(Bucket::Cash).or(first(Bucket::Taxable)),
            by_bucket,
            traditional,
            spending_rule: plan.effective_spending_rule(),
            paycheck_years: 0,
            ladder: None,
            stress: None,
            healthcare: HealthcareRequest::default(),
        })
    }

    fn opening(&self, balances: &BTreeMap<i64, Cents>) -> Vec<i64> {
        self.plan
            .accounts
            .iter()
            .map(|a| a.opening_balance(balances).0)
            .collect()
    }

    fn inflation(&self, year: i32) -> f64 {
        inflation_factor(self.plan, year) * self.inflation_shock_factor(year, None)
    }

    fn shock(&self, year: i32) -> Option<ShockYear> {
        let index = usize::try_from(year - self.plan.first_year).ok()?;
        self.stress.as_ref()?.shocks.get(index).copied()
    }

    fn inflation_percent(&self, year: i32) -> f64 {
        self.plan.assumptions.inflation_percent
            + self.shock(year).map_or(0.0, |s| s.added_inflation_percent)
    }

    fn inflation_shock_factor(&self, year: i32, skip: Option<i32>) -> f64 {
        let Some(path) = &self.stress else { return 1.0 };
        let base = 100.0 + self.plan.assumptions.inflation_percent;
        let start = self.plan.first_year;
        path.shocks
            .iter()
            .zip(start..=year)
            .filter(|&(_, y)| Some(y) != skip)
            .map(|(s, _)| (base + s.added_inflation_percent) / base)
            .product()
    }

    /// Growth of Social Security from `dollars_year` to `year`: the announced
    /// raise for the next year, then inflation.
    fn cola(&self, year: i32) -> f64 {
        let known_cola_year = self
            .plan
            .assumptions
            .next_cola_percent
            .map(|_| self.plan.dollars_year + 1);
        cola_factor(self.plan, year) * self.inflation_shock_factor(year, known_cola_year)
    }

    /// Whether one spouse died before `year`.
    fn widowed(&self, year: i32) -> bool {
        self.plan.people.iter().any(|p| !lives(p, year))
    }

    /// Scheduled income paid in `year`. A survivor keeps the
    /// larger of the two Social Security benefits.
    fn income(&self, year: i32) -> Result<ScheduledIncome> {
        // Social Security by month and person, so a survivor keeps the larger
        // benefit in each month.
        let mut ss = vec![vec![0; self.plan.people.len()]; 12];
        let mut income = ScheduledIncome::default();
        for s in &self.plan.income {
            let start = month(&s.start).unwrap_or(i32::MAX);
            let end = s.end.as_deref().and_then(month).unwrap_or(i32::MAX);
            let monthly = if s.cola {
                scale(s.monthly.0, self.cola(year))
            } else {
                s.monthly.0
            };
            let owner = self.plan.people.iter().position(|p| p.id == s.owner);
            let monthly_rate = s.earns_percent.unwrap_or(0.0) / 1200.0;
            for (m, by_person) in (year * 12..year * 12 + 12).zip(&mut ss) {
                if !(start..=end).contains(&m) {
                    continue;
                }
                let monthly = scale(monthly, (1.0 + monthly_rate).powi(m - start));
                let total = match s.kind {
                    IncomeKind::SocialSecurity => &mut by_person[owner.unwrap_or(0)],
                    IncomeKind::Pension => &mut income.pension,
                    IncomeKind::DeferredComp => &mut income.deferred_comp,
                    IncomeKind::Other => &mut income.other,
                };
                *total = total.saturating_add(monthly);
            }
        }
        let widowed = self.widowed(year);
        for by_person in ss {
            let larger = by_person.iter().copied().max().unwrap_or(0);
            let paid = if widowed {
                larger
            } else {
                by_person.iter().copied().fold(0, i64::saturating_add)
            };
            income.social_security = income.social_security.saturating_add(paid);
            for (person, amount) in by_person.into_iter().enumerate() {
                income.social_security_by_person[person] =
                    income.social_security_by_person[person].saturating_add(amount);
            }
            income.social_security_months += u8::from(paid > 0);
            income.largest_monthly_social_security =
                income.largest_monthly_social_security.max(larger);
        }
        projection_total([
            income.social_security,
            income.pension,
            income.deferred_comp,
            income.other,
        ])?;
        Ok(income)
    }

    /// The ages of the people alive in `year`.
    fn living<'b>(&'b self, year: i32, ages: &'b [i32]) -> impl Iterator<Item = i32> + 'b {
        self.plan
            .people
            .iter()
            .zip(ages)
            .filter(move |(p, _)| lives(p, year))
            .map(|(_, a)| *a)
    }

    fn ages(&self, year: i32) -> Vec<i32> {
        self.plan
            .people
            .iter()
            .map(|p| year - p.birth_year)
            .collect()
    }

    /// Takes this year's RMDs out of `start`, returning the total. A
    /// survivor's RMD covers the late spouse's accounts too.
    fn take_rmds(&self, year: i32, start: &mut [i64]) -> i64 {
        let people = &self.plan.people;
        let late: Vec<usize> = (0..people.len())
            .filter(|&q| !lives(&people[q], year))
            .flat_map(|q| self.traditional[q].iter().copied())
            .collect();
        let mut rmd = 0;
        for (p, person) in people.iter().enumerate() {
            let age = year - person.birth_year;
            if !lives(person, year) || age < rmd_age(person.birth_year) {
                continue;
            }
            let accounts: Vec<usize> = self.traditional[p].iter().chain(&late).copied().collect();
            let Some(&tenths) = self.tables.uniform.get(&age.min(120)) else {
                continue;
            };
            // RMDs use the balance at the end of last year, which is this year's opening.
            let balance = Cents(accounts.iter().map(|&i| start[i]).sum());
            let owed = crate::rmd::distribution(balance, tenths);
            rmd += take(start, &accounts, owed.0);
        }
        rmd
    }

    /// Gains realized by taking money out of taxable accounts between
    /// `before` and `after`; `basis` drops by the cost of what was sold.
    fn realize(&self, before: &[i64], after: &[i64], basis: &mut [i64]) -> i64 {
        let mut gains = 0;
        for &i in self
            .by_bucket
            .get(&Bucket::Taxable)
            .map_or(&[][..], |v| &v[..])
        {
            let sold = before[i] - after[i];
            if sold <= 0 {
                continue;
            }
            let cost = (basis[i] as i128 * sold as i128 / before[i] as i128) as i64;
            basis[i] -= cost;
            gains += sold - cost;
        }
        gains
    }

    /// Federal and state tax on a year's income.
    fn tax(&self, year: i32, ages: &[i32], ordinary: i64, gains: i64, ss: i64) -> (TaxResult, i64) {
        let seniors = self.living(year, ages).filter(|a| *a >= 65).count() as i64;
        let index = tax_index(self.plan, year) * self.inflation_shock_factor(year, None);
        let joint = self.plan.joint_in(year);
        let result = federal_tax(
            &self.tables,
            year,
            joint,
            seniors,
            ordinary,
            gains,
            ss,
            index,
        );
        let state = state_tax(self.plan, year, &result, ss);
        (result, state)
    }

    /// Medicare surcharges for `year`, set by the AGI of two years before.
    /// Tiers and amounts rise with inflation from the bundled year.
    fn irmaa(&self, year: i32, agi: Option<i64>) -> i64 {
        let Some(agi) = agi else { return 0 };
        let t = &self.tables.irmaa;
        let index = irmaa_index(self.plan, t, year) * self.inflation_shock_factor(year, None);
        t.annual_surcharge(
            self.plan.joint_in(year - IRMAA_LOOKBACK_YEARS),
            index,
            agi,
            self.plan.medicare_enrollees(year),
        )
    }

    /// A Roth conversion in `dollars_year` when the plan starts later: the
    /// year's spending has already happened, so only the conversion and the
    /// tax it adds are applied, before the plan's first year.
    fn early_conversion(
        &self,
        balances: &mut Vec<i64>,
        basis: &mut Vec<i64>,
    ) -> Result<Option<EarlyConversion>> {
        let plan = self.plan;
        let year = plan.dollars_year;
        let Some(target) = self.roth_target else {
            return Ok(None);
        };
        let wanted: i64 = plan
            .roth_conversions
            .iter()
            .filter(|c| c.year == year && year < plan.first_year)
            .map(|c| c.amount.0)
            .fold(0, i64::saturating_add);
        if wanted == 0 {
            return Ok(None);
        }
        let ages = self.ages(year);
        let (ss, other) = self.income(year)?.totals();
        // This year's RMDs come out first, so the conversion cannot use them.
        // They land in cash; their own tax is treated as already paid.
        let rmd = self.take_rmds(year, balances);
        if let Some(i) = self.surplus_target {
            balances[i] += rmd;
            if self.plan.accounts[i].bucket == Bucket::Taxable {
                basis[i] += rmd;
            }
        }
        let all: Vec<usize> = self.traditional.iter().flatten().copied().collect();
        let amount = take(balances, &all, wanted);
        balances[target] += amount;
        let (before, before_state) = self.tax(year, &ages, other + rmd, 0, ss);
        let order: Vec<Bucket> = plan
            .effective_withdrawal_order()
            .iter()
            .copied()
            .filter(|b| *b != Bucket::Traditional)
            .chain([Bucket::Traditional])
            .collect();
        // Paying the tax can realize gains or take more from traditional
        // accounts, which adds tax: iterate until it settles.
        let mut added = 0;
        let mut outcome = None;
        for _ in 0..50 {
            let mut b = balances.clone();
            let mut bs = basis.clone();
            let mut need = added;
            let mut traditional = 0;
            for bucket in &order {
                let accounts = self.by_bucket.get(bucket).map_or(&[][..], |v| &v[..]);
                let got = take(&mut b, accounts, need);
                if *bucket == Bucket::Traditional {
                    traditional = got;
                }
                need -= got;
            }
            let gains = self.realize(balances, &b, &mut bs);
            let ordinary = other + rmd + amount + traditional;
            let (after, after_state) = self.tax(year, &ages, ordinary, gains, ss);
            let next = after.tax + after_state - before.tax - before_state;
            let settled = next == added;
            added = next;
            outcome = Some((b, bs, after.agi));
            if settled {
                break;
            }
        }
        let (b, bs, agi) = outcome.expect("the loop runs at least once");
        *balances = b;
        *basis = bs;
        Ok(Some(EarlyConversion {
            year,
            amount: Cents(amount),
            added_tax: Cents(added),
            agi: Cents(agi),
        }))
    }

    fn household_spending(&self, year: i32, spending: i64) -> i64 {
        if self.widowed(year) {
            scale(spending, self.plan.survivor_spending_percent / 100.0)
        } else {
            spending
        }
    }

    /// Runs one year on `balances` (start of year, changed to end of year).
    fn year(
        &self,
        year: i32,
        balances: &mut Vec<i64>,
        basis: &mut Vec<i64>,
        conditions: YearConditions,
    ) -> Result<YearRow> {
        let saved = self
            .plan
            .roth_conversions
            .iter()
            .filter(|c| c.year == year)
            .map(|c| c.amount.0)
            .fold(0, i64::saturating_add);
        let project = |b: &mut Vec<i64>, bs: &mut Vec<i64>, extra| {
            let mut row =
                self.project_year(year, b, bs, conditions, saved.saturating_add(extra))?;
            row.ladder_conversion = Cents((row.conversions.0 - saved).max(0));
            Ok(row)
        };
        let Some(request) = self.ladder.filter(|request| {
            (request.start_year..=request.end_year).contains(&year) && self.roth_target.is_some()
        }) else {
            return project(balances, basis, 0);
        };
        let (ceiling, cap_irmaa) = match request.strategy {
            RothLadderStrategy::FillBracket {
                target_bracket_percent,
                respect_irmaa_cliff,
            } => {
                let bracket = self
                    .tables
                    .rates
                    .iter()
                    .position(|rate| *rate == i128::from(target_bracket_percent))
                    .expect("a validated federal bracket");
                (
                    self.tables.ordinary_ceilings(self.plan, year).nth(bracket),
                    respect_irmaa_cliff,
                )
            }
            RothLadderStrategy::StayBelowIrmaa => (None, true),
            RothLadderStrategy::FixedAnnual { annual_cap } => {
                return project(balances, basis, annual_cap.0);
            }
        };
        let trial = |extra| {
            let (mut b, mut bs) = (balances.clone(), basis.clone());
            let row = project(&mut b, &mut bs, extra)?;
            Ok::<_, String>((row, b, bs))
        };
        let mut best = trial(0)?;
        let base = &best.0;
        let cliff = if cap_irmaa {
            self.tables.next_irmaa_cliff(self.plan, year, base.agi)
        } else {
            None
        };
        let fits = |row: &YearRow| {
            row.shortfall == Cents::ZERO
                && ceiling.is_none_or(|top| row.ordinary_taxable <= top)
                && cliff.is_none_or(|start| row.agi < start)
        };
        let mut extra = 0;
        if fits(base)
            && (cliff.is_some() || !matches!(request.strategy, RothLadderStrategy::StayBelowIrmaa))
        {
            let traditional: i64 = self
                .traditional
                .iter()
                .flatten()
                .map(|&i| balances[i])
                .sum();
            let mut limit = (traditional - base.rmd.0 - base.conversions.0).max(0);
            // Trial conversions include any taxable withdrawals needed to pay the added tax.
            while extra < limit {
                let distance = limit - extra;
                let candidate = extra + distance / 2 + distance % 2;
                let next = trial(candidate)?;
                if next.0.ladder_conversion == Cents(candidate) && fits(&next.0) {
                    extra = candidate;
                    best = next;
                } else {
                    limit = candidate - 1;
                }
            }
        }
        let (row, b, bs) = best;
        *balances = b;
        *basis = bs;
        Ok(row)
    }

    fn project_year(
        &self,
        year: i32,
        balances: &mut Vec<i64>,
        basis: &mut Vec<i64>,
        conditions: YearConditions,
        wanted: i64,
    ) -> Result<YearRow> {
        let plan = self.plan;
        let YearConditions {
            returns: r,
            irmaa_agi,
            budget,
            income,
        } = conditions;
        let ages = self.ages(year);
        let (ss, other) = income.totals();
        let irmaa = self.irmaa(year, irmaa_agi);
        let care = self.healthcare;
        let inflation = if care.healthcare_excess_inflation_bps == 0 {
            self.inflation(year)
        } else {
            let rate = plan.assumptions.inflation_percent
                + f64::from(care.healthcare_excess_inflation_bps) / 100.0;
            (1.0 + rate / 100.0).powi(year - plan.dollars_year)
        };
        let medicare = plan.part_b_monthly.map_or(0, |premium| {
            scale(premium.0, inflation)
                .saturating_mul(12)
                .saturating_mul(plan.medicare_enrollees(year))
        });
        let pre65_bridge = if care.pre65_annual_per_person > Cents::ZERO {
            let people = self.living(year, &ages).filter(|&age| age < 65).count() as i64;
            scale(care.pre65_annual_per_person.0, inflation).saturating_mul(people)
        } else {
            0
        };
        let ltc_cost = match care.ltc_start_age {
            Some(age)
                if lives(&plan.people[0], year)
                    && (0..care.ltc_years as i32).contains(&(ages[0] - age as i32)) =>
            {
                scale(care.ltc_annual_cost.0, inflation)
            }
            _ => 0,
        };
        let healthcare = projection_total([irmaa, medicare, pre65_bridge, ltc_cost])?;
        let mut start = balances.clone();
        let rmd = self.take_rmds(year, &mut start);
        let after_rmd =
            (year - plan.first_year < self.paycheck_years as i32).then(|| start.clone());
        let mut conversions = 0;
        if let Some(target) = self.roth_target {
            let all: Vec<usize> = self.traditional.iter().flatten().copied().collect();
            conversions = take(&mut start, &all, wanted);
            start[target] += conversions;
        }

        // Withdrawals generate tax, which can both raise cash needs and lower
        // the Decum budget. Reconcile them in the same pass.
        let mut tax = 0i64;
        let mut outcome = None;
        for _ in 0..50 {
            let costs_less_income = healthcare + tax - ss - other;
            let (spending, decum, spending_cut) = match budget {
                YearSpending::Fixed { total, decum, cut } => (total, decum, cut),
                YearSpending::SpendDown {
                    everyday,
                    target,
                    projects,
                    cut_bps,
                } => {
                    // RMDs are already part of the targeted portfolio draw.
                    let everyday_draw = (everyday + costs_less_income).max(0);
                    let decum = (target - everyday_draw).max(0);
                    let cut = guardrail_cut((decum - projects).max(0), cut_bps);
                    let decum = decum - cut;
                    (everyday + decum.max(projects), decum, cut)
                }
            };
            let mut b = start.clone();
            let mut need = spending + costs_less_income - rmd;
            let mut withdrawals = BTreeMap::new();
            if need > 0 {
                for bucket in plan.effective_withdrawal_order() {
                    let accounts = self.by_bucket.get(bucket).map_or(&[][..], |v| &v[..]);
                    let got = take(&mut b, accounts, need);
                    if got > 0 {
                        withdrawals.insert(*bucket, Cents(got));
                    }
                    need -= got;
                }
            }
            let traditional = withdrawals.get(&Bucket::Traditional).map_or(0, |c| c.0);
            let mut bs = basis.clone();
            let gains = self.realize(&start, &b, &mut bs);
            let ordinary = other + rmd + conversions + traditional;
            let (result, state) = self.tax(year, &ages, ordinary, gains, ss);
            let settled = result.tax + state == tax;
            tax = result.tax + state;
            outcome = Some((
                b,
                bs,
                gains,
                withdrawals,
                need,
                result,
                state,
                spending,
                decum,
                spending_cut,
            ));
            if settled {
                break;
            }
        }
        let (mut b, bs, gains, withdrawals, need, result, state_tax, spending, decum, spending_cut) =
            outcome.expect("the loop runs at least once");
        let paycheck = after_rmd.map(|after_rmd| {
            let opening = |bucket| {
                plan.accounts
                    .iter()
                    .zip(balances.iter())
                    .filter(|(account, _)| account.bucket == bucket)
                    .map(|(_, amount)| amount)
                    .sum()
            };
            let draws = plan
                .accounts
                .iter()
                .enumerate()
                .filter_map(|(i, account)| {
                    let rmd = balances[i] - after_rmd[i];
                    let withdrawal = start[i] - b[i];
                    (rmd > 0 || withdrawal > 0).then(|| AccountDraw {
                        account_id: account.account_id,
                        name: account.name.clone(),
                        bucket: account.bucket,
                        rmd: Cents(rmd),
                        withdrawal: Cents(withdrawal),
                    })
                })
                .collect();
            PaycheckDetails {
                income,
                opening_total: Cents(balances.iter().sum()),
                opening_cash: Cents(opening(Bucket::Cash)),
                opening_taxable: Cents(opening(Bucket::Taxable)),
                draws,
                traditional: self
                    .traditional
                    .iter()
                    .map(|accounts| TraditionalDraw {
                        opening: Cents(accounts.iter().map(|&i| balances[i]).sum()),
                        taxable: Cents(
                            accounts
                                .iter()
                                .map(|&i| (balances[i] - after_rmd[i]) + (start[i] - b[i]))
                                .sum(),
                        ),
                    })
                    .collect(),
            }
        });
        *basis = bs;
        if need < 0
            && let Some(i) = self.surplus_target
        {
            b[i] -= need;
            // Money put into a taxable account is all basis.
            if plan.accounts[i].bucket == Bucket::Taxable {
                basis[i] -= need;
            }
        }
        let before: i64 = b.iter().sum();
        for (i, a) in plan.accounts.iter().enumerate() {
            let rate = if a.bucket == Bucket::Cash {
                r.cash
            } else {
                let s = a.stocks_percent / 100.0;
                s * r.stocks + (1.0 - s) * r.bonds
            };
            b[i] = scale(b[i], 1.0 + rate).max(0);
        }
        let after = projection_total(b.iter().copied())?;
        *balances = b;
        let mut ending = BTreeMap::new();
        for (i, a) in plan.accounts.iter().enumerate() {
            *ending.entry(a.bucket).or_insert(Cents::ZERO) += Cents(balances[i]);
        }
        Ok(YearRow {
            year,
            ages: self.living(year, &ages).collect(),
            social_security: Cents(ss),
            other_income: Cents(other),
            spending: Cents(spending),
            everyday: Cents::ZERO,
            decum: Cents(decum),
            projects: Cents::ZERO,
            irmaa: Cents(irmaa),
            medicare: Cents(medicare),
            pre65_bridge: Cents(pre65_bridge),
            ltc_cost: Cents(ltc_cost),
            rmd: Cents(rmd),
            conversions: Cents(conversions),
            withdrawn: withdrawals.values().copied().sum(),
            withdrawals,
            federal_tax: Cents(result.tax),
            state_tax: Cents(state_tax),
            income_tax: Cents(result.tax + state_tax),
            agi: Cents(result.agi),
            taxable_social_security: Cents(result.taxable_ss),
            capital_gains: Cents(gains),
            shortfall: Cents(need.max(0)),
            ending,
            ending_total: Cents(after),
            ending_total_today: Cents(scale(after, 1.0 / self.inflation(year))),
            return_percent: if before > 0 {
                100.0 * (after - before) as f64 / before as f64
            } else {
                0.0
            },
            ordinary_taxable: Cents(result.ordinary_taxable),
            ladder_conversion: Cents::ZERO,
            guardrail_spending_cut: Cents(spending_cut),
            full_year_social_security: income.social_security_months == 12,
            largest_monthly_social_security: Cents(income.largest_monthly_social_security),
            paycheck,
        })
    }

    /// Apply the spending rule using last year's spending and market return.
    /// Decum uses the invested balance and has no separate income to offset.
    fn next_spending(
        &self,
        base: i64,
        raise: f64,
        portfolio: i64,
        (last_spending, last_return): (i64, f64),
        start_rate: f64,
        income: i64,
    ) -> i64 {
        let rules = &self.plan.spending;
        // With income covering the first year, there is no withdrawal rate to
        // guard; spending just keeps up with inflation.
        if start_rate <= 0.0
            && matches!(
                self.spending_rule,
                SpendingRule::Guardrails | SpendingRule::Dynamic
            )
        {
            return scale(last_spending, raise);
        }
        let rate = |spending: i64| {
            if portfolio > 0 {
                (spending - income) as f64 / portfolio as f64
            } else {
                f64::INFINITY
            }
        };
        match self.spending_rule {
            SpendingRule::Fixed => base,
            SpendingRule::MarketYears => {
                let times = if last_return < 0.0 {
                    0.0
                } else if last_return >= rules.great_year_percent {
                    2.0
                } else {
                    1.0
                };
                scale(last_spending, 1.0 + (raise - 1.0) * times)
            }
            SpendingRule::Guardrails => {
                let mut spending = if last_return < 0.0 && rate(last_spending) > start_rate {
                    last_spending
                } else {
                    scale(last_spending, raise)
                };
                let band = rules.guardrail_percent / 100.0;
                let adjust = rules.adjust_percent / 100.0;
                if rate(spending) > start_rate * (1.0 + band) {
                    spending = scale(spending, 1.0 - adjust);
                } else if rate(spending) < start_rate * (1.0 - band) {
                    spending = scale(spending, 1.0 + adjust);
                }
                spending
            }
            SpendingRule::Dynamic => {
                let target =
                    ((start_rate * portfolio as f64).round() as i64).saturating_add(income);
                let inflated = last_spending as f64 * raise;
                let low = (inflated * (1.0 - rules.floor_percent / 100.0)).round() as i64;
                let high = (inflated * (1.0 + rules.ceiling_percent / 100.0)).round() as i64;
                target.clamp(low, high.max(low))
            }
        }
    }

    /// Decum starts at a rate of invested assets and follows the spending rule after that.
    fn next_decum(
        &self,
        year: i32,
        t: &TwoBudgetPlan,
        invested: i64,
        last: Option<(i64, f64)>,
    ) -> i64 {
        let start = t.decum_rate_percent / 100.0;
        let Some(last) = last else {
            return (start * invested as f64).round() as i64;
        };
        if start <= 0.0 {
            return 0;
        }
        let raise = 1.0 + self.inflation_percent(year) / 100.0;
        self.next_spending(scale(last.0, raise), raise, invested, last, start, 0)
    }

    /// The level yearly amount, rising with inflation and drawn at the start
    /// of each year, that spends `balances` to nothing over `years_left`
    /// years at the expected returns.
    fn spend_down_payment(&self, balances: &[i64], years_left: i32) -> i64 {
        let total: i64 = balances.iter().sum();
        if total <= 0 || years_left <= 0 {
            return 0;
        }
        if years_left == 1 {
            // The only remaining withdrawal comes before this year's return.
            return total;
        }
        let e = self.expected();
        let nominal = self
            .plan
            .accounts
            .iter()
            .zip(balances)
            .map(|(a, &v)| {
                let rate = if a.bucket == Bucket::Cash {
                    e.cash
                } else {
                    let s = a.stocks_percent / 100.0;
                    s * e.stocks + (1.0 - s) * e.bonds
                };
                rate * v as f64
            })
            .sum::<f64>()
            / total as f64;
        let real = (1.0 + nominal) / (1.0 + self.plan.assumptions.inflation_percent / 100.0) - 1.0;
        let n = years_left as f64;
        let factor = if real.abs() < 1e-9 {
            1.0 / n
        } else {
            real / ((1.0 - (1.0 + real).powf(-n)) * (1.0 + real))
        };
        (total as f64 * factor).round() as i64
    }

    fn run(
        &self,
        balances: &BTreeMap<i64, Cents>,
        returns: &mut dyn FnMut() -> Returns,
    ) -> Result<Projection> {
        let annual_spending = self
            .plan
            .two_budgets
            .as_ref()
            .map_or(self.plan.monthly_spending, |t| t.everyday_monthly)
            .0
            .checked_mul(12)
            .ok_or(PROJECTION_AMOUNT_ERROR)?;
        let mut b = self.opening(balances);
        let starting_total = Cents(projection_total(b.iter().copied())?);
        let mut basis: Vec<i64> = self
            .plan
            .accounts
            .iter()
            .zip(&b)
            .map(|(a, &balance)| match a.bucket {
                Bucket::Taxable => scale(balance, 1.0 - a.gain_percent.unwrap_or(0.0) / 100.0),
                _ => 0,
            })
            .collect();
        let early = self.early_conversion(&mut b, &mut basis)?;
        // AGI by year, for IRMAA two years later. This year's comes from the
        // plan's income streams and RMDs; earlier years are unknown.
        let mut agi = BTreeMap::new();
        let year = self.plan.dollars_year;
        if year < self.plan.first_year {
            let this_year = match &early {
                Some(e) => e.agi.0,
                None => {
                    let ages = self.ages(year);
                    let (ss, other) = self.income(year)?.totals();
                    let rmd = self.take_rmds(year, &mut b.clone());
                    self.tax(year, &ages, other + rmd, 0, ss).0.agi
                }
            };
            agi.insert(year, this_year);
        }
        let mut years = Vec::with_capacity(self.plan.years as usize);
        let mut last = None;
        let mut start_rate = 0.0;
        let mut last_decum: Option<(i64, f64)> = None;
        for n in 0..self.plan.years as usize {
            let year = self.plan.first_year + n as i32;
            let portfolio: i64 = b.iter().sum();
            let income = self.income(year)?;
            let irmaa_agi = agi.get(&(year - IRMAA_LOOKBACK_YEARS)).copied();
            let mut r = returns();
            let mut cut_bps = 0;
            if let Some(path) = &self.stress
                && let Some(shock) = path.shocks.get(n)
            {
                r.stocks = shock.stocks_percent / 100.0;
                // Withdrawals take place before this year's return. Use the last close.
                if let Some(previous) = n.checked_sub(1) {
                    let floor = 1.0 - self.plan.spending.guardrail_percent / 100.0;
                    if portfolio < scale(path.baseline[previous].ending_total.0, floor) {
                        cut_bps = path.cut_bps;
                    }
                }
            }
            if let Some(t) = &self.plan.two_budgets {
                let invested: i64 = self
                    .plan
                    .accounts
                    .iter()
                    .zip(&b)
                    .filter(|(a, _)| a.bucket != Bucket::Cash)
                    .map(|(_, &v)| v)
                    .sum();
                let mut everyday =
                    projection_total([scale(annual_spending, self.inflation(year))])?;
                let projects = projection_total(
                    t.projects
                        .iter()
                        .filter(|p| p.year == year)
                        .map(|p| scale(p.amount.0, self.inflation(year))),
                )?;
                let (budget, uncut_decum) = if t.spend_down {
                    let years_left = self.plan.years as i32 - n as i32;
                    everyday = self.household_spending(year, everyday);
                    (
                        YearSpending::SpendDown {
                            everyday,
                            target: self.spend_down_payment(&b, years_left),
                            projects,
                            cut_bps,
                        },
                        None,
                    )
                } else {
                    let decum = self.next_decum(year, t, invested, last_decum);
                    let before_cut = projection_total([everyday, decum.max(projects)])?;
                    let trimmed = decum - guardrail_cut((decum - projects).max(0), cut_bps);
                    let total = self.household_spending(year, everyday + trimmed.max(projects));
                    let uncut = self.household_spending(year, before_cut);
                    (
                        YearSpending::Fixed {
                            total,
                            decum: trimmed,
                            cut: uncut - total,
                        },
                        Some(decum),
                    )
                };
                let mut row = self.year(
                    year,
                    &mut b,
                    &mut basis,
                    YearConditions {
                        returns: r,
                        irmaa_agi,
                        budget,
                        income,
                    },
                )?;
                row.everyday = Cents(everyday);
                row.projects = Cents(projects);
                last_decum = uncut_decum.map(|uncut| (uncut, row.return_percent));
                agi.insert(year, row.agi.0);
                years.push(row);
                continue;
            }
            let (ss, other) = income.totals();
            let base = scale(annual_spending, self.inflation(year));
            let spending = projection_total([last.map_or(base, |last| {
                let raise = 1.0 + self.inflation_percent(year) / 100.0;
                self.next_spending(base, raise, portfolio, last, start_rate, ss + other)
            })])?;
            if n == 0 {
                start_rate = if portfolio > 0 {
                    ((spending - ss - other) as f64 / portfolio as f64).max(0.0)
                } else {
                    0.0
                };
            }
            let total = self.household_spending(year, spending);
            let cut = guardrail_cut(total, cut_bps);
            let row = self.year(
                year,
                &mut b,
                &mut basis,
                YearConditions {
                    returns: r,
                    irmaa_agi,
                    income,
                    budget: YearSpending::Fixed {
                        total: total - cut,
                        decum: 0,
                        cut,
                    },
                },
            )?;
            last = Some((spending, row.return_percent));
            agi.insert(year, row.agi.0);
            years.push(row);
        }
        let early_tax = early.as_ref().map_or(Cents::ZERO, |e| e.added_tax);
        Ok(Projection {
            starting_total,
            conversion_before_start: early,
            runs_short: years.iter().find(|y| y.shortfall.0 > 100).map(|y| y.year),
            lifetime_tax: years.iter().map(|y| y.income_tax).sum::<Cents>() + early_tax,
            years,
        })
    }

    fn run_with_first_year_shock(
        &self,
        balances: &BTreeMap<i64, Cents>,
        shock_percent: f64,
    ) -> Result<Projection> {
        let expected = self.expected();
        let mut next = expected;
        if shock_percent != 0.0 {
            next.stocks = (1.0 + expected.stocks) * (1.0 + shock_percent / 100.0) - 1.0;
        }
        self.run(balances, &mut || std::mem::replace(&mut next, expected))
    }

    fn expected(&self) -> Returns {
        let a = &self.plan.assumptions;
        Returns {
            stocks: a.stocks_return_percent / 100.0,
            bonds: a.bonds_return_percent / 100.0,
            cash: a.cash_return_percent / 100.0,
        }
    }
}

/// The projection with every year earning the average returns.
pub fn project(plan: &Plan, balances: &BTreeMap<i64, Cents>) -> Result<Projection> {
    let engine = Engine::new(plan)?;
    let r = engine.expected();
    engine.run(balances, &mut || r)
}

pub(crate) fn higher_social_security_person(plan: &Plan, year: i32) -> Result<usize> {
    let income = Engine::new(plan)?.income(year)?;
    Ok((0..plan.people.len())
        .max_by_key(|&index| income.social_security_by_person[index])
        .unwrap_or(0))
}

pub(crate) fn healthcare_projection(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    request: HealthcareRequest,
) -> Result<Projection> {
    request.validate()?;
    let mut engine = Engine::new(plan)?;
    engine.healthcare = request;
    let returns = engine.expected();
    engine.run(balances, &mut || returns)
}

pub(crate) fn project_with_after_tax_ss(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
) -> Result<(Projection, Cents)> {
    let engine = Engine::new(plan)?;
    let returns = engine.expected();
    let projection = engine.run(balances, &mut || returns)?;
    let net = projection
        .years
        .iter()
        .filter(|row| row.social_security > Cents::ZERO)
        .map(|row| {
            // Keep the year's withdrawals, conversions and gains fixed when attributing income tax to SS.
            let traditional = row
                .withdrawals
                .get(&Bucket::Traditional)
                .map_or(0, |draw| draw.0);
            let ordinary = row.other_income.0 + row.rmd.0 + row.conversions.0 + traditional;
            let (federal, state) = engine.tax(
                row.year,
                &engine.ages(row.year),
                ordinary,
                row.capital_gains.0,
                0,
            );
            i128::from(row.social_security.0) - i128::from(row.income_tax.0)
                + i128::from(federal.tax)
                + i128::from(state)
        })
        .sum::<i128>();
    let net = i64::try_from(net).map_err(|_| PROJECTION_AMOUNT_ERROR)?;
    Ok((projection, Cents(net)))
}

pub(crate) fn ladder_projection(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    request: RothLadderRequest,
) -> Result<Projection> {
    let mut engine = Engine::new(plan)?;
    let last_year = plan.first_year + plan.years as i32 - 1;
    if request.start_year < plan.first_year
        || request.end_year > last_year
        || request.start_year > request.end_year
    {
        return Err(format!(
            "Choose a conversion window within {}–{last_year}.",
            plan.first_year
        ));
    }
    if let RothLadderStrategy::FillBracket {
        target_bracket_percent,
        ..
    } = request.strategy
        && !engine
            .tables
            .rates
            .contains(&i128::from(target_bracket_percent))
    {
        return Err("Choose a federal bracket rate from the tax table.".into());
    }
    if let RothLadderStrategy::FixedAnnual { annual_cap } = request.strategy
        && annual_cap.is_negative()
    {
        return Err("The annual conversion cap must be zero or more.".into());
    }
    engine.ladder = Some(request);
    let returns = engine.expected();
    engine.run(balances, &mut || returns)
}

/// A projection with the account-level opening year cash flow and a one-year stock shock.
pub(crate) fn paycheck_projection(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    shock_percent: f64,
) -> Result<Projection> {
    let mut engine = Engine::new(plan)?;
    engine.paycheck_years = 1;
    engine.run_with_first_year_shock(balances, shock_percent)
}

/// Runs a survivor-transition projection from a pre-validated joint plan where the
/// deceased spouse's `through_age` may precede `dollars_year` when `first_year <= dollars_year`.
pub(crate) fn survivor_paycheck_projection(
    validated_joint_plan: &Plan,
    survivor_plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
) -> Result<Projection> {
    validate(validated_joint_plan)?;
    let mut engine = Engine::build(survivor_plan)?;
    engine.paycheck_years = 1;
    engine.run_with_first_year_shock(balances, 0.0)
}

pub(crate) fn giving_projection(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    years: u32,
) -> Result<Projection> {
    let mut engine = Engine::new(plan)?;
    engine.paycheck_years = years;
    engine.run_with_first_year_shock(balances, 0.0)
}

pub(crate) fn strategy_projection(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    shock_percent: f64,
    spending_rule: Option<SpendingRule>,
) -> Result<Projection> {
    let mut engine = Engine::new(plan)?;
    engine.spending_rule = spending_rule.unwrap_or(engine.spending_rule);
    engine.run_with_first_year_shock(balances, shock_percent)
}

pub(crate) fn stress_projection(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    baseline: &Projection,
    shocks: &[ShockYear],
    cut_bps: i32,
) -> Result<Projection> {
    let mut engine = Engine::new(plan)?;
    engine.stress = Some(StressPath {
        shocks,
        baseline: &baseline.years,
        cut_bps,
    });
    let expected = engine.expected();
    engine.run(balances, &mut || expected)
}

fn market_paths(
    engine: &Engine<'_>,
    balances: &BTreeMap<i64, Cents>,
    seed: u64,
) -> impl Iterator<Item = Result<Projection>> {
    let a = &engine.plan.assumptions;
    let mean = engine.expected();
    let (vs, vb) = (
        a.stocks_volatility_percent / 100.0,
        a.bonds_volatility_percent / 100.0,
    );
    let rho = a.stocks_bonds_correlation;
    (0..MONTE_CARLO_PATHS).map(move |path| {
        // One stream per path, so plans of different lengths share the
        // same market for the years they have in common.
        let mut rng = Rng::new(seed, path as u64);
        let mut draw = || {
            let z1 = rng.normal();
            let z2 = rho * z1 + (1.0 - rho * rho).sqrt() * rng.normal();
            Returns {
                stocks: ((1.0 + mean.stocks).ln() + vs * z1).exp() - 1.0,
                bonds: ((1.0 + mean.bonds).ln() + vb * z2).exp() - 1.0,
                cash: mean.cash,
            }
        };
        engine.run(balances, &mut draw)
    })
}

/// Runs `MONTE_CARLO_PATHS` market paths. Stock and bond returns are
/// lognormal with the plan's averages as medians and are correlated;
/// cash and inflation stay at their averages. The same seed gives the same
/// result, and plans compared with one seed see the same market years.
pub fn monte_carlo(plan: &Plan, balances: &BTreeMap<i64, Cents>, seed: u64) -> Result<MonteCarlo> {
    let engine = Engine::new(plan)?;
    let runs: Vec<_> = market_paths(&engine, balances, seed).collect::<Result<_>>()?;
    let n = runs.len();
    let at = |sorted: &[i64], q: usize| sorted[(n - 1) * q / 100];
    let bands: Vec<Band> = (0..plan.years as usize)
        .map(|y| {
            let mut totals: Vec<i64> = runs
                .iter()
                .map(|r| r.years[y].ending_total_today.0)
                .collect();
            totals.sort_unstable();
            Band {
                year: runs[0].years[y].year,
                ages: runs[0].years[y].ages.clone(),
                low: Cents(at(&totals, 10)),
                median: Cents(at(&totals, 50)),
                high: Cents(at(&totals, 90)),
            }
        })
        .collect();
    let mut taxes: Vec<i64> = runs.iter().map(|r| r.lifetime_tax.0).collect();
    taxes.sort_unstable();
    let funded = runs.iter().filter(|r| r.runs_short.is_none()).count();
    let today = |y: &YearRow| y.spending.0 as f64 / engine.inflation(y.year);
    let mut average: Vec<i64> = runs
        .iter()
        .map(|r| {
            (r.years.iter().map(today).sum::<f64>() / r.years.len().max(1) as f64).round() as i64
        })
        .collect();
    average.sort_unstable();
    let mut lowest: Vec<i64> = runs
        .iter()
        .map(|r| {
            r.years
                .iter()
                .map(today)
                .fold(f64::INFINITY, f64::min)
                .round() as i64
        })
        .collect();
    lowest.sort_unstable();
    let decum_bands = if plan.two_budgets.is_some() {
        (0..runs[0].years.len())
            .map(|y| {
                let mut d: Vec<i64> = runs
                    .iter()
                    .map(|r| {
                        (r.years[y].decum.0 as f64 / engine.inflation(r.years[y].year)).round()
                            as i64
                    })
                    .collect();
                d.sort_unstable();
                Band {
                    year: runs[0].years[y].year,
                    ages: runs[0].years[y].ages.clone(),
                    low: Cents(at(&d, 10)),
                    median: Cents(at(&d, 50)),
                    high: Cents(at(&d, 90)),
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    Ok(MonteCarlo {
        decum_bands,
        paths: n,
        success_percent: 100.0 * funded as f64 / n as f64,
        bad_case_runs_out: bands.iter().find(|b| b.low.0 <= 0).map(|b| b.year),
        median_lifetime_tax: Cents(at(&taxes, 50)),
        median_spending: Cents(at(&average, 50)),
        low_spending: Cents(at(&lowest, 10)),
        bands,
    })
}

fn monte_carlo_success(plan: &Plan, balances: &BTreeMap<i64, Cents>, seed: u64) -> Result<f64> {
    let engine = Engine::new(plan)?;
    let funded = market_paths(&engine, balances, seed).try_fold(0, |funded, run| {
        run.map(|run| funded + usize::from(run.runs_short.is_none()))
    })?;
    Ok(100.0 * funded as f64 / MONTE_CARLO_PATHS as f64)
}

/// The highest first-year Decum rate, to 0.05%, at which the plan pays
/// everyday spending, Decum and tax in every year in at least
/// `target_percent` of market paths. None when the plan has no two budgets
/// or fails the target even with no Decum.
pub fn sustainable_decum_rate(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    target_percent: f64,
) -> Result<Option<f64>> {
    let Some(t) = &plan.two_budgets else {
        return Ok(None);
    };
    const STEPS_PER_PERCENT: u32 = 20;
    let rate = |step| f64::from(step) / f64::from(STEPS_PER_PERCENT);
    let at = |step| -> Result<f64> {
        let mut p = plan.clone();
        p.two_budgets = Some(TwoBudgetPlan {
            decum_rate_percent: rate(step),
            spend_down: false,
            ..t.clone()
        });
        monte_carlo_success(&p, balances, 1)
    };
    if at(0)? < target_percent {
        return Ok(None);
    }
    let (mut lo, mut hi) = (0, MAX_DECUM_RATE_PERCENT as u32 * STEPS_PER_PERCENT);
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if at(mid)? >= target_percent {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    Ok(Some(rate(lo)))
}

/// PCG32 with Box-Muller normals: small, seedable and the same on every OS.
struct Rng {
    state: u64,
    increment: u64,
    spare: Option<f64>,
}

impl Rng {
    fn new(seed: u64, stream: u64) -> Self {
        let mut r = Self {
            state: 0,
            increment: (stream << 1) | 1,
            spare: None,
        };
        r.next_u32();
        r.state = r.state.wrapping_add(seed);
        r.next_u32();
        r
    }

    fn next_u32(&mut self) -> u32 {
        let old = self.state;
        self.state = old
            .wrapping_mul(6364136223846793005)
            .wrapping_add(self.increment);
        ((((old >> 18) ^ old) >> 27) as u32).rotate_right((old >> 59) as u32)
    }

    fn uniform(&mut self) -> f64 {
        (self.next_u32() as f64 + 0.5) / 4294967296.0
    }

    fn normal(&mut self) -> f64 {
        if let Some(v) = self.spare.take() {
            return v;
        }
        let r = (-2.0 * self.uniform().ln()).sqrt();
        let a = std::f64::consts::TAU * self.uniform();
        self.spare = Some(r * a.sin());
        r * a.cos()
    }
}

#[cfg(test)]
// Test amounts are written dollars_cents, as in 255_000_00.
#[allow(clippy::inconsistent_digit_grouping)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn draw_below(seed: u64) -> impl FnMut(u32) -> i64 {
        let mut rng = Rng::new(seed, 1);
        move |limit| i64::from(rng.next_u32() % limit)
    }

    pub(crate) fn plan() -> Plan {
        Plan {
            name: "Test".into(),
            dollars_year: 2026,
            first_year: 2027,
            years: 3,
            people: vec![
                Person {
                    id: "a".into(),
                    name: "A".into(),
                    birth_year: 1954,
                    through_age: None,
                },
                Person {
                    id: "b".into(),
                    name: "B".into(),
                    birth_year: 1956,
                    through_age: None,
                },
            ],
            accounts: vec![],
            income: vec![],
            monthly_spending: Cents(0),
            assumptions: Assumptions {
                inflation_percent: 0.0,
                stocks_return_percent: 0.0,
                bonds_return_percent: 0.0,
                cash_return_percent: 0.0,
                ..Assumptions::default()
            },
            withdrawal_order: Bucket::DEFAULT_ORDER.to_vec(),
            roth_conversions: vec![],
            state: None,
            state_tax_override_bps: None,
            filing_status: None,
            survivor_spending_percent: 80.0,
            spending: Spending::default(),
            part_b_monthly: None,
            two_budgets: None,
        }
    }

    fn account(id: i64, owner: &str, bucket: Bucket) -> PlanAccount {
        PlanAccount {
            account_id: id,
            name: format!("Account {id}"),
            owner: owner.into(),
            bucket,
            stocks_percent: 60.0,
            gain_percent: None,
            inherited: false,
        }
    }

    fn balances(pairs: &[(i64, i64)]) -> BTreeMap<i64, Cents> {
        pairs
            .iter()
            .map(|&(id, dollars)| (id, Cents(dollars * 100)))
            .collect()
    }

    #[test]
    fn each_year_of_a_flat_market_plan_reconciles_to_the_cent() {
        let mut draw = draw_below(2027);
        let mut p = plan();
        p.state = Some("VA".into());
        p.accounts = vec![
            account(1, "a", Bucket::Traditional),
            account(2, "a", Bucket::Cash),
            account(3, "a", Bucket::Roth),
        ];
        for case in 0..128 {
            let opening =
                BTreeMap::from([(1, Cents(draw(50_000_000))), (2, Cents(draw(2_000_000)))]);
            p.monthly_spending = Cents(draw(1_200_000));
            p.roth_conversions = vec![Conversion {
                year: p.first_year,
                amount: Cents(draw(5_000_000)),
            }];
            let projection = project(&p, &opening).unwrap();
            let mut prior: Cents = opening.values().copied().sum();
            for row in projection.years {
                let paid = row.spending + row.income_tax + row.irmaa - row.shortfall;
                assert_eq!(
                    row.ending_total,
                    prior - paid,
                    "case {case}, year {}",
                    row.year
                );
                assert_eq!(row.ending_total, row.ending.values().copied().sum());
                prior = row.ending_total;
            }
        }
    }

    #[test]
    fn a_large_traditional_balance_pays_the_rmd_without_losing_cents() {
        let mut p = plan();
        p.accounts = vec![
            account(1, "a", Bucket::Traditional),
            account(2, "a", Bucket::Cash),
        ];
        let engine = Engine::new(&p).unwrap();
        let mut opening = [i64::MAX, 0];
        // At age 120 the divisor is 2.0. The odd cent rounds up.
        let required = i64::MAX / 2 + 1;
        assert_eq!(engine.take_rmds(2074, &mut opening), required);
        assert_eq!(opening, [i64::MAX - required, 0]);
    }

    #[test]
    fn selling_shares_to_fund_a_preplan_conversion_pays_its_reported_tax() {
        let mut p = plan();
        p.years = 1;
        let mut taxable = account(2, "a", Bucket::Taxable);
        taxable.gain_percent = Some(100.0);
        p.accounts = vec![
            account(1, "a", Bucket::Traditional),
            taxable,
            account(3, "a", Bucket::Roth),
        ];
        p.roth_conversions = vec![Conversion {
            year: 2026,
            amount: Cents(30_000_000),
        }];
        let projection = project(&p, &balances(&[(1, 300_000), (2, 100_000)])).unwrap();
        let early = projection.conversion_before_start.unwrap();
        assert_eq!(
            projection.starting_total - projection.years[0].ending_total,
            early.added_tax
        );
    }

    #[test]
    fn irmaa_uses_the_indexed_threshold_in_the_year_medicare_starts() {
        let mut p = plan();
        p.first_year = 2026;
        p.people.truncate(1);
        p.people[0].birth_year = 1963;
        p.assumptions.inflation_percent = 10.0;
        p.accounts = vec![
            account(1, "a", Bucket::Traditional),
            account(2, "a", Bucket::Roth),
            account(3, "a", Bucket::Cash),
        ];
        // In 2028 the filer turns 65. The $109,000 tier and $95.70 monthly premium both grow by 1.21.
        for (conversion, annual) in [(13_189_000, 0), (13_189_001, 11_580 * 12)] {
            p.roth_conversions = vec![Conversion {
                year: 2026,
                amount: Cents(conversion),
            }];
            let result = project(&p, &balances(&[(1, 200_000), (3, 100_000)])).unwrap();
            assert_eq!(result.years[0].agi, Cents(conversion));
            let premiums: Vec<_> = result.years.iter().map(|row| row.irmaa.0).collect();
            assert_eq!(premiums, [0, 0, annual], "conversion={conversion}");
        }
    }

    #[test]
    fn tax_on_social_security_and_ordinary_income_for_a_senior_couple() {
        let t = Tables::load().unwrap();
        // $40,000 Social Security alone: provisional income $20,000 is under
        // $32,000, so none of it is taxable and there is no tax.
        let r = federal_tax(&t, 2029, true, 2, 0, 0, 4_000_000, 1.0);
        assert_eq!((r.taxable_ss, r.tax), (0, 0));
        // $60,000 ordinary + $40,000 SS: provisional $80,000. Taxable SS is
        // min(85% of 40,000 = 34,000, min(20,000, 6,000) + 85% of 36,000 = 36,600) = 34,000.
        // AGI $94,000, deduction 32,200 + 2 x 1,650 = 35,500 (no senior
        // deduction after 2028), taxable $58,500: 10% of 24,800 + 12% of 33,700 = 6,524.
        let r = federal_tax(&t, 2029, true, 2, 6_000_000, 0, 4_000_000, 1.0);
        assert_eq!(
            (r.taxable_ss, r.agi, r.tax),
            (3_400_000, 9_400_000, 652_400)
        );
        // In 2027 the $6,000-per-senior deduction applies in full under $150,000 AGI.
        let r = federal_tax(&t, 2027, true, 2, 6_000_000, 0, 4_000_000, 1.0);
        assert_eq!(r.tax, 652_400 - 1_200_000 * 12 / 100);
    }

    #[test]
    fn brackets_and_deductions_rise_with_the_index() {
        let t = Tables::load().unwrap();
        let flat = federal_tax(&t, 2030, true, 0, 10_000_000, 0, 0, 1.0).tax;
        let indexed = federal_tax(&t, 2030, true, 0, 11_000_000, 0, 0, 1.1).tax;
        assert!((indexed - flat * 11 / 10).abs() <= 2, "{indexed} vs {flat}");
    }

    #[test]
    fn rmd_comes_from_each_owners_traditional_accounts_and_pays_spending() {
        let mut p = plan();
        p.years = 1;
        p.accounts = vec![
            account(1, "a", Bucket::Traditional),
            account(2, "b", Bucket::Traditional),
            account(3, "a", Bucket::Cash),
        ];
        // A (born 1954) is 73 in 2027, divisor 26.5; B (born 1956) is 71, no RMD yet.
        let r = project(&p, &balances(&[(1, 265_000), (2, 100_000), (3, 0)])).unwrap();
        let y = &r.years[0];
        assert_eq!(y.rmd, Cents(1_000_000));
        // No spending, so the RMD lands in cash after tax.
        assert_eq!(
            y.ending[&Bucket::Traditional],
            Cents(255_000_00 + 100_000_00)
        );
        assert_eq!(y.ending[&Bucket::Cash], Cents(1_000_000 - y.federal_tax.0));
        assert_eq!(y.federal_tax, Cents(0), "under the standard deduction");
    }

    #[test]
    fn withdrawals_follow_the_order_and_tax_is_grossed_up() {
        let mut p = plan();
        p.years = 1;
        p.people.truncate(1);
        p.people[0].birth_year = 1960; // 67: no RMD
        p.accounts = vec![
            account(1, "a", Bucket::Taxable),
            account(2, "a", Bucket::Traditional),
            account(3, "a", Bucket::Roth),
        ];
        p.monthly_spending = Cents(10_000_00);
        let r = project(
            &p,
            &balances(&[(1, 20_000), (2, 1_000_000), (3, 1_000_000)]),
        )
        .unwrap();
        let y = &r.years[0];
        assert_eq!(y.withdrawals[&Bucket::Taxable], Cents(20_000_00));
        let traditional = y.withdrawals[&Bucket::Traditional].0;
        // Everything beyond the taxable account, including the tax itself, comes from traditional.
        assert_eq!(traditional, 100_000_00 + y.federal_tax.0);
        assert!(!y.withdrawals.contains_key(&Bucket::Roth));
        let check = federal_tax(
            &Tables::load().unwrap(),
            2027,
            false,
            1,
            traditional,
            0,
            0,
            1.0,
        );
        assert!((check.tax - y.federal_tax.0).abs() <= 1);
        assert_eq!(y.shortfall, Cents(0));
    }

    #[test]
    fn deferred_comp_pays_only_in_its_months_and_cola_follows_inflation() {
        let mut p = plan();
        p.assumptions.inflation_percent = 10.0;
        p.accounts = vec![account(1, "a", Bucket::Cash)];
        p.income = vec![
            Stream {
                id: "n".into(),
                name: "Payout".into(),
                kind: IncomeKind::DeferredComp,
                owner: "a".into(),
                monthly: Cents(1_000_00),
                start: "2027-11".into(),
                end: Some("2028-02".into()),
                cola: false,
                earns_percent: None,
                already_paying: None,
            },
            Stream {
                id: "s".into(),
                name: "SS".into(),
                kind: IncomeKind::SocialSecurity,
                owner: "a".into(),
                monthly: Cents(100_00),
                start: "2000-01".into(),
                end: None,
                cola: true,
                earns_percent: None,
                already_paying: None,
            },
        ];
        let r = project(&p, &balances(&[(1, 0)])).unwrap();
        let other: Vec<i64> = r.years.iter().map(|y| y.other_income.0).collect();
        assert_eq!(other, vec![2_000_00, 2_000_00, 0]);
        // $100 a month in 2026 dollars is $110 in 2027 and $121 in 2028.
        assert_eq!(r.years[0].social_security, Cents(1_320_00));
        assert_eq!(r.years[1].social_security, Cents(1_452_00));
    }

    #[test]
    fn an_installment_payout_grows_by_the_rate_it_earns() {
        // Balance / payments left, with the balance earning 6%: 120 payments
        // of $1,000 at the start, each 0.5% more than the one before.
        let mut p = plan();
        p.years = 11;
        p.accounts = vec![account(1, "a", Bucket::Cash)];
        p.income = vec![Stream {
            id: "n".into(),
            name: "Payout".into(),
            kind: IncomeKind::DeferredComp,
            owner: "a".into(),
            monthly: Cents(1_000_00),
            start: "2027-01".into(),
            end: Some("2036-12".into()),
            cola: false,
            earns_percent: Some(6.0),
            already_paying: None,
        }];
        let r = project(&p, &balances(&[(1, 0)])).unwrap();
        let first: i64 = (0..12)
            .map(|m| (1_000_00.0 * 1.005f64.powi(m)).round() as i64)
            .sum();
        assert_eq!(r.years[0].other_income, Cents(first));
        let last: i64 = (108..120)
            .map(|m| (1_000_00.0 * 1.005f64.powi(m)).round() as i64)
            .sum();
        assert_eq!(r.years[9].other_income, Cents(last));
        assert_eq!(r.years[10].other_income, Cents::ZERO);
    }

    fn spending_under(rule: SpendingRule, stocks: &[f64]) -> Vec<i64> {
        let mut p = plan();
        p.years = stocks.len() as u32;
        p.assumptions.inflation_percent = 3.0;
        p.monthly_spending = Cents(4_000_00);
        p.spending.rule = rule;
        let mut a = account(1, "a", Bucket::Taxable);
        a.stocks_percent = 100.0;
        p.accounts = vec![a];
        let engine = Engine::new(&p).unwrap();
        let mut years = stocks.iter();
        let r = engine
            .run(&balances(&[(1, 1_000_000)]), &mut || Returns {
                stocks: *years.next().unwrap(),
                bonds: 0.0,
                cash: 0.0,
            })
            .unwrap();
        r.years.iter().map(|y| y.spending.0).collect()
    }

    #[test]
    fn spend_down_spends_the_savings_to_about_nothing_by_the_last_year() {
        let mut p = plan();
        p.years = 20;
        p.assumptions.inflation_percent = 3.0;
        let mut a = account(1, "a", Bucket::Taxable);
        a.stocks_percent = 60.0;
        p.accounts = vec![a];
        p.two_budgets = Some(TwoBudgetPlan {
            everyday_monthly: Cents(1_000_00),
            decum_rate_percent: 4.0,
            projects: vec![],
            spend_down: true,
        });
        let r = project(&p, &balances(&[(1, 1_000_000)])).unwrap();
        let first = &r.years[0];
        let last = r.years.last().unwrap();
        // No returns and 3% inflation: $1,000,000 paid out over 20 years,
        // less everyday, which there is no income to pay.
        assert!(first.decum.0 > 20_000_00, "{:?}", first.decum);
        // Nothing runs short, and little is left after the last year.
        assert_eq!(r.runs_short, None);
        assert!(last.ending_total.0 < 5_000_00, "{:?}", last.ending_total);
        // Decum holds about level in today's dollars at the average returns.
        let today = |y: &YearRow| y.decum.0 as f64 / 1.03f64.powi(y.year - p.dollars_year);
        let (a0, a19) = (today(first), today(&r.years[18]));
        assert!((a19 / a0 - 1.0).abs() < 0.10, "{a0} {a19}");
    }

    #[test]
    fn survivor_spend_down_reconciles_everyday_and_decum_to_the_target_draw() {
        let mut p = plan();
        p.years = 2;
        p.people[0].through_age = Some(73);
        p.accounts = vec![account(1, "b", Bucket::Cash)];
        p.two_budgets = Some(TwoBudgetPlan {
            everyday_monthly: Cents(1_000_00),
            decum_rate_percent: 4.0,
            projects: vec![],
            spend_down: true,
        });

        let projection = project(&p, &balances(&[(1, 100_000)])).unwrap();
        let survivor = &projection.years[1];
        assert_eq!(survivor.withdrawn, Cents(50_000_00));
        assert_eq!(survivor.everyday, Cents(9_600_00));
        assert_eq!(survivor.decum, Cents(40_400_00));
        assert_eq!(survivor.spending, Cents(50_000_00));
        assert_eq!(survivor.ending_total, Cents::ZERO);
    }

    #[test]
    fn spend_down_budget_reserves_federal_and_state_tax_on_ira_draws() {
        let mut p = plan();
        p.years = 2;
        p.people[0].birth_year = 1960;
        p.state = Some("VA".into());
        p.accounts = vec![
            account(1, "a", Bucket::Traditional),
            account(2, "a", Bucket::Cash),
        ];
        p.two_budgets = Some(TwoBudgetPlan {
            everyday_monthly: Cents(1_000_00),
            decum_rate_percent: 4.0,
            projects: vec![],
            spend_down: true,
        });

        let projection = project(&p, &balances(&[(1, 200_000)])).unwrap();
        for row in &projection.years {
            assert_eq!(row.rmd, Cents::ZERO);
            assert!(row.federal_tax.0 > 0);
            assert!(row.state_tax.0 > 0);
            assert_eq!(row.withdrawn, Cents(100_000_00));
            assert_eq!(row.everyday + row.decum + row.income_tax, row.withdrawn);
            assert_eq!(row.shortfall, Cents::ZERO);
        }
        assert_eq!(projection.years[1].ending_total, Cents::ZERO);
    }

    #[test]
    fn spend_down_counts_rmds_toward_the_final_year_draw() {
        let mut p = plan();
        p.years = 1;
        p.accounts = vec![
            account(1, "a", Bucket::Traditional),
            account(2, "a", Bucket::Cash),
        ];
        p.two_budgets = Some(TwoBudgetPlan {
            everyday_monthly: Cents(1_000_00),
            decum_rate_percent: 4.0,
            projects: vec![],
            spend_down: true,
        });

        let projection = project(&p, &balances(&[(1, 100_000)])).unwrap();
        let row = &projection.years[0];
        assert_eq!(row.rmd, Cents(377_359));
        assert!(row.income_tax.0 > 0);
        let draw = row.rmd + row.withdrawn;
        assert_eq!(draw, Cents(100_000_00));
        assert_eq!(row.shortfall, Cents::ZERO);
        assert_eq!(row.everyday + row.decum + row.income_tax, draw);
        assert_eq!(row.ending_total, Cents::ZERO);
    }

    #[test]
    fn final_year_spend_down_reconciles_to_the_cent_at_any_expected_return() {
        let mut p = plan();
        p.years = 1;
        p.accounts = vec![
            account(1, "a", Bucket::Traditional),
            account(2, "a", Bucket::Cash),
        ];
        p.part_b_monthly = Some(Cents(200_00));
        p.two_budgets = Some(TwoBudgetPlan {
            everyday_monthly: Cents(1_000_00),
            decum_rate_percent: 4.0,
            projects: vec![],
            spend_down: true,
        });

        for rate in [-7.5, 0.000_000_7, 3.25] {
            p.assumptions.stocks_return_percent = rate;
            p.assumptions.bonds_return_percent = rate;
            p.assumptions.cash_return_percent = rate;
            let projection = project(&p, &balances(&[(1, 100_000), (2, 900_000)])).unwrap();
            let row = &projection.years[0];
            assert_eq!(row.rmd, Cents(377_359));
            let draw = row.rmd + row.withdrawn;
            assert_eq!(draw, Cents(1_000_000_00), "expected return {rate}%");
            assert_eq!(row.medicare, Cents(4_800_00));
            assert_eq!(row.spending + row.medicare + row.income_tax, draw);
            assert_eq!(row.shortfall, Cents::ZERO);
            assert_eq!(row.ending_total, Cents::ZERO);
        }
    }

    #[test]
    fn two_budgets_hold_everyday_and_guard_decum() {
        let mut p = plan();
        p.years = 4;
        p.assumptions.inflation_percent = 3.0;
        let mut a = account(1, "a", Bucket::Taxable);
        a.stocks_percent = 100.0;
        // Cash isn't invested and doesn't count toward the Decum rate.
        p.accounts = vec![a, account(2, "a", Bucket::Cash)];
        p.two_budgets = Some(TwoBudgetPlan {
            everyday_monthly: Cents(4_000_00),
            decum_rate_percent: 4.0,
            projects: vec![PlannedProject {
                year: 2030,
                name: "Car".into(),
                amount: Cents(80_000_00),
            }],
            spend_down: false,
        });
        validate(&p).unwrap();
        let engine = Engine::new(&p).unwrap();
        let mut years = [-0.40, 0.0, 0.0, 0.0].iter();
        let r = engine
            .run(&balances(&[(1, 1_000_000), (2, 50_000)]), &mut || Returns {
                stocks: *years.next().unwrap(),
                bonds: 0.0,
                cash: 0.0,
            })
            .unwrap();
        let everyday: Vec<i64> = r.years.iter().map(|y| y.everyday.0).collect();
        let decum: Vec<i64> = r.years.iter().map(|y| y.decum.0).collect();
        // Everyday rises with inflation whatever the market does.
        assert_eq!(everyday[0], 49_440_00);
        assert_eq!(everyday[1], scale(48_000_00, 1.03f64.powi(2)));
        // Decum starts at 4% of the $1,000,000 invested.
        assert_eq!(decum[0], 40_000_00);
        // After a 40% loss: no raise, and the rate is past the upper
        // guardrail, so Decum is cut 10%.
        assert_eq!(decum[1], 36_000_00);
        assert_eq!(r.years[0].spending.0, everyday[0] + decum[0]);
        // The car costs more than 2030's Decum, so it is drawn in full.
        let car = r.years.iter().find(|y| y.year == 2030).unwrap();
        assert_eq!(car.projects, Cents(scale(80_000_00, 1.03f64.powi(4))));
        assert_eq!(car.spending.0, car.everyday.0 + car.projects.0);
        // The Monte Carlo reports Decum by year.
        let mc = monte_carlo(&p, &balances(&[(1, 1_000_000), (2, 50_000)]), 1).unwrap();
        assert_eq!(mc.decum_bands.len(), 4);
        assert_eq!(
            mc.decum_bands[0].median,
            Cents((40_000_00_f64 / 1.03).round() as i64)
        );
        assert!(mc.decum_bands[3].low <= mc.decum_bands[3].high);
    }

    #[test]
    fn sustainable_decum_rate_is_the_highest_that_meets_the_target() {
        let mut p = plan();
        p.years = 20;
        let mut a = account(1, "a", Bucket::Taxable);
        a.stocks_percent = 60.0;
        p.accounts = vec![a];
        p.two_budgets = Some(TwoBudgetPlan {
            everyday_monthly: Cents(0),
            decum_rate_percent: 0.0,
            projects: vec![],
            spend_down: false,
        });
        let b = balances(&[(1, 1_000_000)]);
        let rate = sustainable_decum_rate(&p, &b, 90.0).unwrap().unwrap();
        assert!(rate > 0.0 && rate <= 10.0, "{rate}");
        let mut at = p.clone();
        at.two_budgets.as_mut().unwrap().decum_rate_percent = rate;
        assert!(monte_carlo(&at, &b, 1).unwrap().success_percent >= 90.0);
        // Without two budgets there is no Decum rate to find.
        p.two_budgets = None;
        assert_eq!(sustainable_decum_rate(&p, &b, 90.0).unwrap(), None);
    }

    #[test]
    fn sustainable_decum_rate_uses_the_grid_up_to_twenty_percent() {
        let mut p = plan();
        p.years = 1;
        p.accounts = vec![account(1, "a", Bucket::Taxable)];
        p.two_budgets = Some(TwoBudgetPlan {
            everyday_monthly: Cents(6_800_00),
            decum_rate_percent: 0.0,
            projects: vec![],
            spend_down: false,
        });
        let b = balances(&[(1, 100_000)]);
        // $81,600 for Everyday leaves exactly $18,400 for Decum.
        assert_eq!(sustainable_decum_rate(&p, &b, 90.0).unwrap(), Some(18.4));
        p.two_budgets.as_mut().unwrap().everyday_monthly = Cents::ZERO;
        assert_eq!(sustainable_decum_rate(&p, &b, 90.0).unwrap(), Some(20.0));
    }

    #[test]
    fn success_only_matches_the_full_report_at_the_selected_rate() {
        let mut p = plan();
        p.accounts = vec![account(1, "a", Bucket::Taxable)];
        p.two_budgets = Some(TwoBudgetPlan {
            everyday_monthly: Cents(3_000_00),
            decum_rate_percent: 0.0,
            projects: vec![],
            spend_down: false,
        });
        let b = balances(&[(1, 120_000)]);
        let rate = sustainable_decum_rate(&p, &b, 50.0).unwrap().unwrap();
        assert_eq!(rate, 3.75);
        p.two_budgets.as_mut().unwrap().decum_rate_percent = rate;
        let full = monte_carlo(&p, &b, 1).unwrap();
        assert_eq!(full.success_percent, 50.0);
        assert_eq!(full.bands.last().unwrap().high, Cents(12_779_05));
        assert_eq!(full.decum_bands.len(), p.years as usize);
        assert_eq!(
            monte_carlo_success(&p, &b, 1).unwrap(),
            full.success_percent
        );
    }

    #[test]
    fn market_years_skip_the_raise_after_a_loss_and_double_it_after_a_great_year() {
        let s = spending_under(SpendingRule::MarketYears, &[-0.10, 0.20, 0.05, 0.0]);
        // 2027 is $48,000 at 3% inflation from 2026: $49,440.
        assert_eq!(s[0], 49_440_00);
        assert_eq!(s[1], 49_440_00, "no raise after the loss");
        assert_eq!(s[2], scale(49_440_00, 1.06), "twice the raise after +20%");
        assert_eq!(s[3], scale(s[2], 1.03));
        assert_eq!(
            spending_under(SpendingRule::Fixed, &[-0.10, 0.20])[1],
            scale(49_440_00, 1.03)
        );
    }

    #[test]
    fn guardrails_cut_spending_when_the_withdrawal_rate_climbs() {
        // A 40% fall pushes the rate far above its start: no raise, then a 10% cut.
        let s = spending_under(SpendingRule::Guardrails, &[-0.40, 0.0]);
        assert_eq!(s[1], scale(49_440_00, 0.9));
        // A doubling pulls it far below: the raise, then 10% more.
        let s = spending_under(SpendingRule::Guardrails, &[1.0, 0.0]);
        assert_eq!(s[1], scale(scale(49_440_00, 1.03), 1.1));
    }

    #[test]
    fn dynamic_spending_follows_the_portfolio_within_its_ceiling_and_floor() {
        let s = spending_under(SpendingRule::Dynamic, &[-0.40, 3.0, 0.0]);
        let inflated = 49_440_00_f64 * 1.03;
        assert_eq!(
            s[1],
            (inflated * 0.975).round() as i64,
            "falls at most 2.5%"
        );
        assert_eq!(
            s[2],
            (s[1] as f64 * 1.03 * 1.05).round() as i64,
            "rises at most 5%"
        );
    }

    #[test]
    fn social_security_gets_the_announced_raise_then_inflation_and_part_b_is_spent() {
        let mut p = plan();
        p.assumptions.inflation_percent = 2.0;
        p.assumptions.next_cola_percent = Some(3.6);
        p.part_b_monthly = Some(Cents(200_00));
        p.accounts = vec![account(1, "a", Bucket::Cash)];
        let mut ss = social_security("a", 1_000);
        ss.cola = true;
        p.income = vec![ss];
        let r = project(&p, &balances(&[(1, 100_000)])).unwrap();
        assert_eq!(r.years[0].social_security, Cents(scale(12_000_00, 1.036)));
        assert_eq!(
            r.years[1].social_security,
            Cents(scale(12_000_00, 1.036 * 1.02))
        );
        // Both people are over 65: $200 a month each, grown by inflation from 2026.
        assert_eq!(r.years[0].medicare, Cents(scale(200_00, 1.02) * 12 * 2));
    }

    #[test]
    fn roth_conversion_moves_money_and_adds_tax() {
        let mut p = plan();
        p.years = 1;
        p.people[0].birth_year = 1960;
        p.people[1].birth_year = 1960;
        p.accounts = vec![
            account(1, "a", Bucket::Traditional),
            account(2, "a", Bucket::Roth),
            account(3, "a", Bucket::Cash),
        ];
        p.roth_conversions = vec![Conversion {
            year: 2027,
            amount: Cents(100_000_00),
        }];
        let r = project(&p, &balances(&[(1, 300_000), (2, 0), (3, 50_000)])).unwrap();
        let y = &r.years[0];
        assert_eq!(y.conversions, Cents(100_000_00));
        assert_eq!(y.ending[&Bucket::Roth], Cents(100_000_00));
        assert!(y.federal_tax.0 > 0);
        assert_eq!(y.ending[&Bucket::Cash], Cents(50_000_00 - y.federal_tax.0));
    }

    #[test]
    fn a_plan_needs_somewhere_for_surplus_income() {
        let mut p = plan();
        p.accounts = vec![account(1, "a", Bucket::Traditional)];
        assert!(project(&p, &balances(&[(1, 265_000)])).is_err());
    }

    #[test]
    fn single_filing_uses_single_brackets_and_totals_are_summed() {
        let mut p = plan();
        p.years = 1;
        p.people.truncate(1);
        p.people[0].birth_year = 1960;
        p.accounts = vec![
            account(1, "a", Bucket::Traditional),
            account(2, "a", Bucket::Cash),
        ];
        p.monthly_spending = Cents(5_000_00);
        let b = balances(&[(1, 1_000_000), (2, 10_000)]);
        let single = project(&p, &b).unwrap().years[0].clone();
        assert_eq!(single.withdrawn, single.withdrawals.values().copied().sum());
        assert_eq!(single.income_tax, single.federal_tax + single.state_tax);
        let t = Tables::load().unwrap();
        let traditional = single.withdrawals[&Bucket::Traditional].0;
        assert!(
            (federal_tax(&t, 2027, false, 1, traditional, 0, 0, 1.0).tax - single.federal_tax.0)
                .abs()
                <= 1
        );
        // A married couple filing jointly pays less on the same withdrawals.
        p.people.push(Person {
            id: "b".into(),
            name: "B".into(),
            birth_year: 1960,
            through_age: None,
        });
        p.filing_status = Some("married_filing_jointly".into());
        assert!(project(&p, &b).unwrap().years[0].federal_tax < single.federal_tax);
        p.people.truncate(1);
        assert!(project(&p, &b).is_err(), "joint filing needs two people");
    }

    #[test]
    fn irmaa_follows_agi_from_two_years_before() {
        let mut p = plan();
        p.years = 4;
        p.accounts = vec![
            account(1, "a", Bucket::Traditional),
            account(2, "a", Bucket::Roth),
            account(3, "a", Bucket::Cash),
        ];
        p.people[0].birth_year = 1960;
        p.people[1].birth_year = 1960;
        // A $300,000 conversion in 2027 puts 2027 AGI over $218,000.
        p.roth_conversions = vec![Conversion {
            year: 2027,
            amount: Cents(300_000_00),
        }];
        let b = balances(&[(1, 1_000_000), (2, 0), (3, 200_000)]);
        let r = project(&p, &b).unwrap();
        let irmaa: Vec<i64> = r.years.iter().map(|y| y.irmaa.0).collect();
        // Charged in 2029 only: tier 2 ($274,000 to $342,000) at 2026 rates with no inflation,
        // (Part B $202.90 + Part D $37.50) a month for each of two people.
        assert!(r.years[0].agi.0 > 274_000_00 && r.years[0].agi.0 < 342_000_00);
        assert_eq!(irmaa, vec![0, 0, (20290 + 3750) * 12 * 2, 0]);
    }

    #[test]
    fn a_conversion_this_year_happens_before_the_plan_starts() {
        let mut p = plan();
        p.years = 3;
        p.accounts = vec![
            account(1, "a", Bucket::Traditional),
            account(2, "a", Bucket::Roth),
            account(3, "a", Bucket::Cash),
        ];
        p.people[0].birth_year = 1960;
        p.people[1].birth_year = 1960;
        p.roth_conversions = vec![Conversion {
            year: 2026,
            amount: Cents(250_000_00),
        }];
        let b = balances(&[(1, 1_000_000), (2, 0), (3, 200_000)]);
        let r = project(&p, &b).unwrap();
        let early = r.conversion_before_start.clone().unwrap();
        assert_eq!((early.year, early.amount), (2026, Cents(250_000_00)));
        assert!(early.added_tax.0 > 0);
        // The tax came out of cash, and the 2026 AGI sets the 2028 surcharge.
        assert_eq!(
            r.years[0].ending[&Bucket::Cash],
            Cents(200_000_00 - early.added_tax.0)
        );
        assert_eq!(r.years[0].ending[&Bucket::Roth], Cents(250_000_00));
        assert!(r.years[1].irmaa.0 > 0);
        assert_eq!(r.years[0].irmaa, Cents(0));
        // Outside the plan's years, a conversion is refused.
        p.roth_conversions[0].year = 2025;
        assert!(project(&p, &b).is_err());
    }

    #[test]
    fn irmaa_tiers_start_above_each_threshold() {
        let mut p = plan();
        p.accounts = vec![account(1, "a", Bucket::Cash)];
        let e = Engine::new(&p).unwrap();
        assert_eq!(e.irmaa(2026, Some(218_000_00)), 0);
        assert_eq!(e.irmaa(2026, Some(218_000_01)), (8120 + 1450) * 12 * 2);
        assert_eq!(e.irmaa(2026, Some(410_000_00)), (32460 + 6040) * 12 * 2);
        // The top tier starts at its threshold.
        assert_eq!(e.irmaa(2026, Some(750_000_00)), (48700 + 9100) * 12 * 2);
    }

    #[test]
    fn conversions_only_in_years_that_run() {
        let mut p = plan();
        p.first_year = 2029;
        p.accounts = vec![
            account(1, "a", Bucket::Traditional),
            account(2, "a", Bucket::Roth),
            account(3, "a", Bucket::Cash),
        ];
        let b = balances(&[(1, 100_000), (2, 0), (3, 10_000)]);
        for (year, ok) in [(2026, true), (2027, false), (2028, false), (2029, true)] {
            p.roth_conversions = vec![Conversion {
                year,
                amount: Cents(1_000_00),
            }];
            assert_eq!(project(&p, &b).is_ok(), ok, "conversion in {year}");
        }
    }

    #[test]
    fn a_conversion_this_year_leaves_the_rmd() {
        let mut p = plan();
        p.years = 1;
        p.people[0].birth_year = 1950;
        p.accounts = vec![
            account(1, "a", Bucket::Traditional),
            account(2, "a", Bucket::Roth),
            account(3, "a", Bucket::Cash),
        ];
        // Asking to convert everything still leaves this year's RMD out of it.
        p.roth_conversions = vec![Conversion {
            year: 2026,
            amount: Cents(500_000_00),
        }];
        let b = balances(&[(1, 500_000), (2, 0), (3, 200_000)]);
        let early = project(&p, &b).unwrap().conversion_before_start.unwrap();
        // Age 76: 500,000 / 23.7, rounded up to the cent.
        let rmd = (500_000_00 * 10 + 236) / 237;
        assert_eq!(early.amount, Cents(500_000_00 - rmd));
    }

    fn social_security(owner: &str, monthly: i64) -> Stream {
        Stream {
            id: format!("ss-{owner}"),
            name: format!("SS {owner}"),
            kind: IncomeKind::SocialSecurity,
            owner: owner.into(),
            monthly: Cents(monthly * 100),
            start: "2000-01".into(),
            end: None,
            cola: false,
            earns_percent: None,
            already_paying: None,
        }
    }

    #[test]
    fn a_one_month_benefit_pays_once_in_its_calendar_year() {
        let mut p = plan();
        p.accounts.push(account(1, "a", Bucket::Cash));
        for (month, expected) in [("2027-12", [12_300, 0, 0]), ("2028-01", [0, 12_300, 0])] {
            let mut stream = social_security("a", 123);
            stream.start = month.into();
            stream.end = Some(month.into());
            p.income = vec![stream];
            let projection = project(&p, &balances(&[])).unwrap();
            let benefits: Vec<_> = projection
                .years
                .iter()
                .map(|y| y.social_security.0)
                .collect();
            assert_eq!(benefits, expected, "benefit month {month}");
        }
    }

    #[test]
    fn retirement_plan_rejects_invalid_or_reversed_income_months() {
        let mut p = plan();
        p.accounts.push(account(1, "a", Bucket::Cash));
        for (start, end, error) in [
            ("2027-00", "2028-01", "needs a start month"),
            ("2027-12", "2028-13", "invalid end month"),
            ("2028-01", "2027-12", "ends before it starts"),
        ] {
            let mut stream = social_security("a", 123);
            stream.start = start.into();
            stream.end = Some(end.into());
            p.income = vec![stream];
            let message = validate(&p).unwrap_err();
            assert!(message.contains(error), "{message}");
        }
    }

    #[test]
    fn a_survivor_files_single_and_keeps_the_larger_benefit() {
        let mut p = plan();
        p.people[0].birth_year = 1950;
        p.people[1].birth_year = 1952;
        // A lives through 2027 (age 77).
        p.people[0].through_age = Some(77);
        p.accounts = vec![
            account(1, "a", Bucket::Traditional),
            account(2, "b", Bucket::Cash),
        ];
        p.income = vec![social_security("a", 3_000), social_security("b", 2_000)];
        p.monthly_spending = Cents(5_000_00);
        let r = project(&p, &balances(&[(1, 500_000), (2, 200_000)])).unwrap();
        let (y1, y2) = (&r.years[0], &r.years[1]);
        assert_eq!(y1.ages, vec![77, 75]);
        assert_eq!(y1.social_security, Cents(60_000_00));
        assert_eq!(y1.spending, Cents(60_000_00));
        // A's RMD at 77 (22.9).
        let rmd_1 = (500_000_00 * 10 + 228) / 229;
        assert_eq!(y1.rmd, Cents(rmd_1));
        // From 2028: B alone, the larger benefit, 80% spending, and B's RMD
        // (76: 23.7) on the inherited account.
        assert_eq!(y2.ages, vec![76]);
        assert_eq!(y2.social_security, Cents(36_000_00));
        assert_eq!(y2.spending, Cents(48_000_00));
        assert_eq!(y2.rmd, Cents(((500_000_00 - rmd_1) * 10 + 236) / 237));
        assert!(p.joint_in(2027) && !p.joint_in(2028));
        // The larger benefit month by month: B's rises to $6,000 in July 2028.
        let mut later = social_security("b", 4_000);
        later.id = "ss-b2".into();
        later.start = "2028-07".into();
        p.income.push(later);
        let e = Engine::new(&p).unwrap();
        assert_eq!(
            e.income(2028).unwrap().social_security,
            (3_000 * 6 + 6_000 * 6) * 100
        );

        // Nobody left for the plan's last year is refused.
        p.people[1].through_age = Some(76);
        assert!(project(&p, &balances(&[])).is_err());
    }

    #[test]
    fn long_term_gains_stack_on_ordinary_income() {
        let t = Tables::load().unwrap();
        let tax = |ordinary: i64, gains: i64| {
            federal_tax(&t, 2030, true, 0, ordinary * 100, gains * 100, 0, 1.0).tax
        };
        // Below the 0% line after the $32,200 deduction.
        assert_eq!(tax(0, 100_000), 0);
        // $67,800 of ordinary taxable income ($7,640), then $31,100 of gains at
        // 0% up to $98,900 and $18,900 at 15% ($2,835).
        assert_eq!(tax(100_000, 50_000), 10_475_00);
        // Over $250,000 of AGI: 15% plus 3.8% on the gains.
        assert_eq!(tax(300_000, 50_000) - tax(300_000, 0), 9_400_00);
        // A loss offsets at most $3,000 of ordinary income and adds no tax.
        assert_eq!(tax(0, -2_000), 0);
        assert_eq!(tax(100_000, -50_000), tax(97_000, 0));
    }

    #[test]
    fn an_rmd_put_in_a_taxable_account_is_basis() {
        let mut p = plan();
        p.years = 1;
        p.people[0].birth_year = 1950;
        p.accounts = vec![
            account(1, "a", Bucket::Traditional),
            account(2, "a", Bucket::Roth),
            account(3, "a", Bucket::Taxable),
        ];
        p.withdrawal_order = vec![
            Bucket::Taxable,
            Bucket::Cash,
            Bucket::Traditional,
            Bucket::Hsa,
            Bucket::Roth,
        ];
        p.roth_conversions = vec![Conversion {
            year: 2026,
            amount: Cents(100_000_00),
        }];
        p.monthly_spending = Cents(5_000_00);
        let r = project(&p, &balances(&[(1, 500_000), (2, 0), (3, 10_000)])).unwrap();
        // With no gain in the account, selling it realizes none.
        assert!(r.years[0].withdrawals[&Bucket::Taxable].0 > 10_000_00);
        assert_eq!(r.years[0].capital_gains, Cents(0));
    }

    #[test]
    fn taxable_withdrawals_realize_gains_at_average_cost() {
        let mut p = plan();
        p.years = 2;
        p.people[0].birth_year = 1960;
        p.people[1].birth_year = 1960;
        let mut taxable = account(1, "a", Bucket::Taxable);
        taxable.gain_percent = Some(40.0);
        p.accounts = vec![taxable];
        p.monthly_spending = Cents(5_000_00);
        let r = project(&p, &balances(&[(1, 1_000_000)])).unwrap();
        for y in &r.years {
            let sold = y.withdrawals[&Bucket::Taxable].0;
            assert!((y.capital_gains.0 - sold * 4 / 10).abs() <= 1);
        }
        // $24,000 of gains stays in the 0% bracket.
        assert_eq!(r.years[0].federal_tax, Cents(0));
    }

    #[test]
    fn running_out_is_reported() {
        let mut p = plan();
        p.accounts = vec![account(1, "a", Bucket::Cash)];
        p.monthly_spending = Cents(1_000_00);
        let r = project(&p, &balances(&[(1, 20_000)])).unwrap();
        assert_eq!(r.runs_short, Some(2028));
        assert_eq!(r.years[1].shortfall, Cents(4_000_00));
    }

    #[test]
    fn monte_carlo_is_repeatable_and_matches_the_projection_without_volatility() {
        let mut p = plan();
        p.years = 30;
        p.accounts = vec![account(1, "a", Bucket::Taxable)];
        p.monthly_spending = Cents(3_000_00);
        p.assumptions = Assumptions::default();
        let b = balances(&[(1, 900_000)]);
        let one = monte_carlo(&p, &b, 1).unwrap();
        let mut shorter = p.clone();
        shorter.years = 10;
        let short = monte_carlo(&shorter, &b, 1).unwrap();
        assert_eq!(short.bands[..], one.bands[..10]);
        assert_eq!(one, monte_carlo(&p, &b, 1).unwrap());
        assert!(
            one.success_percent > 0.0 && one.success_percent < 100.0,
            "{}",
            one.success_percent
        );
        p.assumptions.stocks_volatility_percent = 0.0;
        p.assumptions.bonds_volatility_percent = 0.0;
        let flat = monte_carlo(&p, &b, 1).unwrap();
        let projection = project(&p, &b).unwrap();
        assert_eq!(
            flat.bands.last().unwrap().median,
            projection.years.last().unwrap().ending_total_today
        );
    }
}

#[cfg(test)]
#[allow(clippy::inconsistent_digit_grouping)]
mod state_tests {
    use super::*;

    #[test]
    fn virginia_tax_is_added_and_paid_for() {
        let mut p = tests::plan();
        p.years = 1;
        p.accounts = vec![PlanAccount {
            account_id: 1,
            name: "IRA".into(),
            owner: "a".into(),
            bucket: Bucket::Traditional,
            stocks_percent: 0.0,
            gain_percent: None,
            inherited: false,
        }];
        p.accounts.push(PlanAccount {
            account_id: 2,
            name: "Checking".into(),
            owner: "a".into(),
            bucket: Bucket::Cash,
            stocks_percent: 0.0,
            gain_percent: None,
            inherited: false,
        });
        p.monthly_spending = Cents(8_000_00);
        let b: BTreeMap<i64, Cents> = [(1, Cents(2_000_000_00))].into();
        let without = project(&p, &b).unwrap().years[0].clone();
        p.state = Some("VA".into());
        let with = project(&p, &b).unwrap().years[0].clone();
        assert_eq!(without.state_tax, Cents(0));
        assert!(with.state_tax.0 > 0);
        let va = crate::virginia_tax::estimate(
            2027,
            true,
            &[crate::virginia_tax::Filer {
                age_65_or_older: true,
                blind: false,
                born_on_or_before_1939_01_01: false,
            }; 2],
            with.agi.0 as i128,
            0,
        );
        assert!((va.tax as i64 - with.state_tax.0).abs() <= 1);
        // The extra withdrawal covers both taxes.
        assert_eq!(
            with.rmd.0 + with.withdrawals[&Bucket::Traditional].0,
            with.spending.0 + with.federal_tax.0 + with.state_tax.0
        );
    }
}
