//! Resident income tax planning from federal AGI for single and joint filers.
//! Non-Virginia rates are a 2026 baseline (see docs/architecture.md).

use crate::virginia_tax;

#[derive(Clone, Copy, Debug, Default)]
pub struct Filer {
    pub age: i32,
    pub blind: bool,
    pub born_on_or_before_1939_01_01: bool,
}

/// Income amounts are in cents. AGI already includes federally taxable Social Security.
#[derive(Clone, Copy)]
pub struct Input<'a> {
    pub year: u32,
    pub joint: bool,
    pub filers: &'a [Filer],
    pub agi: i128,
    pub social_security: i128,
    pub taxable_social_security: i128,
    pub tax_exempt_interest: i128,
    pub override_bps: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Estimate {
    pub adjusted_gross_income: i128,
    pub social_security_subtracted: i128,
    pub standard_deduction: i128,
    pub exemptions: i128,
    pub age_deduction: i128,
    pub taxable_income: i128,
    pub tax: i128,
    pub used_override: bool,
    pub no_income_tax: bool,
}

pub const MAX_OVERRIDE_BPS: u32 = 10_000;
const NO_INCOME_TAX: [&str; 9] = ["AK", "FL", "NV", "NH", "SD", "TN", "TX", "WA", "WY"];
const FEDERAL_STANDARD: [i32; 2] = [16_100, 32_200];
const ZERO: [i32; 2] = [0, 0];

/// Accept the value written by older manual projections as well as a state code.
pub fn code(state: &str) -> Option<&str> {
    match state {
        "virginia" => Some("VA"),
        "VA" => Some("VA"),
        s if NO_INCOME_TAX.contains(&s) || schedule(s, false, 0).is_some() => Some(s),
        _ => None,
    }
}

pub fn planning_note(state: &str, override_bps: Option<u32>) -> Option<&'static str> {
    if override_bps.is_some() {
        return Some(
            "The household's effective rate replaces the state calculation and applies to nonnegative federal adjusted gross income.",
        );
    }
    if state == "WA" {
        return Some(
            "Washington has no broad-based income tax. Its separate capital gains tax is outside this estimate.",
        );
    }
    (state != "VA" && !NO_INCOME_TAX.contains(&state)).then_some(
        "Uses 2026 state rates, basic deductions and Social Security rules. Local taxes, itemized deductions, special pension and IRA exclusions, and most credits are outside this estimate.",
    )
}

fn virginia(input: Input<'_>) -> Estimate {
    let filers: Vec<_> = input
        .filers
        .iter()
        .map(|f| virginia_tax::Filer {
            age_65_or_older: f.age >= 65,
            blind: f.blind,
            born_on_or_before_1939_01_01: f.born_on_or_before_1939_01_01,
        })
        .collect();
    let va = virginia_tax::estimate(
        input.year,
        input.joint,
        &filers,
        input.agi,
        input.taxable_social_security,
    );
    Estimate {
        adjusted_gross_income: va.adjusted_gross_income,
        social_security_subtracted: input.taxable_social_security,
        standard_deduction: va.standard_deduction,
        exemptions: va.exemptions,
        age_deduction: va.age_deduction,
        taxable_income: va.taxable_income,
        tax: va.tax,
        ..Estimate::default()
    }
}

pub fn estimate(state: Option<&str>, input: Input<'_>) -> Option<Estimate> {
    let state = state?;
    let state = if state == "virginia" { "VA" } else { state };
    let no_income_tax = NO_INCOME_TAX.contains(&state);
    let schedule = schedule(state, input.joint, input.agi);
    if state != "VA" && !no_income_tax && schedule.is_none() {
        return None;
    }
    if let Some(bps) = input.override_bps.filter(|&bps| bps <= MAX_OVERRIDE_BPS) {
        return Some(Estimate {
            adjusted_gross_income: input.agi,
            taxable_income: input.agi.max(0),
            tax: basis_points(input.agi.max(0) * i128::from(bps)),
            used_override: true,
            ..Estimate::default()
        });
    }
    if state == "VA" {
        return Some(virginia(input));
    }
    let social_security_subtracted = social_security_subtraction(state, input);
    let adjusted_gross_income = input.agi - social_security_subtracted;
    let Some(s) = schedule else {
        return Some(Estimate {
            adjusted_gross_income,
            social_security_subtracted,
            no_income_tax,
            ..Estimate::default()
        });
    };
    let standard_deduction = match state {
        "WI" => {
            let i = usize::from(input.joint);
            let excess = (adjusted_gross_income - dollars([20_120, 29_040][i])).max(0);
            (s.standard - excess * [12_000, 19_778][i] / 100_000).max(0)
        }
        _ => s.standard,
    };
    let taxable_income = (adjusted_gross_income - standard_deduction - s.exemptions).max(0);
    let credit = s.credit + if state == "UT" { utah_credit(input) } else { 0 };
    Some(Estimate {
        adjusted_gross_income,
        social_security_subtracted,
        standard_deduction,
        exemptions: s.exemptions,
        taxable_income,
        tax: (s.rates.tax(taxable_income) - credit).max(0),
        ..Estimate::default()
    })
}

