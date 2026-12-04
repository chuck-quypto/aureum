//! After-tax inheritance from the plan's opening balances.

use crate::{
    Cents,
    retirement::{Bucket, Plan, Result},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const AMOUNT_ERROR: &str = "The balances are too large for the bequest estimate.";

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LegacyHeirRequest {
    pub heir_marginal_tax_bps: i32,
    pub heir_state_tax_bps: i32,
    pub number_of_heirs: u32,
    pub spread_years: u32,
    pub conversion_shift_cents: Cents,
    pub donor_conversion_tax_bps: i32,
}

impl Default for LegacyHeirRequest {
    fn default() -> Self {
        Self {
            heir_marginal_tax_bps: 3200,
            heir_state_tax_bps: 500,
            number_of_heirs: 1,
            spread_years: 10,
            conversion_shift_cents: Cents::ZERO,
            donor_conversion_tax_bps: 2400,
        }
    }
}

impl LegacyHeirRequest {
    pub fn validate(self) -> Result<()> {
        if !(0..=6000).contains(&self.heir_marginal_tax_bps) {
            return Err("The heir federal tax rate must be between 0% and 60%.".into());
        }
        if !(0..=1500).contains(&self.heir_state_tax_bps) {
            return Err("The heir state tax rate must be between 0% and 15%.".into());
        }
        if !(1..=10).contains(&self.number_of_heirs) {
            return Err("Choose between 1 and 10 heirs.".into());
        }
        if !(1..=10).contains(&self.spread_years) {
            return Err("Choose between 1 and 10 years for distributions.".into());
        }
        if !(0..=50_000_000).contains(&self.conversion_shift_cents.0) {
            return Err("The Roth conversion shift must be between $0 and $500,000.".into());
        }
        if !(0..=6000).contains(&self.donor_conversion_tax_bps) {
            return Err("The donor conversion tax rate must be between 0% and 60%.".into());
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct LegacyBucketRow {
    pub bucket: String,
    pub gross_cents: Cents,
    pub estimated_heir_tax_cents: Cents,
    pub net_to_heirs_cents: Cents,
    pub tax_treatment_note: String,
}

#[derive(Debug, Serialize)]
pub struct LegacyConversionComparison {
    pub requested_shift_cents: Cents,
    pub applied_shift_cents: Cents,
    pub donor_tax_paid_cents: Cents,
    pub heir_tax_saved_cents: Cents,
    pub projected_net_bequest_cents: Cents,
    pub net_family_bequest_delta_cents: Cents,
    pub summary_note: String,
}

#[derive(Debug, Serialize)]
pub struct LegacyHeirReport {
    pub as_of_year: i32,
    pub combined_heir_tax_bps: i32,
    pub number_of_heirs: u32,
    pub spread_years: u32,
    pub gross_bequest_cents: Cents,
    pub taxable_cents: Cents,
    pub pretax_cents: Cents,
    pub roth_cents: Cents,
    pub cash_cents: Cents,
    pub buckets: Vec<LegacyBucketRow>,
    pub total_heir_tax_cents: Cents,
    pub net_after_tax_bequest_cents: Cents,
    pub net_per_heir_cents: Cents,
    pub annual_pretax_distribution_per_heir_cents: Cents,
    pub conversion_comparison: Option<LegacyConversionComparison>,
    pub summary_note: String,
}

fn tax_at_rate(amount: Cents, bps: i32) -> Result<Cents> {
    let tax = (i128::from(amount.0) * i128::from(bps) + 5_000) / 10_000;
    Ok(Cents(i64::try_from(tax).map_err(|_| AMOUNT_ERROR)?))
}

fn compare_conversion(
    request: LegacyHeirRequest,
    combined_heir_tax_bps: i32,
    pretax: Cents,
    liquid: Cents,
    baseline_net: Cents,
) -> Result<LegacyConversionComparison> {
    let requested_shift_cents = request.conversion_shift_cents;
    let applied_shift_cents = requested_shift_cents.min(pretax);
    let donor_tax_paid_cents = tax_at_rate(applied_shift_cents, request.donor_conversion_tax_bps)?;
    let heir_tax_saved_cents = tax_at_rate(applied_shift_cents, combined_heir_tax_bps)?;
    let net_family_bequest_delta_cents = heir_tax_saved_cents
        .checked_sub(donor_tax_paid_cents)
        .ok_or(AMOUNT_ERROR)?;
    let projected_net_bequest_cents = baseline_net
        .checked_add(net_family_bequest_delta_cents)
        .ok_or(AMOUNT_ERROR)?;

    let mut summary_note = String::new();
    if applied_shift_cents < requested_shift_cents {
        summary_note.push_str("The shift is capped at the available pre-tax balance. ");
    }
    let withheld = donor_tax_paid_cents
        .checked_sub(donor_tax_paid_cents.min(liquid))
        .ok_or(AMOUNT_ERROR)?;
    if donor_tax_paid_cents == Cents::ZERO {
        summary_note.push_str("The estimated donor conversion tax is $0.00.");
    } else if withheld == Cents::ZERO {
        summary_note.push_str("The donor pays the conversion tax from taxable assets and cash.");
    } else {
        // Withholding comes out of the gross shift, so it can also fund a full-balance distribution.
        let roth_deposit = applied_shift_cents
            .checked_sub(withheld)
            .ok_or(AMOUNT_ERROR)?;
        summary_note.push_str(&format!("Available taxable assets and cash pay the conversion tax first. The preview withholds ${withheld} from the pre-tax distribution, so ${roth_deposit} reaches Roth."));
    }

    Ok(LegacyConversionComparison {
        requested_shift_cents,
        applied_shift_cents,
        donor_tax_paid_cents,
        heir_tax_saved_cents,
        projected_net_bequest_cents,
        net_family_bequest_delta_cents,
        summary_note,
    })
}

pub fn legacy_heir(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    as_of_year: i32,
    request: LegacyHeirRequest,
) -> Result<LegacyHeirReport> {
    request.validate()?;
    if !(1900..=2200).contains(&as_of_year) {
        return Err("The bequest year is out of range.".into());
    }
    let opening = |bucket| {
        plan.accounts
            .iter()
            .filter(|account| account.bucket == bucket)
            .map(|account| account.opening_balance(balances))
            .try_fold(Cents::ZERO, Cents::checked_add)
            .ok_or(AMOUNT_ERROR)
    };
    let taxable_cents = opening(Bucket::Taxable)?;
    let pretax_cents = opening(Bucket::Traditional)?;
    let roth_cents = opening(Bucket::Roth)?;
    let cash_cents = opening(Bucket::Cash)?;
    let gross_bequest_cents = [taxable_cents, pretax_cents, roth_cents, cash_cents]
        .into_iter()
        .try_fold(Cents::ZERO, Cents::checked_add)
        .ok_or(AMOUNT_ERROR)?;
    let combined_heir_tax_bps =
        (request.heir_marginal_tax_bps + request.heir_state_tax_bps).min(10_000);
    let total_heir_tax_cents = tax_at_rate(pretax_cents, combined_heir_tax_bps)?;
    let net_after_tax_bequest_cents = gross_bequest_cents
        .checked_sub(total_heir_tax_cents)
        .ok_or(AMOUNT_ERROR)?;
    let buckets = [
        (
            "Taxable",
            taxable_cents,
            Cents::ZERO,
            "A step-up in basis at death leaves no capital gain at inheritance.",
        ),
        (
            "Pre-Tax / Traditional",
            pretax_cents,
            total_heir_tax_cents,
            "Distributions are taxed as ordinary income at the combined heir rate.",
        ),
        (
            "Roth",
            roth_cents,
            Cents::ZERO,
            "Qualified inherited Roth withdrawals are tax-free within the 10-year window.",
        ),
        (
            "Cash",
            cash_cents,
            Cents::ZERO,
            "Cash principal carries no heir income tax.",
        ),
    ]
    .into_iter()
    .map(|(bucket, gross_cents, estimated_heir_tax_cents, note)| {
        Ok(LegacyBucketRow {
            bucket: bucket.into(),
            gross_cents,
            estimated_heir_tax_cents,
            net_to_heirs_cents: gross_cents
                .checked_sub(estimated_heir_tax_cents)
                .ok_or(AMOUNT_ERROR)?,
            tax_treatment_note: note.into(),
        })
    })
    .collect::<Result<_>>()?;
    let number_of_heirs = request.number_of_heirs;
    let spread_years = request.spread_years;
    let conversion_comparison =
        if request.conversion_shift_cents > Cents::ZERO && pretax_cents > Cents::ZERO {
            let liquid = taxable_cents.checked_add(cash_cents).ok_or(AMOUNT_ERROR)?;
            Some(compare_conversion(
                request,
                combined_heir_tax_bps,
                pretax_cents,
                liquid,
                net_after_tax_bequest_cents,
            )?)
        } else {
            None
        };
    let summary_note = if pretax_cents == Cents::ZERO {
        "The pre-tax balance is $0.00. There are no inherited pre-tax distributions to model."
    } else {
        "The heirs receive equal shares. With a fixed tax rate, the withdrawal spread changes the annual amount only. Some beneficiaries must also take annual required minimum distributions."
    };

    Ok(LegacyHeirReport {
        as_of_year,
        combined_heir_tax_bps,
        number_of_heirs,
        spread_years,
        gross_bequest_cents,
        taxable_cents,
        pretax_cents,
        roth_cents,
        cash_cents,
        buckets,
        total_heir_tax_cents,
        net_after_tax_bequest_cents,
        net_per_heir_cents: Cents(net_after_tax_bequest_cents.0 / i64::from(number_of_heirs)),
        annual_pretax_distribution_per_heir_cents: Cents(
            pretax_cents.0 / (i64::from(number_of_heirs) * i64::from(spread_years)),
        ),
        conversion_comparison,
        summary_note: summary_note.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        cockpit::{CheckInRequest, CheckInSnapshots, checkin_packet},
        retirement::{PlanAccount, tests::plan},
    };

    fn snapshot(accounts: &[(Bucket, Cents)]) -> (Plan, BTreeMap<i64, Cents>) {
        let mut plan = plan();
        let mut balances = BTreeMap::new();
        for (index, &(bucket, amount)) in accounts.iter().enumerate() {
            let account_id = index as i64 + 1;
            plan.accounts.push(PlanAccount {
                account_id,
                name: format!("Synthetic {bucket:?} {account_id}"),
                owner: plan.people[0].id.clone(),
                bucket,
                stocks_percent: 0.0,
                gain_percent: (bucket == Bucket::Taxable).then_some(100.0),
                inherited: false,
            });
            balances.insert(account_id, amount);
        }
        (plan, balances)
    }

    #[test]
    fn values_the_four_bequest_buckets_and_splits_traditional_distributions() {
        let unit = Cents(10_000);
        let (plan, mut balances) = snapshot(&[
            (Bucket::Taxable, unit),
            (Bucket::Traditional, unit),
            (Bucket::Traditional, unit),
            (Bucket::Roth, unit),
            (Bucket::Cash, unit),
            (Bucket::Hsa, unit),
            (Bucket::Cash, Cents(-1)),
        ]);
        balances.insert(100, unit);
        let report = legacy_heir(
            &plan,
            &balances,
            plan.first_year,
            LegacyHeirRequest {
                number_of_heirs: 2,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(report.as_of_year, plan.first_year);
        assert_eq!(report.combined_heir_tax_bps, 3700);
        assert_eq!((report.number_of_heirs, report.spread_years), (2, 10));
        let buckets = report.buckets.iter().map(|row| {
            (
                row.bucket.as_str(),
                row.gross_cents,
                row.estimated_heir_tax_cents,
                row.net_to_heirs_cents,
            )
        });
        assert!(buckets.eq([
            ("Taxable", unit, Cents::ZERO, unit),
            (
                "Pre-Tax / Traditional",
                Cents(20_000),
                Cents(7_400),
                Cents(12_600)
            ),
            ("Roth", unit, Cents::ZERO, unit),
            ("Cash", unit, Cents::ZERO, unit),
        ]));
        assert!(report.buckets[0].tax_treatment_note.contains("step-up"));
        assert!(report.buckets[2].tax_treatment_note.contains("tax-free"));
        assert_eq!(report.gross_bequest_cents, Cents(50_000));
        assert_eq!(report.total_heir_tax_cents, Cents(7_400));
        assert_eq!(report.net_after_tax_bequest_cents, Cents(42_600));
        assert_eq!(report.net_per_heir_cents, Cents(21_300));
        assert_eq!(
            report.annual_pretax_distribution_per_heir_cents,
            Cents(1_000)
        );
        assert!(report.conversion_comparison.is_none());
    }

    #[test]
    fn conversion_compares_heir_tax_savings_to_the_donor_tax_paid_from_liquid_assets() {
        let (plan, balances) = snapshot(&[
            (Bucket::Traditional, Cents(10_000)),
            (Bucket::Taxable, Cents(1_000)),
            (Bucket::Cash, Cents(1_000)),
        ]);
        let report = legacy_heir(
            &plan,
            &balances,
            plan.first_year,
            LegacyHeirRequest {
                conversion_shift_cents: Cents(5_000),
                ..Default::default()
            },
        )
        .unwrap();
        let comparison = report.conversion_comparison.unwrap();
        assert_eq!(comparison.requested_shift_cents, Cents(5_000));
        assert_eq!(comparison.applied_shift_cents, Cents(5_000));
        assert_eq!(comparison.donor_tax_paid_cents, Cents(1_200));
        assert_eq!(comparison.heir_tax_saved_cents, Cents(1_850));
        assert_eq!(comparison.projected_net_bequest_cents, Cents(8_950));
        assert_eq!(comparison.net_family_bequest_delta_cents, Cents(650));
        assert!(comparison.summary_note.contains("taxable assets and cash"));
    }

    #[test]
    fn a_capped_conversion_withholds_unfunded_donor_tax_from_the_distribution() {
        let (plan, balances) = snapshot(&[
            (Bucket::Traditional, Cents(10_000)),
            (Bucket::Taxable, Cents(100)),
            (Bucket::Cash, Cents(200)),
            (Bucket::Roth, Cents(1_000)),
        ]);
        let report = legacy_heir(
            &plan,
            &balances,
            plan.first_year,
            LegacyHeirRequest {
                heir_marginal_tax_bps: 2000,
                conversion_shift_cents: Cents(12_500),
                donor_conversion_tax_bps: 3000,
                ..Default::default()
            },
        )
        .unwrap();
        let comparison = report.conversion_comparison.unwrap();
        assert_eq!(comparison.requested_shift_cents, Cents(12_500));
        assert_eq!(comparison.applied_shift_cents, Cents(10_000));
        assert_eq!(comparison.donor_tax_paid_cents, Cents(3_000));
        assert_eq!(comparison.heir_tax_saved_cents, Cents(2_500));
        assert_eq!(comparison.projected_net_bequest_cents, Cents(8_300));
        assert_eq!(comparison.net_family_bequest_delta_cents, Cents(-500));
        assert!(comparison.summary_note.contains("capped"));
        assert!(comparison.summary_note.contains("$27.00"));
        assert!(comparison.summary_note.contains("$73.00 reaches Roth"));
    }

    #[test]
    fn an_empty_traditional_bucket_has_no_tax_or_conversion() {
        let (plan, balances) = snapshot(&[(Bucket::Taxable, Cents(100))]);
        let report = legacy_heir(
            &plan,
            &balances,
            plan.first_year,
            LegacyHeirRequest {
                conversion_shift_cents: Cents(100),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(report.pretax_cents, Cents::ZERO);
        assert_eq!(report.total_heir_tax_cents, Cents::ZERO);
        assert_eq!(
            report.annual_pretax_distribution_per_heir_cents,
            Cents::ZERO
        );
        assert_eq!(
            report.net_after_tax_bequest_cents,
            report.gross_bequest_cents
        );
        assert!(report.conversion_comparison.is_none());
        assert!(report.summary_note.contains("pre-tax balance is $0.00"));
    }

    #[test]
    fn validates_every_request_bound_and_accepts_partial_settings() {
        let (plan, balances) = snapshot(&[(Bucket::Traditional, Cents(10_001))]);
        let run = |settings| {
            legacy_heir(
                &plan,
                &balances,
                plan.first_year,
                serde_json::from_str(settings).unwrap(),
            )
        };
        let defaults = run("{}").unwrap();
        let spread = run(r#"{"number_of_heirs":3,"spread_years":2}"#).unwrap();
        assert_eq!(
            spread.annual_pretax_distribution_per_heir_cents,
            Cents(1_666)
        );
        assert_eq!(spread.total_heir_tax_cents, defaults.total_heir_tax_cents);

        for settings in [
            r#"{"heir_marginal_tax_bps":-1}"#,
            r#"{"heir_marginal_tax_bps":6001}"#,
            r#"{"heir_state_tax_bps":-1}"#,
            r#"{"heir_state_tax_bps":1501}"#,
            r#"{"number_of_heirs":0}"#,
            r#"{"number_of_heirs":11}"#,
            r#"{"spread_years":0}"#,
            r#"{"spread_years":11}"#,
            r#"{"conversion_shift_cents":"-0.01"}"#,
            r#"{"conversion_shift_cents":"500000.01"}"#,
            r#"{"donor_conversion_tax_bps":-1}"#,
            r#"{"donor_conversion_tax_bps":6001}"#,
        ] {
            assert!(run(settings).is_err(), "accepted {settings}");
        }
        let at_max = run(r#"{"heir_marginal_tax_bps":6000,"heir_state_tax_bps":1500,"number_of_heirs":10,"spread_years":10,"conversion_shift_cents":"500000.00","donor_conversion_tax_bps":6000}"#).unwrap();
        assert_eq!(at_max.combined_heir_tax_bps, 7500);
        assert_eq!(
            at_max.conversion_comparison.unwrap().applied_shift_cents,
            Cents(10_001)
        );
        let at_min = run(r#"{"heir_marginal_tax_bps":0,"heir_state_tax_bps":0,"number_of_heirs":1,"spread_years":1,"conversion_shift_cents":"0.00","donor_conversion_tax_bps":0}"#).unwrap();
        assert_eq!(at_min.total_heir_tax_cents, Cents::ZERO);
        for malformed in [
            r#"{"unexpected":true}"#,
            r#"{"number_of_heirs":-1}"#,
            r#"{"spread_years":1.5}"#,
            r#"{"conversion_shift_cents":100}"#,
            r#"{"conversion_shift_cents":"0.001"}"#,
        ] {
            assert!(serde_json::from_str::<LegacyHeirRequest>(malformed).is_err());
        }
    }

    #[test]
    fn large_balances_scale_safely_and_overflowing_totals_are_rejected() {
        let cents_max = Cents(i64::MAX);
        let (plan, balances) = snapshot(&[(Bucket::Traditional, cents_max)]);
        let request = LegacyHeirRequest {
            heir_marginal_tax_bps: 6000,
            heir_state_tax_bps: 1500,
            ..Default::default()
        };
        let report = legacy_heir(&plan, &balances, plan.first_year, request).unwrap();
        assert_eq!(
            report.total_heir_tax_cents,
            Cents(6_917_529_027_641_081_855)
        );
        assert_eq!(
            report.net_after_tax_bequest_cents,
            Cents(2_305_843_009_213_693_952)
        );
        for bucket in [Bucket::Traditional, Bucket::Cash] {
            let (plan, balances) =
                snapshot(&[(Bucket::Traditional, cents_max), (bucket, Cents(1))]);
            assert_eq!(
                legacy_heir(&plan, &balances, plan.first_year, request).unwrap_err(),
                AMOUNT_ERROR
            );
        }
    }

    #[test]
    fn check_in_includes_the_selected_legacy_preview_and_escapes_html() {
        let (mut plan, balances) = snapshot(&[
            (Bucket::Traditional, Cents(10_000)),
            (Bucket::Taxable, Cents(5_000)),
        ]);
        plan.name =
            "Synthetic <script>alert('x')</script> <a href=\"https://example.invalid/\">link</a>"
                .into();
        let generate = |settings| {
            checkin_packet(
                &plan,
                &balances,
                &BTreeMap::new(),
                plan.first_year,
                &format!("{}-01-01", plan.dollars_year),
                serde_json::from_str::<CheckInRequest>(settings).unwrap(),
                CheckInSnapshots::default(),
            )
            .unwrap()
        };
        let heading = "<h2>Legacy &amp; Inherited-IRA Heir Tax-Burden</h2>";
        assert!(!generate("{}").html.contains(heading));
        let packet = generate(
            r#"{"legacy":{"number_of_heirs":2,"spread_years":5,"conversion_shift_cents":"50.00"}}"#,
        );
        let section = packet.html.split_once(heading).unwrap().1;
        assert!(section.contains("$113.00"));
        assert!(section.contains("$10.00"));
        assert!(section.contains("$6.50"));
        assert!(section.contains("Pre-Tax / Traditional"));
        assert!(
            packet
                .markdown
                .contains("## Legacy & Inherited-IRA Heir Tax-Burden")
        );
        assert!(
            packet
                .html
                .contains("&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt;")
        );
        assert!(packet.html.contains("https&#58;//example.invalid/"));
        assert!(!packet.html.contains("<script"));
        assert!(!packet.html.contains("<a "));
        assert!(!packet.html.contains("https://"));
    }
}
