use crate::{MoneyInput, MoneyOutput, imports::identifier, money_from_cents, roundtrip_usd};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    Exact,
    Proportional,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllocationInput {
    pub id: String,
    pub category_id: Option<String>,
    pub value: String,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub method: Method,
    pub rows: Vec<AllocationInput>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allocation {
    pub id: String,
    pub category_id: Option<String>,
    pub amount: String,
    pub weight: Option<String>,
}
#[derive(Serialize)]
pub struct Preview {
    pub parent: MoneyOutput,
    pub allocations: Vec<Allocation>,
}
fn cents(amount: &str) -> Result<i128, &'static str> {
    roundtrip_usd(MoneyInput {
        currency: "USD".into(),
        amount: amount.into(),
    })?
    .cents
    .parse()
    .map_err(|_| "INVALID_SPLIT_AMOUNT")
}
pub fn preview(parent: MoneyInput, plan: Plan) -> Result<Preview, &'static str> {
    let parent = roundtrip_usd(parent)?;
    if !(2..=100).contains(&plan.rows.len()) {
        return Err("SPLIT_ROW_LIMIT");
    }
    let mut ids = HashSet::new();
    for row in &plan.rows {
        if !identifier(&row.id)
            || !ids.insert(row.id.as_str())
            || row.category_id.as_deref().is_some_and(|id| !identifier(id))
            || row.value.len() > 21
        {
            return Err("INVALID_SPLIT");
        }
    }
    let parent_cents = cents(&parent.amount)?;
    let mut values = Vec::new();
    match plan.method {
        Method::Exact => {
            for row in &plan.rows {
                values.push(cents(&row.value)?);
            }
            if values.iter().sum::<i128>() != parent_cents {
                return Err("SPLIT_TOTAL_MISMATCH");
            }
        }
        Method::Proportional => {
            let weights = plan
                .rows
                .iter()
                .map(|r| {
                    r.value
                        .parse::<u32>()
                        .ok()
                        .filter(|w| (1..=1_000_000_000).contains(w) && w.to_string() == r.value)
                        .ok_or("INVALID_SPLIT_WEIGHT")
                })
                .collect::<Result<Vec<_>, _>>()?;
            let denominator = weights.iter().map(|w| i128::from(*w)).sum::<i128>();
            let mut residuals = Vec::new();
            for (index, weight) in weights.iter().enumerate() {
                // i64 cents times bounded integer weights fits exactly in i128, including MIN.
                let numerator = parent_cents.abs() * i128::from(*weight);
                values.push(numerator / denominator);
                residuals.push((index, numerator % denominator));
            }
            residuals.sort_by(|(a, ra), (b, rb)| {
                rb.cmp(ra)
                    .then_with(|| plan.rows[*a].id.cmp(&plan.rows[*b].id))
            });
            let remaining = usize::try_from(parent_cents.abs() - values.iter().sum::<i128>())
                .map_err(|_| "INVALID_SPLIT")?;
            for (index, _) in residuals.iter().take(remaining) {
                values[*index] += 1;
            }
            if parent_cents < 0 {
                for value in &mut values {
                    *value = -*value;
                }
            }
        }
    }
    let allocations = plan
        .rows
        .into_iter()
        .zip(values)
        .map(|(row, value)| Allocation {
            id: row.id,
            category_id: row.category_id,
            amount: money_from_cents(value).amount,
            weight: if plan.method == Method::Proportional {
                Some(row.value)
            } else {
                None
            },
        })
        .collect();
    Ok(Preview {
        parent,
        allocations,
    })
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplitSet {
    pub id: String,
    pub record_id: String,
    pub method: Method,
    pub allocations: Vec<Allocation>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Activity {
    pub record_id: String,
    pub source_key: [String; 3],
    pub active: bool,
    pub posted: bool,
    pub category_id: Option<String>,
    pub amount: String,
}
#[derive(Serialize)]
pub struct Line {
    pub record_id: String,
    pub set_id: Option<String>,
    pub allocation_id: Option<String>,
    pub category_id: Option<String>,
    pub value: MoneyOutput,
}
#[derive(Serialize)]
pub struct CategoryTotal {
    pub category_id: Option<String>,
    pub value: MoneyOutput,
}
#[derive(Serialize)]
pub struct Projection {
    pub lines: Vec<Line>,
    pub categories: Vec<CategoryTotal>,
    pub total: MoneyOutput,
    pub review_required: Vec<String>,
}
pub fn project(activities: Vec<Activity>, sets: Vec<SplitSet>) -> Result<Projection, &'static str> {
    if activities.len() > 1000 || sets.len() > 1000 {
        return Err("SPLIT_CONTEXT_LIMIT");
    }
    let mut records = HashMap::new();
    let mut active = HashSet::new();
    for row in &activities {
        if !identifier(&row.record_id)
            || row.source_key.iter().any(|id| !identifier(id))
            || row.category_id.as_deref().is_some_and(|id| !identifier(id))
            || records.insert(row.record_id.as_str(), row).is_some()
            || (row.active && !active.insert(&row.source_key))
        {
            return Err("INVALID_SPLIT_ACTIVITY");
        }
        cents(&row.amount)?;
    }
    let mut ids = HashSet::new();
    let mut latest = HashMap::new();
    for set in &sets {
        let id = set
            .id
            .parse::<i64>()
            .ok()
            .filter(|id| *id > 0 && id.to_string() == set.id)
            .ok_or("INVALID_SPLIT_SET")?;
        if !ids.insert(id) {
            return Err("INVALID_SPLIT_SET");
        }
        let parent = records
            .get(set.record_id.as_str())
            .ok_or("INVALID_SPLIT_PARENT")?;
        if !set.allocations.is_empty() {
            let input = Plan {
                method: set.method,
                rows: set
                    .allocations
                    .iter()
                    .map(|a| AllocationInput {
                        id: a.id.clone(),
                        category_id: a.category_id.clone(),
                        value: if set.method == Method::Proportional {
                            a.weight.clone().unwrap_or_default()
                        } else {
                            a.amount.clone()
                        },
                    })
                    .collect(),
            };
            if preview(
                MoneyInput {
                    currency: "USD".into(),
                    amount: parent.amount.clone(),
                },
                input,
            )?
            .allocations
                != set.allocations
            {
                return Err("INVALID_SPLIT_SET");
            }
        } else if set.method != Method::Exact {
            return Err("INVALID_SPLIT_SET");
        }
        let item = latest.entry(&parent.source_key).or_insert((id, set));
        if id > item.0 {
            *item = (id, set);
        }
    }
    let mut lines = Vec::new();
    let mut review_required = Vec::new();
    let mut totals = BTreeMap::new();
    for row in activities.iter().filter(|row| row.active && row.posted) {
        if let Some((_, set)) = latest
            .get(&row.source_key)
            .filter(|(_, s)| !s.allocations.is_empty())
        {
            if set.record_id != row.record_id {
                review_required.push(row.record_id.clone());
                continue;
            }
            for allocation in &set.allocations {
                lines.push(Line {
                    record_id: row.record_id.clone(),
                    set_id: Some(set.id.clone()),
                    allocation_id: Some(allocation.id.clone()),
                    category_id: allocation.category_id.clone(),
                    value: money_from_cents(cents(&allocation.amount)?),
                });
            }
        } else {
            lines.push(Line {
                record_id: row.record_id.clone(),
                set_id: None,
                allocation_id: None,
                category_id: row.category_id.clone(),
                value: money_from_cents(cents(&row.amount)?),
            });
        }
    }
    for line in &lines {
        *totals.entry(line.category_id.clone()).or_insert(0i128) += line
            .value
            .cents
            .parse::<i128>()
            .map_err(|_| "INVALID_SPLIT_AMOUNT")?;
    }
    let total = money_from_cents(totals.values().sum());
    Ok(Projection {
        lines,
        categories: totals
            .into_iter()
            .map(|(category_id, value)| CategoryTotal {
                category_id,
                value: money_from_cents(value),
            })
            .collect(),
        total,
        review_required,
    })
}
