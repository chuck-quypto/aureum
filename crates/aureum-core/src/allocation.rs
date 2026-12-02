use crate::{
    Cents, MoneyInput, MoneyOutput, asset_classes, imports::identifier, investments,
    money_from_cents, roundtrip_usd,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetClass {
    pub id: String,
    pub name: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Classification {
    pub security_id: String,
    pub class_id: Option<String>,
    pub reason: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub class_id: String,
    pub percent: String,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub note: String,
    pub classes: Vec<AssetClass>,
    pub mappings: Vec<Classification>,
    pub overrides: Vec<Classification>,
    pub targets: Vec<Target>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    pub id: String,
    pub policy: Policy,
}
fn text(s: &str, max: usize) -> bool {
    !s.is_empty() && s.trim() == s && s.len() <= max && !s.chars().any(char::is_control)
}
fn percent(s: &str) -> Result<i128, &'static str> {
    let n = roundtrip_usd(MoneyInput {
        currency: "USD".into(),
        amount: s.into(),
    })
    .map_err(|_| "INVALID_TARGET_PERCENT")?;
    let n = n
        .cents
        .parse::<i128>()
        .map_err(|_| "INVALID_TARGET_PERCENT")?;
    if !(0..=10000).contains(&n) || s.starts_with('-') {
        return Err("INVALID_TARGET_PERCENT");
    }
    Ok(n)
}
pub fn validate(p: &Policy, securities: &[String]) -> Result<(), &'static str> {
    if !text(&p.note, 1024)
        || p.classes.len() > 32
        || p.mappings.len() > 1000
        || p.overrides.len() > 1000
        || p.targets.len() > 33
    {
        return Err("INVALID_ASSET_POLICY");
    }
    let mut classes = HashSet::new();
    for c in &p.classes {
        if !identifier(&c.id)
            || matches!(c.id.as_str(), "cash" | "unclassified")
            || !text(&c.name, 120)
            || !classes.insert(c.id.as_str())
        {
            return Err("INVALID_ASSET_CLASS");
        }
    }
    for rows in [&p.mappings, &p.overrides] {
        let mut seen = HashSet::new();
        for r in rows {
            if !securities.contains(&r.security_id)
                || !seen.insert(&r.security_id)
                || !text(&r.reason, 512)
                || r.class_id
                    .as_deref()
                    .is_some_and(|id| !classes.contains(id))
            {
                return Err("INVALID_SECURITY_CLASSIFICATION");
            }
        }
    }
    let mut seen = HashSet::new();
    let mut total = 0;
    for t in &p.targets {
        if (t.class_id != "cash" && !classes.contains(t.class_id.as_str()))
            || !seen.insert(&t.class_id)
        {
            return Err("INVALID_ASSET_TARGET");
        }
        total += percent(&t.percent)?;
    }
    if !p.targets.is_empty() && total != 10000 {
        return Err("TARGET_TOTAL_MUST_BE_100_PERCENT");
    }
    Ok(())
}
#[derive(Serialize)]
pub struct Component {
    pub account_id: String,
    pub snapshot_id: String,
    pub security_id: Option<String>,
    pub class_id: String,
    pub method: &'static str,
    pub reason: String,
    pub value: Option<MoneyOutput>,
}
#[derive(Serialize)]
pub struct Row {
    pub class_id: String,
    pub name: String,
    pub known_value: MoneyOutput,
    pub coordinate: i32,
    pub actual_percent: Option<String>,
    pub target_percent: Option<String>,
    pub target_value: Option<MoneyOutput>,
    pub drift_value: Option<MoneyOutput>,
    pub component_indices: Vec<usize>,
}
#[derive(Serialize)]
pub struct Report {
    pub as_of: String,
    pub known_total: MoneyOutput,
    pub complete: bool,
    pub gaps: Vec<String>,
    pub rows: Vec<Row>,
    pub components: Vec<Component>,
}
fn cents(v: &MoneyOutput) -> Result<i128, &'static str> {
    v.cents.parse().map_err(|_| "INVALID_COMPONENT_VALUE")
}

/// A current holding whose value was reported by a broker or entered in the vault.
pub struct ValuedHolding {
    pub account_id: i64,
    pub security_id: String,
    pub symbol: String,
    pub name: Option<String>,
    pub value: Cents,
}

