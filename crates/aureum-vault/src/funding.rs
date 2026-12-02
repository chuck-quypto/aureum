//! Paying for a big-ticket item: each place the money could come from and
//! what it adds to this year's tax.

use crate::{Result, Vault};
use aureum_core::{
    Cents,
    tax_year::{Engine, Holding},
};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FundingOption {
    pub key: String,
    pub title: String,
    pub source: String,
    /// Taken out of the source. For an IRA, enough more to pay its tax.
    pub draw: Cents,
    /// Gain realized for a sale, or income added for an IRA withdrawal.
    pub taxable: Cents,
    /// Federal and state tax added to this year.
    pub added_tax: Cents,
    /// Change in Medicare surcharges two years from now.
    pub added_irmaa: Cents,
    /// `added_tax + added_irmaa`.
    pub cost: Cents,
    /// `cost` as a share of the amount, in percent.
    pub cost_percent: f64,
    /// The source holds at least `draw`.
    pub enough: bool,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Funding {
    pub amount: Cents,
    pub year: i32,
    /// Checking and savings together.
    pub cash: Cents,
    /// Six months of everyday spending, kept in the bank.
    pub cushion: Cents,
    /// Cheapest first; options that can't cover the amount last.
    pub options: Vec<FundingOption>,
    pub recommended: Option<String>,
    pub recommendation: String,
    pub notes: Vec<String>,
}

fn percent(part: i64, whole: i64) -> f64 {
    if whole <= 0 {
        0.0
    } else {
        (part as f64 / whole as f64 * 1000.0).round() / 10.0
    }
}

/// Whole dollars with thousands separators, such as `$12,500`.
fn usd(c: Cents) -> String {
    let d = (c.0 as f64 / 100.0).round() as i64;
    let digits = d.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    format!("{}${out}", if d < 0 { "-" } else { "" })
}

/// The gain in selling `proceeds` of `h`, with no basis counted as all gain.
fn gain_of(h: &Holding, proceeds: i64) -> i64 {
    let value = h.value.0.max(1);
    let basis = h.basis.unwrap_or(Cents::ZERO).0.clamp(0, value);
    (proceeds as f64 * (value - basis) as f64 / value as f64).round() as i64
}

impl Vault {
    /// Where `amount` for a big-ticket item could come from this year, and
    /// what each choice adds to tax.
    pub fn big_ticket_funding(&self, amount: Cents) -> Result<Funding> {
        if amount.0 <= 0 {
            return crate::invalid("Enter what the purchase costs.");
        }
        let ty = self.tax_year()?;
        let (year, h, income) = (ty.year, &ty.household, &ty.income);
        let engine = Engine::new().map_err(crate::Error::Invalid)?;
        let base = engine.evaluate(year, h, income, Cents::ZERO, Cents::ZERO);
        let added = |ordinary: i64, gains: i64| {
            let o = engine.evaluate(year, h, income, Cents(ordinary), Cents(gains));
            (
                o.total_tax.0 - base.total_tax.0,
                o.irmaa_yearly.0 - base.irmaa_yearly.0,
            )
        };
        let option = |key: String,
                      title: String,
                      source: String,
                      draw: i64,
                      taxable: i64,
                      (tax, irmaa): (i64, i64),
                      held: i64,
                      note: String| FundingOption {
            key,
            title,
            source,
            draw: Cents(draw),
            taxable: Cents(taxable),
            added_tax: Cents(tax),
            added_irmaa: Cents(irmaa),
            cost: Cents(tax + irmaa),
            cost_percent: percent(tax + irmaa, amount.0),
            enough: held >= draw,
            note,
        };

        let accounts = self.accounts()?;
        let live = || accounts.iter().filter(|a| !a.archived);
        let cash: i64 = live()
            .filter(|a| a.kind == "checking" || a.kind == "savings")
            .filter_map(|a| a.balance.map(|b| b.0))
            .sum();
        let today = crate::today();
        let to = &today[..7];
        let year_spend = self
            .tier_report(
                &crate::next_month(&format!("{}-{}", year - 1, &to[5..])),
                to,
            )?
            .total
            .everyday
            .0;
        let cushion = (year_spend / 2).max(0);
        let mut notes = Vec::new();
        let mut options = Vec::new();

        let spare = (cash - cushion).max(0);
        options.push(option(
            "cash".into(),
            "Cash in the bank".into(),
            "Checking and savings".into(),
            amount.0,
            0,
            (0, 0),
            spare,
            format!(
                "No tax. Keeps a cushion of {} (six months of everyday spending); {} is above that.",
                usd(Cents(cushion)),
                usd(Cents(spare))
            ),
        ));

        let focus = ty.focus.as_ref();
        for hold in &ty.taxable {
            let gain = gain_of(hold, amount.0.min(hold.value.0).max(0));
            let gain_full = if hold.value.0 >= amount.0 {
                gain
            } else {
                gain_of(hold, amount.0)
            };
            let mut note = match hold.basis {
                None => "No cost basis recorded, so it is all counted as gain.".to_owned(),
                Some(_) if gain_full <= 0 => "No gain to tax.".to_owned(),
                Some(_) => format!(
                    "{}% of what you sell is gain.",
                    percent(gain_full, amount.0).round()
                ),
            };
            if let Some(f) = focus
                && f.symbol == hold.symbol
                && f.value.0 > f.target_value.0
            {
                note.push_str(&format!(
                    " It also brings {} toward your {}% target.",
                    f.symbol, f.target_percent
                ));
            }
            options.push(option(
                format!("sell:{}", hold.symbol),
                format!("Sell {}", hold.symbol),
                hold.account.clone(),
                amount.0,
                gain_full.max(0),
                added(0, gain_full),
                hold.value.0,
                note,
            ));
        }

        let traditional: i64 = live()
            .filter(|a| a.tax_treatment == "traditional")
            .filter_map(|a| a.balance.map(|b| b.0))
            .sum();
        if traditional > 0 {
            // Withdraw enough that what is left after its tax pays for it.
            let (mut lo, mut hi) = (amount.0, amount.0 * 3);
            while hi - lo > 100 {
                let mid = (lo + hi) / 2;
                if mid - added(mid, 0).0 >= amount.0 {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            let names: Vec<&str> = live()
                .filter(|a| a.tax_treatment == "traditional" && a.balance.is_some_and(|b| b.0 > 0))
                .map(|a| a.name.as_str())
                .collect();
            options.push(option(
                "ira".into(),
                "Withdraw from a traditional IRA or 401(k)".into(),
                names.join(", "),
                hi,
                hi,
                added(hi, 0),
                traditional,
                "All of it is ordinary income; the withdrawal is grossed up to cover its own tax."
                    .into(),
            ));
        }

        options.sort_by_key(|o| (!o.enough, o.cost.0, o.key != "cash"));
        let pick = options.iter().find(|o| o.enough);
        let recommendation = match pick {
            None => {
                "No single source holds enough. Combine two, starting with the cheapest.".into()
            }
            Some(o) if o.key == "cash" => format!(
                "Pay from the bank: it costs no tax and still leaves your cushion. The cheapest investment to sell instead is {}.",
                options.iter().find(|x| x.key != "cash" && x.enough).map_or(
                    "none".into(),
                    |x| format!(
                        "{} at {} in tax",
                        x.title.trim_start_matches("Sell "),
                        usd(x.cost)
                    )
                )
            ),
            Some(o) => format!(
                "{}: it adds {} in tax and surcharges, the least of the choices that cover it.",
                o.title,
                usd(o.cost)
            ),
        };
        if ty.taxable.iter().any(|x| x.basis.is_none()) {
            notes.push("Some holdings have no cost basis, so their sale is counted as all gain. Enter basis on the Investments page.".into());
        }
        notes.push("Taxes are added to this year's other income from the 2026 options tab. Planning estimates, not tax advice.".into());
        Ok(Funding {
            amount,
            year,
            cash: Cents(cash),
            cushion: Cents(cushion),
            recommended: pick.map(|o| o.key.clone()),
            recommendation,
            options,
            notes,
        })
    }
}
