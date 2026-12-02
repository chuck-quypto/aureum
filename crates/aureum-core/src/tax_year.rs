//! This year's tax moves: what the year's income costs in tax, how much
//! room is left under each threshold that matters in retirement, and what
//! a Roth conversion or a sale of appreciated shares would add.
//!
//! Federal tax uses the retirement engine's tables (brackets, the senior
//! deductions, taxable Social Security, the 3.8% investment income tax) so
//! the two agree on federal tax. State tax uses the household's state.
//! Medicare surcharges (IRMAA) are set by this year's AGI two years from now;
//! they use the bundled tiers without raising them for inflation, so staying
//! under a tier here stays under it then.

use crate::{
    Cents,
    retirement::{Tables, TaxResult, federal_tax, scale},
    state_tax,
};
use serde::{Deserialize, Serialize};

type Result<T> = std::result::Result<T, String>;

/// Who files, at their ages on 31 December of the tax year.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Household {
    pub joint: bool,
    pub ages: Vec<i32>,
    #[serde(default)]
    pub birth_years: Vec<i32>,
    pub state: Option<String>,
    pub state_tax_override_bps: Option<u32>,
}

/// A year's income by how it is taxed. Every amount is for the whole year.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Income {
    /// Before Medicare premiums are taken out.
    pub social_security: Cents,
    /// Pensions, deferred compensation, IRA withdrawals, interest,
    /// nonqualified dividends.
    pub ordinary: Cents,
    pub qualified_dividends: Cents,
    /// Net long-term gains realized so far; negative for a net loss.
    pub capital_gains: Cents,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Outcome {
    pub agi: Cents,
    pub taxable_social_security: Cents,
    pub taxable_income: Cents,
    pub federal_tax: Cents,
    pub state_tax: Cents,
    pub total_tax: Cents,
    /// Federal plus state tax on the next $1,000 of ordinary income, in percent.
    pub ordinary_rate: f64,
    /// The same for the next $1,000 of long-term gains.
    pub gain_rate: f64,
    /// 0 is no surcharge; 1 to 5 are the IRMAA tiers.
    pub irmaa_tier: usize,
    /// Surcharges for everyone on Medicare for the year this AGI sets.
    pub irmaa_yearly: Cents,
}

/// Extra income that fits before each threshold, found by trying amounts,
/// so knock-on effects such as more Social Security becoming taxable count.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Headroom {
    /// The federal bracket the last ordinary dollar is taxed in, in percent.
    pub bracket_percent: i64,
    /// The bracket after it; none at the top.
    pub next_bracket_percent: Option<i64>,
    /// Ordinary income (a Roth conversion) that stays in `bracket_percent`.
    pub conversion_to_bracket_top: Cents,
    /// Ordinary income before the next IRMAA tier; none at the top tier.
    pub conversion_to_next_irmaa: Option<Cents>,
    /// Ordinary income before the senior deduction starts phasing out; none
    /// when it already does or no one is eligible.
    pub conversion_to_senior_phaseout: Option<Cents>,
    /// Long-term gains taxed at the federal 0% rate.
    pub gains_at_zero: Cents,
    /// Long-term gains before the 20% rate.
    pub gains_to_twenty: Cents,
    /// Long-term gains before the next IRMAA tier.
    pub gains_to_next_irmaa: Option<Cents>,
    /// Long-term gains before the 3.8% investment income tax starts.
    pub gains_to_surtax: Cents,
}

/// A taxable holding that could be sold.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Holding {
    pub account: String,
    pub symbol: String,
    pub value: Cents,
    /// None when no source gave one; treated as zero, the costliest case.
    pub basis: Option<Cents>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Sale {
    pub account: String,
    pub symbol: String,
    pub proceeds: Cents,
    pub gain: Cents,
}

/// One move compared with doing nothing.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Choice {
    pub key: String,
    pub title: String,
    pub explanation: String,
    pub conversion: Cents,
    pub sale: Option<Sale>,
    pub outcome: Outcome,
    /// Federal and state tax this move adds to the year.
    pub added_tax: Cents,
    /// Change in Medicare surcharges two years from now.
    pub added_irmaa: Cents,
    /// `added_tax + added_irmaa` as a share of the amount converted or the
    /// gain realized, in percent.
    pub cost_percent: f64,
}

/// One year of a plan to sell down a concentrated holding.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScheduleYear {
    pub year: i32,
    pub proceeds: Cents,
    pub gain: Cents,
    pub added_tax: Cents,
    /// Value still held after the sale, at today's price.
    pub remaining: Cents,
}

/// The income of a year of the plan, for a selling schedule.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanYear {
    pub year: i32,
    pub household: Household,
    pub income: Income,
    /// Brackets and deductions scale by this from 2026.
    pub index: f64,
}