pub enum AllocationInput<'a> {
    Snapshots(Vec<investments::Snapshot>),
    Valued(&'a [ValuedHolding]),
}

impl From<Vec<investments::Snapshot>> for AllocationInput<'_> {
    fn from(snapshots: Vec<investments::Snapshot>) -> Self {
        Self::Snapshots(snapshots)
    }
}

fn assignment<'a>(
    policy: &'a Policy,
    security_id: &str,
) -> Option<(&'a Classification, &'static str)> {
    policy
        .overrides
        .iter()
        .find(|c| c.security_id == security_id)
        .map(|c| (c, "override"))
        .or_else(|| {
            policy
                .mappings
                .iter()
                .find(|c| c.security_id == security_id)
                .map(|c| (c, "mapping"))
        })
}

pub fn holding_class<'a>(
    policy: &'a Policy,
    security_id: &str,
    symbol: &str,
    name: Option<&str>,
) -> (Option<&'a str>, Option<&'static str>) {
    let has_class = |id: &str| policy.classes.iter().any(|c| c.id == id);
    if let Some((owner, _)) = assignment(policy, security_id) {
        return (
            owner.class_id.as_deref().filter(|id| has_class(id)),
            Some("Your choice"),
        );
    }
    match asset_classes::guess(symbol, name) {
        Some((id, basis)) if has_class(id) => (Some(id), Some(basis.as_str())),
        _ => (None, None),
    }
}

fn valued_components(
    holdings: &[ValuedHolding],
    policy: Option<&Policy>,
) -> Result<Vec<Component>, &'static str> {
    if let Some(p) = policy {
        // The vault keeps classifications for securities that are no longer held.
        let securities = p
            .mappings
            .iter()
            .chain(&p.overrides)
            .map(|c| c.security_id.clone())
            .collect::<Vec<_>>();
        validate(p, &securities)?;
    }
    Ok(holdings
        .iter()
        .map(|h| {
            let (class_id, basis) = policy.map_or((None, None), |p| {
                if h.symbol.eq_ignore_ascii_case("cash")
                    && p.targets.iter().any(|t| t.class_id == "cash")
                    && assignment(p, &h.security_id).is_none()
                {
                    (Some("cash"), Some("Investment cash"))
                } else {
                    holding_class(p, &h.security_id, &h.symbol, h.name.as_deref())
                }
            });
            Component {
                account_id: h.account_id.to_string(),
                snapshot_id: String::new(),
                security_id: Some(h.security_id.clone()),
                class_id: class_id.unwrap_or("unclassified").into(),
                method: "reported",
                reason: basis.unwrap_or("Unclassified").into(),
                value: Some(money_from_cents(i128::from(h.value.0))),
            }
        })
        .collect())
}

fn snapshot_components(
    snapshots: Vec<investments::Snapshot>,
    accounts: Vec<String>,
    policy: Option<&Policy>,
    as_of: &str,
) -> Result<(Vec<Component>, Vec<String>), &'static str> {
    let securities = snapshots
        .iter()
        .flat_map(|s| s.batch.securities.iter().map(|s| s.id.clone()))
        .collect::<Vec<_>>();
    if let Some(p) = policy {
        validate(p, &securities)?;
    }
    let reports = investments::report(
        snapshots,
        accounts
            .into_iter()
            .map(|id| investments::AccountValue {
                id,
                amount: None,
                as_of: None,
            })
            .collect(),
        as_of.to_owned(),
    )?;
    let mut gaps = Vec::new();
    let mut components = Vec::new();
    if reports.is_empty() {
        gaps.push("No investment accounts".into());
    }
    for r in reports {
        let (Some(s), Some(v)) = (r.snapshot, r.valuation) else {
            gaps.push(format!(
                "Account {}: no authoritative snapshot on or before report date",
                r.account_id
            ));
            continue;
        };
        if r.stale_holdings {
            gaps.push(format!(
                "Account {}: Older holdings dated {}",
                r.account_id, s.batch.as_of
            ));
        }
        for position in v.positions {
            if position.value.is_none() {
                gaps.push(format!(
                    "Account {} / {}: missing price",
                    r.account_id, position.security_id
                ));
            }
            if position.stale_price {
                gaps.push(format!(
                    "Account {} / {}: earlier price date",
                    r.account_id, position.security_id
                ));
            }
            let assignment = policy.and_then(|p| assignment(p, &position.security_id));
            components.push(Component {
                account_id: r.account_id.clone(),
                snapshot_id: s.id.clone(),
                security_id: Some(position.security_id),
                class_id: assignment
                    .and_then(|(c, _)| c.class_id.clone())
                    .unwrap_or_else(|| "unclassified".into()),
                method: assignment.map(|(_, m)| m).unwrap_or("unclassified"),
                reason: assignment
                    .map(|(c, _)| c.reason.clone())
                    .unwrap_or_else(|| "No security-ID mapping or owner override".into()),
                value: position.value,
            });
        }
        if v.cash.is_none() {
            gaps.push(format!("Account {}: missing investment cash", r.account_id));
        }
        components.push(Component {
            account_id: r.account_id,
            snapshot_id: s.id,
            security_id: None,
            class_id: "cash".into(),
            method: "cash",
            reason: "Explicit investment cash component".into(),
            value: v.cash,
        });
    }
    Ok((components, gaps))
}

