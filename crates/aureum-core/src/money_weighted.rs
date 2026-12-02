use crate::{
    MoneyOutput, money_from_cents,
    performance::{self, Context, Valued},
    reports::ordinal,
};
use serde::Serialize;
use std::collections::BTreeMap;
type Result<T> = std::result::Result<T, &'static str>;
#[derive(Serialize)]
pub struct DatedFlow {
    pub date: String,
    pub day: u32,
    pub source: String,
    pub value: MoneyOutput,
}
#[derive(Serialize)]
pub struct Estimate {
    pub annual_rate: String,
    pub annual_percent: String,
    pub normalized_residual: String,
    pub iterations: u32,
}
#[derive(Serialize)]
pub struct Report {
    pub start: String,
    pub end: String,
    pub days: u32,
    pub account_ids: Vec<String>,
    pub note: String,
    pub status: &'static str,
    pub gaps: Vec<String>,
    pub opening: Option<Valued>,
    pub closing: Option<Valued>,
    pub flows: Vec<DatedFlow>,
    pub estimate: Option<Estimate>,
}

fn solve(terms: &[(u32, i128)], steps: u32) -> Result<Estimate> {
    let max = terms
        .iter()
        .map(|(_, n)| n.abs())
        .max()
        .ok_or("ambiguous_roots")?;
    if max == 0 {
        return Err("ambiguous_roots");
    }
    let sign_changes = terms
        .iter()
        .filter(|(_, n)| *n != 0)
        .map(|(_, n)| n.signum())
        .collect::<Vec<_>>()
        .windows(2)
        .filter(|p| p[0] != p[1])
        .count();
    if sign_changes == 0 {
        return Err("no_root");
    }
    // Daily-discount polynomial sign variation bounds positive roots; do not claim uniqueness from sampling.
    if sign_changes > 1 {
        return Err("ambiguous_roots");
    }
    let mut coefficients = Vec::new();
    for &(day, n) in terms {
        if n == 0 {
            continue;
        }
        let scaled = n
            .abs()
            .checked_mul(1_000_000_000_000_000)
            .ok_or("nonconvergence")?;
        let q = (scaled + max / 2) / max;
        if q == 0 {
            return Err("nonconvergence");
        }
        // Only bounded dimensionless coefficients enter floating-point rate arithmetic.
        coefficients.push((
            f64::from(day) / 365.0,
            if n < 0 { -1.0 } else { 1.0 },
            (q as f64 / 1e15).ln(),
        ));
    }
    let value = |growth: f64| {
        let largest = coefficients
            .iter()
            .map(|(t, _, log)| log - t * growth)
            .fold(f64::NEG_INFINITY, f64::max);
        let (mut sum, mut correction, mut magnitude) = (0.0, 0.0, 0.0);
        for (t, sign, log) in &coefficients {
            let weight = (log - t * growth - largest).exp();
            magnitude += weight;
            let next = sign * weight - correction;
            let total = sum + next;
            correction = (total - sum) - next;
            sum = total;
        }
        sum / magnitude
    };
    let (mut lo, mut hi) = ((-0.999999_f64).ln_1p(), 1000_f64.ln_1p());
    let mut left = value(lo);
    let right = value(hi);
    if !left.is_finite() || !right.is_finite() {
        return Err("nonconvergence");
    }
    if left.signum() == right.signum() && left != 0.0 && right != 0.0 {
        return Err("no_root_in_domain");
    }
    for iteration in 1..=steps {
        let mid = (lo + hi) / 2.0;
        let residual = value(mid);
        if !residual.is_finite() {
            return Err("nonconvergence");
        }
        if hi - lo <= 1e-12 && residual.abs() <= 1e-10 {
            let rate = mid.exp_m1();
            let displayed_rate = if rate.abs() < 5e-13 { 0.0 } else { rate };
            let displayed_percent = if rate.abs() < 5e-9 { 0.0 } else { rate * 100.0 };
            return Ok(Estimate {
                annual_rate: format!("{displayed_rate:.12}"),
                annual_percent: format!("{displayed_percent:.6}"),
                normalized_residual: format!("{:.3e}", residual.abs()),
                iterations: iteration,
            });
        }
        if left == 0.0 {
            hi = lo;
        } else if right == 0.0 {
            lo = hi;
        } else if left.signum() != residual.signum() || residual == 0.0 {
            hi = mid;
        } else {
            lo = mid;
            left = residual;
        }
    }
    Err("nonconvergence")
}
pub fn calculate(c: Context) -> Result<Report> {
    let activity = performance::reviewed_activity(&c)?;
    let e = &c.evidence;
    let days = u32::try_from(ordinal(&e.end)? - ordinal(&e.start)? + 1)
        .map_err(|_| "INVALID_INVESTMENT_INTERVAL")?;
    let opening = performance::valued(&e.opening)?;
    let closing = performance::valued(&e.closing)?;
    let mut gaps = activity.gaps;
    let mut flows = Vec::new();
    let valid = opening
        .as_ref()
        .zip(closing.as_ref())
        .is_some_and(|(a, b)| {
            a.value.cents.parse::<i128>().is_ok_and(|n| n > 0)
                && b.value.cents.parse::<i128>().is_ok_and(|n| n >= 0)
        });
    if let Some(v) = &opening {
        let n = v
            .value
            .cents
            .parse::<i128>()
            .map_err(|_| "INVALID_USD_AMOUNT")?;
        flows.push(DatedFlow {
            date: format!("{} opening", e.start),
            day: 0,
            source: v.source.clone(),
            value: money_from_cents(-n),
        });
    }
    let mut events = activity
        .lines
        .iter()
        .filter(|l| l.external_flow.as_ref().is_some_and(|v| v.cents != "0"))
        .collect::<Vec<_>>();
    events.sort_by(|a, b| {
        (&a.as_of, &a.receipt_id, &a.event_id).cmp(&(&b.as_of, &b.receipt_id, &b.event_id))
    });
    if events.len() > 100 {
        return Err("PERFORMANCE_FLOW_LIMIT");
    }
    for l in events {
        let n = l
            .external_flow
            .as_ref()
            .ok_or("INVALID_INVESTMENT_CASH")?
            .cents
            .parse::<i128>()
            .map_err(|_| "INVALID_INVESTMENT_CASH")?;
        flows.push(DatedFlow {
            date: l.as_of.clone(),
            day: (ordinal(&l.as_of)? - ordinal(&e.start)? + 1) as u32,
            source: format!(
                "Retained event {}/{} · account {}",
                l.receipt_id, l.event_id, l.account_id
            ),
            value: money_from_cents(-n),
        });
    }
    if let Some(v) = &closing {
        flows.push(DatedFlow {
            date: format!("{} closing", e.end),
            day: days,
            source: v.source.clone(),
            value: v.value.clone(),
        });
    }
    let mut grouped = BTreeMap::<u32, i128>::new();
    for f in &flows {
        let n = f
            .value
            .cents
            .parse::<i128>()
            .map_err(|_| "INVALID_USD_AMOUNT")?;
        let total = grouped.entry(f.day).or_default();
        *total = total.checked_add(n).ok_or("PERFORMANCE_RANGE")?;
    }
    let terms = grouped
        .into_iter()
        .filter(|(_, n)| *n != 0)
        .collect::<Vec<_>>();
    let (status, estimate) = if !gaps.is_empty() {
        ("coverage_unavailable", None)
    } else if !valid {
        gaps.push("Opening must be supplied and positive; terminal valuation must be supplied and nonnegative".into());
        ("invalid_valuation", None)
    } else {
        match solve(&terms, 128) {
            Ok(v) => ("available", Some(v)),
            Err(status) => {
                gaps.push(match status{"ambiguous_roots"=>"Dated cash has multiple sign changes or no unique rate: potentially multiple roots; no single MWR is selected","no_root"=>"No finite real root: investor cash has no sign change","no_root_in_domain"=>"No root within the supported annual-rate domain [-0.999999, 1000]",_=>"Numerical normalization or bisection did not meet both residual and rate-width tolerances"}.into());
                (status, None)
            }
        }
    };
    Ok(Report {
        start: e.start.clone(),
        end: e.end.clone(),
        days,
        account_ids: e.account_ids.clone(),
        note: e.note.clone(),
        status,
        gaps,
        opening,
        closing,
        flows,
        estimate,
    })
}
#[cfg(test)]
mod tests {
    use super::solve;
    use crate::{
        Cents,
        returns::{Series, time_weighted},
        test_support::rng,
    };

