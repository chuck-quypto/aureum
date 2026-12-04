//! Versioned check-in snapshots and a comparison of their aggregate metrics.

use super::{
    Cockpit, Status, WhatIf,
    checkin::{markdown_text, usd},
    project,
};
use crate::{
    Cents,
    accounts::validate_date,
    retirement::{Bucket, Plan, Result},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

const SCHEMA: &str = "aureum-checkin-snapshot/1";
const MAX_PLAN_NAME_CHARS: usize = 200;
const MAX_WITHDRAWAL_BPS: i32 = 100_000;
const MAX_EFFECTIVE_TAX_BPS: i32 = 10_000;
const AMOUNT_ERROR: &str = "A check-in snapshot change is too large to compare.";

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CheckInSnapshot {
    pub schema: String,
    pub generated_date: String,
    pub plan_name: String,
    pub upcoming_year: i32,
    pub total_portfolio_cents: Cents,
    pub taxable_cents: Cents,
    pub pretax_cents: Cents,
    pub roth_cents: Cents,
    pub cash_cents: Cents,
    pub annual_spending_cents: Cents,
    pub withdrawal_rate_bps: Option<i32>,
    pub effective_tax_rate_bps: Option<i32>,
    pub roth_headroom_cents: Option<Cents>,
    pub irmaa_headroom_cents: Option<Cents>,
    pub guardrail_statuses: Vec<SnapshotGuardrail>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotGuardrail {
    pub id: String,
    pub label: String,
    pub status: Status,
}

impl CheckInSnapshot {
    pub(super) fn from_cockpit(
        plan: &Plan,
        balances: &BTreeMap<i64, Cents>,
        generated_date: &str,
        report: &Cockpit,
    ) -> Result<Self> {
        let (mut taxable_cents, mut pretax_cents, mut roth_cents, mut cash_cents) =
            (Cents::ZERO, Cents::ZERO, Cents::ZERO, Cents::ZERO);
        for account in &plan.accounts {
            let bucket = match account.bucket {
                Bucket::Taxable => &mut taxable_cents,
                Bucket::Traditional | Bucket::Hsa => &mut pretax_cents,
                Bucket::Roth => &mut roth_cents,
                Bucket::Cash => &mut cash_cents,
            };
            *bucket = bucket
                .checked_add(account.opening_balance(balances))
                .ok_or(AMOUNT_ERROR)?;
        }
        let total_portfolio_cents = [taxable_cents, pretax_cents, roth_cents, cash_cents]
            .into_iter()
            .try_fold(Cents::ZERO, Cents::checked_add)
            .ok_or(AMOUNT_ERROR)?;
        let name = plan.name.trim();
        let plan_name = if name.is_empty() {
            "Untitled plan".into()
        } else {
            name.chars().take(MAX_PLAN_NAME_CHARS).collect()
        };
        let tax = &report.tax_window;
        let snapshot = Self {
            schema: SCHEMA.into(),
            generated_date: generated_date.into(),
            plan_name,
            upcoming_year: report.paycheck.upcoming_year,
            total_portfolio_cents,
            taxable_cents,
            pretax_cents,
            roth_cents,
            cash_cents,
            annual_spending_cents: report
                .paycheck
                .lines
                .iter()
                .find(|line| line.id == "target")
                .expect("paycheck includes a spending target")
                .annual,
            withdrawal_rate_bps: rate_bps(report.withdrawal_rate_percent, MAX_WITHDRAWAL_BPS),
            effective_tax_rate_bps: rate_bps(
                report.effective_tax_rate_percent,
                MAX_EFFECTIVE_TAX_BPS,
            ),
            roth_headroom_cents: Some(tax.roth_conversion_headroom),
            irmaa_headroom_cents: if tax.irmaa_applies {
                tax.irmaa_distance
            } else {
                None
            },
            guardrail_statuses: report
                .guardrails
                .iter()
                .map(|row| SnapshotGuardrail {
                    id: row.id.into(),
                    label: row.title.into(),
                    status: row.status,
                })
                .collect(),
        };
        snapshot.validate()?;
        Ok(snapshot)
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema != SCHEMA {
            return Err(format!("The check-in snapshot must use schema {SCHEMA}."));
        }
        validate_date(Some(&self.generated_date))
            .map_err(|_| "The check-in snapshot needs a valid YYYY-MM-DD date.")?;
        if self.plan_name.trim().is_empty() || self.plan_name.chars().count() > MAX_PLAN_NAME_CHARS
        {
            return Err("The check-in snapshot needs a plan name of 1 to 200 characters.".into());
        }
        if !(1900..=2200).contains(&self.upcoming_year) {
            return Err("The check-in snapshot year must be between 1900 and 2200.".into());
        }
        if [
            self.total_portfolio_cents,
            self.taxable_cents,
            self.pretax_cents,
            self.roth_cents,
            self.cash_cents,
            self.annual_spending_cents,
        ]
        .into_iter()
        .any(Cents::is_negative)
        {
            return Err(
                "The check-in snapshot portfolio, buckets and spending cannot be negative.".into(),
            );
        }
        if self
            .withdrawal_rate_bps
            .is_some_and(|rate| !(0..=MAX_WITHDRAWAL_BPS).contains(&rate))
        {
            return Err(
                "The check-in snapshot withdrawal rate is outside the supported range.".into(),
            );
        }
        if self
            .effective_tax_rate_bps
            .is_some_and(|rate| !(0..=MAX_EFFECTIVE_TAX_BPS).contains(&rate))
        {
            return Err(
                "The check-in snapshot effective tax rate is outside the supported range.".into(),
            );
        }
        if self.guardrail_statuses.len() > 32 {
            return Err("The check-in snapshot can include at most 32 guardrails.".into());
        }
        let mut ids = BTreeSet::new();
        for row in &self.guardrail_statuses {
            if row.id.trim().is_empty() || row.label.trim().is_empty() || !ids.insert(&row.id) {
                return Err(
                    "Check-in snapshot guardrails need unique IDs and non-empty labels.".into(),
                );
            }
        }
        Ok(())
    }
}

pub fn checkin_snapshot(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    upcoming_year: i32,
    generated_date: &str,
    overrides: Option<WhatIf>,
) -> Result<CheckInSnapshot> {
    let report = project(plan, balances, upcoming_year, overrides)?;
    CheckInSnapshot::from_cockpit(plan, balances, generated_date, &report)
}

fn rate_bps(percent: Option<f64>, max: i32) -> Option<i32> {
    let bps = (percent? * 100.0).round();
    // A near-empty portfolio can yield a rate beyond the snapshot's range.
    (0.0..=f64::from(max)).contains(&bps).then_some(bps as i32)
}

#[derive(Debug, Serialize)]
pub struct CheckInSnapshotDiff {
    pub prior_date: String,
    pub current_date: String,
    pub prior_plan_name: String,
    pub current_plan_name: String,
    pub portfolio_delta_cents: Cents,
    pub portfolio_delta_bps: Option<i32>,
    pub taxable_delta_cents: Cents,
    pub pretax_delta_cents: Cents,
    pub roth_delta_cents: Cents,
    pub cash_delta_cents: Cents,
    pub spending_delta_cents: Cents,
    pub withdrawal_rate_delta_bps: Option<i32>,
    pub effective_tax_rate_delta_bps: Option<i32>,
    pub roth_headroom_delta_cents: Option<Cents>,
    pub irmaa_headroom_delta_cents: Option<Cents>,
    pub guardrail_changes: Vec<GuardrailTransition>,
    pub markdown: String,
}

#[derive(Debug, Serialize)]
pub struct GuardrailTransition {
    pub id: String,
    pub label: String,
    pub prior_status: Option<Status>,
    pub current_status: Option<Status>,
    pub changed: bool,
}

pub fn checkin_snapshot_diff(
    prior: CheckInSnapshot,
    current: CheckInSnapshot,
) -> Result<CheckInSnapshotDiff> {
    prior.validate()?;
    current.validate()?;
    let cents_delta = |prior: Cents, current: Cents| current.checked_sub(prior).ok_or(AMOUNT_ERROR);
    let optional_cents_delta = |prior: Option<Cents>, current: Option<Cents>| {
        prior
            .zip(current)
            .map(|(p, c)| cents_delta(p, c))
            .transpose()
    };
    let bps_delta = |prior: Option<i32>, current: Option<i32>| {
        prior
            .zip(current)
            .map(|(p, c)| c.checked_sub(p).ok_or(AMOUNT_ERROR))
            .transpose()
    };
    let portfolio_delta_cents =
        cents_delta(prior.total_portfolio_cents, current.total_portfolio_cents)?;
    let portfolio_delta_bps = if prior.total_portfolio_cents == Cents::ZERO {
        None
    } else {
        let base = i128::from(prior.total_portfolio_cents.0);
        let scaled = i128::from(portfolio_delta_cents.0) * 10_000;
        // Round to the nearest basis point, with ties away from zero.
        Some(
            i32::try_from((scaled + scaled.signum() * (base / 2)) / base)
                .map_err(|_| AMOUNT_ERROR)?,
        )
    };
    let mut diff = CheckInSnapshotDiff {
        prior_date: prior.generated_date,
        current_date: current.generated_date,
        prior_plan_name: prior.plan_name,
        current_plan_name: current.plan_name,
        portfolio_delta_cents,
        portfolio_delta_bps,
        taxable_delta_cents: cents_delta(prior.taxable_cents, current.taxable_cents)?,
        pretax_delta_cents: cents_delta(prior.pretax_cents, current.pretax_cents)?,
        roth_delta_cents: cents_delta(prior.roth_cents, current.roth_cents)?,
        cash_delta_cents: cents_delta(prior.cash_cents, current.cash_cents)?,
        spending_delta_cents: cents_delta(
            prior.annual_spending_cents,
            current.annual_spending_cents,
        )?,
        withdrawal_rate_delta_bps: bps_delta(
            prior.withdrawal_rate_bps,
            current.withdrawal_rate_bps,
        )?,
        effective_tax_rate_delta_bps: bps_delta(
            prior.effective_tax_rate_bps,
            current.effective_tax_rate_bps,
        )?,
        roth_headroom_delta_cents: optional_cents_delta(
            prior.roth_headroom_cents,
            current.roth_headroom_cents,
        )?,
        irmaa_headroom_delta_cents: optional_cents_delta(
            prior.irmaa_headroom_cents,
            current.irmaa_headroom_cents,
        )?,
        guardrail_changes: guardrail_changes(
            &prior.guardrail_statuses,
            &current.guardrail_statuses,
        ),
        markdown: String::new(),
    };
    diff.markdown = diff.to_markdown();
    Ok(diff)
}

fn guardrail_changes(
    prior: &[SnapshotGuardrail],
    current: &[SnapshotGuardrail],
) -> Vec<GuardrailTransition> {
    let mut by_id: BTreeMap<_, _> = prior
        .iter()
        .map(|row| (row.id.as_str(), (Some(row), None)))
        .collect();
    for row in current {
        by_id.entry(row.id.as_str()).or_default().1 = Some(row);
    }
    by_id
        .into_values()
        .map(|(prior, current)| {
            let row = current
                .or(prior)
                .expect("guardrail is present in at least one snapshot");
            let prior_status = prior.map(|row| row.status);
            let current_status = current.map(|row| row.status);
            GuardrailTransition {
                id: row.id.clone(),
                label: row.label.clone(),
                prior_status,
                current_status,
                changed: prior_status != current_status,
            }
        })
        .collect()
}

impl CheckInSnapshotDiff {
    fn to_markdown(&self) -> String {
        let mut markdown = format!(
            "# What Changed Since Last Check-In\n\n{} ({}) → {} ({})\n\n\
             - Portfolio {} ({})\n\
             - Buckets · Taxable {} · Pre-Tax (includes HSA) {} · Roth {} · Cash {}\n\
             - Annual spending {}\n\
             - Withdrawal rate {} · Effective tax rate {}\n\
             - Roth headroom {} · IRMAA headroom {}\n",
            self.prior_date,
            markdown_text(&self.prior_plan_name),
            self.current_date,
            markdown_text(&self.current_plan_name),
            money_change(Some(self.portfolio_delta_cents)),
            rate_change(self.portfolio_delta_bps, "%"),
            money_change(Some(self.taxable_delta_cents)),
            money_change(Some(self.pretax_delta_cents)),
            money_change(Some(self.roth_delta_cents)),
            money_change(Some(self.cash_delta_cents)),
            money_change(Some(self.spending_delta_cents)),
            rate_change(self.withdrawal_rate_delta_bps, " pp"),
            rate_change(self.effective_tax_rate_delta_bps, " pp"),
            money_change(self.roth_headroom_delta_cents),
            money_change(self.irmaa_headroom_delta_cents),
        );
        let mut changes = self
            .guardrail_changes
            .iter()
            .filter(|row| row.changed)
            .peekable();
        if changes.peek().is_some() {
            markdown.push_str("\n## Guardrail changes\n\n");
            for row in changes {
                writeln!(
                    markdown,
                    "- {} · {} → {}",
                    markdown_text(&row.label),
                    status_label(row.prior_status),
                    status_label(row.current_status)
                )
                .unwrap();
            }
        } else {
            markdown.push_str("\nNo guardrail status changes.\n");
        }
        markdown
    }
}

fn money_change(amount: Option<Cents>) -> String {
    amount.map_or_else(
        || "N/A".into(),
        |amount| {
            let sign = if amount > Cents::ZERO { "+" } else { "" };
            format!("{sign}{}", usd(amount))
        },
    )
}

fn rate_change(bps: Option<i32>, unit: &str) -> String {
    bps.map_or_else(
        || "N/A".into(),
        |bps| {
            let sign = if bps > 0 { "+" } else { "" };
            format!("{sign}{:.2}{unit}", f64::from(bps) / 100.0)
        },
    )
}

fn status_label(status: Option<Status>) -> &'static str {
    match status {
        Some(Status::Ok) => "OK",
        Some(Status::Watch) => "Watch",
        Some(Status::Action) => "Action",
        None => "Not present",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        cockpit::{CheckInRequest, CheckInSnapshots, checkin_packet},
        retirement::{PlanAccount, tests::plan},
    };

    fn snapshot() -> CheckInSnapshot {
        CheckInSnapshot {
            schema: "aureum-checkin-snapshot/1".into(),
            generated_date: "2028-02-29".into(),
            plan_name: "Synthetic check-in".into(),
            upcoming_year: 2029,
            total_portfolio_cents: Cents(10_000),
            taxable_cents: Cents(4_000),
            pretax_cents: Cents(3_000),
            roth_cents: Cents(2_000),
            cash_cents: Cents(1_000),
            annual_spending_cents: Cents(800),
            withdrawal_rate_bps: Some(400),
            effective_tax_rate_bps: Some(1_200),
            roth_headroom_cents: Some(Cents(900)),
            irmaa_headroom_cents: Some(Cents(700)),
            guardrail_statuses: vec![
                guardrail("spending", "Spending rate", Status::Ok),
                guardrail("old", "Old guardrail", Status::Watch),
                guardrail("cash", "Cash reserve", Status::Ok),
            ],
        }
    }

    fn guardrail(id: &str, label: &str, status: Status) -> SnapshotGuardrail {
        SnapshotGuardrail {
            id: id.into(),
            label: label.into(),
            status,
        }
    }

    #[test]
    fn packet_exports_the_checkin_projection_and_opening_bucket_balances() {
        let mut plan = plan();
        plan.people.truncate(1);
        plan.people[0].birth_year = plan.first_year - 40;
        plan.name = "Synthetic check-in".into();
        plan.monthly_spending = Cents(100);
        let mut balances = BTreeMap::from([(99, Cents(500))]);
        for (account_id, bucket, balance) in [
            (1, Bucket::Cash, Cents(1_000)),
            (2, Bucket::Taxable, Cents(4_000)),
            (3, Bucket::Traditional, Cents(2_000)),
            (4, Bucket::Hsa, Cents(1_000)),
            (5, Bucket::Roth, Cents(2_000)),
            (6, Bucket::Taxable, Cents(-500)),
        ] {
            plan.accounts.push(PlanAccount {
                account_id,
                name: format!("Synthetic account {account_id}"),
                owner: plan.people[0].id.clone(),
                bucket,
                stocks_percent: 0.0,
                gain_percent: None,
                inherited: false,
            });
            balances.insert(account_id, balance);
        }
        let packet = checkin_packet(
            &plan,
            &balances,
            &BTreeMap::new(),
            plan.first_year,
            "2026-12-31",
            CheckInRequest {
                overrides: Some(WhatIf {
                    spending_delta_percent: 25.0,
                    ..Default::default()
                }),
                ..Default::default()
            },
            CheckInSnapshots::default(),
        )
        .unwrap();

        let snap = &packet.snapshot;
        assert_eq!(snap.schema, "aureum-checkin-snapshot/1");
        assert_eq!(snap.generated_date, "2026-12-31");
        assert_eq!(snap.generated_date, packet.generated_date);
        assert_eq!(snap.upcoming_year, plan.first_year);
        assert_eq!(snap.plan_name, "Synthetic check-in");
        assert_eq!(snap.total_portfolio_cents, Cents(10_000));
        assert_eq!(snap.taxable_cents, Cents(4_000));
        assert_eq!(snap.pretax_cents, Cents(3_000));
        assert_eq!(snap.roth_cents, Cents(2_000));
        assert_eq!(snap.cash_cents, Cents(1_000));
        assert_eq!(snap.annual_spending_cents, Cents(1_500));
        assert_eq!(snap.withdrawal_rate_bps, Some(1_500));
        assert_eq!(snap.effective_tax_rate_bps, None);
        assert!(snap.roth_headroom_cents.is_some());
        assert_eq!(snap.irmaa_headroom_cents, None);
        assert!(
            snap.guardrail_statuses
                .iter()
                .any(|row| row.id == "spending"
                    && row.label == "Spending rate"
                    && row.status == Status::Action)
        );
        assert!(
            !serde_json::to_string(snap)
                .unwrap()
                .contains("Synthetic account")
        );

        plan.name = "é".repeat(201);
        let tiny_portfolio = BTreeMap::from([(1, Cents(1))]);
        let snap =
            checkin_snapshot(&plan, &tiny_portfolio, plan.first_year, "2026-12-31", None).unwrap();
        assert_eq!(snap.plan_name, "é".repeat(200));
        assert_eq!(snap.total_portfolio_cents, Cents(1));
        assert_eq!(snap.withdrawal_rate_bps, None);
    }

    #[test]
    fn round_trip_reports_signed_deltas_and_guardrail_transitions() {
        let original = snapshot();
        let json = serde_json::to_string(&original).unwrap();
        assert!(json.contains(r#""total_portfolio_cents":"100.00""#));
        let prior: CheckInSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(prior, original);
        let current = CheckInSnapshot {
            generated_date: "2028-06-01".into(),
            plan_name: "Synthetic next check-in".into(),
            total_portfolio_cents: Cents(10_250),
            taxable_cents: Cents(4_500),
            pretax_cents: Cents(2_750),
            cash_cents: Cents(900),
            roth_cents: Cents(2_100),
            annual_spending_cents: Cents(775),
            withdrawal_rate_bps: Some(375),
            effective_tax_rate_bps: Some(1_250),
            roth_headroom_cents: Some(Cents(1_000)),
            irmaa_headroom_cents: Some(Cents(300)),
            guardrail_statuses: vec![
                guardrail("spending", "Spending rate", Status::Watch),
                guardrail("new", "New guardrail", Status::Action),
                guardrail("cash", "Cash reserve", Status::Ok),
            ],
            ..snapshot()
        };
        let diff = checkin_snapshot_diff(prior, current).unwrap();

        assert_eq!(diff.prior_date, "2028-02-29");
        assert_eq!(diff.current_date, "2028-06-01");
        assert_eq!(diff.prior_plan_name, "Synthetic check-in");
        assert_eq!(diff.current_plan_name, "Synthetic next check-in");
        assert_eq!(diff.portfolio_delta_cents, Cents(250));
        assert_eq!(diff.portfolio_delta_bps, Some(250));
        assert_eq!(diff.taxable_delta_cents, Cents(500));
        assert_eq!(diff.pretax_delta_cents, Cents(-250));
        assert_eq!(diff.roth_delta_cents, Cents(100));
        assert_eq!(diff.cash_delta_cents, Cents(-100));
        assert_eq!(diff.spending_delta_cents, Cents(-25));
        assert_eq!(diff.withdrawal_rate_delta_bps, Some(-25));
        assert_eq!(diff.effective_tax_rate_delta_bps, Some(50));
        assert_eq!(diff.roth_headroom_delta_cents, Some(Cents(100)));
        assert_eq!(diff.irmaa_headroom_delta_cents, Some(Cents(-400)));
        assert_eq!(
            diff.guardrail_changes
                .iter()
                .map(|row| (
                    row.id.as_str(),
                    row.prior_status,
                    row.current_status,
                    row.changed
                ))
                .collect::<Vec<_>>(),
            [
                ("cash", Some(Status::Ok), Some(Status::Ok), false),
                ("new", None, Some(Status::Action), true),
                ("old", Some(Status::Watch), None, true),
                ("spending", Some(Status::Ok), Some(Status::Watch), true),
            ]
        );
        assert!(
            diff.markdown
                .starts_with("# What Changed Since Last Check-In\n")
        );
        assert!(diff.markdown.contains("+$2.50 (+2.50%)"));
        assert!(diff.markdown.contains("Spending rate · OK → Watch"));
    }

    #[test]
    fn zero_prior_portfolio_and_missing_inputs_have_no_rate_or_headroom_delta() {
        let prior = CheckInSnapshot {
            total_portfolio_cents: Cents::ZERO,
            taxable_cents: Cents::ZERO,
            pretax_cents: Cents::ZERO,
            roth_cents: Cents::ZERO,
            cash_cents: Cents::ZERO,
            withdrawal_rate_bps: None,
            irmaa_headroom_cents: None,
            ..snapshot()
        };
        let current = CheckInSnapshot {
            effective_tax_rate_bps: None,
            roth_headroom_cents: None,
            ..snapshot()
        };
        let diff = checkin_snapshot_diff(prior, current).unwrap();
        assert_eq!(diff.portfolio_delta_cents, Cents(10_000));
        assert_eq!(diff.portfolio_delta_bps, None);
        assert_eq!(diff.withdrawal_rate_delta_bps, None);
        assert_eq!(diff.effective_tax_rate_delta_bps, None);
        assert_eq!(diff.irmaa_headroom_delta_cents, None);
        assert_eq!(diff.roth_headroom_delta_cents, None);
        assert!(diff.markdown.contains("No guardrail status changes."));
    }

    #[test]
    fn validates_both_snapshots_before_comparing() {
        type InvalidInput = (&'static str, fn(&mut CheckInSnapshot));
        let invalid: &[InvalidInput] = &[
            ("schema", |s| s.schema = "aureum-checkin-snapshot/2".into()),
            ("YYYY-MM-DD", |s| s.generated_date = "2027-02-29".into()),
            ("YYYY-MM-DD", |s| s.generated_date = "2028-2-29".into()),
            ("plan name", |s| s.plan_name = "   ".into()),
            ("plan name", |s| s.plan_name = "a".repeat(201)),
            ("year", |s| s.upcoming_year = 1899),
            ("year", |s| s.upcoming_year = 2201),
            ("negative", |s| s.total_portfolio_cents = Cents(-1)),
            ("negative", |s| s.taxable_cents = Cents(-1)),
            ("negative", |s| s.pretax_cents = Cents(-1)),
            ("negative", |s| s.roth_cents = Cents(-1)),
            ("negative", |s| s.cash_cents = Cents(-1)),
            ("negative", |s| s.annual_spending_cents = Cents(-1)),
            ("withdrawal rate", |s| s.withdrawal_rate_bps = Some(100_001)),
            ("withdrawal rate", |s| s.withdrawal_rate_bps = Some(-1)),
            ("effective tax rate", |s| {
                s.effective_tax_rate_bps = Some(10_001)
            }),
            ("effective tax rate", |s| {
                s.effective_tax_rate_bps = Some(-1)
            }),
            ("32 guardrails", |s| {
                s.guardrail_statuses = (0..33)
                    .map(|id| guardrail(&id.to_string(), "Synthetic guardrail", Status::Ok))
                    .collect()
            }),
            ("unique", |s| {
                s.guardrail_statuses[0].id = s.guardrail_statuses[1].id.clone()
            }),
        ];
        for (message, change) in invalid {
            let mut invalid = snapshot();
            change(&mut invalid);
            for (prior, current) in [(invalid.clone(), snapshot()), (snapshot(), invalid)] {
                let error = checkin_snapshot_diff(prior, current).unwrap_err();
                assert!(error.contains(message), "Expected {message}, got {error}");
            }
        }
    }

    #[test]
    fn json_rejects_unknown_fields_and_noninteger_rates() {
        use serde_json::{from_value, json, to_value};

        let valid = to_value(snapshot()).unwrap();
        let mut unknown_field = valid.clone();
        unknown_field["extra"] = json!(true);
        let mut unknown_guardrail_field = valid.clone();
        unknown_guardrail_field["guardrail_statuses"][0]["extra"] = json!(true);
        let mut unknown_status = valid.clone();
        unknown_status["guardrail_statuses"][0]["status"] = json!("unknown");
        let mut fractional_rate = valid;
        fractional_rate["withdrawal_rate_bps"] = json!(1.5);
        for invalid in [
            unknown_field,
            unknown_guardrail_field,
            unknown_status,
            fractional_rate,
        ] {
            assert!(from_value::<CheckInSnapshot>(invalid).is_err());
        }
    }

    #[test]
    fn uses_wide_intermediates_and_rejects_unrepresentable_deltas() {
        let large = CheckInSnapshot {
            total_portfolio_cents: Cents(i64::MAX),
            ..snapshot()
        };
        let diff = checkin_snapshot_diff(large.clone(), snapshot()).unwrap();
        assert_eq!(diff.portfolio_delta_bps, Some(-10_000));
        let tiny = CheckInSnapshot {
            total_portfolio_cents: Cents(1),
            ..snapshot()
        };
        assert_eq!(
            checkin_snapshot_diff(tiny, large).unwrap_err(),
            AMOUNT_ERROR
        );

        let prior = CheckInSnapshot {
            roth_headroom_cents: Some(Cents(-100)),
            ..snapshot()
        };
        let current = CheckInSnapshot {
            roth_headroom_cents: Some(Cents(i64::MAX)),
            ..snapshot()
        };
        assert_eq!(
            checkin_snapshot_diff(prior, current).unwrap_err(),
            AMOUNT_ERROR
        );
    }
}
