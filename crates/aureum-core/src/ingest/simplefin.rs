//! SimpleFIN Bridge (<https://www.simplefin.org/protocol.html>).
//!
//! The owner pastes a setup token, which is a base64 claim URL. Claiming it
//! once returns an access URL holding credentials; the shell does that and
//! the HTTP request, and this module only decodes the token and reads the
//! `/accounts` response into a [`Batch`].
//!
//! SimpleFIN amounts are already the cash effect on the account (money in is
//! positive), and a card balance owed is negative, which is the [`Batch`]
//! convention. Dates are Unix timestamps; they are read as UTC dates.

use super::common::{ParseError, cents_text, decimal_text, fail};
use super::{AccountKind, Balance, Batch, Holding, HoldingsSnapshot, SourceAccount, Transaction};
use crate::money::Cents;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const SOURCE: &str = "simplefin";

pub struct AccountResponse {
    pub batch: Batch,
    pub complete_accounts: BTreeSet<String>,
    /// Candidate legacy IDs when the response can rule out another scope.
    pub legacy_accounts: BTreeMap<String, String>,
    /// Possible matching legacy IDs while a connection is unavailable.
    pub legacy_accounts_to_defer: BTreeMap<String, String>,
    /// Connection metadata can be omitted from the longer backfill reply.
    institutions: BTreeMap<String, String>,
    /// Reported claims to each bare ID, including claims from earlier replies in the sync.
    account_keys: BTreeMap<String, BTreeSet<String>>,
    /// None when the reply may be missing whole connections or unidentified accounts.
    linked_accounts: Option<BTreeSet<String>>,
}

impl AccountResponse {
    /// The bare account ID an older import used for this scoped key, when no
    /// other connection in this reply claims the same bare ID.
    pub fn unique_legacy_id(&self, key: &str) -> Option<String> {
        let (_, id) = scoped_account(key)?;
        (self.account_keys.get(&id)?.len() == 1).then_some(id)
    }

    pub fn confirms_unlinked(&self, key: &str) -> bool {
        self.linked_accounts.as_ref().is_some_and(|accounts| {
            !accounts.contains(key)
                && legacy_account_id(key).is_none_or(|legacy| !accounts.contains(&legacy))
        })
    }
}

fn account_key(connection: Option<&str>, id: &str) -> String {
    // Provider IDs are trimmed, so the leading space reserves a separate namespace.
    connection.map_or_else(
        || id.to_owned(),
        |conn| format!(" {}", serde_json::json!([conn, id])),
    )
}

/// The bare account ID that an older import used for this scoped key.
pub fn legacy_account_id(scoped_key: &str) -> Option<String> {
    scoped_account(scoped_key).map(|(_, id)| id)
}

fn scoped_account(key: &str) -> Option<(String, String)> {
    serde_json::from_str(key.strip_prefix(' ')?).ok()
}

/// Decodes a setup token into the claim URL to POST to.
pub fn claim_url(setup_token: &str) -> Result<String, ParseError> {
    let cleaned: String = setup_token.split_whitespace().collect();
    let bytes = base64_decode(&cleaned)
        .ok_or_else(|| ParseError("the setup token is not valid base64".into()))?;
    let url = String::from_utf8(bytes)
        .map_err(|_| ParseError("the setup token does not hold a URL".into()))?;
    if !url.starts_with("https://") {
        return fail("the setup token does not hold an https URL");
    }
    Ok(url)
}

/// Splits an access URL (`https://user:secret@host/path`) into the URL
/// without its credentials and the `Authorization` header value.
pub fn access_parts(access_url: &str) -> Result<(String, String), ParseError> {
    let Some(rest) = access_url.trim().strip_prefix("https://") else {
        return fail("the SimpleFIN access URL is not https");
    };
    let host_end = rest.find('/').unwrap_or(rest.len());
    let Some(at) = rest[..host_end].rfind('@') else {
        return fail("the SimpleFIN access URL has no credentials");
    };
    let url = format!("https://{}", rest[at + 1..].trim_end_matches('/'));
    let auth = format!("Basic {}", base64_encode(&rest.as_bytes()[..at]));
    Ok((url, auth))
}