fn basis_points(numerator: i128) -> i128 {
    let cents = numerator / 10_000;
    let remainder = numerator % 10_000;
    cents + i128::from(remainder > 5_000 || (remainder == 5_000 && cents % 2 != 0))
}

/// Bracket lower bounds in dollars, then marginal rates in basis points.
type Bands = &'static [(i32, u32)];

enum Rates {
    Flat(u32),
    Bands(Bands),
}

impl Rates {
    fn tax(&self, taxable: i128) -> i128 {
        let numerator = match self {
            Self::Flat(bps) => taxable * i128::from(*bps),
            Self::Bands(bands) => bands
                .iter()
                .enumerate()
                .take_while(|(_, (lower, _))| dollars(*lower) < taxable)
                .map(|(i, &(lower, bps))| {
                    let upper = bands
                        .get(i + 1)
                        .map_or(taxable, |&(next, _)| dollars(next).min(taxable));
                    (upper - dollars(lower)) * i128::from(bps)
                })
                .sum(),
        };
        basis_points(numerator)
    }
}

struct Schedule {
    standard: i128,
    exemptions: i128,
    credit: i128,
    rates: Rates,
}

fn dollars(n: i32) -> i128 {
    i128::from(n) * 100
}

fn schedule(state: &str, joint: bool, agi: i128) -> Option<Schedule> {
    let i = usize::from(joint);
    let standard = |deductions: [i32; 2], exemptions: [i32; 2], rates| Schedule {
        standard: dollars(deductions[i]),
        exemptions: dollars(exemptions[i]),
        credit: 0,
        rates,
    };
    let flat = |deductions, exemptions, bps| standard(deductions, exemptions, Rates::Flat(bps));
    let bands = |deductions, exemptions, bands: Bands| {
        standard(deductions, exemptions, Rates::Bands(bands))
    };
    let credit = |s: Schedule, amounts: [i32; 2]| Schedule {
        credit: dollars(amounts[i]),
        ..s
    };
    let joint_bands = |single: Bands, married: Bands| if joint { married } else { single };
    let schedule = match state {
        "AL" => bands(
            [2_500, 5_000],
            [1_500, 3_000],
            joint_bands(
                &[(0, 200), (500, 400), (3_000, 500)],
                &[(0, 200), (1_000, 400), (6_000, 500)],
            ),
        ),
        "AZ" => flat(FEDERAL_STANDARD, ZERO, 250),
        "AR" => credit(
            bands(
                [2_470, 4_940],
                ZERO,
                if agi > dollars(94_700) {
                    &[(0, 200), (4_700, 370)]
                } else {
                    &[(5_600, 200), (11_200, 300), (16_000, 340), (26_400, 370)]
                },
            ),
            [29, 58],
        ),
        "CA" => credit(
            bands(
                [5_706, 11_412],
                ZERO,
                joint_bands(
                    &[
                        (0, 100),
                        (11_079, 200),
                        (26_264, 400),
                        (41_452, 600),
                        (57_542, 800),
                        (72_724, 930),
                        (371_479, 1030),
                        (445_771, 1130),
                        (742_953, 1230),
                        (1_000_000, 1330),
                    ],
                    &[
                        (0, 100),
                        (22_158, 200),
                        (52_528, 400),
                        (82_904, 600),
                        (115_084, 800),
                        (145_448, 930),
                        (742_958, 1030),
                        (891_542, 1130),
                        (1_000_000, 1230),
                        (1_485_906, 1330),
                    ],
                ),
            ),
            [153, 306],
        ),
        "CO" => flat(
            if agi > dollars(300_000) {
                [1_000, 2_000]
            } else {
                FEDERAL_STANDARD
            },
            ZERO,
            440,
        ),
        "CT" => bands(
            ZERO,
            if agi > dollars([44_000, 71_000][i]) {
                ZERO
            } else {
                [15_000, 24_000]
            },
            joint_bands(
                &[
                    (0, 200),
                    (10_000, 450),
                    (50_000, 550),
                    (100_000, 600),
                    (200_000, 650),
                    (250_000, 690),
                    (500_000, 699),
                ],
                &[
                    (0, 200),
                    (20_000, 450),
                    (100_000, 550),
                    (200_000, 600),
                    (400_000, 650),
                    (500_000, 690),
                    (1_000_000, 699),
                ],
            ),
        ),
        "DE" => credit(
            bands(
                [3_250, 6_500],
                ZERO,
                &[
                    (2_000, 220),
                    (5_000, 390),
                    (10_000, 480),
                    (20_000, 520),
                    (25_000, 555),
                    (60_000, 660),
                ],
            ),
            [110, 220],
        ),
        "DC" => bands(
            FEDERAL_STANDARD,
            ZERO,
            &[
                (0, 400),
                (10_000, 600),
                (40_000, 650),
                (60_000, 850),
                (250_000, 925),
                (500_000, 975),
                (1_000_000, 1075),
            ],
        ),
        "GA" => flat([15_000, 30_000], ZERO, 499),
        "HI" => bands(
            [8_000, 16_000],
            [1_144, 2_288],
            joint_bands(
                &[
                    (0, 140),
                    (9_600, 320),
                    (14_400, 550),
                    (19_200, 640),
                    (24_000, 680),
                    (36_000, 720),
                    (48_000, 760),
                    (125_000, 790),
                    (175_000, 825),
                    (225_000, 900),
                    (275_000, 1000),
                    (325_000, 1100),
                ],
                &[
                    (0, 140),
                    (19_200, 320),
                    (28_800, 550),
                    (38_400, 640),
                    (48_000, 680),
                    (72_000, 720),
                    (96_000, 760),
                    (250_000, 790),
                    (350_000, 825),
                    (450_000, 900),
                    (550_000, 1000),
                    (650_000, 1100),
                ],
            ),
        ),
        "ID" => bands(
            FEDERAL_STANDARD,
            ZERO,
            joint_bands(&[(4_811, 530)], &[(9_622, 530)]),
        ),
        "IL" => flat(
            ZERO,
            if agi > dollars([250_000, 500_000][i]) {
                ZERO
            } else {
                [2_925, 5_850]
            },
            495,
        ),
        "IN" => flat(ZERO, [1_000, 2_000], 295),
        "IA" => credit(flat(FEDERAL_STANDARD, ZERO, 380), [40, 80]),
        "KS" => bands(
            [3_605, 8_240],
            [9_160, 18_320],
            joint_bands(&[(0, 520), (23_000, 558)], &[(0, 520), (46_000, 558)]),
        ),
        "KY" => flat([3_360, 3_360], ZERO, 350),
        "LA" => flat([12_875, 25_750], ZERO, 300),
        "ME" => bands(
            [8_350, 16_700],
            [5_300, 10_600],
            joint_bands(
                &[(0, 580), (27_400, 675), (64_850, 715)],
                &[(0, 580), (54_850, 675), (129_750, 715)],
            ),
        ),
        "MD" => bands(
            [3_350, 6_700],
            [3_200, 6_400],
            joint_bands(
                &[
                    (0, 200),
                    (1_000, 300),
                    (2_000, 400),
                    (3_000, 475),
                    (100_000, 500),
                    (125_000, 525),
                    (150_000, 550),
                    (250_000, 575),
                    (500_000, 625),
                    (1_000_000, 650),
                ],
                &[
                    (0, 200),
                    (1_000, 300),
                    (2_000, 400),
                    (3_000, 475),
                    (150_000, 500),
                    (175_000, 525),
                    (225_000, 550),
                    (300_000, 575),
                    (600_000, 625),
                    (1_200_000, 650),
                ],
            ),
        ),
        "MA" => bands(ZERO, [4_400, 8_800], &[(0, 500), (1_107_750, 900)]),
        "MI" => flat(ZERO, [5_900, 11_800], 425),
        "MN" => bands(
            [15_300, 30_600],
            ZERO,
            joint_bands(
                &[(0, 535), (33_310, 680), (109_430, 785), (203_150, 985)],
                &[(0, 535), (48_700, 680), (193_480, 785), (337_930, 985)],
            ),
        ),
        "MS" => bands([2_300, 4_600], [6_000, 12_000], &[(10_000, 400)]),
        "MO" => bands(
            FEDERAL_STANDARD,
            ZERO,
            &[
                (1_348, 200),
                (2_696, 250),
                (4_044, 300),
                (5_392, 350),
                (6_740, 400),
                (8_088, 450),
                (9_436, 470),
            ],
        ),
        "MT" => bands(
            FEDERAL_STANDARD,
            ZERO,
            joint_bands(&[(0, 470), (47_500, 565)], &[(0, 470), (95_000, 565)]),
        ),
        "NE" => credit(
            bands(
                [8_850, 17_700],
                ZERO,
                joint_bands(
                    &[(0, 246), (4_130, 351), (24_760, 455)],
                    &[(0, 246), (8_250, 351), (49_530, 455)],
                ),
            ),
            [176, 352],
        ),
        "NJ" => bands(
            ZERO,
            [1_000, 2_000],
            joint_bands(
                &[
                    (0, 140),
                    (20_000, 175),
                    (35_000, 350),
                    (40_000, 553),
                    (75_000, 637),
                    (500_000, 897),
                    (1_000_000, 1075),
                ],
                &[
                    (0, 140),
                    (20_000, 175),
                    (50_000, 245),
                    (70_000, 350),
                    (80_000, 553),
                    (150_000, 637),
                    (500_000, 897),
                    (1_000_000, 1075),
                ],
            ),
        ),
        "NM" => bands(
            FEDERAL_STANDARD,
            ZERO,
            joint_bands(
                &[
                    (0, 150),
                    (5_500, 320),
                    (16_500, 430),
                    (33_500, 470),
                    (66_500, 490),
                    (210_000, 590),
                ],
                &[
                    (0, 150),
                    (8_000, 320),
                    (25_000, 430),
                    (50_000, 470),
                    (100_000, 490),
                    (315_000, 590),
                ],
            ),
        ),
        "NY" => bands(
            [8_000, 16_050],
            ZERO,
            joint_bands(
                &[
                    (0, 390),
                    (8_500, 440),
                    (11_700, 515),
                    (13_900, 540),
                    (80_650, 590),
                    (215_400, 685),
                    (1_077_550, 965),
                    (5_000_000, 1030),
                    (25_000_000, 1090),
                ],
                &[
                    (0, 390),
                    (17_150, 440),
                    (23_600, 515),
                    (27_900, 540),
                    (161_550, 590),
                    (323_200, 685),
                    (2_155_350, 965),
                    (5_000_000, 1030),
                    (25_000_000, 1090),
                ],
            ),
        ),
        "NC" => flat([12_750, 25_500], ZERO, 399),
        "ND" => bands(
            FEDERAL_STANDARD,
            ZERO,
            joint_bands(
                &[(48_475, 195), (244_825, 250)],
                &[(80_975, 195), (298_075, 250)],
            ),
        ),
        "OH" => bands(ZERO, [2_400, 4_800], &[(26_050, 275)]),
        "OK" => bands(
            [6_350, 12_700],
            [1_000, 2_000],
            joint_bands(
                &[(3_750, 250), (4_900, 350), (7_200, 450)],
                &[(7_500, 250), (9_800, 350), (14_400, 450)],
            ),
        ),
        "OR" => credit(
            bands(
                [2_910, 5_820],
                ZERO,
                joint_bands(
                    &[(0, 475), (4_550, 675), (11_400, 875), (125_000, 990)],
                    &[(0, 475), (9_100, 675), (22_800, 875), (250_000, 990)],
                ),
            ),
            [256, 512],
        ),
        "PA" => flat(ZERO, ZERO, 307),
        "RI" => bands(
            [11_200, 22_400],
            [5_250, 10_500],
            &[(0, 375), (82_050, 475), (186_450, 599)],
        ),
        "SC" => {
            let maximum = dollars([15_000, 30_000][i]);
            let phaseout = dollars([55_000, 110_000][i]);
            let reduction =
                maximum * (agi - dollars([40_000, 80_000][i])).clamp(0, phaseout) / phaseout;
            Schedule {
                standard: maximum - reduction / 1_000 * 1_000,
                ..bands(ZERO, ZERO, &[(0, 199), (30_000, 521)])
            }
        }
        "UT" => flat(ZERO, ZERO, UTAH_RATE),
        "VT" => bands(
            [7_650, 15_300],
            [5_300, 10_600],
            joint_bands(
                &[(0, 335), (49_400, 660), (119_700, 760), (249_700, 875)],
                &[(0, 335), (82_500, 660), (199_450, 760), (304_000, 875)],
            ),
        ),
        "WV" => bands(
            ZERO,
            [2_000, 4_000],
            &[
                (0, 211),
                (10_000, 281),
                (25_000, 316),
                (40_000, 422),
                (60_000, 458),
            ],
        ),
        "WI" => bands(
            [13_960, 25_840],
            [700, 1_400],
            joint_bands(
                &[(0, 350), (15_110, 440), (51_950, 530), (332_720, 765)],
                &[(0, 350), (20_150, 440), (69_260, 530), (443_630, 765)],
            ),
        ),
        _ => return None,
    };
    Some(schedule)
}

