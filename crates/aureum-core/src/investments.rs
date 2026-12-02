use crate::{
    MoneyInput, MoneyOutput, accounts::validate_date, imports::identifier, money_from_cents,
    roundtrip_usd,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Security {
    pub id: String,
    pub name: String,
    pub ticker: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Holding {
    pub security_id: String,
    pub quantity: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Price {
    pub security_id: String,
    pub as_of: String,
    pub price: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub schema_version: u32,
    pub source_namespace: String,
    pub batch_id: String,
    pub source_account_id: String,
    pub as_of: String,
    pub currency: String,
    pub complete: bool,
    pub limitations: String,
    pub securities: Vec<Security>,
    pub holdings: Vec<Holding>,
    pub prices: Vec<Price>,
    pub cash: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub id: String,
    pub account_id: String,
    pub authoritative: bool,
    pub batch: Batch,
}
#[derive(Serialize)]
pub struct Position {
    pub security_id: String,
    pub quantity: String,
    pub price: Option<Price>,
    pub stale_price: bool,
    pub value: Option<MoneyOutput>,
}
#[derive(Serialize)]
pub struct Valuation {
    pub positions: Vec<Position>,
    pub cash: Option<MoneyOutput>,
    pub known_total: MoneyOutput,
    pub complete: bool,
    pub lots_available: bool,
}
fn text(v: &str, limit: usize) -> bool {
    !v.is_empty() && v.trim() == v && v.len() <= limit && !v.chars().any(char::is_control)
}
// Exact nonnegative quantities/prices use eight decimal places and bounded i64 units.
pub(crate) fn units(v: &str) -> Result<i128, &'static str> {
    let invalid = "INVALID_INVESTMENT_DECIMAL";
    if v.len() > 28 {
        return Err(invalid);
    }
    let (w, f) = v.split_once('.').unwrap_or((v, ""));
    if w.is_empty()
        || !w.bytes().all(|b| b.is_ascii_digit())
        || (w.len() > 1 && w.starts_with('0'))
        || f.len() > 8
        || !f.bytes().all(|b| b.is_ascii_digit())
        || (v.contains('.') && f.is_empty())
    {
        return Err(invalid);
    }
    let fraction = if f.is_empty() {
        0
    } else {
        f.parse::<i128>().map_err(|_| invalid)?
    };
    let n = w
        .parse::<i128>()
        .map_err(|_| invalid)?
        .checked_mul(100000000)
        .and_then(|n| n.checked_add(fraction * 10i128.pow(8 - f.len() as u32)))
        .ok_or(invalid)?;
    i64::try_from(n).map(i128::from).map_err(|_| invalid)
}
pub(crate) fn validate_security(s: &Security) -> Result<(), &'static str> {
    if !identifier(&s.id) || !text(&s.name, 120) || s.ticker.as_ref().is_some_and(|t| !text(t, 32))
    {
        return Err("INVALID_SECURITY_IDENTITY");
    }
    Ok(())
}
pub fn validate(b: &Batch) -> Result<(), &'static str> {
    if b.schema_version != 1
        || b.currency != "USD"
        || !b.complete
        || b.source_namespace == "chatgpt-finance"
    {
        return Err("UNSUPPORTED_INVESTMENT_BATCH");
    }
    if !identifier(&b.source_namespace)
        || !identifier(&b.batch_id)
        || !identifier(&b.source_account_id)
        || !text(&b.limitations, 1024)
        || b.securities.len() > 100
        || b.holdings.len() > 100
        || b.prices.len() > 100
    {
        return Err("INVALID_INVESTMENT_BATCH");
    }
    validate_date(Some(&b.as_of))?;
    let mut ids = HashSet::new();
    for s in &b.securities {
        validate_security(s)?;
        if !ids.insert(&s.id) {
            return Err("INVALID_SECURITY_IDENTITY");
        }
    }
    let mut seen = HashSet::new();
    for h in &b.holdings {
        if !ids.contains(&h.security_id) || !seen.insert(&h.security_id) {
            return Err("INVALID_HOLDING");
        }
        units(&h.quantity)?;
    }
    let mut seen = HashSet::new();
    for p in &b.prices {
        if !ids.contains(&p.security_id) || !seen.insert(&p.security_id) || p.as_of > b.as_of {
            return Err("INVALID_PRICE");
        }
        validate_date(Some(&p.as_of))?;
        units(&p.price)?;
    }
    if let Some(c) = &b.cash {
        let c = roundtrip_usd(MoneyInput {
            currency: "USD".into(),
            amount: c.clone(),
        })?;
        if c.cents.starts_with('-') {
            return Err("UNSUPPORTED_NEGATIVE_INVESTMENT_CASH");
        }
    }
    Ok(())
}
pub fn parse(payload: &str) -> Result<Batch, &'static str> {
    if payload.len() > 65536 {
        return Err("BATCH_TOO_LARGE");
    }
    let b = serde_json::from_str(payload).map_err(|_| "MALFORMED_INVESTMENT_BATCH")?;
    validate(&b)?;
    Ok(b)
}
pub fn value(b: &Batch) -> Result<Valuation, &'static str> {
    validate(b)?;
    let mut positions = Vec::new();
    let cash = b
        .cash
        .as_ref()
        .map(|c| {
            roundtrip_usd(MoneyInput {
                currency: "USD".into(),
                amount: c.clone(),
            })
        })
        .transpose()?;
    let mut total = cash
        .as_ref()
        .map(|c| c.cents.parse::<i128>())
        .transpose()
        .map_err(|_| "INVALID_INVESTMENT_CASH")?
        .unwrap_or(0);
    let mut complete = cash.is_some();
    for h in &b.holdings {
        let price = b
            .prices
            .iter()
            .find(|p| p.security_id == h.security_id)
            .cloned();
        let value = if let Some(p) = &price {
            let n = units(&h.quantity)? * units(&p.price)?;
            let divisor = 100000000000000i128;
            let mut cents = n / divisor;
            let remainder = n % divisor;
            if remainder > divisor / 2 || (remainder == divisor / 2 && cents % 2 == 1) {
                cents += 1;
            }
            total += cents;
            Some(money_from_cents(cents))
        } else {
            complete = false;
            None
        };
        positions.push(Position {
            security_id: h.security_id.clone(),
            quantity: h.quantity.clone(),
            stale_price: price.as_ref().is_some_and(|p| p.as_of < b.as_of),
            price,
            value,
        });
    }
    Ok(Valuation {
        positions,
        cash,
        known_total: money_from_cents(total),
        complete,
        lots_available: false,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountValue {
    pub id: String,
    pub amount: Option<String>,
    pub as_of: Option<String>,
}
#[derive(Serialize)]
pub struct AccountReport {
    pub account_id: String,
    pub snapshot: Option<Snapshot>,
    pub valuation: Option<Valuation>,
    pub stale_holdings: bool,
    pub account_value: Option<MoneyOutput>,
    pub account_as_of: Option<String>,
    pub difference: Option<MoneyOutput>,
}
pub fn report(
    snapshots: Vec<Snapshot>,
    accounts: Vec<AccountValue>,
    as_of: String,
) -> Result<Vec<AccountReport>, &'static str> {
    validate_date(Some(&as_of))?;
    if snapshots.len() > 100 || accounts.len() > 1000 {
        return Err("INVESTMENT_LIMIT");
    }
    let mut ids = HashSet::new();
    for a in &accounts {
        if !identifier(&a.id) || !ids.insert(&a.id) {
            return Err("INVALID_INVESTMENT_ACCOUNT");
        }
        validate_date(a.as_of.as_deref())?;
    }
    let mut seen = HashSet::new();
    for s in &snapshots {
        validate(&s.batch)?;
        if !identifier(&s.id) || !seen.insert(&s.id) || !ids.contains(&s.account_id) {
            return Err("INVALID_INVESTMENT_RECORD");
        }
    }
    accounts
        .into_iter()
        .map(|a| {
            let snapshot = snapshots
                .iter()
                .filter(|s| s.account_id == a.id && s.authoritative && s.batch.as_of <= as_of)
                .max_by(|a, b| a.batch.as_of.cmp(&b.batch.as_of))
                .cloned();
            let valuation = snapshot.as_ref().map(|s| value(&s.batch)).transpose()?;
            let account_value = a
                .amount
                .map(|amount| {
                    roundtrip_usd(MoneyInput {
                        currency: "USD".into(),
                        amount,
                    })
                })
                .transpose()?;
            let comparable = snapshot
                .as_ref()
                .is_some_and(|s| Some(&s.batch.as_of) == a.as_of.as_ref())
                && valuation
                    .as_ref()
                    .is_some_and(|v| v.complete && !v.positions.iter().any(|p| p.stale_price));
            let difference = if comparable {
                account_value
                    .as_ref()
                    .zip(valuation.as_ref())
                    .map(|(a, v)| {
                        Ok(money_from_cents(
                            a.cents.parse::<i128>().map_err(|_| "INVALID_USD_AMOUNT")?
                                - v.known_total
                                    .cents
                                    .parse::<i128>()
                                    .map_err(|_| "INVALID_USD_AMOUNT")?,
                        ))
                    })
                    .transpose()?
            } else {
                None
            };
            let stale_holdings = snapshot.as_ref().is_some_and(|s| s.batch.as_of < as_of);
            Ok(AccountReport {
                account_id: a.id,
                snapshot,
                valuation,
                stale_holdings,
                account_value,
                account_as_of: a.as_of,
                difference,
            })
        })
        .collect()
}
