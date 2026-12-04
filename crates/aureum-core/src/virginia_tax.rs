//! Virginia individual income tax for a resident filing single or married
//! filing jointly with the standard deduction (Va. Code §§ 58.1-320,
//! 58.1-322.02 and 58.1-322.03). Virginia starts from federal AGI, subtracts
//! Social Security that is taxable federally, and does not index amounts for
//! inflation, so `year` only selects the statutory standard deduction.
//!
//! Left out: the spouse tax adjustment, credits, other subtractions and
//! additions, and itemized deductions.

/// One filer on the return.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Filer {
    pub age_65_or_older: bool,
    pub blind: bool,
    /// Filers born on or before 1 January 1939 get the full age deduction
    /// whatever their income.
    pub born_on_or_before_1939_01_01: bool,
}

/// Every amount is in cents.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Estimate {
    /// Federal AGI less taxable Social Security ("adjusted federal AGI").
    pub adjusted_gross_income: i128,
    pub standard_deduction: i128,
    pub exemptions: i128,
    pub age_deduction: i128,
    pub taxable_income: i128,
    pub tax: i128,
}

// Amounts are in cents.
const PERSONAL_EXEMPTION: i128 = 93_000;
const AGED_OR_BLIND_EXEMPTION: i128 = 80_000;
const AGE_DEDUCTION: i128 = 1_200_000;
/// (top of band in cents, rate in basis points); the last band is open.
const BANDS: [(i128, i128); 4] = [
    (300_000, 200),
    (500_000, 300),
    (1_700_000, 500),
    (i128::MAX, 575),
];

/// The single-filer standard deduction for `year`; married filing jointly is double.
fn single_standard(year: u32) -> i128 {
    match year {
        ..=2026 => 875_000,
        2027 => 920_000,
        2028 | 2029 => 930_000,
        _ => 300_000,
    }
}

pub fn tax_on(taxable: i128) -> i128 {
    let (mut last, mut numerator) = (0, 0);
    for (top, bp) in BANDS {
        let band = top.min(taxable) - last;
        if band <= 0 {
            break;
        }
        numerator += band * bp;
        last = top;
    }
    // Round half to even, like the federal engine.
    let q = numerator / 10_000;
    let rem = numerator % 10_000;
    q + i128::from(rem > 5_000 || (rem == 5_000 && q % 2 != 0))
}

pub fn estimate(
    year: u32,
    joint: bool,
    filers: &[Filer],
    federal_agi_cents: i128,
    taxable_ss_cents: i128,
) -> Estimate {
    let agi = federal_agi_cents - taxable_ss_cents;
    let standard = single_standard(year) * if joint { 2 } else { 1 };
    let exemptions = PERSONAL_EXEMPTION * filers.len() as i128
        + AGED_OR_BLIND_EXEMPTION
            * filers
                .iter()
                .map(|f| i128::from(f.age_65_or_older) + i128::from(f.blind))
                .sum::<i128>();
    // Filers born after 1939 share one deduction, cut $1 for each $1 of
    // adjusted federal AGI over the threshold.
    let full = filers
        .iter()
        .filter(|f| f.age_65_or_older && f.born_on_or_before_1939_01_01)
        .count() as i128;
    let phased = filers
        .iter()
        .filter(|f| f.age_65_or_older && !f.born_on_or_before_1939_01_01)
        .count() as i128;
    let threshold = if joint { 7_500_000 } else { 5_000_000 };
    let age_deduction =
        AGE_DEDUCTION * full + (AGE_DEDUCTION * phased - (agi - threshold).max(0)).max(0);
    let taxable = (agi - standard - exemptions - age_deduction).max(0);
    Estimate {
        adjusted_gross_income: agi,
        standard_deduction: standard,
        exemptions,
        age_deduction,
        taxable_income: taxable,
        tax: tax_on(taxable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_band_charges_its_marginal_rate_and_rounds_half_to_even() {
        // Tax at the edge, and tax on the $100 immediately below and above it.
        for (edge, base, below, above) in [
            (300_000, 6_000, 200, 300),
            (500_000, 12_000, 300, 500),
            (1_700_000, 72_000, 500, 575),
        ] {
            assert_eq!(tax_on(edge - 10_000), base - below);
            assert_eq!([-1, 0, 1].map(|offset| tax_on(edge + offset)), [base; 3]);
            assert_eq!(tax_on(edge + 10_000), base + above);
        }
        assert_eq!([0, 25, 75, 1_700_200].map(tax_on), [0, 0, 2, 72_012]);
    }

    #[test]
    fn tax_is_monotone_in_other_income_and_excludes_taxable_social_security() {
        let senior = Filer {
            age_65_or_older: true,
            blind: false,
            born_on_or_before_1939_01_01: false,
        };
        let mut draw = crate::retirement::tests::draw_below(58);
        for filers in [&[senior][..], &[senior, senior][..]] {
            let joint = filers.len() == 2;
            for _ in 0..256 {
                let other = i128::from(draw(15_000_000));
                let ss = i128::from(draw(4_000_000));
                let extra = 1 + i128::from(draw(100_000));
                let base = estimate(2026, joint, filers, other, 0);
                assert_eq!(estimate(2026, joint, filers, other + ss, ss), base);
                let higher = estimate(2026, joint, filers, other + ss + extra, ss);
                assert!(higher.age_deduction <= base.age_deduction);
                assert!(
                    higher.tax >= base.tax,
                    "joint={joint}, other={other}, extra={extra}"
                );
                assert_eq!(
                    base.taxable_income,
                    (other - base.standard_deduction - base.exemptions - base.age_deduction).max(0)
                );
            }
        }
    }
}