fn social_security_subtraction(state: &str, input: Input<'_>) -> i128 {
    let Input {
        agi,
        joint,
        filers,
        taxable_social_security: ss,
        ..
    } = input;
    if ss <= 0 {
        return 0;
    }
    let i = usize::from(joint);
    let youngest = filers.iter().map(|f| f.age).min().unwrap_or_default();
    let provisional = agi - ss + input.social_security / 2 + input.tax_exempt_interest;
    match state {
        "CO" if youngest >= 65 || (youngest >= 55 && agi <= dollars([75_000, 95_000][i])) => ss,
        "CO" if youngest >= 55 => ss.min(dollars(if joint { 40_000 } else { 20_000 })),
        "CT" if agi >= dollars([75_000, 100_000][i]) => {
            let excess = (provisional - dollars([25_000, 32_000][i])).max(0);
            (ss - excess.min(input.social_security) / 4).max(0)
        }
        "MN" => {
            let excess = (agi - dollars([86_410, 110_780][i])).max(0);
            let deciles = ((excess + dollars(4_000) - 1) / dollars(4_000)).min(10);
            let simplified = ss * (10 - deciles) / 10;
            let alternative = ss.min(dollars([4_560, 5_840][i]))
                - (provisional - dollars([69_250, 88_630][i])).max(0) / 5;
            simplified.max(alternative)
        }
        "NM" if agi > dollars([100_000, 150_000][i]) => 0,
        "RI" if youngest < 67 || agi >= dollars([110_500, 138_100][i]) => 0,
        "VT" => {
            let excess = (agi - dollars([55_000, 70_000][i])).clamp(0, dollars(10_000));
            ss * (dollars(10_000) - excess) / dollars(10_000)
        }
        "CO" | "MT" | "UT" => 0,
        _ => ss,
    }
}

