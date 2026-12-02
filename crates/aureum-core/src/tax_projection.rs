//! What the household will owe or get back for the year, and the estimated
//! payment due 15 January that keeps it clear of the underpayment penalty,
//! for the federal return and for the Virginia return. Other states get a
//! liability estimate from the same income figures.

use crate::{
    MoneyInput, MoneyOutput, federal_tax, money_from_cents, roundtrip_usd, scenarios::Person,
    state_tax,
};
use serde::{Deserialize, Serialize};

/// Payments toward the year's tax and last year's figures for the safe
/// harbor. A blank amount counts as zero; a blank prior-year tax leaves the
/// safe harbor at 90% of this year's tax.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Payments {
    pub federal_withholding: Option<String>,
    pub federal_estimates_paid: Option<String>,
    pub prior_year_federal_tax: Option<String>,
    pub prior_year_agi: Option<String>,
    pub virginia_withholding: Option<String>,
    pub virginia_estimates_paid: Option<String>,
    pub prior_year_virginia_tax: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Outcome {
    pub tax: MoneyOutput,
    pub withholding: MoneyOutput,
    pub estimates_paid: MoneyOutput,
    /// Positive to owe, negative for a refund, before any January payment.
    pub balance: MoneyOutput,
    pub required_annual_payment: MoneyOutput,
    pub safe_harbor: String,
    pub january_payment: MoneyOutput,
    pub balance_after_january: MoneyOutput,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StateAmounts {
    pub adjusted_gross_income: MoneyOutput,
    pub social_security_subtracted: MoneyOutput,
    pub standard_deduction: MoneyOutput,
    pub exemptions: MoneyOutput,
    pub age_deduction: MoneyOutput,
    pub taxable_income: MoneyOutput,
    pub tax: MoneyOutput,
}

pub type Virginia = StateAmounts;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StateEstimate {
    pub code: String,
    pub used_override: bool,
    pub no_income_tax: bool,
    #[serde(flatten)]
    pub amounts: StateAmounts,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Projection {
    pub federal: federal_tax::Report,
    pub federal_outcome: Option<Outcome>,
    pub virginia: Option<Virginia>,
    pub virginia_outcome: Option<Outcome>,
    pub state: Option<StateEstimate>,
    pub limitations: Vec<String>,
}

// Amounts are in cents.

/// Federal filers whose prior-year AGI is above this owe 110% of last
/// year's tax for the safe harbor.
const HIGH_INCOME_AGI: i128 = 15_000_000;
/// Largest balance below the federal $1,000 threshold, in cents.
const FEDERAL_DE_MINIMIS: i128 = 99_999;
/// Virginia requires estimated payments once more than this is due after withholding.
const VIRGINIA_DE_MINIMIS: i128 = 15_000;

fn cents(value: &Option<String>, what: &str) -> Result<Option<i128>, String> {
    match value.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(text) => roundtrip_usd(MoneyInput {
            currency: "USD".into(),
            amount: text.replace([',', '$'], ""),
        })
        .ok()
        .and_then(|m| m.cents.parse::<i128>().ok())
        .filter(|n| *n >= 0)
        .map(Some)
        .ok_or_else(|| format!("{what} is not a dollar amount of zero or more.")),
    }
}

fn percent(n: i128, rate: i128) -> i128 {
    (n * rate + 50) / 100
}

/// The balance and the January payment for one return. `prior` is last
/// year's total tax with the percentage of it that the safe harbor needs.
fn outcome(
    tax: i128,
    withholding: i128,
    estimates: i128,
    prior: Option<(i128, i128)>,
    de_minimis: i128,
) -> Outcome {
    let current = percent(tax, 90);
    let (required, safe_harbor) = match prior {
        Some((p, rate)) if percent(p, rate) < current => {
            (percent(p, rate), format!("{rate}% of last year's tax"))
        }
        _ => (current, "90% of this year's tax".to_string()),
    };
    let mut notes = vec![];
    let january = if tax - withholding <= de_minimis {
        notes.push(format!(
            "No estimated payment is needed because the balance after withholding is at most ${}.",
            money_from_cents(de_minimis).amount
        ));
        0
    } else {
        (required - withholding - estimates).max(0)
    };
    // Withholding counts as paid evenly through the year; estimated payments
    // count when made. Assuming earlier estimates were on time, this is what
    // the first three installments fell short by.
    let shortfall = (percent(required, 75) - percent(withholding, 75) - estimates).max(0);
    if january > 0 && shortfall > 0 {
        notes.push(format!(
            "The earlier installments fell about {} short, so a January payment alone may still leave a small penalty. Extra withholding before 31 December (for example from an IRA distribution) counts as paid evenly through the year and avoids it.",
            money_from_cents(shortfall).amount
        ));
    }
    let balance = tax - withholding - estimates;
    Outcome {
        tax: money_from_cents(tax),
        withholding: money_from_cents(withholding),
        estimates_paid: money_from_cents(estimates),
        balance: money_from_cents(balance),
        required_annual_payment: money_from_cents(required),
        safe_harbor,
        january_payment: money_from_cents(january),
        balance_after_january: money_from_cents(balance - january),
        notes,
    }
}

/// The federal and Virginia outcomes for taxes worked out elsewhere (the
/// tax-year view), with the same safe-harbor rules as `project`. Amounts in cents.
pub fn payments_outcome(
    federal_tax_cents: i128,
    virginia_tax_cents: Option<i128>,
    payments: &Payments,
) -> Result<(Outcome, Option<Outcome>), String> {
    let get = |v: &Option<String>, what: &str| cents(v, what);
    let prior_agi = get(&payments.prior_year_agi, "last year's AGI")?;
    let rate = if prior_agi.is_none_or(|a| a > HIGH_INCOME_AGI) {
        110
    } else {
        100
    };
    let federal = outcome(
        federal_tax_cents,
        get(&payments.federal_withholding, "federal withholding")?.unwrap_or(0),
        get(
            &payments.federal_estimates_paid,
            "federal estimated payments",
        )?
        .unwrap_or(0),
        get(&payments.prior_year_federal_tax, "last year's federal tax")?.map(|t| (t, rate)),
        FEDERAL_DE_MINIMIS,
    );
    let virginia = match virginia_tax_cents {
        Some(tax) => Some(outcome(
            tax,
            get(&payments.virginia_withholding, "Virginia withholding")?.unwrap_or(0),
            get(
                &payments.virginia_estimates_paid,
                "Virginia estimated payments",
            )?
            .unwrap_or(0),
            get(
                &payments.prior_year_virginia_tax,
                "last year's Virginia tax",
            )?
            .map(|t| (t, 100)),
            VIRGINIA_DE_MINIMIS,
        )),
        None => None,
    };
    Ok((federal, virginia))
}

/// Months of age at the end of 2026 for someone born in January 1939.
const BORN_JANUARY_1939: u32 = (2026 - 1939) * 12 + 11;

pub fn project(
    assumptions: &federal_tax::Assumptions,
    people: &[Person],
    payments: &Payments,
    state: Option<&str>,
) -> Result<Projection, String> {
    project_with_state_tax(assumptions, people, payments, state, None)
}

pub fn project_with_state_tax(
    assumptions: &federal_tax::Assumptions,
    people: &[Person],
    payments: &Payments,
    state: Option<&str>,
    override_bps: Option<u32>,
) -> Result<Projection, String> {
    let federal = federal_tax::estimate(assumptions, people)
        .map_err(|code| format!("The federal estimate could not run ({code})."))?;
    let p = payments;
    let federal_withholding = cents(&p.federal_withholding, "Federal withholding")?.unwrap_or(0);
    let federal_estimates =
        cents(&p.federal_estimates_paid, "Federal estimated payments")?.unwrap_or(0);
    let prior_federal = cents(&p.prior_year_federal_tax, "Last year's federal tax")?;
    let prior_agi = cents(&p.prior_year_agi, "Last year's AGI")?;
    let va_withholding = cents(&p.virginia_withholding, "Virginia withholding")?.unwrap_or(0);
    let va_estimates =
        cents(&p.virginia_estimates_paid, "Virginia estimated payments")?.unwrap_or(0);
    let prior_va = cents(&p.prior_year_virginia_tax, "Last year's Virginia tax")?;

    let mut limitations = vec![
        "The federal figure is regular income tax only. Last year's tax for the safe harbor is the total tax line of last year's return.".to_string(),
        "Withholding and estimated payments are what you expect for the whole year, including any still to come before 31 December.".to_string(),
    ];
    let Some(e) = federal.estimate.as_ref() else {
        return Ok(Projection {
            federal,
            federal_outcome: None,
            virginia: None,
            virginia_outcome: None,
            state: None,
            limitations,
        });
    };
    let amount = |m: &MoneyOutput| m.cents.parse::<i128>().unwrap_or(0);
    let tax = amount(&e.regular_federal_income_tax);
    // Without last year's AGI, assume the stricter 110% rule.
    let rate = if prior_agi.is_none_or(|a| a > HIGH_INCOME_AGI) {
        110
    } else {
        100
    };
    let mut federal_outcome = outcome(
        tax,
        federal_withholding,
        federal_estimates,
        prior_federal.map(|t| (t, rate)),
        FEDERAL_DE_MINIMIS,
    );
    if prior_federal.is_some() && prior_agi.is_none() {
        federal_outcome.notes.push(
            "Last year's AGI is blank, so the safe harbor uses 110% of last year's tax.".into(),
        );
    }

    let state = state.and_then(state_tax::code).and_then(|code| {
        let joint = assumptions.filing_status.as_deref() == Some("married_filing_jointly");
        let filers: Vec<_> = assumptions
            .taxpayers
            .iter()
            .map(|t| {
                let months = people
                    .iter()
                    .find(|h| h.id == t.person_id)
                    .map_or(0, |h| h.age_months);
                let age = (months / 12) as i32;
                state_tax::Filer {
                    age: if t.age_65_or_older == Some(true) {
                        age.max(65)
                    } else {
                        age.min(64)
                    },
                    blind: t.blind == Some(true),
                    born_on_or_before_1939_01_01: months >= BORN_JANUARY_1939,
                }
            })
            .collect();
        let input = state_tax::Input {
            year: assumptions.tax_year,
            joint,
            filers: &filers,
            agi: amount(&e.adjusted_gross_income),
            social_security: cents(
                &assumptions.social_security_benefits,
                "Social Security benefits",
            )
            .ok()
            .flatten()
            .unwrap_or(0),
            taxable_social_security: amount(&e.taxable_social_security),
            tax_exempt_interest: cents(&assumptions.tax_exempt_interest, "Tax-exempt interest")
                .ok()
                .flatten()
                .unwrap_or(0),
            override_bps,
        };
        let s = state_tax::estimate(Some(code), input)?;
        if let Some(note) = state_tax::planning_note(code, override_bps) {
            limitations.push(note.into());
        }
        Some((
            s.tax,
            StateEstimate {
                code: code.into(),
                used_override: s.used_override,
                no_income_tax: s.no_income_tax,
                amounts: StateAmounts {
                    adjusted_gross_income: money_from_cents(s.adjusted_gross_income),
                    social_security_subtracted: money_from_cents(s.social_security_subtracted),
                    standard_deduction: money_from_cents(s.standard_deduction),
                    exemptions: money_from_cents(s.exemptions),
                    age_deduction: money_from_cents(s.age_deduction),
                    taxable_income: money_from_cents(s.taxable_income),
                    tax: money_from_cents(s.tax),
                },
            },
        ))
    });
    let (mut virginia, mut virginia_outcome) = (None, None);
    if let Some((tax, s)) = &state
        && s.code == "VA"
        && !s.used_override
    {
        virginia = Some(s.amounts.clone());
        virginia_outcome = Some(outcome(
            *tax,
            va_withholding,
            va_estimates,
            prior_va.map(|t| (t, 100)),
            VIRGINIA_DE_MINIMIS,
        ));
        limitations.push("Virginia leaves out the spouse tax adjustment (worth up to $259 when both spouses have income), credits and subtractions other than Social Security.".into());
    }
    Ok(Projection {
        federal,
        federal_outcome: Some(federal_outcome),
        virginia,
        virginia_outcome,
        state: state.map(|(_, estimate)| estimate),
        limitations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Cents;

    #[test]
    fn january_payment_starts_at_1000_federal_and_above_150_in_virginia() {
        let payments = Payments {
            federal_withholding: Some("10.00".into()),
            virginia_withholding: Some("10.00".into()),
            ..Payments::default()
        };
        for (offset, federal_due, va_due) in [(-1, 0, 0), (0, 89_900, 0), (1, 89_901, 13_401)] {
            let (federal, va) =
                payments_outcome(101_000 + offset, Some(16_000 + offset), &payments).unwrap();
            assert_eq!(
                federal.january_payment,
                money_from_cents(federal_due),
                "offset={offset}"
            );
            assert_eq!(
                va.unwrap().january_payment,
                money_from_cents(va_due),
                "offset={offset}"
            );
        }
    }

    #[test]
    fn prior_agi_selects_the_federal_safe_harbor_at_the_cent_boundary() {
        for (agi, required) in [
            (Some("149999.99"), "1000.05"),
            (Some("150000.00"), "1000.05"),
            (Some("150000.01"), "1100.06"),
            (None, "1100.06"),
        ] {
            let payments = Payments {
                prior_year_agi: agi.map(str::to_owned),
                prior_year_federal_tax: Some("1000.05".into()),
                prior_year_virginia_tax: Some("1000.05".into()),
                ..Payments::default()
            };
            let (federal, va) = payments_outcome(200_000, Some(200_000), &payments).unwrap();
            assert_eq!(
                federal.required_annual_payment.amount, required,
                "agi={agi:?}"
            );
            assert_eq!(va.unwrap().required_annual_payment.amount, "1000.05");
        }
    }

    #[test]
    fn payments_reconcile_to_the_cent_even_when_the_balance_is_a_refund() {
        let mut draw = crate::retirement::tests::draw_below(1040);
        for _ in 0..256 {
            let tax = Cents(draw(2_000_000));
            let withholding = Cents(draw(1_500_000));
            let estimates = Cents(draw(500_000));
            let extra = Cents(1 + draw(100_000));
            let outcome = |paid: Cents| {
                let payments = Payments {
                    federal_withholding: Some(withholding.to_string()),
                    federal_estimates_paid: Some(paid.to_string()),
                    ..Payments::default()
                };
                payments_outcome(tax.0.into(), None, &payments).unwrap().0
            };
            let base = outcome(estimates);
            let balance = tax - withholding - estimates;
            let january = Cents::parse(&base.january_payment.amount).unwrap();
            assert!((Cents::ZERO..=balance.max(Cents::ZERO)).contains(&january));
            assert_eq!(base.balance, MoneyOutput::from(balance));
            assert_eq!(
                base.balance_after_january,
                MoneyOutput::from(balance - january)
            );
            assert_eq!(
                outcome(estimates + extra).january_payment,
                MoneyOutput::from((january - extra).max(Cents::ZERO)),
                "tax={tax}, withholding={withholding}, estimates={estimates}, extra={extra}"
            );
        }
    }
}