    #[test]
    fn exhausted_solver_budget_returns_explicit_nonconvergence() {
        assert!(matches!(
            super::solve(&[(0, -100000), (365, 120000)], 0),
            Err("nonconvergence")
        ));
    }

    #[test]
    fn constant_growth_mwr_compounds_to_twr_with_midpoint_cash_flows() {
        for seed in 1..=96 {
            let mut draw = rng(seed);
            let (dates, days_per_step) = if seed % 2 == 0 {
                (["2026-01-01", "2026-04-01", "2026-06-30"], 90)
            } else {
                (["2024-12-31", "2025-12-31", "2026-12-31"], 365)
            };
            let years_per_step = f64::from(days_per_step) / 365.0;
            let opening = (1 + draw(1_000)) * 10_000;
            let factor_percent = 60 + draw(81);
            let before_flow = opening / 100 * factor_percent;
            // Multiples of 100 keep both periods' closing values exact to the cent.
            let amount = 100 * (1 + draw(before_flow / 200));
            for flow in [-amount, 0, amount] {
                let middle = before_flow + flow;
                let closing = middle / 100 * factor_percent;
                let terms = [
                    (0, -i128::from(opening)),
                    (days_per_step, -i128::from(flow)),
                    (2 * days_per_step, i128::from(closing)),
                ];
                let estimate = solve(&terms, 128).unwrap();
                let annual: f64 = estimate.annual_rate.parse().unwrap();
                let expected_annual_factor =
                    (factor_percent as f64 / 100.0).powf(1.0 / years_per_step);
                // The solver bounds the log-rate bracket to 1e-12 and prints 12 decimal places.
                assert!(
                    (1.0 + annual - expected_annual_factor).abs()
                        <= (1.0 + expected_annual_factor) * 1e-12,
                    "seed {seed}, flow {flow}, annual {annual}"
                );

                let series = Series {
                    values: dates
                        .into_iter()
                        .zip([opening, middle, closing])
                        .map(|(d, v)| (d.into(), Cents(v)))
                        .collect(),
                    flows: [(dates[1].into(), Cents(flow))].into(),
                };
                let twr = time_weighted(&[&series], dates[0], dates[2]).unwrap();
                // TWR is the growth factor over both periods, scaled by 10^12.
                assert_eq!(
                    twr,
                    i128::from(factor_percent).pow(2) * 100_000_000,
                    "seed {seed}, flow {flow}"
                );
                assert!(
                    ((1.0 + annual).powf(2.0 * years_per_step) - twr as f64 / 1e12).abs() < 4e-12,
                    "seed {seed}, flow {flow}"
                );
            }
        }
    }
}
