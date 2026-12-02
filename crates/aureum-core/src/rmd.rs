//! The IRS Uniform Lifetime Table used for required minimum distributions.
//! The retirement engine applies it; see `retirement.rs`.

use crate::Cents;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rules {
    pub version: String,
    pub tax_year: u32,
    pub source: String,
    pub verified_on: String,
    pub uniform_lifetime_tenths: std::collections::BTreeMap<String, i128>,
}

pub(crate) fn rules() -> Result<Rules, &'static str> {
    serde_json::from_str(include_str!("../../../fixtures/us-rmd-2026-v1.json"))
        .map_err(|_| "INVALID_COMPILED_RMD_RULES")
}

/// The minimum whole cents covering the balance divided by the table divisor.
pub(crate) fn distribution(balance: Cents, divisor_tenths: i128) -> Cents {
    let numerator = i128::from(balance.0) * 10;
    Cents(((numerator + divisor_tenths - 1) / divisor_tenths) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tax_year::rmd_required;

    #[test]
    fn uniform_lifetime_divisors_cover_every_age_from_72_through_120() {
        let table = rules().unwrap().uniform_lifetime_tenths;
        let divisors = [
            274, 265, 255, 246, 237, 229, 220, 211, 202, 194, 185, 177, 168, 160, 152, 144, 137,
            129, 122, 115, 108, 101, 95, 89, 84, 78, 73, 68, 64, 60, 56, 52, 49, 46, 43, 41, 39,
            37, 35, 34, 33, 31, 30, 29, 28, 27, 25, 23, 20,
        ];
        assert_eq!(table.len(), divisors.len());
        for (age, divisor) in (72..=120).zip(divisors) {
            assert_eq!(table.get(&age.to_string()), Some(&divisor), "age {age}");
        }
    }

    #[test]
    fn rmds_rise_with_age_and_are_the_smallest_cent_that_covers_the_distribution() {
        let table = rules().unwrap().uniform_lifetime_tenths;
        let mut draw = crate::retirement::tests::draw_below(590);
        for _ in 0..32 {
            let balance = Cents(1 + draw(300_000_000));
            let numerator = i128::from(balance.0) * 10;
            let mut previous = Cents::ZERO;
            for age in 72..=120 {
                let divisor = table[&age.to_string()];
                let required = rmd_required(1950, 1950 + age, balance).unwrap();
                let cents = i128::from(required.0);
                assert!(
                    (cents - 1) * divisor < numerator && numerator <= cents * divisor,
                    "age={age}, balance={balance}, required={required}"
                );
                assert!(
                    required >= previous && required <= balance,
                    "age={age}, balance={balance}"
                );
                // For example, at age 73 another 265 cents of balance adds exactly 10 cents of RMD.
                let larger = balance + Cents(divisor as i64);
                assert_eq!(
                    rmd_required(1950, 1950 + age, larger).unwrap(),
                    required + Cents(10)
                );
                previous = required;
            }
        }
    }
}