const UTAH_RATE: u32 = 445;

fn utah_credit(input: Input<'_>) -> i128 {
    let i = usize::from(input.joint);
    let standard = dollars(FEDERAL_STANDARD[i]);
    if input.agi <= standard {
        return basis_points(input.agi.max(0) * i128::from(UTAH_RATE));
    }
    let taxpayer = (basis_points(standard * 600)
        - basis_points((input.agi - dollars([18_213, 36_426][i])).max(0) * 130))
    .max(0);
    let social_security = (basis_points(input.taxable_social_security * i128::from(UTAH_RATE))
        - basis_points((input.agi - dollars([54_000, 90_000][i])).max(0) * 250))
    .max(0);
    taxpayer + social_security
}

#[cfg(test)]
mod tests {
    use super::*;

    const INPUT: Input<'static> = Input {
        year: 2026,
        joint: false,
        filers: &[],
        agi: 10_000_000,
        social_security: 0,
        taxable_social_security: 0,
        tax_exempt_interest: 0,
        override_bps: None,
    };

    #[test]
    fn all_states_and_dc_have_a_schedule_and_nine_have_no_broad_income_tax() {
        let no_tax = ["AK", "FL", "NV", "NH", "SD", "TN", "TX", "WA", "WY"];
        for state in "AL AK AZ AR CA CO CT DE DC FL GA HI ID IL IN IA KS KY LA ME MD MA MI MN MS MO MT NE NV NH NJ NM NY NC ND OH OK OR PA RI SC SD TN TX UT VT VA WA WV WI WY".split_whitespace() {
            let tax = estimate(Some(state), INPUT).unwrap_or_else(|| panic!("No schedule for {state}")).tax;
            assert_eq!(tax == 0, no_tax.contains(&state), "{state}");
        }
        assert!(estimate(None, INPUT).is_none());
        assert!(estimate(Some("ZZ"), INPUT).is_none());
    }

    #[test]
    fn applies_flat_and_progressive_rates_after_the_filing_status_deduction() {
        let nc = estimate(Some("NC"), INPUT).unwrap();
        assert_eq!(nc.taxable_income, 8_725_000);
        assert_eq!(nc.tax, 348_128);
        let dc = estimate(
            Some("DC"),
            Input {
                joint: true,
                ..INPUT
            },
        )
        .unwrap();
        assert_eq!(dc.taxable_income, 6_780_000);
        assert_eq!(dc.tax, 416_300);
    }

    #[test]
    fn social_security_is_exempt_in_most_states_and_depends_on_income_in_new_mexico() {
        let with_benefits = Input {
            social_security: 3_000_000,
            taxable_social_security: 2_000_000,
            ..INPUT
        };
        for (state, agi, exempt) in [
            ("NC", 15_000_000, 2_000_000),
            ("WV", 15_000_000, 2_000_000),
            ("MN", 8_641_000, 2_000_000),
            ("MN", 8_641_001, 1_800_000),
            ("NM", 10_000_000, 2_000_000),
            ("NM", 10_000_001, 0),
            ("MT", 10_000_000, 0),
        ] {
            assert_eq!(
                estimate(
                    Some(state),
                    Input {
                        agi,
                        ..with_benefits
                    }
                )
                .unwrap()
                .social_security_subtracted,
                exempt,
                "{state}"
            );
        }
    }

    #[test]
    fn the_manual_effective_rate_replaces_the_schedule_and_uses_nonnegative_agi() {
        for state in ["VA", "FL", "NC"] {
            let manual = estimate(
                Some(state),
                Input {
                    override_bps: Some(425),
                    ..INPUT
                },
            )
            .unwrap();
            assert!(manual.used_override);
            assert_eq!(manual.tax, 425_000);
            assert_eq!(
                estimate(
                    Some(state),
                    Input {
                        override_bps: Some(0),
                        ..INPUT
                    }
                )
                .unwrap()
                .tax,
                0
            );
            assert_eq!(
                estimate(
                    Some(state),
                    Input {
                        agi: -1,
                        override_bps: Some(425),
                        ..INPUT
                    }
                )
                .unwrap()
                .tax,
                0
            );
        }
    }

    #[test]
    fn virginia_matches_the_statutory_estimate() {
        let filer = Filer {
            age: 87,
            blind: true,
            born_on_or_before_1939_01_01: true,
        };
        let input = Input {
            year: 2026,
            joint: false,
            filers: &[filer],
            agi: 9_000_000,
            social_security: 3_000_000,
            taxable_social_security: 2_000_000,
            tax_exempt_interest: 0,
            override_bps: None,
        };
        for year in [2026, 2027, 2028, 2030] {
            let estimate = estimate(Some("VA"), Input { year, ..input }).unwrap();
            let virginia = crate::virginia_tax::estimate(
                year,
                false,
                &[crate::virginia_tax::Filer {
                    age_65_or_older: true,
                    blind: true,
                    born_on_or_before_1939_01_01: true,
                }],
                9_000_000,
                2_000_000,
            );
            assert_eq!(
                estimate.adjusted_gross_income,
                virginia.adjusted_gross_income
            );
            assert_eq!(estimate.standard_deduction, virginia.standard_deduction);
            assert_eq!(estimate.exemptions, virginia.exemptions);
            assert_eq!(estimate.age_deduction, virginia.age_deduction);
            assert_eq!(estimate.taxable_income, virginia.taxable_income);
            assert_eq!(estimate.tax, virginia.tax);
        }
    }
}