pub struct Engine {
    tables: Tables,
}

/// The largest whole-dollar amount up to `limit` (cents) for which `ok`
/// holds, assuming `ok(0)` and that once false it stays false.
fn largest(limit: i64, ok: impl Fn(i64) -> bool) -> i64 {
    if !ok(0) {
        return 0;
    }
    let (mut lo, mut hi) = (0i64, limit / 100);
    while lo < hi {
        let mid = lo + (hi - lo + 1) / 2;
        if ok(mid * 100) {
            lo = mid
        } else {
            hi = mid - 1
        }
    }
    lo * 100
}

/// Searches go up to $5 million.
const SEARCH_LIMIT: i64 = 500_000_000;
/// Kept under a Medicare tier, because AGI is rarely known to the dollar.
pub const IRMAA_MARGIN: Cents = Cents(200_000);

impl Engine {
    pub fn new() -> Result<Engine> {
        Ok(Engine {
            tables: Tables::load()?,
        })
    }

    fn federal(
        &self,
        year: i32,
        h: &Household,
        ordinary: i64,
        gains: i64,
        ss: i64,
        index: f64,
    ) -> TaxResult {
        let seniors = h.ages.iter().filter(|a| **a >= 65).count() as i64;
        federal_tax(
            &self.tables,
            year,
            h.joint,
            seniors,
            ordinary,
            gains,
            ss,
            index,
        )
    }

    fn state(&self, year: i32, h: &Household, f: &TaxResult, ss: Cents) -> i64 {
        let Some(state) = h.state.as_deref() else {
            return 0;
        };
        let filers: Vec<state_tax::Filer> = h
            .ages
            .iter()
            .enumerate()
            .map(|(i, age)| state_tax::Filer {
                age: *age,
                blind: false,
                born_on_or_before_1939_01_01: h.birth_years.get(i).is_some_and(|y| *y < 1939),
            })
            .collect();
        state_tax::estimate(
            Some(state),
            state_tax::Input {
                year: year as u32,
                joint: h.joint,
                filers: &filers,
                agi: i128::from(f.agi),
                social_security: i128::from(ss.0),
                taxable_social_security: i128::from(f.taxable_ss),
                tax_exempt_interest: 0,
                override_bps: h.state_tax_override_bps,
            },
        )
        .map_or(0, |estimate| estimate.tax as i64)
    }

    fn run(
        &self,
        year: i32,
        h: &Household,
        i: &Income,
        extra_ordinary: i64,
        extra_gains: i64,
        index: f64,
    ) -> (TaxResult, i64) {
        // A sale's gain first offsets any net loss so far. A net loss left
        // over offsets up to $3,000 of ordinary income and never dividends.
        let net_gain = i.capital_gains.0 + extra_gains;
        let (ordinary, gains) = if net_gain < 0 {
            (
                i.ordinary.0 + extra_ordinary - (-net_gain).min(self.tables.capital_loss_limit),
                i.qualified_dividends.0,
            )
        } else {
            (
                i.ordinary.0 + extra_ordinary,
                i.qualified_dividends.0 + net_gain,
            )
        };
        let f = self.federal(year, h, ordinary, gains, i.social_security.0, index);
        let s = self.state(year, h, &f, i.social_security);
        (f, s)
    }

    fn total(
        &self,
        year: i32,
        h: &Household,
        i: &Income,
        extra_ordinary: i64,
        extra_gains: i64,
        index: f64,
    ) -> i64 {
        let (f, s) = self.run(year, h, i, extra_ordinary, extra_gains, index);
        f.tax + s
    }

    /// The first cent of AGI in each surcharge tier. Only the top tier includes its threshold.
    fn irmaa_tier_starts(
        &self,
        h: &Household,
    ) -> impl ExactSizeIterator<Item = i64> + DoubleEndedIterator {
        let t = &self.tables.irmaa;
        let thresholds = if h.joint {
            &t.joint_thresholds
        } else {
            &t.single_thresholds
        };
        thresholds
            .iter()
            .enumerate()
            .map(move |(i, dollars)| dollars * 100 + i64::from(i + 1 < thresholds.len()))
    }

    /// IRMAA tier (0 for none) and yearly surcharges for an AGI.
    fn irmaa(&self, h: &Household, agi: i64) -> (usize, i64) {
        let t = &self.tables.irmaa;
        let tier = self.irmaa_tier_starts(h).rposition(|start| agi >= start);
        match tier {
            None => (0, 0),
            Some(tier) => {
                let enrolled = h.ages.iter().filter(|a| **a + 2 >= 65).count() as i64;
                let monthly = t.part_b_monthly_cents[tier] + t.part_d_monthly_cents[tier];
                (tier + 1, monthly * 12 * enrolled)
            }
        }
    }