pub fn calculate<'a>(
    input: impl Into<AllocationInput<'a>>,
    accounts: Vec<String>,
    policy: Option<Policy>,
    as_of: String,
) -> Result<Report, &'static str> {
    let (components, gaps) = match input.into() {
        AllocationInput::Snapshots(snapshots) => {
            snapshot_components(snapshots, accounts, policy.as_ref(), &as_of)?
        }
        AllocationInput::Valued(holdings) => {
            (valued_components(holdings, policy.as_ref())?, Vec::new())
        }
    };
    let complete = gaps.is_empty();
    let mut groups = BTreeMap::from([
        ("cash".to_owned(), "Investment cash".to_owned()),
        ("unclassified".to_owned(), "Unclassified".to_owned()),
    ]);
    if let Some(p) = &policy {
        for c in &p.classes {
            groups.insert(c.id.clone(), c.name.clone());
        }
    }
    let total = components
        .iter()
        .filter_map(|c| c.value.as_ref())
        .map(cents)
        .collect::<Result<Vec<_>, _>>()?
        .iter()
        .sum::<i128>();
    let compare = complete && total > 0 && policy.as_ref().is_some_and(|p| !p.targets.is_empty());
    let mut targets = BTreeMap::new();
    if compare {
        let mut residuals = Vec::new();
        let mut assigned = 0;
        for t in &policy.as_ref().ok_or("INVALID_ASSET_POLICY")?.targets {
            let n = total * percent(&t.percent)?;
            let amount = n / 10000;
            targets.insert(t.class_id.clone(), amount);
            assigned += amount;
            residuals.push((t.class_id.clone(), n % 10000));
        }
        residuals.sort_by(|(a, x), (b, y)| y.cmp(x).then_with(|| a.cmp(b)));
        for (id, _) in residuals
            .iter()
            .take(usize::try_from(total - assigned).map_err(|_| "INVALID_ASSET_TARGET")?)
        {
            *targets.get_mut(id).ok_or("INVALID_ASSET_TARGET")? += 1;
        }
    }
    let mut rows = Vec::new();
    for (id, name) in groups {
        let indices = components
            .iter()
            .enumerate()
            .filter(|(_, c)| c.class_id == id)
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        let value = indices
            .iter()
            .filter_map(|i| components[*i].value.as_ref())
            .map(cents)
            .collect::<Result<Vec<_>, _>>()?
            .iter()
            .sum::<i128>();
        let actual_percent = if complete && total > 0 {
            let n = value.abs() * 10000;
            let mut bps = n / total;
            let r = n % total;
            if r > total - r || (r == total - r && bps % 2 == 1) {
                bps += 1;
            }
            let sign = if value < 0 && bps != 0 { "-" } else { "" };
            Some(format!("{sign}{}.{:02}", bps / 100, bps % 100))
        } else {
            None
        };
        let target_percent = policy.as_ref().filter(|p| !p.targets.is_empty()).map(|p| {
            p.targets
                .iter()
                .find(|t| t.class_id == id)
                .map(|t| t.percent.clone())
                .unwrap_or_else(|| "0.00".into())
        });
        let target = targets.get(&id).copied().unwrap_or(0);
        rows.push(Row {
            class_id: id,
            name,
            known_value: money_from_cents(value),
            coordinate: if total > 0 {
                i32::try_from(value * 10000 / total).map_err(|_| "INVALID_COMPONENT_VALUE")?
            } else {
                0
            },
            actual_percent,
            target_percent,
            target_value: compare.then(|| money_from_cents(target)),
            drift_value: compare.then(|| money_from_cents(value - target)),
            component_indices: indices,
        });
    }
    Ok(Report {
        as_of,
        known_total: money_from_cents(total),
        complete,
        gaps,
        rows,
        components,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::rng;

    #[test]
    fn targets_partition_every_cent_and_class_drifts_cancel() {
        let base_policy: Policy =
            serde_json::from_str(include_str!("../../../fixtures/asset-policy.json")).unwrap();
        let mut batch =
            investments::parse(include_str!("../../../fixtures/investment-snapshot.json")).unwrap();
        batch.holdings[0].quantity = "1".into();
        batch.prices[0].as_of = batch.as_of.clone();
        for seed in 1..=128 {
            let mut draw = rng(seed);
            let total = i128::from(1 + draw(if seed % 2 == 0 { 5 } else { 1_000_000 }));
            let equity = i128::from(draw(total as i64 + 1));
            let equity_bp = draw(10_001);
            let bond_bp = draw(10_001 - equity_bp);
            let classes = [
                ("equity", equity, equity_bp),
                ("bonds", 0, bond_bp),
                ("cash", total - equity, 10_000 - equity_bp - bond_bp),
            ];
            let mut policy = base_policy.clone();
            policy.targets = classes
                .map(|(id, _, bp)| Target {
                    class_id: id.into(),
                    percent: format!("{}.{:02}", bp / 100, bp % 100),
                })
                .into();
            batch.cash = Some(money_from_cents(total - equity).amount);
            batch.prices[0].price = money_from_cents(equity).amount;
            let snapshot = investments::Snapshot {
                id: "1".into(),
                account_id: "fund".into(),
                authoritative: true,
                batch: batch.clone(),
            };
            let run = |p| {
                calculate(
                    vec![snapshot.clone()],
                    vec!["fund".into()],
                    Some(p),
                    batch.as_of.clone(),
                )
                .unwrap()
            };
            let report = run(policy.clone());
            policy.targets.reverse();
            let reversed = run(policy);
            assert!(report.complete, "seed {seed}: {:?}", report.gaps);
            assert_eq!(cents(&report.known_total).unwrap(), total, "seed {seed}");
            let mut apportioned = 0;
            let mut drift = 0;
            let mut rounding_errors = Vec::new();
            assert_eq!(report.rows.len(), classes.len() + 1, "seed {seed}");
            for (id, value, bp) in classes.into_iter().chain([("unclassified", 0, 0)]) {
                let row = report.rows.iter().find(|r| r.class_id == id).unwrap();
                let other = reversed.rows.iter().find(|r| r.class_id == id).unwrap();
                assert_eq!(row.target_value, other.target_value, "seed {seed}, {id}");
                let target = cents(row.target_value.as_ref().unwrap()).unwrap();
                let difference = cents(row.drift_value.as_ref().unwrap()).unwrap();
                let error = target * 10_000 - total * i128::from(bp);
                assert!(error.abs() < 10_000, "seed {seed}, {id}");
                rounding_errors.push(error);
                assert_eq!(cents(&row.known_value).unwrap(), value, "seed {seed}");
                assert_eq!(difference, value - target, "seed {seed}");
                apportioned += target;
                drift += difference;
            }
            assert_eq!(apportioned, total, "seed {seed}");
            assert_eq!(drift, 0, "seed {seed}");
            // Largest remainders get the spare cents, so no two rounding errors differ by more than one cent.
            assert!(
                rounding_errors.iter().max().unwrap() - rounding_errors.iter().min().unwrap()
                    <= 10_000,
                "seed {seed}"
            );
        }
    }
}
