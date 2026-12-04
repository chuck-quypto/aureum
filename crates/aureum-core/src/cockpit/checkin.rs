//! Formats a printable packet from the Cockpit's independent previews.

use super::{
    CashFlowCalendarReport, CashFlowCalendarRequest, CheckInSnapshot, ClaimingRequest, Cockpit,
    DrawdownStrategyReport, DrawdownStrategyRequest, GivingCapGainsReport, GivingCapGainsRequest,
    HarvestPlannerReport, HarvestPlannerRequest, HarvestSnapshot, HealthcareReport,
    HealthcareRequest, LegacyHeirReport, LegacyHeirRequest, PaycheckGroup, RebalanceRefillReport,
    RebalanceRefillRequest, RebalanceSnapshot, RmdScheduleReport, RmdScheduleRequest,
    RothLadderReport, RothLadderRequest, RothLadderStrategy, SocialSecurityClaimingReport, Status,
    StressRequest, StressScenario, StressTestReport, SurvivorPenaltyReport, SurvivorPenaltyRequest,
    WhatIf, calendar::MONTH_LABELS, cash_flow_calendar, drawdown_strategy, giving_capgains,
    harvest_planner, healthcare_preview, legacy_heir, project, rebalance_refill, rmd_schedule,
    roth_ladder, ss_claiming, stress_test, survivor_penalty,
};
use crate::{
    Cents,
    accounts::validate_date,
    retirement::{Plan, Result},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt::Write as _};

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CheckInRequest {
    pub overrides: Option<WhatIf>,
    pub roth_ladder: Option<RothLadderRequest>,
    pub stress_test: Option<StressRequest>,
    pub ss_claiming: Option<ClaimingRequest>,
    pub healthcare: Option<HealthcareRequest>,
    pub drawdown: Option<DrawdownStrategyRequest>,
    pub rebalance: Option<RebalanceRefillRequest>,
    pub giving: Option<GivingCapGainsRequest>,
    pub harvest: Option<HarvestPlannerRequest>,
    pub legacy: Option<LegacyHeirRequest>,
    pub rmd_schedule: Option<RmdScheduleRequest>,
    pub survivor: Option<SurvivorPenaltyRequest>,
    pub calendar: Option<CashFlowCalendarRequest>,
}

#[derive(Default)]
pub struct CheckInSnapshots<'a> {
    pub rebalance: Option<&'a RebalanceSnapshot>,
    pub harvest: Option<&'a HarvestSnapshot>,
    pub rmd_balances: Option<&'a BTreeMap<i64, Cents>>,
}

#[derive(Debug, Serialize)]
pub struct CheckInPacket {
    pub title: String,
    pub generated_date: String,
    pub markdown: String,
    pub html: String,
    pub snapshot: CheckInSnapshot,
}