    pub fn evaluate_indexed(
        &self,
        year: i32,
        h: &Household,
        i: &Income,
        conversion: Cents,
        gains: Cents,
        index: f64,
    ) -> Outcome {
        let (f, s) = self.run(year, h, i, conversion.0, gains.0, index);
        let base = f.tax + s;
        let step = 100_000;
        let ordinary_rate = (self.total(year, h, i, conversion.0 + step, gains.0, index) - base)
            as f64
            / step as f64
            * 100.0;
        let gain_rate = (self.total(year, h, i, conversion.0, gains.0 + step, index) - base) as f64
            / step as f64
            * 100.0;
        let (irmaa_tier, irmaa_yearly) = self.irmaa(h, f.agi);
        Outcome {
            agi: Cents(f.agi),
            taxable_social_security: Cents(f.taxable_ss),
            taxable_income: Cents(f.taxable),
            federal_tax: Cents(f.tax),
            state_tax: Cents(s),
            total_tax: Cents(base),
            ordinary_rate: (ordinary_rate * 10.0).round() / 10.0,
            gain_rate: (gain_rate * 10.0).round() / 10.0,
            irmaa_tier,
            irmaa_yearly: Cents(irmaa_yearly),
        }
    }

    /// The year's tax with a conversion and extra long-term gains.
    pub fn evaluate(
        &self,
        year: i32,
        h: &Household,
        i: &Income,
        conversion: Cents,
        gains: Cents,
    ) -> Outcome {
        self.evaluate_indexed(year, h, i, conversion, gains, 1.0)
    }

    fn bracket_index(&self, h: &Household, ordinary_taxable: i64, index: f64) -> usize {
        let f = if h.joint {
            &self.tables.federal
        } else {
            &self.tables.single
        };
        f.ordinary_thresholds
            .iter()
            .position(|t| ordinary_taxable < scale(*t as i64 * 100, index))
            .unwrap_or(f.ordinary_thresholds.len())
    }

    pub fn headroom_indexed(&self, year: i32, h: &Household, i: &Income, index: f64) -> Headroom {
        let f = if h.joint {
            &self.tables.federal
        } else {
            &self.tables.single
        };
        let (base, _) = self.run(year, h, i, 0, 0, index);
        let bracket = self.bracket_index(h, base.ordinary_taxable, index);
        let rates = &self.tables.rates;
        let agi_with = |ordinary: i64, gains: i64| self.run(year, h, i, ordinary, gains, index).0;

        let conversion_to_bracket_top = largest(SEARCH_LIMIT, |c| {
            self.bracket_index(h, agi_with(c, 0).ordinary_taxable, index) == bracket
        });
        let (tier, _) = self.irmaa(h, base.agi);
        let next_irmaa = self.irmaa_tier_starts(h).nth(tier);
        let conversion_to_next_irmaa =
            next_irmaa.map(|at| Cents(largest(SEARCH_LIMIT, |c| agi_with(c, 0).agi < at)));
        let gains_to_next_irmaa =
            next_irmaa.map(|at| Cents(largest(SEARCH_LIMIT, |g| agi_with(0, g).agi < at)));
        let seniors = h.ages.iter().filter(|a| **a >= 65).count();
        let phaseout = scale(f.senior_phaseout as i64 * 100, 1.0);
        let conversion_to_senior_phaseout = (seniors > 0 && year <= 2028 && base.agi < phaseout)
            .then(|| Cents(largest(SEARCH_LIMIT, |c| agi_with(c, 0).agi <= phaseout)));
        let zero_top = scale(f.capital_zero as i64 * 100, index);
        let fifteen_top = scale(f.capital_fifteen as i64 * 100, index);
        let preferential = i.qualified_dividends.0 + i.capital_gains.0.max(0);
        let gains_at_zero =
            if base.taxable >= zero_top && preferential > 0 || base.ordinary_taxable >= zero_top {
                0
            } else {
                largest(SEARCH_LIMIT, |g| agi_with(0, g).taxable <= zero_top)
            };
        let gains_to_twenty = largest(SEARCH_LIMIT, |g| agi_with(0, g).taxable <= fifteen_top);
        let surtax = f.surtax_threshold as i64 * 100;
        let gains_to_surtax = largest(SEARCH_LIMIT, |g| agi_with(0, g).agi <= surtax);
        Headroom {
            bracket_percent: rates[bracket.min(rates.len() - 1)] as i64,
            next_bracket_percent: rates.get(bracket + 1).map(|r| *r as i64),
            conversion_to_bracket_top: Cents(conversion_to_bracket_top),
            conversion_to_next_irmaa,
            conversion_to_senior_phaseout,
            gains_at_zero: Cents(gains_at_zero),
            gains_to_twenty: Cents(gains_to_twenty),
            gains_to_next_irmaa,
            gains_to_surtax: Cents(gains_to_surtax),
        }
    }

