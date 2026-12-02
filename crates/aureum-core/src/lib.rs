use serde::{Deserialize, Serialize};
pub mod accounts;
pub mod asset_classes;
pub mod budgets;
pub mod cockpit;
pub mod corporate_actions;
pub mod federal_tax;
pub mod imports;
pub mod ingest;
pub mod money;
pub use money::Cents;
pub mod guide;
pub mod investments;
pub mod lots;
pub mod merchants;
pub mod money_weighted;
pub mod movements;
pub mod performance;
pub mod reports;
pub mod retirement;
pub mod returns;
pub mod rmd;
pub mod scenarios;
pub mod splits;
pub mod state_tax;
pub mod suggest;
pub mod tax_projection;
pub mod tax_year;
pub mod virginia_tax;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoneyInput {
    pub currency: String,
    pub amount: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MoneyOutput {
    pub currency: &'static str,
    pub amount: String,
    pub cents: String,
}

pub fn roundtrip_usd(input: MoneyInput) -> Result<MoneyOutput, &'static str> {
    if input.currency != "USD" {
        return Err("UNSUPPORTED_CURRENCY");
    }
    let invalid = "INVALID_USD_AMOUNT";
    if input.amount.len() > 21 {
        return Err(invalid);
    }
    let negative = input.amount.starts_with('-');
    let unsigned = input.amount.strip_prefix('-').unwrap_or(&input.amount);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || (whole.len() > 1 && whole.starts_with('0'))
        || !fraction.bytes().all(|b| b.is_ascii_digit())
        || fraction.len() > 2
        || (unsigned.contains('.') && fraction.is_empty())
    {
        return Err(invalid);
    }
    let dollars: i128 = whole.parse().map_err(|_| invalid)?;
    let pennies: i128 = match fraction.len() {
        0 => 0,
        1 => fraction.parse::<i128>().map_err(|_| invalid)? * 10,
        _ => fraction.parse().map_err(|_| invalid)?,
    };
    let magnitude = dollars * 100 + pennies;
    let cents = i64::try_from(if negative { -magnitude } else { magnitude })
        .map_err(|_| "USD_AMOUNT_OUT_OF_RANGE")?;
    Ok(money_from_cents(i128::from(cents)))
}

pub fn money_from_cents(cents: i128) -> MoneyOutput {
    let magnitude = cents.unsigned_abs();
    MoneyOutput {
        currency: "USD",
        amount: format!(
            "{}{}.{:02}",
            if cents < 0 { "-" } else { "" },
            magnitude / 100,
            magnitude % 100
        ),
        cents: cents.to_string(),
    }
}
pub mod allocation;
pub mod harvesting;
pub mod investment_activity;

#[cfg(test)]
mod test_support {
    pub(crate) fn rng(mut seed: u64) -> impl FnMut(i64) -> i64 {
        move |upper| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 32) as i64 % upper
        }
    }

    pub(crate) fn harvest_context() -> crate::corporate_actions::Context {
        serde_json::from_str(include_str!("../../../fixtures/harvest-context.json")).unwrap()
    }
}