pub fn checkin_packet(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    birth_months: &BTreeMap<String, u32>,
    upcoming_year: i32,
    generated_date: &str,
    request: CheckInRequest,
    snapshots: CheckInSnapshots<'_>,
) -> Result<CheckInPacket> {
    validate_date(Some(generated_date))
        .map_err(|_| "Use a valid YYYY-MM-DD date for the packet.".to_owned())?;
    let rmd = request
        .rmd_schedule
        .map(|settings| {
            let year = generated_date[..4].parse().expect("validated packet year");
            rmd_schedule(
                plan,
                snapshots.rmd_balances.unwrap_or(balances),
                year,
                settings,
            )
            .map(|report| (settings, report))
        })
        .transpose()?;
    let legacy = request
        .legacy
        .map(|settings| legacy_heir(plan, balances, upcoming_year, settings))
        .transpose()?;
    let survivor = request
        .survivor
        .map(|settings| survivor_penalty(plan, balances, upcoming_year, settings))
        .transpose()?;
    let calendar = request
        .calendar
        .map(|settings| {
            cash_flow_calendar(plan, balances, upcoming_year, settings)
                .map(|report| (settings, report))
        })
        .transpose()?;
    let rebalance = request
        .rebalance
        .map(|settings| {
            settings.validate()?;
            let snapshot = snapshots
                .rebalance
                .ok_or("Load the portfolio snapshot for the cash refill preview.")?;
            rebalance_refill(plan, snapshot, upcoming_year, settings)
                .map(|report| (settings, report))
        })
        .transpose()?;
    let paycheck = project(plan, balances, upcoming_year, request.overrides)?;
    let snapshot = CheckInSnapshot::from_cockpit(plan, balances, generated_date, &paycheck)?;
    let ladder = roth_ladder(plan, balances, upcoming_year, request.roth_ladder)?;
    let stress = stress_test(
        plan,
        balances,
        upcoming_year,
        request.stress_test.unwrap_or(StressRequest {
            scenario: StressScenario::Stagflation1966 {},
            guardrail_spending_cut_bps: None,
        }),
    )?;
    let claiming = ss_claiming(plan, balances, birth_months, request.ss_claiming)?;

    let mut packet = CheckInPacket::new(paycheck.paycheck.year, snapshot);
    packet.paragraph(&format!(
        "Plan · {} · Generated {}",
        plan.name, generated_date
    ));
    if let Some(overrides) = request.overrides.filter(|_| paycheck.what_if_active) {
        packet.what_if("What-if paycheck and guardrails", overrides);
    }
    packet.paycheck(&paycheck);
    packet.ladder(&ladder);
    packet.stress(&stress);
    packet.claiming(&claiming);
    if let Some(request) = request.healthcare {
        let report = healthcare_preview(plan, balances, upcoming_year, request)?;
        packet.healthcare(request, &report, plan.dollars_year);
    }
    if let Some(request) = request.drawdown {
        let report = drawdown_strategy(plan, balances, upcoming_year, request)?;
        packet.drawdown(&report, plan, request.what_if);
    }
    if let Some((settings, report)) = rebalance {
        packet.rebalance(settings, &report);
    }
    if let Some(request) = request.giving {
        let report = giving_capgains(plan, balances, upcoming_year, request)?;
        packet.giving(request, &report);
    }
    if let Some(request) = request.harvest {
        let snapshot = snapshots
            .harvest
            .ok_or("Load the taxable holdings for the harvest preview.")?;
        let report = harvest_planner(snapshot, request)?;
        packet.harvest(request, &report);
    }
    if let Some(report) = legacy {
        packet.legacy(&report);
    }
    if let Some((settings, report)) = rmd {
        packet.rmd_schedule(settings, &report);
    }
    if let Some(report) = survivor {
        packet.survivor(&report);
    }
    if let Some((settings, report)) = calendar {
        packet.calendar(settings, &report);
    }
    packet.html.push_str("</main>\n</body>\n</html>\n");
    Ok(packet)
}