    pub fn headroom(&self, year: i32, h: &Household, i: &Income) -> Headroom {
        self.headroom_indexed(year, h, i, 1.0)
    }

    #[allow(clippy::too_many_arguments)]
    fn choice(
        &self,
        year: i32,
        h: &Household,
        i: &Income,
        base: &Outcome,
        key: &str,
        title: String,
        explanation: String,
        conversion: Cents,
        sale: Option<Sale>,
    ) -> Choice {
        let gains = sale.as_ref().map_or(Cents::ZERO, |s| s.gain);
        let outcome = self.evaluate(year, h, i, conversion, gains);
        let added_tax = Cents(outcome.total_tax.0 - base.total_tax.0);
        let added_irmaa = Cents(outcome.irmaa_yearly.0 - base.irmaa_yearly.0);
        let moved = conversion.0 + gains.0;
        Choice {
            key: key.into(),
            title,
            explanation,
            conversion,
            sale,
            cost_percent: if moved > 0 {
                ((added_tax.0 + added_irmaa.0) as f64 / moved as f64 * 1000.0).round() / 10.0
            } else {
                0.0
            },
            outcome,
            added_tax,
            added_irmaa,
        }
    }

    /// The moves worth comparing this year. `focus` is the holding to sell
    /// down, `target` the value to bring it to.
    pub fn choices(
        &self,
        year: i32,
        h: &Household,
        i: &Income,
        focus: Option<&Holding>,
        target: Cents,
    ) -> Vec<Choice> {
        let base = self.evaluate(year, h, i, Cents::ZERO, Cents::ZERO);
        let room = self.headroom(year, h, i);
        let mut out = vec![
            self.choice(
                year,
                h,
                i,
                &base,
                "nothing",
                "Do nothing".into(),
                "No conversion and no sale. The baseline every other option is measured against."
                    .into(),
                Cents::ZERO,
                None,
            ),
        ];
        let under_irmaa = |c: Option<Cents>| c.map(|c| Cents((c.0 - IRMAA_MARGIN.0).max(0)));
        let fill = room.conversion_to_bracket_top;
        let irmaa_cap = under_irmaa(room.conversion_to_next_irmaa);
        let fill = Cents(irmaa_cap.map_or(fill.0, |cap| fill.0.min(cap.0)));
        if fill.0 >= 100_000 {
            out.push(self.choice(
                year, h, i, &base, "fill_bracket",
                format!("Convert {} to fill the {}% bracket", fill.usd(), room.bracket_percent),
                format!(
                    "Moves {} from traditional IRAs to Roth. Every dollar is taxed at your current {}% federal rate{}, and stays under the next Medicare tier. It pays off if those dollars would later be taxed at {}% or more, for example once RMDs, a larger payout starting or a survivor's single filing push income up.",
                    fill.usd(),
                    room.bracket_percent,
                    if base.state_tax.0 > 0 { " plus state income tax" } else { "" },
                    room.bracket_percent
                ),
                fill, None,
            ));
        }
        if let Some(cap) = irmaa_cap
            && cap.0 > fill.0 + 500_000
        {
            out.push(self.choice(
                year, h, i, &base, "to_irmaa",
                format!("Convert {}, up to the next Medicare tier", cap.usd()),
                format!(
                    "Converts as much as fits under the next IRMAA tier, with {} to spare. Part of it is taxed in the {}% bracket, so it only pays off if you expect to be in that bracket or higher later.",
                    IRMAA_MARGIN.usd(),
                    room.next_bracket_percent.unwrap_or(room.bracket_percent)
                ),
                cap, None,
            ));
        }
        if let Some(f) = focus
            && f.value.0 > 0
        {
            let basis = f.basis.unwrap_or(Cents::ZERO).0.clamp(0, f.value.0);
            let gain_share = (f.value.0 - basis) as f64 / f.value.0 as f64;
            let sale_for_gain = |gain: i64| -> Sale {
                let proceeds = if gain_share <= 0.0 {
                    f.value.0
                } else {
                    ((gain as f64 / gain_share).round() as i64).min(f.value.0)
                };
                Sale {
                    account: f.account.clone(),
                    symbol: f.symbol.clone(),
                    proceeds: Cents(proceeds),
                    gain: Cents((proceeds as f64 * gain_share).round() as i64),
                }
            };
            let basis_note = if f.basis.is_none() {
                format!(
                    " No cost basis is recorded for {}, so the whole sale is counted as gain.",
                    f.symbol
                )
            } else {
                String::new()
            };
            if room.gains_at_zero.0 >= 50_000 {
                let s = sale_for_gain(room.gains_at_zero.0);
                out.push(self.choice(
                    year, h, i, &base, "sell_zero",
                    format!("Sell {} of {} in the 0% gains band", s.proceeds.usd(), f.symbol),
                    format!(
                        "Realizes {} of long-term gain, the most the federal 0% rate covers this year. The estimate includes any change in state tax and tax on Social Security.{basis_note}",
                        s.gain.usd()
                    ),
                    Cents::ZERO, Some(s),
                ));
            }
            if let Some(cap) = under_irmaa(room.gains_to_next_irmaa)
                && cap.0 > room.gains_at_zero.0 + 500_000
            {
                let s = sale_for_gain(cap.0);
                out.push(self.choice(
                    year, h, i, &base, "sell_to_irmaa",
                    format!("Sell {} of {}, up to the next Medicare tier", s.proceeds.usd(), f.symbol),
                    format!(
                        "Realizes {} of gain, mostly at 15% federal, and stays under the next IRMAA tier. It cuts the concentration faster than the 0% band alone.{basis_note}",
                        s.gain.usd()
                    ),
                    Cents::ZERO, Some(s),
                ));
            }
            if f.value.0 > target.0 {
                let s = {
                    let proceeds = f.value.0 - target.0;
                    Sale {
                        account: f.account.clone(),
                        symbol: f.symbol.clone(),
                        proceeds: Cents(proceeds),
                        gain: Cents((proceeds as f64 * gain_share).round() as i64),
                    }
                };
                out.push(self.choice(
                    year, h, i, &base, "sell_to_target",
                    format!("Sell {} of {} to reach the target this year", s.proceeds.usd(), f.symbol),
                    format!(
                        "Brings {} down to {} in one year. It ends the concentration risk at once, at the highest tax cost and usually a higher Medicare tier two years from now.{basis_note}",
                        f.symbol,
                        target.usd()
                    ),
                    Cents::ZERO, Some(s),
                ));
            }
            if fill.0 >= 100_000 {
                // Conversion income goes first; gains stack on top of it.
                let after = Income {
                    ordinary: Cents(i.ordinary.0 + fill.0),
                    ..*i
                };
                if let Some(cap) = under_irmaa(self.headroom(year, h, &after).gains_to_next_irmaa)
                    && cap.0 >= 100_000
                {
                    let s = sale_for_gain(cap.0);
                    out.push(self.choice(
                        year, h, i, &base, "both",
                        format!("Convert {} and sell {} of {}", fill.usd(), s.proceeds.usd(), f.symbol),
                        format!(
                            "Fills the {}% bracket with a conversion, then sells {} up to the next Medicare tier. Conversions and gains share the same room: the conversion pushes the gains out of the 0% band, so this costs more per dollar than either move alone.{basis_note}",
                            room.bracket_percent, f.symbol
                        ),
                        fill, Some(s),
                    ));
                }
            }
        }
        out
    }

