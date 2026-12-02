use crate::{
    MoneyOutput,
    accounts::validate_date,
    corporate_actions, federal_tax,
    imports::identifier,
    investments::units,
    lots, money_from_cents,
    reports::{date_from_unix_days, ordinal},
    scenarios::{self, Person},
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
type Result<T> = std::result::Result<T, &'static str>;
pub const MODEL: &str = "full-lot-harvest-federal-2026-v1";

pub(crate) struct WashSaleWindow {
    start: i32,
    end: i32,
}

impl WashSaleWindow {
    pub(crate) fn new(sale: i32) -> Self {
        const DAYS: i32 = 30;
        Self {
            start: sale - DAYS,
            end: sale + DAYS,
        }
    }

    pub(crate) fn contains(&self, acquisition: i32) -> bool {
        (self.start..=self.end).contains(&acquisition)
    }

    pub(crate) fn first_day_after(&self) -> Result<String> {
        let date = date_from_unix_days(i64::from(self.end + 1 - ordinal("1970-01-01")?));
        validate_date(Some(&date)).map_err(|_| "The wash-sale date is out of range.")?;
        Ok(date)
    }
}

pub fn recent_acquisition_start(as_of: &str) -> Result<String> {
    let first = WashSaleWindow::new(ordinal(as_of)?).start.max(1);
    Ok(date_from_unix_days(i64::from(
        first - ordinal("1970-01-01")?,
    )))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Acquisition {
    pub id: String,
    pub account_id: String,
    pub as_of: String,
    pub security_id: String,
    pub substantially_identical: Option<bool>,
    pub evidence: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coverage {
    pub source_id: Option<String>,
    pub evidence: Option<String>,
    pub start: Option<String>,
    pub end: Option<String>,
    pub reviewed_on: Option<String>,
    pub account_ids: Vec<String>,
    pub all_taxable_accounts: Option<bool>,
    pub all_retirement_accounts: Option<bool>,
    pub spouse_and_controlled_entities: Option<bool>,
    pub automatic_reinvestments_and_options: Option<bool>,
    pub substantially_identical_review_complete: Option<bool>,
    pub acquisitions: Vec<Acquisition>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
    pub kind: String,
    pub security_id: Option<String>,
    pub not_substantially_identical: Option<bool>,
    pub evidence: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub schema_version: u32,
    pub name: String,
    pub sale_date: String,
    pub account_id: String,
    pub owner_id: String,
    pub lot_id: String,
    pub quantity: String,
    pub gross_proceeds: String,
    pub fees: String,
    pub taxable_investment_account: Option<bool>,
    pub ordinary_purchase_lot: Option<bool>,
    pub tax_basis_reviewed: Option<bool>,
    pub tax_basis_evidence: Option<String>,
    pub tax_facts_exclude_hypothetical_sale: Option<bool>,
    pub replacement: Option<Replacement>,
    pub coverage: Option<Coverage>,
    pub people: Vec<Person>,
    pub annual_federal: federal_tax::Assumptions,
    pub unsupported_effects: Option<Vec<String>>,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Support {
    pub receipt_id: String,
    pub source_namespace: String,
    pub batch_id: String,
    pub account_id: String,
    pub lot_id: String,
    pub security_id: String,
    pub acquired: Option<String>,
    pub quantity: String,
    pub basis_origin: lots::BasisOrigin,
    pub basis: MoneyOutput,
    pub holding_period: String,
    pub gross_proceeds: MoneyOutput,
    pub fees: MoneyOutput,
    pub net_proceeds: MoneyOutput,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Report {
    pub model: String,
    pub eligible: bool,
    pub gaps: Vec<String>,
    pub limitations: Vec<String>,
    pub assumptions: Case,
    pub support: Option<Support>,
    pub loss: Option<MoneyOutput>,
    pub baseline: federal_tax::Report,
    pub harvested: Option<federal_tax::Report>,
    pub tax_difference: Option<MoneyOutput>,
}
fn text(s: &str, max: usize) -> bool {
    !s.is_empty() && s.trim() == s && s.len() <= max && !s.chars().any(char::is_control)
}
fn reviewed(s: &Option<String>) -> bool {
    s.as_deref().is_some_and(|s| text(s, 1024))
}
pub fn parse(payload: &str) -> Result<Case> {
    if payload.len() > 65536 {
        return Err("HARVEST_CASE_LIMIT");
    }
    let c: Case = serde_json::from_str(payload).map_err(|_| "MALFORMED_HARVEST_CASE")?;
    validate(&c)?;
    Ok(c)
}
pub(crate) fn validate(c: &Case) -> Result<()> {
    if c.schema_version != 1
        || !text(&c.name, 480)
        || c.name.chars().count() > 120
        || [&c.account_id, &c.owner_id, &c.lot_id]
            .iter()
            .any(|s| !identifier(s))
        || units(&c.quantity)? == 0
        || scenarios::nonnegative(&c.fees)? > scenarios::nonnegative(&c.gross_proceeds)?
        || c.tax_basis_evidence
            .as_ref()
            .is_some_and(|s| !text(s, 1024))
        || c.people.is_empty()
        || c.people.len() > 4
    {
        return Err("INVALID_HARVEST_CASE");
    }
    validate_date(Some(&c.sale_date))?;
    federal_tax::validate(&c.annual_federal)?;
    let mut people = HashSet::new();
    for p in &c.people {
        if !identifier(&p.id)
            || !people.insert(&p.id)
            || !text(&p.name, 480)
            || p.name.chars().count() > 120
            || p.age_months > 1800
        {
            return Err("INVALID_HARVEST_PERSON");
        }
    }
    if c.unsupported_effects
        .as_ref()
        .is_some_and(|s| s.len() > 30 || s.iter().any(|v| !identifier(v)))
    {
        return Err("INVALID_HARVEST_EFFECTS");
    }
    if let Some(r) = &c.replacement
        && (!identifier(&r.kind)
            || r.security_id.as_ref().is_some_and(|s| !identifier(s))
            || r.evidence.as_ref().is_some_and(|s| !text(s, 1024)))
    {
        return Err("INVALID_HARVEST_REPLACEMENT");
    }
    if let Some(w) = &c.coverage {
        if w.source_id.as_ref().is_some_and(|s| !identifier(s))
            || w.evidence.as_ref().is_some_and(|s| !text(s, 1024))
            || w.account_ids.len() > 1000
            || w.acquisitions.len() > 1000
        {
            return Err("HARVEST_COVERAGE_LIMIT");
        }
        for date in [&w.start, &w.end, &w.reviewed_on] {
            validate_date(date.as_deref())?;
        }
        let mut accounts = HashSet::new();
        for id in &w.account_ids {
            if !identifier(id) || !accounts.insert(id) {
                return Err("INVALID_HARVEST_COVERAGE");
            }
        }
        let mut ids = HashSet::new();
        for a in &w.acquisitions {
            if !identifier(&a.id)
                || !ids.insert(&a.id)
                || !identifier(&a.account_id)
                || !identifier(&a.security_id)
                || !text(&a.evidence, 1024)
                || !accounts.contains(&a.account_id)
            {
                return Err("INVALID_HARVEST_ACQUISITION");
            }
            validate_date(Some(&a.as_of))?;
        }
    }
    Ok(())
}
fn assess_coverage(c: &Case, security: &str, today: i32, gaps: &mut Vec<String>) -> Result<()> {
    let window = WashSaleWindow::new(ordinal(&c.sale_date)?);
    let (start, end) = (window.start, window.end);
    if today <= end {
        gaps.push("The full30-days-after interval is not closed on the native UTC date; a future acquisition plan cannot establish eligibility".into());
    }
    let Some(w) = &c.coverage else {
        gaps.push("Full household61-day wash-sale evidence is missing".into());
        return Ok(());
    };
    if w.source_id.is_none()
        || !reviewed(&w.evidence)
        || !w.account_ids.contains(&c.account_id)
        || [
            w.all_taxable_accounts,
            w.all_retirement_accounts,
            w.spouse_and_controlled_entities,
            w.automatic_reinvestments_and_options,
            w.substantially_identical_review_complete,
        ]
        .iter()
        .any(|v| *v != Some(true))
    {
        gaps.push("Reviewed evidence must cover all household taxable/retirement accounts, spouse/controlled entities, options/automatic reinvestments and substantially-identical relationships; missing is not none".into());
    }
    let day = |v: &Option<String>| v.as_deref().map(ordinal).transpose();
    if day(&w.start)?.is_none_or(|n| n > start)
        || day(&w.end)?.is_none_or(|n| n < end)
        || day(&w.reviewed_on)?.is_none_or(|n| n <= end || n > today)
    {
        gaps.push("Coverage must include30 days before through30 days after the hypothetical sale, with a later completed review that is not future dated".into());
    }
    for a in &w.acquisitions {
        let d = ordinal(&a.as_of)?;
        if window.contains(d)
            && (a.security_id == security || a.substantially_identical != Some(false))
        {
            gaps.push(format!("Acquisition {} in account {} is substantially identical or unresolved inside the61-day window; partial wash-sale allocation is unsupported",a.id,a.account_id));
        }
    }
    match &c.replacement {
        Some(r) if reviewed(&r.evidence)&&((r.kind=="cash"&&r.security_id.is_none())||(r.kind=="other_security"&&r.security_id.as_deref().is_some_and(|s|s!=security)&&r.not_substantially_identical==Some(true))) => (),
        _=>gaps.push("Replacement plan needs evidenced cash retention or an explicitly reviewed non-substantially-identical security; a different ticker alone is insufficient".into()),
    }
    Ok(())
}
pub fn calculate(context: corporate_actions::Context, c: Case, today: i32) -> Result<Report> {
    validate(&c)?;
    let baseline = federal_tax::estimate(&c.annual_federal, &c.people)?;
    let mut r=Report{model:MODEL.into(),eligible:false,gaps:vec![],limitations:vec![
        "Conditional full-remaining-lot2026 regular-federal what-if only. No sale, replacement trade, lot/basis edit, cash projection, tax filing or execution recommendation. Tax differences do not include market risk, future basis/return changes or complete household tax.".into(),
        "Retained source/owner basis and corporate-action support are shown; adjusted tax basis and ordinary-purchase/taxable-account context require explicit review. Prior estimated disposals, special holding periods, leap-day acquisitions, partial lot sales and wash-sale disallowance/basis allocation remain held.".into(),
        "Eligibility is conditional on supplied completed household evidence, not an independent broker/household certification. The inclusive61-day interval covers IRAs/Roth, spouse/controlled entities, options and automatic reinvestments. Exact security matches cannot be overridden by a false relationship flag; different tickers do not prove nonidentity.".into(),
        "Missing/materially unsupported tax, basis, carryforward, replacement or coverage facts suppress the harvested tax/difference. Baseline federal facts exclude the hypothetical sale; state/local and other unimplemented material effects are not silently zero.".into(),
    ],assumptions:c.clone(),support:None,loss:None,baseline,harvested:None,tax_difference:None};
    if c.taxable_investment_account != Some(true)
        || c.ordinary_purchase_lot != Some(true)
        || c.tax_basis_reviewed != Some(true)
        || !reviewed(&c.tax_basis_evidence)
        || c.tax_facts_exclude_hypothetical_sale != Some(true)
    {
        r.gaps.push("Explicit taxable-investment/ordinary-purchase, reviewed adjusted tax basis and baseline-excludes-sale context is required".into());
    }
    if !c
        .annual_federal
        .taxpayers
        .iter()
        .any(|p| p.person_id == c.owner_id)
        || !c.people.iter().any(|p| p.id == c.owner_id)
    {
        r.gaps
            .push("The declared lot owner must identify a supplied federal taxpayer".into());
    }
    if !c.sale_date.starts_with("2026-")
        || c.annual_federal.tax_year != 2026
        || context.as_of != c.sale_date
    {
        r.gaps.push("Only2026 cases with the lot report pinned to the same hypothetical sale date are supported".into());
    }
    match &c.unsupported_effects {Some(e) if e.is_empty()=>(),_=>r.gaps.push("Review an explicit empty material-effect list, or hold unimplemented/unknown household tax and account effects".into())}
    if !r.baseline.available {
        r.gaps.extend(r.baseline.gaps.clone());
    }
    let receipt = context
        .lots
        .receipts
        .iter()
        .find(|v| v.id == context.receipt_id)
        .ok_or("MISSING_HARVEST_LOT_RECEIPT")?
        .clone();
    if !receipt.authoritative || receipt.account_id != c.account_id {
        r.gaps.push(
            "Use the selected current lot-source receipt and its explicit taxable account identity"
                .into(),
        );
    }
    let report = corporate_actions::calculate(context.clone())?;
    if !report.lots.realized_available {
        r.gaps.extend(report.lots.gaps.clone());
    }
    if report
        .lots
        .disposals
        .iter()
        .any(|v| v.method != lots::Method::Source)
    {
        r.gaps.push(
            "Prior estimated disposals are not qualified adjusted tax basis for harvesting".into(),
        );
    }
    let Some(p) = report.lots.positions.iter().find(|p| p.lot_id == c.lot_id) else {
        r.gaps
            .push("The selected known remaining lot is missing".into());
        return Ok(r);
    };
    let (Some(quantity), Some(basis)) = (&p.quantity, &p.basis) else {
        r.gaps.push(
            "Known remaining lot quantity and adjusted basis are required; unknown is not zero"
                .into(),
        );
        return Ok(r);
    };
    if units(quantity)? == 0 || units(quantity)? != units(&c.quantity)? {
        r.gaps.push("Only the complete positive remaining lot quantity is supported; no partial basis allocation is inferred".into());
    }
    let mut period = "unknown";
    if let Some(acquired) = &p.acquired {
        let year: i32 = acquired[..4].parse().map_err(|_| "INVALID_HARVEST_DATE")?;
        if acquired >= &c.sale_date || &acquired[5..] == "02-29" {
            r.gaps.push("Acquisition date needs supported ordinary holding-period context; future/same-day and leap-day cases are held".into());
        } else {
            period = if 2026 > year + 1 || (2026 == year + 1 && c.sale_date[5..] > acquired[5..]) {
                "long_term"
            } else {
                "short_term"
            };
        }
        if ordinal(acquired)? >= WashSaleWindow::new(ordinal(&c.sale_date)?).start {
            r.gaps.push("Acquisitions inside the61-day review window need separately qualified lot-matching context".into());
        }
    } else {
        r.gaps.push(
            "Known acquisition date and ordinary holding-period provenance are required".into(),
        );
    }
    let gross = scenarios::nonnegative(&c.gross_proceeds)?;
    let fees = scenarios::nonnegative(&c.fees)?;
    let net = gross - fees;
    let loss = net - scenarios::nonnegative(&basis.amount)?;
    r.loss = Some(money_from_cents(loss));
    r.support = Some(Support {
        receipt_id: receipt.id,
        source_namespace: receipt.batch.source_namespace,
        batch_id: receipt.batch.batch_id,
        account_id: receipt.account_id,
        lot_id: p.lot_id.clone(),
        security_id: p.security_id.clone(),
        acquired: p.acquired.clone(),
        quantity: quantity.clone(),
        basis_origin: p.basis_origin.clone(),
        basis: basis.clone(),
        holding_period: period.into(),
        gross_proceeds: money_from_cents(gross),
        fees: money_from_cents(fees),
        net_proceeds: money_from_cents(net),
    });
    if loss >= 0 {
        r.gaps
            .push("This candidate has no deductible loss before eligibility review".into());
    }
    assess_coverage(&c, &p.security_id, today, &mut r.gaps)?;
    let window = WashSaleWindow::new(ordinal(&c.sale_date)?);
    for receipt in context.activity.receipts.iter().filter(|v| v.authoritative) {
        for event in &receipt.batch.events {
            if event.details.acquisition_security_id() == Some(&p.security_id) {
                let day = ordinal(&event.as_of)?;
                if window.contains(day) {
                    r.gaps.push(format!("Retained acquisition {}/{} conflicts with a no-replacement assumption inside the61-day interval",receipt.id,event.id));
                }
            }
        }
    }
    if !r.gaps.is_empty() {
        return Ok(r);
    }
    let mut facts = c.annual_federal.clone();
    let gains = if period == "short_term" {
        &mut facts.short_term_gain_loss
    } else {
        &mut facts.long_term_gain_loss
    };
    let updated = scenarios::cents(gains.as_deref().ok_or("MISSING_HARVEST_GAINS")?)? + loss;
    if i64::try_from(updated).is_err() {
        return Err("HARVEST_AMOUNT_OUT_OF_RANGE");
    }
    *gains = Some(money_from_cents(updated).amount);
    let chosen = federal_tax::estimate(&facts, &c.people)?;
    if !chosen.available {
        r.gaps.extend(chosen.gaps.clone());
        return Ok(r);
    }
    r.tax_difference = Some(money_from_cents(
        scenarios::cents(
            &chosen
                .estimate
                .as_ref()
                .ok_or("MISSING_HARVEST_TAX")?
                .regular_federal_income_tax
                .amount,
        )? - scenarios::cents(
            &r.baseline
                .estimate
                .as_ref()
                .ok_or("MISSING_HARVEST_BASELINE")?
                .regular_federal_income_tax
                .amount,
        )?,
    ));
    r.eligible = true;
    r.harvested = Some(chosen);
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{harvest_context, rng};

    fn case() -> Case {
        parse(include_str!("../../../fixtures/harvest-case.json")).unwrap()
    }

    #[test]
    fn household_wash_sale_window_includes_day_30_but_excludes_day_31_on_each_side() {
        let context = harvest_context();
        let base = case();
        let today = ordinal("2026-07-17").unwrap();
        for (date, inside) in [
            ("2026-05-16", false),
            ("2026-05-17", true),
            ("2026-06-16", true),
            ("2026-07-16", true),
            ("2026-07-17", false),
        ] {
            for (security, relationship, blocks_inside) in [
                ("synthetic:stock-a", Some(false), true),
                ("synthetic:other", Some(false), false),
                ("synthetic:other", Some(true), true),
                ("synthetic:other", None, true),
            ] {
                let mut c = base.clone();
                c.coverage.as_mut().unwrap().acquisitions.push(Acquisition {
                    id: "replacement".into(),
                    account_id: "roth".into(),
                    as_of: date.into(),
                    security_id: security.into(),
                    substantially_identical: relationship,
                    evidence: "Synthetic household purchase".into(),
                });
                let report = calculate(context.clone(), c, today).unwrap();
                let eligible = !(inside && blocks_inside);
                assert_eq!(
                    report.eligible, eligible,
                    "{date}, {security}, {relationship:?}: {:?}",
                    report.gaps
                );
                assert_eq!(report.harvested.is_some(), eligible);
                assert_eq!(report.tax_difference.is_some(), eligible);
                assert_eq!(report.loss.unwrap().cents, "-601000");
            }
        }
    }

    #[test]
    fn harvest_is_eligible_only_below_break_even_after_fees() {
        let today = ordinal("2026-07-17").unwrap();
        for seed in 1..=48 {
            let mut draw = rng(seed);
            let basis = i128::from(1 + draw(2_000_000));
            let fees = i128::from(draw(5_000));
            let mut context = harvest_context();
            context.lots.receipts[0].batch.lots[0].basis = Some(money_from_cents(basis).amount);
            let mut c = case();
            c.fees = money_from_cents(fees).amount;
            for gain in [-1, 0, 1] {
                c.gross_proceeds = money_from_cents(basis + fees + gain).amount;
                let report = calculate(context.clone(), c.clone(), today).unwrap();
                assert_eq!(report.loss.unwrap().cents, gain.to_string(), "seed {seed}");
                assert_eq!(
                    report.support.unwrap().net_proceeds.cents,
                    (basis + gain).to_string(),
                    "seed {seed}"
                );
                assert_eq!(
                    report.eligible,
                    gain < 0,
                    "seed {seed}, gain {gain}: {:?}",
                    report.gaps
                );
                assert_eq!(report.harvested.is_some(), gain < 0);
                assert_eq!(report.tax_difference.is_some(), gain < 0);
            }
        }
    }
}