/// Reads an `/accounts` response. `today` dates holdings, which SimpleFIN
/// reports without a date of their own.
pub fn parse_accounts(response: &str, today: &str) -> Result<Batch, ParseError> {
    parse_account_response(response, today).map(|response| response.batch)
}

/// Also identifies the returned accounts with complete transaction history.
pub fn parse_account_response(response: &str, today: &str) -> Result<AccountResponse, ParseError> {
    parse_account_response_with_prior(response, today, None)
}

/// For a backfill, the shorter reply can identify institutions and competing legacy claims.
pub fn parse_account_response_with_prior(
    response: &str,
    today: &str,
    prior: Option<&AccountResponse>,
) -> Result<AccountResponse, ParseError> {
    let value: Value = serde_json::from_str(response)
        .map_err(|e| ParseError(format!("the SimpleFIN response is not JSON: {e}")))?;
    let Some(accounts) = value.get("accounts").and_then(Value::as_array) else {
        return fail("the SimpleFIN response has no accounts list");
    };
    let mut institutions: BTreeMap<_, _> = value
        .get("connections")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|connection| {
            let id = text(connection, "conn_id")?;
            let institution = text(connection, "org_name")
                .or_else(|| text(connection, "org_url"))
                .or_else(|| text(connection, "name"))?;
            Some((id, institution))
        })
        .collect();
    let prior_institutions: BTreeMap<_, _> = prior
        .into_iter()
        .flat_map(|reply| &reply.batch.accounts)
        .filter_map(|a| Some((&a.source_account_id, a.institution.as_ref()?)))
        .collect();
    let mut batch = Batch {
        source: SOURCE.into(),
        ..Batch::default()
    };
    let mut unscoped_error = false;
    let mut failed_accounts = BTreeSet::new();
    let mut failed_connections = BTreeSet::new();
    let mut account_keys = prior.map_or_else(BTreeMap::new, |reply| reply.account_keys.clone());
    for message in value
        .get("errors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        batch.warnings.push(format!("SimpleFIN: {message}"));
        unscoped_error = true;
    }
    for error in value
        .get("errlist")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let message = text(error, "msg")
            .or_else(|| error.as_str().map(str::to_owned))
            .unwrap_or_else(|| error.to_string());
        batch.warnings.push(format!("SimpleFIN: {message}"));
        match (text(error, "conn_id"), text(error, "account_id")) {
            (Some(conn), Some(id)) => {
                let key = account_key(Some(&conn), &id);
                account_keys.entry(id).or_default().insert(key.clone());
                failed_accounts.insert(key);
            }
            (None, Some(id)) => {
                account_keys
                    .entry(id.clone())
                    .or_default()
                    .insert(id.clone());
                failed_accounts.insert(id);
            }
            (Some(conn), None) => {
                failed_connections.insert(conn);
            }
            (None, None) => unscoped_error = true,
        }
    }
    let mut roster_incomplete = unscoped_error || !failed_connections.is_empty();
    let mut skipped = 0;
    let mut complete_accounts = BTreeSet::new();
    let mut malformed_transactions = BTreeSet::new();
    let mut malformed_holdings = BTreeSet::new();
    let mut reported_accounts = BTreeSet::new();
    for account in accounts {
        let Some(id) = text(account, "id") else {
            roster_incomplete = true;
            skipped += 1;
            continue;
        };
        let connection = text(account, "conn_id");
        let key = account_key(connection.as_deref(), &id);
        reported_accounts.insert(key.clone());
        account_keys
            .entry(id.clone())
            .or_default()
            .insert(key.clone());
        let currency = account
            .get("currency")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if !currency.is_empty() && !currency.eq_ignore_ascii_case("USD") {
            let label = text(account, "name").unwrap_or_else(|| id.clone());
            batch.warnings.push(format!(
                "{label} ({id}) has currency \"{currency}\", not US dollars, and was left out."
            ));
            continue;
        }
        let account_healthy = !unscoped_error
            && !failed_accounts.contains(&id)
            && !failed_accounts.contains(&key)
            && (failed_connections.is_empty()
                || connection
                    .as_ref()
                    .is_some_and(|id| !failed_connections.contains(id)));
        let name = text(account, "name").unwrap_or_else(|| format!("Account {id}"));
        let institution = account
            .get("org")
            .and_then(|org| text(org, "name").or_else(|| text(org, "domain")))
            .or_else(|| institutions.get(connection.as_ref()?).cloned())
            .or_else(|| {
                let conn = connection.as_ref()?;
                prior_institutions
                    .get(&key)
                    .copied()
                    .or_else(|| prior?.institutions.get(conn))
                    .cloned()
            });
        let holdings = account.get("holdings").and_then(Value::as_array);
        if account.get("holdings").is_some() && holdings.is_none() {
            malformed_holdings.insert(key.clone());
        }
        batch.accounts.push(SourceAccount {
            source_account_id: key.clone(),
            kind: guess_kind(
                &name,
                holdings.is_some_and(|rows| !rows.is_empty()),
                account
                    .get("balance")
                    .and_then(amount)
                    .is_some_and(|b| b.0 < 0),
            ),
            name,
            institution,
            mask: None,
        });
        if let (Some(balance), Some(date)) = (
            account.get("balance").and_then(amount),
            account.get("balance-date").and_then(date),
        ) {
            // The Bridge can stamp a balance at the next UTC midnight.
            batch.balances.push(Balance {
                source_account_id: key.clone(),
                as_of: date.min(today.to_owned()),
                balance,
            });
        }
        let transactions = match account.get("transactions") {
            Some(Value::Array(rows)) => {
                if account_healthy {
                    complete_accounts.insert(key.clone());
                }
                rows.as_slice()
            }
            None => &[],
            Some(_) => {
                malformed_transactions.insert(key.clone());
                batch.warnings.push(
                    "SimpleFIN sent an unreadable transaction list. Its history will be retried."
                        .into(),
                );
                &[]
            }
        };
        for t in transactions {
            let (Some(txn_id), Some(when), Some(value)) = (
                text(t, "id"),
                t.get("posted")
                    .and_then(date)
                    .or_else(|| t.get("transacted_at").and_then(date)),
                t.get("amount").and_then(amount),
            ) else {
                skipped += 1;
                malformed_transactions.insert(key.clone());
                continue;
            };
            let payee = text(t, "payee");
            batch.transactions.push(Transaction {
                source_account_id: key.clone(),
                source_txn_id: txn_id,
                date: when,
                amount: value,
                description: text(t, "description")
                    .or_else(|| payee.clone())
                    .unwrap_or_else(|| "(no description)".into()),
                merchant: payee,
                // A posted time of 0 is how some banks mark a pending row.
                pending: t.get("pending").and_then(Value::as_bool).unwrap_or(false)
                    || t.get("posted").and_then(timestamp) == Some(0),
                category_hint: None,
                raw: t.clone(),
            });
        }
        for h in holdings.into_iter().flatten() {
            let (Some(symbol), Some(value), Ok(shares), Ok(price)) = (
                text(h, "symbol").or_else(|| text(h, "description")),
                h.get("market_value").and_then(amount),
                holding_decimal(h, "shares"),
                holding_decimal(h, "price"),
            ) else {
                skipped += 1;
                malformed_holdings.insert(key.clone());
                continue;
            };
            batch.holdings.push(Holding {
                source_account_id: key.clone(),
                as_of: today.to_owned(),
                name: text(h, "description").filter(|d| *d != symbol),
                symbol,
                quantity: shares.unwrap_or_else(|| "0".into()),
                price,
                value,
                cost_basis: cost_basis(h, value),
            });
        }
        batch.holdings_snapshots.push(HoldingsSnapshot {
            source_account_id: key.clone(),
            as_of: today.to_owned(),
            complete: account_healthy && holdings.is_some() && !malformed_holdings.contains(&key),
        });
    }
    complete_accounts.retain(|key| !malformed_transactions.contains(key));
    if !malformed_holdings.is_empty() {
        batch
            .holdings
            .retain(|h| !malformed_holdings.contains(&h.source_account_id));
        batch
            .warnings
            .push("SimpleFIN deferred holdings snapshots with unreadable positions.".into());
    }
    if skipped > 0 {
        batch.warnings.push(format!(
            "{skipped} SimpleFIN rows had no id, date or amount and were skipped."
        ));
    }
    let mut legacy_accounts = BTreeMap::new();
    let mut legacy_accounts_to_defer = BTreeMap::new();
    if let Some(prior) = prior {
        for (conn, institution) in &prior.institutions {
            institutions
                .entry(conn.clone())
                .or_insert_with(|| institution.clone());
        }
    }
    for account in &batch.accounts {
        let key = &account.source_account_id;
        let Some((connection, id)) = scoped_account(key) else {
            continue;
        };
        if account_keys[&id].len() != 1 || failed_accounts.contains(&id) {
            continue;
        }
        let was_deferred =
            prior.is_some_and(|reply| reply.legacy_accounts_to_defer.contains_key(key));
        // An unidentified failed connection can still own the bare ID.
        let failed_scopes_known = !unscoped_error
            && !failed_connections.is_empty()
            && account.institution.as_ref().is_some_and(|institution| {
                failed_connections.iter().all(|failed| {
                    failed == &connection
                        || institutions
                            .get(failed)
                            .is_some_and(|other| other != institution)
                })
            });
        if !roster_incomplete {
            legacy_accounts.insert(key.clone(), id);
        } else if was_deferred || failed_scopes_known {
            legacy_accounts_to_defer.insert(key.clone(), id);
        }
    }
    let linked_accounts = (!roster_incomplete).then(|| {
        for key in failed_accounts {
            // An omitted account may still own a checkpoint under its bare ID.
            if reported_accounts.insert(key.clone())
                && let Some(legacy) = legacy_account_id(&key)
            {
                reported_accounts.insert(legacy);
            }
        }
        reported_accounts
    });
    Ok(AccountResponse {
        batch,
        complete_accounts,
        legacy_accounts,
        legacy_accounts_to_defer,
        institutions,
        account_keys,
        linked_accounts,
    })
}