    /// Sells `focus` down to `target` over the plan's years, each year as
    /// much as fits under the next IRMAA tier (less the margin). Prices are
    /// held at today's.
    pub fn selling_schedule(
        &self,
        years: &[PlanYear],
        focus: &Holding,
        target: Cents,
    ) -> Vec<ScheduleYear> {
        let mut out = Vec::new();
        let basis = focus.basis.unwrap_or(Cents::ZERO).0.clamp(0, focus.value.0);
        let gain_share = if focus.value.0 > 0 {
            (focus.value.0 - basis) as f64 / focus.value.0 as f64
        } else {
            0.0
        };
        let mut held = focus.value.0;
        for y in years {
            if held <= target.0 {
                break;
            }
            let room = self.headroom_indexed(y.year, &y.household, &y.income, y.index);
            let Some(cap) = room
                .gains_to_next_irmaa
                .map(|c| (c.0 - IRMAA_MARGIN.0).max(0))
            else {
                continue;
            };
            let wanted = if gain_share <= 0.0 {
                held
            } else {
                (cap as f64 / gain_share).round() as i64
            };
            let proceeds = wanted.min(held - target.0).max(0);
            let gain = (proceeds as f64 * gain_share).round() as i64;
            let before = self.total(y.year, &y.household, &y.income, 0, 0, y.index);
            let after = self.total(y.year, &y.household, &y.income, 0, gain, y.index);
            held -= proceeds;
            out.push(ScheduleYear {
                year: y.year,
                proceeds: Cents(proceeds),
                gain: Cents(gain),
                added_tax: Cents(after - before),
                remaining: Cents(held),
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn couple() -> Household {
        Household {
            joint: true,
            ages: vec![72, 71],
            birth_years: vec![1954, 1955],
            state: Some("VA".into()),
            state_tax_override_bps: None,
        }
    }

    fn retired() -> Income {
        // Two Social Security benefits, two pensions and a small payout.
        Income {
            social_security: Cents(6_000_000),
            ordinary: Cents(4_000_000),
            qualified_dividends: Cents(1_500_000),
            capital_gains: Cents::ZERO,
        }
    }

    #[test]
    fn irmaa_tiers_charge_the_expected_premium_on_each_side_of_every_edge() {
        let e = Engine::new().unwrap();
        let monthly = [0, 9_570, 24_040, 38_500, 52_960, 57_800];
        for (joint, thresholds) in [
            (false, [109_000, 137_000, 171_000, 205_000, 500_000]),
            (true, [218_000, 274_000, 342_000, 410_000, 750_000]),
        ] {
            // Only the 63-year-old will be on Medicare two years from now.
            let h = Household {
                joint,
                ages: if joint { vec![62, 63] } else { vec![63] },
                birth_years: vec![],
                state: None,
                state_tax_override_bps: None,
            };
            for (lower, dollars) in thresholds.into_iter().enumerate() {
                let top = lower == thresholds.len() - 1;
                let edge = dollars * 100;
                for (offset, tier) in [(-1, lower), (0, lower + usize::from(top)), (1, lower + 1)] {
                    let income = Income {
                        ordinary: Cents(edge + offset),
                        ..Income::default()
                    };
                    let result = e.evaluate(2026, &h, &income, Cents::ZERO, Cents::ZERO);
                    assert_eq!(
                        (result.irmaa_tier, result.irmaa_yearly),
                        (tier, Cents(monthly[tier] * 12)),
                        "joint={joint}, dollars={dollars}, offset={offset}"
                    );
                }
                for (gap, expected_room) in [
                    (101, Some(Cents(100))),
                    (100, Some(if top { Cents::ZERO } else { Cents(100) })),
                    (0, (!top).then_some(Cents::ZERO)),
                ] {
                    let income = Income {
                        ordinary: Cents(edge - gap),
                        ..Income::default()
                    };
                    let room = e.headroom(2026, &h, &income);
                    assert_eq!(
                        (room.conversion_to_next_irmaa, room.gains_to_next_irmaa),
                        (expected_room, expected_room),
                        "joint={joint}, dollars={dollars}, gap={gap}"
                    );
                }
            }
        }
    }

    #[test]
    fn extra_conversions_and_gains_never_reduce_household_tax() {
        let e = Engine::new().unwrap();
        let h = couple();
        let mut draw = crate::retirement::tests::draw_below(2028);
        for _ in 0..256 {
            let income = Income {
                ordinary: Cents(draw(80_000_000)),
                social_security: Cents(draw(8_000_000)),
                qualified_dividends: Cents(draw(4_000_000)),
                capital_gains: Cents(draw(8_000_000) - 4_000_000),
            };
            let base = e.evaluate(2026, &h, &income, Cents::ZERO, Cents::ZERO);
            let step = Cents(1 + draw(200_000));
            for (conversion, gains) in [(step, Cents::ZERO), (Cents::ZERO, step)] {
                let higher = e.evaluate(2026, &h, &income, conversion, gains);
                assert!(
                    higher.federal_tax >= base.federal_tax && higher.state_tax >= base.state_tax,
                    "{income:?}, conversion={conversion}, gains={gains}"
                );
                assert!(higher.irmaa_tier >= base.irmaa_tier);
                assert_eq!(higher.total_tax, higher.federal_tax + higher.state_tax);
            }
        }
    }

    #[test]
    fn a_net_loss_does_not_offset_dividends() {
        let e = Engine::new().unwrap();
        let h = Household {
            joint: true,
            ages: vec![72, 71],
            birth_years: vec![],
            state: None,
            state_tax_override_bps: None,
        };
        let dividends = Income {
            ordinary: Cents(8_000_000),
            qualified_dividends: Cents(2_000_000),
            ..Income::default()
        };
        let with_loss = Income {
            capital_gains: Cents(-2_000_000),
            ..dividends
        };
        let a = e.evaluate(2026, &h, &dividends, Cents::ZERO, Cents::ZERO);
        let b = e.evaluate(2026, &h, &with_loss, Cents::ZERO, Cents::ZERO);
        // Only $3,000 of the $20,000 loss counts this year.
        assert_eq!(a.agi.0 - b.agi.0, 300_000);
        // A later gain uses up the loss first.
        let c = e.evaluate(2026, &h, &with_loss, Cents::ZERO, Cents(2_000_000));
        assert_eq!(c.agi, a.agi);
    }

    #[test]
    fn nothing_extra_costs_nothing_extra() {
        let e = Engine::new().unwrap();
        let c = e.choices(2026, &couple(), &retired(), None, Cents::ZERO);
        assert_eq!(c[0].key, "nothing");
        assert_eq!(c[0].added_tax, Cents::ZERO);
        assert!(c[0].outcome.total_tax.0 > 0);
    }

    #[test]
    fn filling_the_bracket_stays_in_it_and_one_more_dollar_does_not() {
        let e = Engine::new().unwrap();
        let (h, i) = (couple(), retired());
        let room = e.headroom(2026, &h, &i);
        assert!(room.conversion_to_bracket_top.0 > 0);
        let at = e
            .run(2026, &h, &i, room.conversion_to_bracket_top.0, 0, 1.0)
            .0;
        let past = e
            .run(2026, &h, &i, room.conversion_to_bracket_top.0 + 100, 0, 1.0)
            .0;
        assert_eq!(
            e.bracket_index(&h, at.ordinary_taxable, 1.0),
            e.bracket_index(&h, e.run(2026, &h, &i, 0, 0, 1.0).0.ordinary_taxable, 1.0)
        );
        assert_ne!(
            e.bracket_index(&h, past.ordinary_taxable, 1.0),
            e.bracket_index(&h, at.ordinary_taxable, 1.0)
        );
    }

    #[test]
    fn irmaa_room_lands_on_the_tier_edge() {
        let e = Engine::new().unwrap();
        let (h, i) = (couple(), retired());
        let room = e.headroom(2026, &h, &i);
        let c = room.conversion_to_next_irmaa.unwrap();
        assert_eq!(e.evaluate(2026, &h, &i, c, Cents::ZERO).irmaa_tier, 0);
        assert_eq!(
            e.evaluate(2026, &h, &i, Cents(c.0 + 100), Cents::ZERO)
                .irmaa_tier,
            1
        );
        assert!(
            e.evaluate(2026, &h, &i, Cents(c.0 + 100), Cents::ZERO)
                .irmaa_yearly
                .0
                > 0
        );
    }

    #[test]
    fn gains_in_the_zero_band_add_no_federal_tax_on_the_gain_without_social_security() {
        let e = Engine::new().unwrap();
        let h = Household {
            joint: true,
            ages: vec![72, 71],
            birth_years: vec![],
            state: None,
            state_tax_override_bps: None,
        };
        let i = Income {
            ordinary: Cents(4_000_000),
            ..Income::default()
        };
        let room = e.headroom(2026, &h, &i);
        assert!(room.gains_at_zero.0 > 0);
        let base = e.evaluate(2026, &h, &i, Cents::ZERO, Cents::ZERO);
        let with = e.evaluate(2026, &h, &i, Cents::ZERO, room.gains_at_zero);
        assert_eq!(with.federal_tax, base.federal_tax);
        let past = e.evaluate(
            2026,
            &h,
            &i,
            Cents::ZERO,
            Cents(room.gains_at_zero.0 + 100_000),
        );
        assert!(past.federal_tax.0 > base.federal_tax.0);
    }

    #[test]
    fn a_zero_basis_holding_offers_sales_that_shrink_it() {
        let e = Engine::new().unwrap();
        let acme = Holding {
            account: "Computershare".into(),
            symbol: "ACME".into(),
            value: Cents(60_000_000),
            basis: None,
        };
        let c = e.choices(2026, &couple(), &retired(), Some(&acme), Cents(20_000_000));
        let keys: Vec<&str> = c.iter().map(|c| c.key.as_str()).collect();
        assert!(keys.contains(&"sell_to_target"), "{keys:?}");
        assert!(keys.contains(&"sell_to_irmaa"), "{keys:?}");
        let target = c.iter().find(|c| c.key == "sell_to_target").unwrap();
        let sale = target.sale.as_ref().unwrap();
        assert_eq!(sale.proceeds, Cents(40_000_000));
        assert_eq!(sale.gain, sale.proceeds);
        assert!(target.added_irmaa.0 > 0);
        let to_irmaa = c.iter().find(|c| c.key == "sell_to_irmaa").unwrap();
        assert_eq!(to_irmaa.added_irmaa, Cents::ZERO);
        assert!(to_irmaa.explanation.contains("No cost basis"));
    }

    #[test]
    fn the_combined_move_stays_under_the_tier() {
        let e = Engine::new().unwrap();
        let acme = Holding {
            account: "Computershare".into(),
            symbol: "ACME".into(),
            value: Cents(60_000_000),
            basis: Some(Cents(1_000_000)),
        };
        let c = e.choices(2026, &couple(), &retired(), Some(&acme), Cents(20_000_000));
        let both = c
            .iter()
            .find(|c| c.key == "both")
            .expect("a combined option");
        assert!(both.conversion.0 > 0);
        assert_eq!(both.outcome.irmaa_tier, 0);
    }

    #[test]
    fn a_schedule_sells_down_to_the_target_over_years() {
        let e = Engine::new().unwrap();
        let acme = Holding {
            account: "Computershare".into(),
            symbol: "ACME".into(),
            value: Cents(60_000_000),
            basis: None,
        };
        let years: Vec<PlanYear> = (2026..2040)
            .map(|year| PlanYear {
                year,
                household: couple(),
                income: retired(),
                index: 1.025f64.powi(year - 2026),
            })
            .collect();
        let s = e.selling_schedule(&years, &acme, Cents(20_000_000));
        assert!(s.len() > 1);
        assert!(s.windows(2).all(|w| w[1].remaining <= w[0].remaining));
        assert!(s.iter().all(|y| y.remaining.0 >= 20_000_000));
        assert!(s.iter().all(|y| y.added_tax.0 >= 0));
    }
}

/// The required minimum distribution for `year` from an account owned by
/// someone born in `birth_year`, from its balance at the end of the year
/// before; zero before RMD age.
pub fn rmd_required(birth_year: i32, year: i32, prior_year_end: Cents) -> Result<Cents> {
    let age = year - birth_year;
    if age < crate::retirement::rmd_age(birth_year) || prior_year_end.0 <= 0 {
        return Ok(Cents::ZERO);
    }
    let rules = crate::rmd::rules().map_err(str::to_owned)?;
    let tenths = rules
        .uniform_lifetime_tenths
        .get(&age.min(120).to_string())
        .copied()
        .ok_or_else(|| format!("No RMD divisor for age {age}."))?;
    Ok(crate::rmd::distribution(prior_year_end, tenths))
}

#[cfg(test)]
mod rmd_tests {
    use super::*;

    #[test]
    fn first_rmd_year_depends_on_the_birth_year_cutoffs() {
        // Each balance equals the first applicable divisor in dollars, for a $1 RMD.
        for (born, first_year, balance) in [
            (1950, 2022, 2740),
            (1951, 2024, 2650),
            (1959, 2032, 2650),
            (1960, 2035, 2460),
        ] {
            assert_eq!(
                rmd_required(born, first_year - 1, Cents(balance)).unwrap(),
                Cents::ZERO
            );
            assert_eq!(
                rmd_required(born, first_year, Cents(balance)).unwrap(),
                Cents(100)
            );
        }
    }

    #[test]
    fn rmd_uses_the_final_divisor_past_age_120_and_rounds_up_to_a_cent() {
        // The final divisor is 2.0.
        for year in [2070, 2071] {
            for (balance, due) in [(-1, 0), (0, 0), (1, 1), (4, 2), (5, 3)] {
                assert_eq!(
                    rmd_required(1950, year, Cents(balance)).unwrap(),
                    Cents(due)
                );
            }
        }
    }

    #[test]
    fn each_birth_cohort_starts_in_its_first_eligible_year() {
        for (birth, first_age, divisor_tenths) in [
            (1950, 72, 274),
            (1951, 73, 265),
            (1959, 73, 265),
            (1960, 75, 246),
        ] {
            let year = birth + first_age;
            let due = |year, balance| rmd_required(birth, year, Cents(balance)).unwrap();
            assert_eq!(due(year - 1, divisor_tenths), Cents::ZERO, "born {birth}");
            assert_eq!(due(year, divisor_tenths), Cents(10), "born {birth}");
            assert_eq!(due(year, divisor_tenths + 1), Cents(11), "born {birth}");
            assert_eq!(due(year, 0), Cents::ZERO);
            assert_eq!(due(year, -1), Cents::ZERO);
        }
    }

    #[test]
    fn the_terminal_divisor_applies_at_and_after_120_for_the_full_cents_range() {
        for age in [120, 121, 130] {
            assert_eq!(
                rmd_required(1950, 1950 + age, Cents(i64::MAX)).unwrap(),
                Cents(i64::MAX / 2 + 1),
                "age {age}"
            );
        }
    }

    #[test]
    fn rmds_start_at_73_for_people_born_in_the_1950s() {
        assert_eq!(
            rmd_required(1954, 2026, Cents(10_000_000)).unwrap(),
            Cents::ZERO
        );
        // Age 73: the divisor is 26.5.
        assert_eq!(
            rmd_required(1953, 2026, Cents(10_000_000)).unwrap(),
            Cents(377_359)
        );
    }
}
