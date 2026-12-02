use super::{WhatIf, add_conversion, plan_for_what_if};
use crate::{
    Cents,
    retirement::{Bucket, Plan, Projection, Result, Spending, SpendingRule, strategy_projection},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(default = "DrawdownStrategyRequest::default", deny_unknown_fields)]
pub struct DrawdownStrategyRequest {
    pub what_if: Option<WhatIf>,
    pub include_spending_rules: bool,
}

impl Default for DrawdownStrategyRequest {
    fn default() -> Self {
        Self {
            what_if: None,
            include_spending_rules: true,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct DrawdownStrategyReport {
    pub baseline_order_id: String,
    pub baseline_spending_rule: String,
    pub order_comparisons: Vec<DrawdownOptionSummary>,
    pub spending_comparisons: Vec<DrawdownOptionSummary>,
    pub best_order_id: String,
    /// The baseline rule ID when spending comparisons are disabled.
    pub best_spending_rule_id: String,
}

#[derive(Debug, Serialize)]
pub struct DrawdownOptionSummary {
    pub id: String,
    pub label: String,
    pub is_current: bool,
    pub ending_net_worth: Cents,
    pub ending_net_worth_delta: Cents,
    pub lifetime_taxes: Cents,
    pub lifetime_tax_delta: Cents,
    pub lifetime_irmaa: Cents,
    pub lifetime_rmds: Cents,
    pub total_spending: Cents,
    pub min_annual_spending: Cents,
    pub first_shortfall_year: Option<i32>,
}

const ORDERS: [(&str, &str, [Bucket; 5]); 3] = {
    use Bucket::{Cash, Hsa, Roth, Taxable, Traditional};
    [
        ("taxable_first", "Taxable first", Bucket::DEFAULT_ORDER),
        (
            "traditional_first",
            "Traditional first",
            [Cash, Traditional, Taxable, Hsa, Roth],
        ),
        (
            "tax_free_last",
            "Tax-free last (HSA last)",
            [Cash, Taxable, Traditional, Roth, Hsa],
        ),
    ]
};

const RULES: [(SpendingRule, &str, &str); 4] = [
    (SpendingRule::Fixed, "fixed", "Fixed real spending"),
    (SpendingRule::MarketYears, "market_years", "Market Years"),
    (
        SpendingRule::Guardrails,
        "guardrails",
        "Guyton-Klinger Guardrails",
    ),
    (
        SpendingRule::Dynamic,
        "dynamic",
        "Vanguard Dynamic Spending",
    ),
];

pub fn drawdown_strategy(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    upcoming: i32,
    request: DrawdownStrategyRequest,
) -> Result<DrawdownStrategyReport> {
    let what_if = request.what_if.unwrap_or_default();
    let mut scenario = plan_for_what_if(plan, upcoming, what_if)?;
    let first = scenario.first_year;
    add_conversion(&mut scenario, first, what_if.extra_roth_conversion_cents)?;
    let run = |plan: &Plan, rule| {
        strategy_projection(
            plan,
            balances,
            what_if.first_year_market_shock_percent,
            rule,
        )
    };
    let baseline = run(&scenario, None)?;
    let summarize = |id: &str, label: &str, projection: &Projection, current| {
        summarize_option(id, label, projection, &baseline, current)
    };

    let baseline_order_id = "plan_current";
    let mut order_comparisons = vec![summarize(baseline_order_id, "Plan order", &baseline, true)?];
    let mut candidate = scenario.clone();
    for (id, label, order) in ORDERS {
        let option = if order.as_slice() == scenario.effective_withdrawal_order() {
            summarize(id, label, &baseline, false)?
        } else {
            candidate.withdrawal_order = order.to_vec();
            let projection = run(&candidate, None)?;
            summarize(id, label, &projection, false)?
        };
        order_comparisons.push(option);
    }

    let spend_down = scenario.two_budgets.as_ref().is_some_and(|t| t.spend_down);
    let current_rule = scenario.effective_spending_rule();
    let baseline_spending_rule = if spend_down {
        "spend_down"
    } else {
        RULES
            .iter()
            .find(|(rule, _, _)| *rule == current_rule)
            .unwrap()
            .1
    };
    let mut spending_comparisons = Vec::new();
    if request.include_spending_rules {
        candidate = scenario;
        if spend_down {
            spending_comparisons.push(summarize("spend_down", "Spend down", &baseline, true)?);
            candidate.two_budgets.as_mut().unwrap().spend_down = false;
        }
        for (rule, id, label) in RULES {
            let option = if !spend_down && rule == current_rule {
                summarize(id, label, &baseline, true)?
            } else {
                candidate.spending = Spending {
                    rule,
                    ..Spending::default()
                };
                let projection = run(&candidate, Some(rule))?;
                summarize(id, label, &projection, false)?
            };
            spending_comparisons.push(option);
        }
    }

    let current = &order_comparisons[0];
    Ok(DrawdownStrategyReport {
        baseline_order_id: baseline_order_id.into(),
        baseline_spending_rule: baseline_spending_rule.into(),
        best_order_id: best_option(&order_comparisons, current)
            .unwrap_or(baseline_order_id)
            .into(),
        best_spending_rule_id: best_option(&spending_comparisons, current)
            .unwrap_or(baseline_spending_rule)
            .into(),
        order_comparisons,
        spending_comparisons,
    })
}

fn summarize_option(
    id: &str,
    label: &str,
    projection: &Projection,
    baseline: &Projection,
    is_current: bool,
) -> Result<DrawdownOptionSummary> {
    const TOO_LARGE: &str = "The strategy amounts are too large to compare.";
    let end = |p: &Projection| {
        p.years
            .last()
            .expect("a valid plan has a year")
            .ending_total
    };
    let total = |amount: fn(&crate::retirement::YearRow) -> Cents| {
        projection
            .years
            .iter()
            .map(amount)
            .try_fold(Cents::ZERO, Cents::checked_add)
            .ok_or(TOO_LARGE)
    };
    Ok(DrawdownOptionSummary {
        id: id.into(),
        label: label.into(),
        is_current,
        ending_net_worth: end(projection),
        ending_net_worth_delta: end(projection)
            .checked_sub(end(baseline))
            .ok_or(TOO_LARGE)?,
        lifetime_taxes: projection.lifetime_tax,
        lifetime_tax_delta: projection
            .lifetime_tax
            .checked_sub(baseline.lifetime_tax)
            .ok_or(TOO_LARGE)?,
        lifetime_irmaa: total(|year| year.irmaa)?,
        lifetime_rmds: total(|year| year.rmd)?,
        total_spending: total(|year| year.spending)?,
        min_annual_spending: projection
            .years
            .iter()
            .map(|year| year.spending)
            .min()
            .unwrap_or_default(),
        first_shortfall_year: projection
            .years
            .iter()
            .find(|year| year.shortfall > Cents::ZERO)
            .map(|year| year.year),
    })
}

fn best_option<'a>(
    options: &'a [DrawdownOptionSummary],
    baseline: &DrawdownOptionSummary,
) -> Option<&'a str> {
    let shortfall =
        |option: &DrawdownOptionSummary| option.first_shortfall_year.unwrap_or(i32::MAX);
    // Ties favor the current plan, then the first displayed option.
    options
        .iter()
        .rev()
        .filter(|option| shortfall(option) >= shortfall(baseline))
        .max_by_key(|option| (option.ending_net_worth, option.is_current))
        .map(|option| option.id.as_str())
}