/// The protocol means the total cost, but some institutions (Vanguard)
/// send cost per share. Taken as per share when that lands much nearer the
/// market value, unless `purchase_price` times shares confirms a total.
fn cost_basis(h: &Value, value: Cents) -> Option<Cents> {
    // A zero basis on a holding worth something (money market funds) means
    // the institution sent none.
    let basis = h
        .get("cost_basis")
        .and_then(amount)
        .filter(|b| b.0 != 0 || value.0 == 0)?;
    let number = |key| h.get(key).and_then(number_text)?.parse::<f64>().ok();
    let Some(shares) = number("shares").filter(|s| *s > 0.0) else {
        return Some(basis);
    };
    let as_total = basis.0 as f64;
    if number("purchase_price")
        .is_some_and(|p| (p * shares * 100.0 - as_total).abs() <= as_total.abs() * 0.01 + 100.0)
    {
        return Some(basis);
    }
    let per_share = as_total * shares;
    let distance = |x: f64| (x.max(1.0) / (value.0 as f64).max(1.0)).ln().abs();
    if value.0 > 0 && basis.0 > 0 && distance(per_share) < distance(as_total) {
        Some(Cents(per_share.round() as i64))
    } else {
        Some(basis)
    }
}

/// SimpleFIN names no account type, so the name decides; the owner can
/// change the kind on the Accounts page.
pub fn guess_kind(name: &str, has_holdings: bool, owes: bool) -> AccountKind {
    let n = name.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| n.contains(w));
    if has(&[
        "401k",
        "401(k)",
        "403b",
        "ira",
        "roth",
        "hsa",
        "pension",
        "retirement",
        "457",
        "savings plan",
        "health savings",
        "thrift",
        "deferred comp",
    ]) {
        AccountKind::Retirement
    } else if has(&[
        "credit",
        "card",
        "visa",
        "mastercard",
        "amex",
        "platinum",
        "sapphire",
        "quicksilver",
        "spark",
        "savor",
        "venture",
        "blue cash",
        "freedom",
    ]) {
        AccountKind::CreditCard
    } else if has(&["mortgage", "loan", "heloc", "equity line", "auto"]) {
        AccountKind::Loan
    } else if owes && !has_holdings {
        AccountKind::CreditCard
    } else if has(&["saving", "money market", "certificate", " cd"]) {
        AccountKind::Savings
    } else if has_holdings || has(&["brokerage", "invest", "trading", "individual", "joint"]) {
        AccountKind::Brokerage
    } else if has(&["checking", "chk", "spend", "share draft"]) {
        AccountKind::Checking
    } else {
        AccountKind::Other
    }
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(|x| match x {
            Value::String(s) => Some(s.trim().to_owned()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .filter(|s| !s.is_empty())
}

fn number_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn holding_decimal(row: &Value, key: &str) -> Result<Option<String>, ()> {
    match row.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.trim().is_empty() => Ok(None),
        Some(value) => number_text(value)
            .and_then(|n| decimal_text(&n, 8))
            .map(Some)
            .ok_or(()),
    }
}

fn amount(v: &Value) -> Option<crate::money::Cents> {
    cents_text(&number_text(v)?)
}

fn timestamp(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// A Unix timestamp as a UTC `YYYY-MM-DD`; 0 and negatives are not dates.
fn date(v: &Value) -> Option<String> {
    let seconds = timestamp(v)?;
    (seconds > 0).then(|| date_from_unix(seconds))
}

pub fn date_from_unix(seconds: i64) -> String {
    crate::reports::date_from_unix_days(seconds.div_euclid(86_400))
}

fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[(n >> (18 - 6 * i) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| -> Option<u32> {
        Some(u32::from(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        }))
    };
    let trimmed = text.trim_end_matches('=');
    let mut out = Vec::with_capacity(trimmed.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0;
    for &c in trimmed.as_bytes() {
        buffer = (buffer << 6) | value(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const RESPONSE: &str = r#"{
      "errors": ["Connection to Chase may need attention"],
      "connections": [{"conn_id": "CON-3", "org_name": "Fidelity", "name": "My Fidelity"}],
      "accounts": [
        {
          "org": {"domain": "chase.com", "name": "Chase", "sfin-url": "https://x"},
          "id": "ACT-1", "name": "Total Checking", "currency": "USD",
          "balance": "1520.75", "available-balance": "1500.00", "balance-date": 1793232000,
          "transactions": [
            {"id": "T1", "posted": 1792800000, "amount": "-45.10", "description": "WHOLE FOODS #12", "payee": "Whole Foods"},
            {"id": "T2", "posted": 0, "transacted_at": 1793145600, "amount": "-9.99", "description": "NETFLIX", "pending": true},
            {"id": "T3", "posted": 1792886400, "amount": 2500, "description": "PAYROLL"},
            {"posted": 1792886400, "amount": "1.00", "description": "no id"}
          ]
        },
        {
          "org": {"domain": "amex.com"}, "id": "ACT-2", "name": "Platinum Card",
          "currency": "usd", "balance": "-850.25", "balance-date": 1793232000, "transactions": []
        },
        {
          "conn_id": "CON-3", "id": "ACT-3", "name": "Individual",
          "currency": "USD", "balance": "60000.00", "balance-date": 1793232000,
          "transactions": [],
          "holdings": [
            {"id": "H1", "symbol": "VTI", "description": "Vanguard Total Stock", "shares": "200.5", "market_value": "60000.00", "cost_basis": "40000.00"}
          ]
        },
        {"id": "ACT-4", "name": "Euro account", "currency": "EUR", "balance": "1", "balance-date": 1793232000}
      ]
    }"#;

    #[test]
    fn reads_accounts_transactions_balances_and_holdings() {
        let b = parse_accounts(RESPONSE, "2026-10-29").unwrap();
        assert!(b.validate().is_ok());
        assert_eq!(b.source, "simplefin");
        let kinds: Vec<_> = b
            .accounts
            .iter()
            .map(|a| (a.source_account_id.as_str(), a.kind))
            .collect();
        assert_eq!(
            kinds,
            [
                ("ACT-1", AccountKind::Checking),
                ("ACT-2", AccountKind::CreditCard),
                (" [\"CON-3\",\"ACT-3\"]", AccountKind::Brokerage)
            ]
        );
        assert_eq!(b.accounts[0].institution.as_deref(), Some("Chase"));
        assert!(
            b.warnings
                .iter()
                .any(|w| w.contains("Euro account (ACT-4)") && w.contains("\"EUR\""))
        );
        assert_eq!(b.accounts[1].institution.as_deref(), Some("amex.com"));
        assert_eq!(b.accounts[2].institution.as_deref(), Some("Fidelity"));

        assert_eq!(b.transactions.len(), 3);
        let t1 = &b.transactions[0];
        assert_eq!(
            (t1.date.as_str(), t1.amount, t1.pending),
            ("2026-10-24", Cents(-4510), false)
        );
        assert_eq!(t1.merchant.as_deref(), Some("Whole Foods"));
        let t2 = &b.transactions[1];
        assert!(t2.pending);
        assert_eq!(t2.date, "2026-10-28");
        assert_eq!(b.transactions[2].amount, Cents(250_000));

        assert_eq!(b.balances.len(), 3);
        assert_eq!(b.balances[1].balance, Cents(-85_025));
        assert_eq!(b.balances[0].as_of, "2026-10-29");
        let early = parse_accounts(RESPONSE, "2026-10-28").unwrap();
        assert_eq!(early.balances[0].as_of, "2026-10-28");

        assert_eq!(b.holdings.len(), 1);
        let h = &b.holdings[0];
        assert_eq!(
            (h.symbol.as_str(), h.quantity.as_str(), h.value),
            ("VTI", "200.5", Cents(6_000_000))
        );
        assert_eq!(h.cost_basis, Some(Cents(4_000_000)));
        assert_eq!(h.as_of, "2026-10-29");

        assert!(b.warnings.iter().any(|w| w.contains("may need attention")));
        assert!(
            b.warnings
                .iter()
                .any(|w| w.contains("Euro account") || w.contains("ACT-4"))
        );
        assert!(b.warnings.iter().any(|w| w.starts_with("1 SimpleFIN rows")));
    }

    #[test]
    fn backfill_keeps_account_specific_orgs_when_only_the_prior_reply_named_them() {
        let prior = r#"{"connections":[{"conn_id":"bank","org_name":"Group"}],
            "accounts":[{"id":"branch","conn_id":"bank","org":{"name":"Branch"}}]}"#;
        let prior = parse_account_response(prior, "2026-01-31").unwrap();
        let body =
            r#"{"accounts":[{"id":"branch","conn_id":"bank"},{"id":"new","conn_id":"bank"}]}"#;
        let backfill = parse_account_response_with_prior(body, "2026-01-31", Some(&prior)).unwrap();
        let accounts = &backfill.batch.accounts;
        assert_eq!(accounts[0].institution.as_deref(), Some("Branch"));
        assert_eq!(accounts[1].institution.as_deref(), Some("Group"));
    }

    #[test]
    fn setup_tokens_decode_to_claim_urls() {
        // base64("https://bridge.simplefin.org/simplefin/claim/demo")
        let token = "aHR0cHM6Ly9icmlkZ2Uuc2ltcGxlZmluLm9yZy9zaW1wbGVmaW4vY2xhaW0vZGVtbw=="; // gitleaks:allow (public demo token)
        assert_eq!(
            claim_url(&format!(" {token}\n")).unwrap(),
            "https://bridge.simplefin.org/simplefin/claim/demo"
        );
        assert!(claim_url("not base64!").is_err());
        // base64("http://insecure")
        assert!(claim_url("aHR0cDovL2luc2VjdXJl").is_err());
    }

    #[test]
    fn access_urls_split_into_url_and_basic_auth() {
        let (url, auth) =
            access_parts("https://user:secret@bridge.simplefin.org/simplefin/").unwrap();
        assert_eq!(url, "https://bridge.simplefin.org/simplefin");
        assert_eq!(auth, "Basic dXNlcjpzZWNyZXQ=");
        assert!(access_parts("https://bridge.simplefin.org/simplefin").is_err());
        assert!(access_parts("http://u:p@host/x").is_err());
        assert_eq!(base64_encode(b"ab"), "YWI=");
        assert_eq!(base64_encode(b"abc"), "YWJj");
        assert_eq!(
            base64_decode(&base64_encode(b"any bytes")).unwrap(),
            b"any bytes"
        );
    }

    #[test]
    fn guesses_kinds_from_real_names() {
        let kind = |name, holdings, owes| guess_kind(name, holdings, owes);
        assert_eq!(
            kind(
                "THE ACME MUTUAL EMPLOYEE SAVINGS PLAN (Self-Managed) - 012345",
                false,
                false
            ),
            AccountKind::Retirement
        );
        assert_eq!(
            kind(
                "Pat Doe - Roth IRA Brokerage Account (Managed) (1234)",
                true,
                false
            ),
            AccountKind::Retirement
        );
        for card in [
            "Quicksilver (1111)",
            "Spark Cash Select (2222)",
            "Blue Cash Preferred® (3333)",
        ] {
            assert_eq!(kind(card, false, false), AccountKind::CreditCard, "{card}");
        }
        assert_eq!(
            kind("Everyday account", false, true),
            AccountKind::CreditCard
        );
        assert_eq!(kind("Home mortgage", false, true), AccountKind::Loan);
        assert_eq!(
            kind("Online Savings (9012)", false, false),
            AccountKind::Savings
        );
    }

    #[test]
    fn cost_basis_per_share_is_scaled_to_a_total() {
        let basis = |h: Value, value| cost_basis(&h, Cents(value));
        // Vanguard: $37.43 a share, 476 shares, worth about $17,000.
        assert_eq!(
            basis(json!({"shares": "476", "cost_basis": "37.43"}), 1_700_000),
            Some(Cents(1_781_668))
        );
        // A real total stays as is.
        assert_eq!(
            basis(
                json!({"shares": "200.5", "cost_basis": "40000.00"}),
                6_000_000
            ),
            Some(Cents(4_000_000))
        );
        // The demo's split-adjusted AAPL: purchase_price confirms the total.
        assert_eq!(
            basis(
                json!({"shares": "550.0", "cost_basis": "55.00", "purchase_price": "0.10"}),
                10_588_480
            ),
            Some(Cents(5_500))
        );
        assert_eq!(basis(json!({"shares": "1"}), 100), None);
        assert_eq!(
            basis(
                json!({"shares": "880000", "cost_basis": "0.00"}),
                88_000_000
            ),
            None
        );
    }

    #[test]
    fn unix_dates() {
        assert_eq!(date_from_unix(0), "1970-01-01");
        assert_eq!(date_from_unix(951_782_400), "2000-02-29");
        assert_eq!(date_from_unix(1_793_232_000), "2026-10-29");
    }

    #[test]
    fn utc_midnight_and_zero_posted_timestamps_are_consistent() {
        let response = r#"{"accounts":[{"id":"checking",
            "balance":"10.00","balance-date":"1767225600","transactions":[
                {"id":"before","posted":1767225599,"amount":"-1.00"},
                {"id":"midnight","posted":"1767225600","amount":"-2.00"},
                {"id":"pending-number","posted":0,"transacted_at":1767225599,"amount":"-3.00"},
                {"id":"pending-string","posted":" 0 ","transacted_at":"1767225600","amount":"-4.00"}
            ]}]}"#;
        let batch = parse_accounts(response, "2025-12-31").unwrap();
        assert_eq!(batch.balances[0].as_of, "2025-12-31");
        let dates: Vec<_> = batch
            .transactions
            .iter()
            .map(|t| (t.source_txn_id.as_str(), t.date.as_str(), t.pending))
            .collect();
        assert_eq!(
            dates,
            [
                ("before", "2025-12-31", false),
                ("midnight", "2026-01-01", false),
                ("pending-number", "2025-12-31", true),
                ("pending-string", "2026-01-01", true),
            ]
        );
    }

    #[test]
    fn rejects_non_responses() {
        assert!(parse_accounts("[]", "2026-10-29").is_err());
        assert!(parse_accounts("nope", "2026-10-29").is_err());
    }
}
