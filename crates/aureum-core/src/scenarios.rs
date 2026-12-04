//! A person in a tax calculation, and the amount parsing shared by the tax
//! and harvesting engines. Retirement plans live in `retirement.rs`.

use crate::{MoneyInput, roundtrip_usd};
use serde::{Deserialize, Serialize};
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub age_months: u32,
}

pub(crate) fn cents(s: &str) -> Result<i128> {
    roundtrip_usd(MoneyInput {
        currency: "USD".into(),
        amount: s.into(),
    })?
    .cents
    .parse()
    .map_err(|_| "INVALID_SCENARIO_AMOUNT")
}

pub(crate) fn nonnegative(s: &str) -> Result<i128> {
    let n = cents(s)?;
    if n < 0 {
        Err("INVALID_SCENARIO_AMOUNT")
    } else {
        Ok(n)
    }
}
