use crate::{
    MoneyInput, MoneyOutput, imports::identifier, money_from_cents, roundtrip_usd,
    scenarios::Person,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Taxpayer {
    pub person_id: String,
    pub age_65_or_older: Option<bool>,
    pub blind: Option<bool>,
    pub senior_ssn_eligible: Option<bool>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assumptions {
    pub tax_year: u32,
    pub rule_version: String,
    pub filing_status: Option<String>,
    pub residency: Option<String>,
    pub deduction: Option<String>,
    pub full_year_facts: Option<bool>,
    pub unsupported_effects: Option<Vec<String>>,
    pub taxpayers: Vec<Taxpayer>,
    pub ordinary_income: Option<String>,
    pub qualified_dividends: Option<String>,
    pub short_term_gain_loss: Option<String>,
    pub long_term_gain_loss: Option<String>,
    pub short_term_loss_carryin: Option<String>,
    pub long_term_loss_carryin: Option<String>,
    pub social_security_benefits: Option<String>,
    pub tax_exempt_interest: Option<String>,
    pub adjustments: Option<String>,
    pub medicare_wages: Option<String>,
    pub qualified_cash_charity: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilingRules {
    pub standard: i128,
    pub additional_standard: i128,
    pub ordinary_thresholds: Vec<i128>,
    pub capital_zero: i128,
    pub capital_fifteen: i128,
    pub ss_base: i128,
    pub ss_upper: i128,
    pub senior_phaseout: i128,
    pub charity_limit: i128,
    pub surtax_threshold: i128,
    pub amt_exemption: i128,
    pub amt_phaseout: i128,
}

impl FilingRules {
    pub(crate) fn ordinary_ceilings(&self) -> impl ExactSizeIterator<Item = i128> + '_ {
        self.ordinary_thresholds.iter().map(|dollars| dollars * 100)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    pub version: String,
    pub tax_year: u32,
    pub verified_on: String,
    pub ordinary_rates: Vec<i128>,
    pub capital_loss_limit: i128,
    pub senior_maximum: i128,
    pub senior_phaseout_percent: i128,
    pub amt_phaseout_percent: i128,
    pub single: FilingRules,
    pub married_filing_jointly: FilingRules,
    pub sources: Vec<String>,
}
pub fn rules() -> Result<Rules> {
    serde_json::from_str(include_str!("../../../fixtures/us-federal-2026-v1.json"))
        .map_err(|_| "INVALID_COMPILED_TAX_RULES")
}

/// Per IRA owner. IRS IRM 21.6.5 and Notice 2026-66 (IRB 2026-48).
pub(crate) fn qcd_limit(year: i32) -> crate::Cents {
    // shortcut: hold the latest published cap for later years, update when new caps are published.
    crate::Cents(match year {
        ..=2005 => 0,
        2006..=2023 => 10_000_000,
        2024 => 10_500_000,
        2025 => 10_800_000,
        2026 => 11_100_000,
        _ => 11_400_000,
    })
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Estimate {
    pub net_short_term: MoneyOutput,
    pub net_long_term: MoneyOutput,
    pub capital_loss_deduction: MoneyOutput,
    pub loss_used_for_carryforward: MoneyOutput,
    pub short_term_loss_carryforward: MoneyOutput,
    pub long_term_loss_carryforward: MoneyOutput,
    pub provisional_income: MoneyOutput,
    pub taxable_social_security: MoneyOutput,
    pub adjusted_gross_income: MoneyOutput,
    pub standard_deduction: MoneyOutput,
    pub enhanced_senior_deduction: MoneyOutput,
    pub charitable_deduction: MoneyOutput,
    pub taxable_income: MoneyOutput,
    pub ordinary_taxable: MoneyOutput,
    pub preferential_taxable: MoneyOutput,
    pub preferential_zero: MoneyOutput,
    pub preferential_fifteen: MoneyOutput,
    pub preferential_twenty: MoneyOutput,
    pub ordinary_tax: MoneyOutput,
    pub preferential_tax: MoneyOutput,
    pub regular_federal_income_tax: MoneyOutput,
    pub amt_conservative_upper_bound: MoneyOutput,
    pub method: String,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Report {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projection_year: Option<u32>,
    pub tax_year: u32,
    pub rule_version: String,
    pub available: bool,
    pub gaps: Vec<String>,
    pub limitations: Vec<String>,
    pub rules: Rules,
    pub assumptions: Assumptions,
    pub estimate: Option<Estimate>,
}
fn amount(s: &str) -> Result<i128> {
    roundtrip_usd(MoneyInput {
        currency: "USD".into(),
        amount: s.into(),
    })?
    .cents
    .parse()
    .map_err(|_| "INVALID_TAX_AMOUNT")
}
pub fn validate(f: &Assumptions) -> Result<()> {
    if f.tax_year < 1 || f.tax_year > 9999 || !identifier(&f.rule_version) || f.taxpayers.len() > 4
    {
        return Err("INVALID_TAX_ASSUMPTIONS");
    }
    for text in [&f.filing_status, &f.residency, &f.deduction]
        .into_iter()
        .flatten()
    {
        if !identifier(text) {
            return Err("INVALID_TAX_CONTEXT");
        }
    }
    if let Some(effects) = &f.unsupported_effects
        && (effects.len() > 30 || effects.iter().any(|s| !identifier(s)))
    {
        return Err("INVALID_TAX_EFFECTS");
    }
    let mut ids = HashSet::new();
    if f.taxpayers
        .iter()
        .any(|p| !identifier(&p.person_id) || !ids.insert(&p.person_id))
    {
        return Err("INVALID_TAX_TAXPAYERS");
    }
    for (value, signed) in [
        (&f.ordinary_income, false),
        (&f.qualified_dividends, false),
        (&f.short_term_gain_loss, true),
        (&f.long_term_gain_loss, true),
        (&f.short_term_loss_carryin, false),
        (&f.long_term_loss_carryin, false),
        (&f.social_security_benefits, false),
        (&f.tax_exempt_interest, false),
        (&f.adjustments, false),
        (&f.medicare_wages, false),
        (&f.qualified_cash_charity, false),
    ] {
        if let Some(v) = value {
            let n = amount(v)?;
            if !signed && n < 0 {
                return Err("INVALID_TAX_AMOUNT");
            }
        }
    }
    Ok(())
}
fn pct(n: i128, rate: i128) -> i128 {
    let numerator = n * rate;
    let q = numerator / 100;
    let remainder = numerator % 100;
    q + i128::from(remainder > 50 || (remainder == 50 && q % 2 != 0))
}
fn ordinary_tax(taxable: i128, f: &FilingRules, r: &Rules) -> i128 {
    let mut last = 0;
    let mut numerator = 0;
    for (rate, ceiling) in r
        .ordinary_rates
        .iter()
        .zip(f.ordinary_ceilings().chain([taxable]))
    {
        let top = ceiling.min(taxable);
        numerator += (top - last).max(0) * rate;
        last = top;
        if top == taxable {
            break;
        }
    }
    let q = numerator / 100;
    let rem = numerator % 100;
    q + i128::from(rem > 50 || (rem == 50 && q % 2 != 0))
}
fn regular_tax(
    taxable: i128,
    preferred: i128,
    f: &FilingRules,
    r: &Rules,
) -> (i128, i128, i128, i128, i128, i128, &'static str) {
    let preferred = preferred.min(taxable);
    let ordinary = taxable - preferred;
    let zero = preferred.min((f.capital_zero * 100 - ordinary).max(0));
    let fifteen = (preferred - zero).min((f.capital_fifteen * 100 - ordinary - zero).max(0));
    let twenty = preferred - zero - fifteen;
    let o = ordinary_tax(ordinary, f, r);
    let p = pct(fifteen * 15 + twenty * 20, 1);
    let all = ordinary_tax(taxable, f, r);
    if all < o + p {
        (all, 0, zero, fifteen, twenty, all, "all_ordinary_minimum")
    } else {
        (o, p, zero, fifteen, twenty, o + p, "preferential_stacking")
    }
}
pub fn estimate(f: &Assumptions, people: &[Person]) -> Result<Report> {
    validate(f)?;
    let r = rules()?;
    let mut out=Report{projection_year:None,tax_year:f.tax_year,rule_version:f.rule_version.clone(),available:false,gaps:vec![],limitations:vec![
        "Conditional annual regular federal income-tax estimate from supplied full-year facts, not a filed return or complete household tax. No actual source record is changed.".into(),
        "Annual assumptions are explicit full-year facts. A selected retirement model can add its disclosed taxable distributions to supplied base ordinary income; other taxability and basis facts must be supplied. Account balances alone do not establish taxable income. Tax funding and cash reconciliation follow the selected monthly model.".into(),
        "State/local taxes, payroll taxes, ACA subsidies, Medicare premiums, credits, business/foreign/itemized/complex deductions, special-rate capital gains, SS lump sums/repayments and account penalties are excluded. List material or unknown effects to withhold the estimate/comparison.".into(),
        "An empty unsupported_effects list explicitly asserts none of those unimplemented household/federal interactions are material; it is not a finding about the household. Tax amounts retain cents with ties-to-even analytic rounding, without IRS whole-dollar return/table rounding.".into(),
        "NIIT/Additional Medicare exposure is held at supplied statutory thresholds. AMT is not implemented: only declared no-preference cases whose conservative 28% upper bound cannot exceed regular tax pass its screen; all others are held.".into()
    ],rules:r.clone(),assumptions:f.clone(),estimate:None};
    if f.tax_year != r.tax_year || f.rule_version != r.version {
        out.gaps.push("The requested tax year/rule version is unsupported; 2026 us-federal-2026-v1 is the sole pinned package".into());
    }
    let joint = f.filing_status.as_deref() == Some("married_filing_jointly");
    if !joint && f.filing_status.as_deref() != Some("single") {
        out.gaps
            .push("Only declared single or married_filing_jointly filing is supported".into());
    }
    if f.residency.as_deref() != Some("us_resident")
        || f.deduction.as_deref() != Some("standard")
        || f.full_year_facts != Some(true)
    {
        out.gaps.push("Explicit resident, standard-deduction and complete full-year fact assumptions are required".into());
    }
    match &f.unsupported_effects {
        None=>out.gaps.push("Unsupported household/federal effects have not been reviewed; an explicit list is required".into()),
        Some(e) if !e.is_empty()=>out.gaps.push(format!("Material/unknown unsupported effects: {}",e.join(", "))),
        _=>()
    }
    if f.taxpayers.len() != if joint { 2 } else { 1 }
        || f.taxpayers.iter().any(|p| {
            !people.iter().any(|h| {
                h.id == p.person_id
                    && (288..=1800).contains(&h.age_months)
                    && !(h.age_months < 779 && p.age_65_or_older == Some(true))
                    && !(h.age_months > 780 && p.age_65_or_older == Some(false))
            }) || p.age_65_or_older.is_none()
                || p.blind.is_none()
                || (p.age_65_or_older == Some(true) && p.senior_ssn_eligible.is_none())
        })
    {
        out.gaps.push("Filing taxpayers must reference scenario adults age24+, with age65 flags consistent with modeled year-end ages, known blindness and applicable senior-SSN eligibility. Boundary birthdays require the explicit tax-age flag; no SSN is collected".into());
    }
    let fields = [
        ("ordinary income", &f.ordinary_income),
        ("qualified dividends", &f.qualified_dividends),
        ("short-term gains/losses", &f.short_term_gain_loss),
        ("long-term gains/losses", &f.long_term_gain_loss),
        ("short-term loss carryin", &f.short_term_loss_carryin),
        ("long-term loss carryin", &f.long_term_loss_carryin),
        ("Social Security benefits", &f.social_security_benefits),
        ("tax-exempt interest", &f.tax_exempt_interest),
        ("adjustments", &f.adjustments),
        ("Medicare wages", &f.medicare_wages),
        ("qualified cash charity", &f.qualified_cash_charity),
    ];
    for (name, value) in fields {
        if value.is_none() {
            out.gaps
                .push(format!("Missing {name}; missing is not zero"));
        }
    }
    if !out.gaps.is_empty() {
        return Ok(out);
    }
    let values = fields
        .iter()
        .map(|(_, v)| amount(v.as_deref().ok_or("MISSING_TAX_AMOUNT")?))
        .collect::<Result<Vec<_>>>()?;
    let (income, qd, st, lt, st_in, lt_in, ss, exempt, adjustments, wages, charity) = (
        values[0], values[1], values[2], values[3], values[4], values[5], values[6], values[7],
        values[8], values[9], values[10],
    );
    if adjustments != 0 {
        out.gaps.push(
            "Nonzero above-line adjustments require unsupported deduction/SS/MAGI interactions"
                .into(),
        );
    }
    if wages > income {
        out.gaps.push(
            "Medicare wages cannot exceed the declared ordinary income in this supported case"
                .into(),
        );
    }
    let filing = if joint {
        &r.married_filing_jointly
    } else {
        &r.single
    };
    let a = st - st_in;
    let b = lt - lt_in;
    let total = a + b;
    let short_gain = if total > 0 { a.max(0).min(total) } else { 0 };
    let long_gain = if total > 0 { b.max(0).min(total) } else { 0 };
    let loss = (-total).max(0).min(r.capital_loss_limit * 100);
    let before_ss = income + qd + short_gain + long_gain - loss;
    let provisional = before_ss + exempt + pct(ss, 50);
    let excess = (provisional - filing.ss_base * 100).max(0);
    let first_band = excess.min((filing.ss_upper - filing.ss_base) * 100);
    let taxable_ss = pct(ss, 85).min(
        pct(ss, 50).min(pct(first_band, 50))
            + pct((provisional - filing.ss_upper * 100).max(0), 85),
    );
    let agi = before_ss + taxable_ss;
    let standard = filing.standard * 100
        + f.taxpayers
            .iter()
            .map(|p| {
                i128::from(p.age_65_or_older == Some(true)) + i128::from(p.blind == Some(true))
            })
            .sum::<i128>()
            * filing.additional_standard
            * 100;
    let eligible = f
        .taxpayers
        .iter()
        .filter(|p| p.age_65_or_older == Some(true) && p.senior_ssn_eligible == Some(true))
        .count() as i128;
    let senior = (r.senior_maximum * 100
        - pct(
            (agi - filing.senior_phaseout * 100).max(0),
            r.senior_phaseout_percent,
        ))
    .max(0)
        * eligible;
    let charitable = charity.min(filing.charity_limit * 100);
    let signed_taxable = agi - standard - senior - charitable;
    let used_loss = loss.min((signed_taxable + loss).max(0));
    let st_carry = ((-a).max(0) - b.max(0) - used_loss).max(0);
    let lt_carry = ((-b).max(0) - a.max(0) - (used_loss - (-a).max(0)).max(0)).max(0);
    let taxable = signed_taxable.max(0);
    let preferred = (qd + long_gain).min(taxable);
    let (o, p, zero, fifteen, twenty, tax, method) = regular_tax(taxable, preferred, filing, &r);
    if agi > filing.surtax_threshold * 100 {
        out.gaps.push("MAGI exceeds the NIIT threshold; this unsupported surtax holds the federal estimate/comparison".into());
    }
    if wages > filing.surtax_threshold * 100 {
        out.gaps.push("Supplied wages exceed the Additional Medicare threshold; that unsupported tax holds the estimate/comparison".into());
    }
    // shortcut: this conservative 28% upper bound can hold valid cases; replace when qualified Form6251 support arrives.
    let reduction = ((agi - filing.amt_phaseout * 100).max(0) * r.amt_phaseout_percent + 99) / 100;
    let amt_base = (agi - (filing.amt_exemption * 100 - reduction).max(0)).max(0);
    let amt_upper = (amt_base * 28 + 99) / 100;
    if [
        a,
        b,
        st_carry,
        lt_carry,
        agi,
        provisional,
        standard,
        senior,
        charitable,
        taxable,
        tax,
        amt_upper,
    ]
    .iter()
    .any(|v| i64::try_from(*v).is_err())
    {
        out.gaps.push(
            "A computed tax amount/carryforward exceeds the supported signed64-bit cents range"
                .into(),
        );
    }
    if amt_upper > tax {
        out.gaps.push("AMT cannot be ruled out by the conservative no-preference upper bound; AMT review is required before an estimate/comparison".into());
    }
    if !out.gaps.is_empty() {
        return Ok(out);
    }
    out.estimate = Some(Estimate {
        net_short_term: money_from_cents(a),
        net_long_term: money_from_cents(b),
        capital_loss_deduction: money_from_cents(loss),
        loss_used_for_carryforward: money_from_cents(used_loss),
        short_term_loss_carryforward: money_from_cents(st_carry),
        long_term_loss_carryforward: money_from_cents(lt_carry),
        provisional_income: money_from_cents(provisional),
        taxable_social_security: money_from_cents(taxable_ss),
        adjusted_gross_income: money_from_cents(agi),
        standard_deduction: money_from_cents(standard),
        enhanced_senior_deduction: money_from_cents(senior),
        charitable_deduction: money_from_cents(charitable),
        taxable_income: money_from_cents(taxable),
        ordinary_taxable: money_from_cents(taxable - preferred),
        preferential_taxable: money_from_cents(preferred),
        preferential_zero: money_from_cents(zero),
        preferential_fifteen: money_from_cents(fifteen),
        preferential_twenty: money_from_cents(twenty),
        ordinary_tax: money_from_cents(o),
        preferential_tax: money_from_cents(p),
        regular_federal_income_tax: money_from_cents(tax),
        amt_conservative_upper_bound: money_from_cents(amt_upper),
        method: method.into(),
    });
    out.available = true;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bracket_edges_apply_each_marginal_rate_only_to_its_band() {
        let r = rules().unwrap();
        let rates = [10, 12, 22, 24, 32, 35, 37];
        for f in [&r.single, &r.married_filing_jointly] {
            for (dollars, rates) in f.ordinary_thresholds.iter().zip(rates.windows(2)) {
                let edge = dollars * 100;
                let tax = |offset| ordinary_tax(edge + offset, f, &r);
                assert_eq!(tax(0) - tax(-100), rates[0], "below {dollars}");
                assert_eq!(tax(100) - tax(0), rates[1], "above {dollars}");
                assert_eq!([tax(-1), tax(1)], [tax(0); 2], "at {dollars}");
            }
            // Ordinary income leaves one cent in the zero band. The last gain cent is at 20%.
            let ordinary = f.capital_zero * 100 - 1;
            let middle = (f.capital_fifteen - f.capital_zero) * 100;
            let gains = middle + 2;
            let (_, _, zero, fifteen, twenty, _, _) = regular_tax(ordinary + gains, gains, f, &r);
            assert_eq!((zero, fifteen, twenty), (1, middle, 1));
        }
        assert_eq!(
            [5, 15, 25].map(|c| ordinary_tax(c, &r.single, &r)),
            [0, 2, 2]
        );
    }

    #[test]
    fn stacked_tax_is_monotone_and_accounts_for_every_gain_cent() {
        let r = rules().unwrap();
        let mut draw = crate::retirement::tests::draw_below(2026);
        for f in [&r.single, &r.married_filing_jointly] {
            for _ in 0..512 {
                let ordinary = i128::from(draw(90_000_000));
                let gains = i128::from(draw(70_000_000));
                let step = 1 + i128::from(draw(100_000));
                let taxable = ordinary + gains;
                let (ord_tax, gain_tax, zero, fifteen, twenty, tax, _) =
                    regular_tax(taxable, gains, f, &r);
                assert_eq!(
                    zero + fifteen + twenty,
                    gains,
                    "ordinary={ordinary}, gains={gains}"
                );
                assert_eq!(ord_tax + gain_tax, tax);
                assert!((0..=ordinary_tax(taxable, f, &r)).contains(&tax));
                for extra_gain in [0, step] {
                    let increased = regular_tax(taxable + step, gains + extra_gain, f, &r).5;
                    assert!(
                        increased >= tax,
                        "ordinary={ordinary}, gains={gains}, step={step}, extra_gain={extra_gain}"
                    );
                }
            }
        }
    }

    #[test]
    fn published_2026_rate_schedule_bases_and_preferential_thresholds_match() {
        let r = rules().unwrap();
        for (income, tax) in [
            (12400, 124000),
            (50400, 580000),
            (105700, 1796600),
            (201775, 4102400),
            (256225, 5844800),
            (640600, 19297925),
            (640700, 19301625),
        ] {
            assert_eq!(ordinary_tax(income * 100, &r.single, &r), tax);
        }
        for (income, tax) in [
            (24800, 248000),
            (100800, 1160000),
            (211400, 3593200),
            (403550, 8204800),
            (512450, 11689600),
            (768700, 20658350),
            (768800, 20662050),
        ] {
            assert_eq!(
                ordinary_tax(income * 100, &r.married_filing_jointly, &r),
                tax
            );
        }
        for (f, zero, upper, tax) in [
            (&r.single, 49450, 545500, 7440750),
            (&r.married_filing_jointly, 98900, 613700, 7722000),
        ] {
            assert_eq!(regular_tax(zero * 100, zero * 100, f, &r).5, 0);
            assert_eq!(regular_tax((zero + 1) * 100, (zero + 1) * 100, f, &r).5, 15);
            assert_eq!(regular_tax(upper * 100, upper * 100, f, &r).5, tax);
            assert_eq!(
                regular_tax((upper + 1000) * 100, (upper + 1000) * 100, f, &r).5,
                tax + 20000
            );
        }
        assert_eq!([pct(1, 50), pct(3, 50), pct(5, 50)], [0, 2, 2]);
    }
}