const STYLE: &str = r#"
  :root { color-scheme: light; font-family: system-ui, sans-serif; color: #182321; }
  body { margin: 0; padding: 2rem 1.25rem; }
  main { max-width: 54rem; margin: auto; }
  h1 { font-size: 1.95rem; line-height: 1.2; margin: 0 0 0.6rem; }
  h2 { font-size: 1.25rem; margin: 1.7rem 0 0.45rem; }
  p { margin: 0.55rem 0; line-height: 1.45; }
  p, th, td { overflow-wrap: anywhere; }
  table { width: 100%; margin: 0.75rem 0; border-collapse: collapse; font-variant-numeric: tabular-nums; }
  th, td { padding: 0.35em 0.55em; vertical-align: top; text-align: left; border-bottom: 1px solid #b8c8c5; }
  thead { background: #eaf1ef; }
  tbody th { font-weight: 550; }
  @page { margin: 14mm; }
  @media print {
    body { padding: 0; font-size: 10pt; }
    main { max-width: none; }
    h1, h2 { break-after: avoid; }
    thead { display: table-header-group; }
    tr { break-inside: avoid; }
  }
"#;

impl CheckInPacket {
    fn new(year: i32, snapshot: CheckInSnapshot) -> Self {
        let title = format!("Annual Retirement Check-In · {year}");
        let escaped = html_text(&title);
        Self {
            markdown: format!("# {title}\n"),
            html: format!(
                "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{escaped}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<main>\n<h1>{escaped}</h1>\n"
            ),
            title,
            generated_date: snapshot.generated_date.clone(),
            snapshot,
        }
    }

    fn harvest(&mut self, settings: HarvestPlannerRequest, report: &HarvestPlannerReport) {
        self.heading("Tax-Loss Harvesting & Wash-Sale Guardrail");
        self.paragraph(&format!(
            "As of {} · {} taxable holdings scanned · {} candidates · {} minimum loss · {:.2}% combined marginal rate · {} ordinary-income offset cap.",
            report.as_of_date,
            report.taxable_holdings_scanned,
            report.candidates_found,
            usd(settings.min_loss_threshold),
            f64::from(settings.marginal_tax_rate_bps) / 100.0,
            usd(settings.annual_ordinary_offset_cap),
        ));
        self.table(
            [
                "Loss without a recorded matching acquisition",
                "Wash-sale blocked",
                "Tax savings if no wash sale applies",
                "Ordinary-income offset",
                "Carryforward loss",
            ],
            [[
                usd(report.unmatched_harvestable_loss),
                usd(report.wash_sale_blocked_loss),
                usd(report.estimated_tax_savings),
                usd(report.ordinary_offset_used),
                usd(report.carryforward_loss),
            ]],
        );
        self.paragraph(&report.coverage_note);
        self.paragraph(&report.summary_note);
        if !report.candidates.is_empty() {
            self.table(
                [
                    "Account",
                    "Symbol",
                    "Unrealized loss",
                    "Wash-sale check",
                    "Recorded match clears",
                ],
                report.candidates.iter().map(|row| {
                    [
                        row.account_name.clone(),
                        row.symbol.clone(),
                        usd(row.unrealized_loss),
                        row.wash_sale_note.clone(),
                        row.safe_after_date.clone().unwrap_or_else(|| "—".into()),
                    ]
                }),
            );
        }
    }

    fn survivor(&mut self, report: &SurvivorPenaltyReport) {
        self.heading("Survivor / Widow's Tax Penalty");
        self.paragraph(&report.summary_note);
        self.table(
            ["Measure", "Joint plan", "Survivor filing Single", "Change"],
            [
                [
                    "Federal income tax".into(),
                    usd(report.joint_federal_tax_cents),
                    usd(report.survivor_federal_tax_cents),
                    usd(report.federal_tax_delta_cents),
                ],
                [
                    "Medicare IRMAA".into(),
                    usd(report.joint_irmaa_cents),
                    usd(report.survivor_irmaa_cents),
                    usd(report.irmaa_delta_cents),
                ],
                [
                    "Social Security income".into(),
                    usd(report.joint_ss_income_cents),
                    usd(report.survivor_ss_income_cents),
                    usd(Cents(
                        report
                            .survivor_ss_income_cents
                            .0
                            .saturating_sub(report.joint_ss_income_cents.0),
                    )),
                ],
                [
                    "Net annual portfolio draw gap".into(),
                    usd(Cents::ZERO),
                    usd(report.survivor_net_annual_gap_cents),
                    usd(report.survivor_net_annual_gap_cents),
                ],
            ],
        );
        if let Some(mitigation) = &report.conversion_mitigation {
            self.paragraph(&mitigation.summary_note);
        }
    }

    fn calendar(&mut self, settings: CashFlowCalendarRequest, report: &CashFlowCalendarReport) {
        self.heading("12-Month Cash-Flow & Tax Calendar");
        let lowest_month = MONTH_LABELS[usize::from(report.lowest_buffer_month - 1)];
        let tax_schedule = if settings.use_quarterly_estimated_tax {
            "Quarterly IRS estimated payments"
        } else {
            "Even monthly withholding"
        };
        self.paragraph(&format!(
            "{} · {} · Opening cash buffer {} · {}-month minimum target {} · Lowest projected buffer {} in {} · {} of 12 months below target.",
            report.year,
            tax_schedule,
            usd(report.opening_cash_buffer_cents),
            settings.minimum_buffer_months,
            usd(report.minimum_buffer_cents),
            usd(report.lowest_cash_buffer_cents),
            lowest_month,
            report.months_below_buffer,
        ));
        self.paragraph(&report.summary_note);
        self.table(
            [
                "Month",
                "Inflows",
                "Spending",
                "Medicare & IRMAA",
                "Federal tax",
                "Net change",
                "Ending buffer",
                "Notes",
            ],
            report.months.iter().map(|row| {
                let note = match (row.below_minimum_buffer, &row.tax_due_label) {
                    (true, Some(tax)) => format!("Below target · {tax}"),
                    (true, None) => "Below target".into(),
                    (false, Some(tax)) => tax.clone(),
                    (false, None) => "—".into(),
                };
                [
                    row.label.clone(),
                    usd(row.inflows_cents),
                    usd(row.spending_cents),
                    usd(row.medicare_and_irmaa_cents),
                    usd(row.federal_tax_payment_cents),
                    usd(row.net_cash_change_cents),
                    usd(row.ending_cash_buffer_cents),
                    note,
                ]
            }),
        );
    }

    fn legacy(&mut self, report: &LegacyHeirReport) {
        self.heading("Legacy & Inherited-IRA Heir Tax-Burden");
        self.paragraph(&format!(
            "Opening balances for {} · {:.2}% combined heir tax rate · Heir count {} · {}-year spread · {} in annual pre-tax distributions per heir.",
            report.as_of_year,
            f64::from(report.combined_heir_tax_bps) / 100.0,
            report.number_of_heirs,
            report.spread_years,
            usd(report.annual_pretax_distribution_per_heir_cents),
        ));
        self.table(
            [
                "Gross bequest",
                "Estimated heir tax",
                "Net after-tax bequest",
                "Net per heir",
            ],
            [[
                usd(report.gross_bequest_cents),
                usd(report.total_heir_tax_cents),
                usd(report.net_after_tax_bequest_cents),
                usd(report.net_per_heir_cents),
            ]],
        );
        self.table(
            [
                "Bucket",
                "Gross",
                "Estimated heir tax",
                "Net to heirs",
                "Tax treatment",
            ],
            report.buckets.iter().map(|row| {
                [
                    row.bucket.clone(),
                    usd(row.gross_cents),
                    usd(row.estimated_heir_tax_cents),
                    usd(row.net_to_heirs_cents),
                    row.tax_treatment_note.clone(),
                ]
            }),
        );
        self.paragraph(&report.summary_note);
        if let Some(conversion) = &report.conversion_comparison {
            self.paragraph(&format!(
                "Roth conversion preview · {} requested · {} applied · {} donor tax · {} heir tax saved · {} projected net bequest · {} change in net family bequest.",
                usd(conversion.requested_shift_cents),
                usd(conversion.applied_shift_cents),
                usd(conversion.donor_tax_paid_cents),
                usd(conversion.heir_tax_saved_cents),
                usd(conversion.projected_net_bequest_cents),
                usd(conversion.net_family_bequest_delta_cents),
            ));
            self.paragraph(&conversion.summary_note);
        }
    }

    fn rmd_schedule(&mut self, settings: RmdScheduleRequest, report: &RmdScheduleReport) {
        self.heading("RMD & QCD Schedule");
        self.paragraph(&report.summary_note);
        self.paragraph(&format!(
            "{} RMD required {} · Taken {} · Remaining {}.",
            report.as_of_year,
            report.current_year_rmd_required_cents.usd(),
            report.current_year_rmd_taken_cents.usd(),
            report.current_year_rmd_remaining_cents.usd(),
        ));
        self.paragraph(&format!(
            "Estimated excise tax on a shortfall at the deadline is {} at 25%, or {} at 10% after qualifying timely correction.",
            report.potential_penalty_25pct_cents.usd(),
            report.corrected_penalty_10pct_cents.usd(),
        ));
        self.paragraph(&format!(
            "At {:.2}% annual growth, cumulative required distributions are {} in the baseline and {} with the preview. QCDs cover {}. Taxable RMDs total {}, a reduction of {} from the baseline.",
            f64::from(settings.expected_growth_bps) / 100.0,
            report.total_baseline_rmd_cents.usd(),
            report.total_planned_rmd_cents.usd(),
            report.total_qcd_applied_cents.usd(),
            report.total_taxable_rmd_cents.usd(),
            report.taxable_rmd_reduction_cents.usd(),
        ));
        self.paragraph("Opening balances use the last saved value on or before December 31 of the prior year. Where history starts later, the latest balance stands in. Use the RMD Tracker for account-level amounts and deadlines.");
        self.paragraph("The preview assumes your eligible IRAs can fund the planned gifts. It treats amounts already taken this year as taxable and applies planned QCDs to the remaining RMD. Roth conversion income is separate from taxable RMD.");
        self.table(
            [
                "Year",
                "Age",
                "Starting pre-tax",
                "Required RMD",
                "QCD applied",
                "Taxable RMD",
                "Roth conversion",
                "Ending pre-tax",
            ],
            report.rows.iter().map(|row| {
                [
                    row.year.to_string(),
                    row.owner_age
                        .map_or_else(|| "—".into(), |age| age.to_string()),
                    row.start_pretax_cents.usd(),
                    row.rmd_required_cents.usd(),
                    row.qcd_applied_cents.usd(),
                    row.taxable_rmd_cents.usd(),
                    row.roth_conversion_cents.usd(),
                    row.end_pretax_cents.usd(),
                ]
            }),
        );
    }

    fn heading(&mut self, label: &'static str) {
        writeln!(self.markdown, "\n## {label}").unwrap();
        writeln!(self.html, "<h2>{}</h2>", html_text(label)).unwrap();
    }

    fn paragraph(&mut self, text: &str) {
        writeln!(self.markdown, "\n{}", markdown_text(text)).unwrap();
        writeln!(self.html, "<p>{}</p>", html_text(text)).unwrap();
    }

    fn what_if(&mut self, title: &str, overrides: WhatIf) {
        self.paragraph(&format!(
            "{title} · Spending {:+.1}% · Retirement year {:+} · First-year market shock {:.1}% · Extra Roth conversion {}.",
            overrides.spending_delta_percent,
            overrides.retirement_year_shift,
            overrides.first_year_market_shock_percent,
            usd(Cents(overrides.extra_roth_conversion_cents)),
        ));
    }

    fn table<const N: usize>(
        &mut self,
        headings: [&str; N],
        rows: impl IntoIterator<Item = [String; N]>,
    ) {
        self.markdown.push_str("\n|");
        self.html.push_str("<table>\n<thead><tr>");
        for heading in headings {
            write!(self.markdown, " {} |", markdown_text(heading)).unwrap();
            write!(self.html, "<th scope=\"col\">{}</th>", html_text(heading)).unwrap();
        }
        self.markdown.push_str("\n|");
        for _ in headings {
            self.markdown.push_str(" --- |");
        }
        self.markdown.push('\n');
        self.html.push_str("</tr></thead>\n<tbody>\n");
        for row in rows {
            self.markdown.push('|');
            self.html.push_str("<tr>");
            for (i, cell) in row.iter().enumerate() {
                write!(self.markdown, " {} |", markdown_text(cell)).unwrap();
                let escaped = html_text(cell);
                if i == 0 {
                    write!(self.html, "<th scope=\"row\">{escaped}</th>").unwrap();
                } else {
                    write!(self.html, "<td>{escaped}</td>").unwrap();
                }
            }
            self.markdown.push('\n');
            self.html.push_str("</tr>\n");
        }
        self.html.push_str("</tbody>\n</table>\n");
    }

    fn paycheck(&mut self, report: &Cockpit) {
        let paycheck = &report.paycheck;
        let horizon = &report.horizon;
        self.heading("Monthly Paycheck & Funding Waterfall");
        self.paragraph(&format!(
            "{} paycheck · Portfolio withdrawal rate {} · Effective income tax rate {} · Ending balance in {} {}",
            paycheck.year,
            percent(report.withdrawal_rate_percent),
            percent(report.effective_tax_rate_percent),
            horizon.last_year,
            usd(horizon.ending_balance),
        ));
        self.table(
            ["Source or cost", "Monthly average", "Annual"],
            paycheck
                .lines
                .iter()
                .filter(|line| {
                    line.annual != Cents::ZERO || matches!(line.group, PaycheckGroup::Total)
                })
                .map(|line| [line.label.to_owned(), usd(line.monthly), usd(line.annual)]),
        );
        if !paycheck.accounts.is_empty() {
            self.paragraph("Portfolio distributions by account");
            self.table(
                ["Account", "Annual RMD", "Other annual withdrawal"],
                paycheck
                    .accounts
                    .iter()
                    .map(|draw| [draw.name.clone(), usd(draw.rmd), usd(draw.withdrawal)]),
            );
        }

        self.heading("Guardrails Status");
        self.table(
            ["Guardrail", "Status", "Reading", "What it means"],
            report.guardrails.iter().map(|item| {
                [
                    item.title.to_owned(),
                    match item.status {
                        Status::Ok => "OK",
                        Status::Watch => "Watch",
                        Status::Action => "Action",
                    }
                    .to_owned(),
                    item.metric.clone(),
                    item.summary.clone(),
                ]
            }),
        );
    }

    fn ladder(&mut self, report: &RothLadderReport) {
        self.heading("Roth Conversion Ladder Summary");
        let request = report.request;
        let strategy = match request.strategy {
            RothLadderStrategy::FillBracket {
                target_bracket_percent,
                respect_irmaa_cliff,
            } => {
                let cap = if respect_irmaa_cliff {
                    ", capped at the next applicable IRMAA tier"
                } else {
                    ""
                };
                format!("Fill the {target_bracket_percent}% federal bracket{cap}")
            }
            RothLadderStrategy::StayBelowIrmaa => {
                "Stay below the next applicable IRMAA tier".into()
            }
            RothLadderStrategy::FixedAnnual { annual_cap } => {
                format!("Fixed annual conversion, capped at {}", usd(annual_cap))
            }
        };
        self.paragraph(&format!(
            "{}–{} · {strategy}.",
            request.start_year, request.end_year
        ));
        let base = &report.baseline;
        let ladder = &report.ladder;
        let comparison = |label: &str, before, after, delta| {
            [label.to_owned(), usd(before), usd(after), usd(delta)]
        };
        self.table(
            ["Measure", "Baseline", "Ladder", "Change"],
            [
                comparison(
                    "Additional Roth conversions",
                    Cents::ZERO,
                    report.total_converted,
                    report.total_converted,
                ),
                comparison(
                    "Lifetime federal and state income tax",
                    base.lifetime_tax,
                    ladder.lifetime_tax,
                    report.lifetime_tax_delta,
                ),
                comparison(
                    "Lifetime Medicare IRMAA",
                    base.lifetime_irmaa,
                    ladder.lifetime_irmaa,
                    report.lifetime_irmaa_delta,
                ),
                comparison(
                    "Peak annual RMD",
                    base.peak_rmd,
                    ladder.peak_rmd,
                    report.peak_rmd_delta,
                ),
                [
                    "Ending Roth share of savings".into(),
                    percent(base.ending_roth_share_percent),
                    percent(ladder.ending_roth_share_percent),
                    "—".into(),
                ],
            ],
        );
        if report.uses_projected_roth_account {
            self.paragraph("The ladder includes a projected Roth account with the first Traditional account’s investment mix.");
        }
    }

    fn stress(&mut self, report: &StressTestReport) {
        self.heading("Sequence-of-Returns Stress-Test");
        let scenario = match report.request.scenario {
            StressScenario::Stagflation1966 {} => "1966 Stagflation".into(),
            StressScenario::Dotcom2000 {} => "2000 Dot-Com".into(),
            StressScenario::Gfc2008 {} => "2008 GFC".into(),
            StressScenario::Custom {
                year1_return_bps,
                year2_return_bps,
                inflation_spike_bps,
            } => format!(
                "Custom Shock · Stock returns {:.2}% in year 1 and {:.2}% in year 2 · Added inflation {:.2} percentage points",
                f64::from(year1_return_bps) / 100.0,
                f64::from(year2_return_bps) / 100.0,
                f64::from(inflation_spike_bps) / 100.0,
            ),
        };
        self.paragraph(&format!(
            "{scenario} · Starting in {} · Temporary spending cut setting {:.2}%",
            report.start_year,
            f64::from(report.request.guardrail_spending_cut_bps.unwrap_or(0)) / 100.0,
        ));
        let base = &report.baseline;
        let stressed = &report.stressed;
        let runway = |years: Option<f64>| {
            years.map_or("No draw needed".into(), |years| format!("{years:.1} years"))
        };
        self.table(
            ["Measure", "Baseline", "Stress test"],
            [
                [
                    "Ending balance".into(),
                    usd(base.ending_net_worth),
                    usd(stressed.ending_net_worth),
                ],
                [
                    "Ending balance change vs. baseline".into(),
                    "—".into(),
                    usd(report.ending_net_worth_delta),
                ],
                [
                    "First shortfall year".into(),
                    shortfall_year(base.first_shortfall_year),
                    shortfall_year(stressed.first_shortfall_year),
                ],
                [
                    "Cash and taxable buffer runway".into(),
                    runway(base.cash_buffer_runway_years),
                    runway(stressed.cash_buffer_runway_years),
                ],
                [
                    "Maximum annual guardrail cut".into(),
                    "—".into(),
                    usd(report.max_guardrail_cut_annual),
                ],
            ],
        );
    }

    fn claiming(&mut self, report: &SocialSecurityClaimingReport) {
        self.heading("Social Security Claiming Comparison");
        if !report.has_social_security {
            self.paragraph("No Social Security streams are configured.");
            return;
        }
        let age = |age: Option<u32>| age.map_or("—".into(), |age| age.to_string());
        self.table(
            [
                "Strategy",
                "Ages (primary / spouse)",
                "Lifetime after-tax benefit",
                "Ending balance",
                "Breakeven vs. Age 62",
                "Annual survivor benefit",
            ],
            report
                .baseline
                .iter()
                .chain(&report.strategies)
                .map(|strategy| {
                    [
                        strategy.label.to_owned(),
                        format!(
                            "{} / {}",
                            age(strategy.primary_age),
                            age(strategy.spouse_age)
                        ),
                        usd(strategy.lifetime_after_tax_ss),
                        usd(strategy.ending_net_worth),
                        strategy.breakeven_age_vs_62.map_or_else(
                            || {
                                if strategy.id == "age_62" {
                                    "—".into()
                                } else {
                                    "No crossover".into()
                                }
                            },
                            |age| format!("Age {age}"),
                        ),
                        strategy.survivor_annual_ss.map_or("—".into(), usd),
                    ]
                }),
        );
        self.paragraph("Breakeven is the primary person’s age when cumulative gross benefits catch up to claiming at 62 within the plan horizon.");
        if report.uses_estimated_claim_dates {
            self.paragraph("Some ages use estimated birth months or claim dates. Check Household birth dates and the plan’s benefit start months.");
        }
    }

    fn healthcare(
        &mut self,
        request: HealthcareRequest,
        report: &HealthcareReport,
        dollars_year: i32,
    ) {
        self.heading("Healthcare & LTC Cushion");
        self.paragraph(&format!(
            "Annual pre-65 bridge per person {} in {dollars_year} dollars · Excess healthcare inflation {:.2} percentage points.",
            usd(request.pre65_annual_per_person),
            f64::from(request.healthcare_excess_inflation_bps) / 100.0,
        ));
        if let Some(age) = request.ltc_start_age.filter(|_| request.ltc_years > 0) {
            self.paragraph(&format!(
                "Long-term care from primary age {age} · {} years at {} per year in {dollars_year} dollars.",
                request.ltc_years,
                usd(request.ltc_annual_cost),
            ));
        }
        self.table(
            ["Measure", "Estimate"],
            [
                (
                    "Total pre-65 bridge cost",
                    usd(report.total_pre65_bridge_cost),
                ),
                (
                    "Lifetime healthcare and IRMAA",
                    usd(report.lifetime_healthcare_and_irmaa),
                ),
                (
                    "Lifetime healthcare change vs. baseline",
                    usd(report.lifetime_healthcare_delta),
                ),
                ("Projected ending net worth", usd(report.ending_net_worth)),
                (
                    "Ending net worth change vs. baseline",
                    usd(report.ending_net_worth_delta),
                ),
                (
                    "First shortfall year (baseline)",
                    shortfall_year(report.baseline_first_shortfall_year),
                ),
                (
                    "First shortfall year (modeled)",
                    shortfall_year(report.modeled_first_shortfall_year),
                ),
                (
                    "Recommended LTC reserve",
                    usd(report.recommended_ltc_reserve),
                ),
            ]
            .map(|(label, value)| [label.into(), value]),
        );
        self.paragraph(&format!(
            "Costs and balances use projected dollars. The reserve sums modeled LTC bills in {dollars_year} dollars with no real investment growth assumed."
        ));
    }

    fn drawdown(&mut self, report: &DrawdownStrategyReport, plan: &Plan, what_if: Option<WhatIf>) {
        self.heading("Withdrawal & Spending Strategy");
        if let Some(what_if) = what_if.filter(|what_if| *what_if != WhatIf::default()) {
            self.what_if("Drawdown what-if", what_if);
        }
        self.paragraph("Amounts are in projected dollars. The highest ending wealth is marked among options that keep the plan funded at least as long as the current strategy.");
        if let Some(budgets) = &plan.two_budgets
            && !report.spending_comparisons.is_empty()
        {
            self.paragraph("Spending alternatives apply to the Decum budget and keep Everyday and planned projects in the forecast.");
            if budgets.spend_down {
                self.paragraph("The current strategy uses spend-down. Alternatives start at the plan’s Decum rate.");
            }
        }
        for (heading, options, best) in [
            (
                "Withdrawal order",
                &report.order_comparisons,
                &report.best_order_id,
            ),
            (
                "Spending rule",
                &report.spending_comparisons,
                &report.best_spending_rule_id,
            ),
        ] {
            if options.is_empty() {
                continue;
            }
            self.table(
                [
                    heading,
                    "Ending net worth",
                    "Change vs. plan",
                    "Lifetime tax",
                    "IRMAA",
                    "RMDs",
                    "Min. annual spending target",
                    "First shortfall",
                ],
                options.iter().map(|option| {
                    let mut label = option.label.clone();
                    if option.is_current {
                        label.push_str(" · Current");
                    }
                    if option.id == *best {
                        label.push_str(" · Highest ending wealth");
                    }
                    [
                        label,
                        usd(option.ending_net_worth),
                        usd(option.ending_net_worth_delta),
                        usd(option.lifetime_taxes),
                        usd(option.lifetime_irmaa),
                        usd(option.lifetime_rmds),
                        usd(option.min_annual_spending),
                        shortfall_year(option.first_shortfall_year),
                    ]
                }),
            );
        }
    }
    fn giving(&mut self, request: GivingCapGainsRequest, report: &GivingCapGainsReport) {
        self.heading("Giving & Tax-Bracket Headroom");
        self.paragraph(&format!(
            "{} · {} · Baseline Medicare MAGI {} · Giving comparison over {} {}.",
            report.plan_year,
            if report.filing_joint {
                "Married filing jointly"
            } else {
                "Single"
            },
            usd(report.baseline_magi),
            request.bunch_years,
            if request.bunch_years == 1 {
                "year"
            } else {
                "years"
            },
        ));
        let irmaa = report
            .next_irmaa_cliff
            .zip(report.irmaa_headroom)
            .map_or_else(
                || "No higher applicable tier".into(),
                |(cliff, room)| format!("{} of MAGI room before {}", usd(room), usd(cliff)),
            );
        self.paragraph(&format!(
            "Additional gains at 0% {} · Through the 15% bracket {} · IRMAA {irmaa}",
            usd(report.ltcg_zero_headroom),
            usd(report.ltcg_fifteen_headroom),
        ));
        self.table(
            [
                "Strategy",
                "Total gift",
                "Tax savings vs. annual",
                "IRMAA savings vs. annual",
                "Net cost",
            ],
            report.strategies.iter().map(|strategy| {
                if strategy.eligible {
                    [
                        strategy.label.clone(),
                        usd(strategy.total_gift_over_window),
                        usd(strategy.tax_savings_vs_annual),
                        usd(strategy.irmaa_savings_vs_annual),
                        usd(strategy.net_after_tax_cost),
                    ]
                } else {
                    [
                        strategy.label.clone(),
                        "Unavailable".into(),
                        "—".into(),
                        "—".into(),
                        "—".into(),
                    ]
                }
            }),
        );
        for strategy in &report.strategies {
            self.paragraph(&strategy.note);
        }
        let harvest = &report.cap_gain_preview;
        self.paragraph(&format!(
            "Harvest {} · Added income tax {} ({:.2}%) · {} · {}.",
            usd(harvest.harvest_amount),
            usd(harvest.tax_added),
            f64::from(harvest.effective_rate_bps) / 100.0,
            if harvest.crosses_zero_bracket {
                "Crosses the 0% ceiling"
            } else {
                "No 0% ceiling crossing"
            },
            if harvest.crosses_irmaa_cliff {
                "Crosses an IRMAA cliff"
            } else {
                "No IRMAA cliff crossed"
            },
        ));
        self.paragraph("Estimates use the saved plan’s projected income, withdrawals and balances. DAF cash is the sole itemized deduction. Medicare MAGI uses AGI and affects premiums two years later.");
    }

    fn rebalance(&mut self, settings: RebalanceRefillRequest, report: &RebalanceRefillReport) {
        self.heading("Cash Refill & Portfolio Rebalancing");
        let runway = report
            .current_cash_months
            .map_or("Unavailable with zero planned spending".into(), |months| {
                format!("{months:.1} months")
            });
        self.paragraph(&format!(
            "Cash runway {runway} · Current cash {} · Target cash {} ({} months) · Signed cash gap {}.",
            usd(report.current_cash), usd(report.target_cash), settings.target_cash_months, usd(report.cash_gap)
        ));
        self.paragraph(&report.summary_note);
        if !report.cash_refill_steps.is_empty() {
            self.table(
                [
                    "Refill source in order",
                    "Gross amount",
                    "Tax treatment and rationale",
                ],
                report.cash_refill_steps.iter().map(|step| {
                    [
                        step.source_bucket.clone(),
                        usd(step.amount),
                        format!("{} {}", step.tax_note, step.rationale),
                    ]
                }),
            );
        }
        if !report.allocation_drifts.is_empty() {
            self.paragraph(&format!(
                "Drift band ±{:.2}% · Largest absolute drift {:.2} percentage points.",
                f64::from(settings.drift_threshold_bps) / 100.0,
                f64::from(report.max_abs_drift_bps) / 100.0,
            ));
            self.table(
                [
                    "Asset class",
                    "Current",
                    "Target",
                    "Drift",
                    "Action",
                    "Suggested trade",
                    "Start trim in",
                ],
                report.allocation_drifts.iter().map(|row| {
                    [
                        row.asset_class.clone(),
                        format!("{:.2}%", f64::from(row.current_bps) / 100.0),
                        format!("{:.2}%", f64::from(row.target_bps) / 100.0),
                        format!("{:+.2} pp", f64::from(row.drift_bps) / 100.0),
                        row.action.clone(),
                        usd(row.suggested_trade),
                        row.preferred_trade_bucket
                            .clone()
                            .unwrap_or_else(|| "—".into()),
                    ]
                }),
            );
        }
    }
}

pub(super) fn usd(amount: Cents) -> String {
    let text = amount.to_string();
    match text.strip_prefix('-') {
        Some(magnitude) => format!("-${magnitude}"),
        None => format!("${text}"),
    }
}

fn percent(value: Option<f64>) -> String {
    value.map_or("N/A".into(), |value| format!("{value:.2}%"))
}

fn shortfall_year(year: Option<i32>) -> String {
    year.map_or("None projected".into(), |year| year.to_string())
}

fn html_text(value: &str) -> String {
    // Encode colons so even a pasted URL is plain text in the HTML source.
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
        .replace(':', "&#58;")
}

pub(super) fn markdown_text(value: &str) -> String {
    let mut text = String::new();
    for ch in value.chars() {
        match ch {
            '\r' | '\n' => text.push(' '),
            '&' => text.push_str("&amp;"),
            '<' => text.push_str("&lt;"),
            '>' => text.push_str("&gt;"),
            ':' => text.push_str("&#58;"),
            '\\' | '|' | '`' | '*' | '_' | '[' | ']' | '~' => {
                text.push('\\');
                text.push(ch);
            }
            _ => text.push(ch),
        }
    }
    text
}
