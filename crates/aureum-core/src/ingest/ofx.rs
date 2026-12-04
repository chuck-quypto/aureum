//! OFX and QFX downloads, both the SGML form (OFX 1.x, where leaf elements
//! have no closing tag) and the XML form (OFX 2.x).
//!
//! Reads bank, card and investment statements: `STMTTRN` rows (including
//! the cash rows inside `INVBANKTRAN`), balances and `INVPOS`
//! positions. OFX amounts are already signed from the account holder's
//! side, matching the [`Batch`] convention. Investment accounts come in as
//! brokerage; the owner can mark retirement accounts after import.

use super::common::{
    ParseError, SyntheticIds, add_quantities, cents_text, decimal_text, fail, summarize,
};
use super::{
    AccountKind, Balance, Batch, Holding, HoldingsSnapshot, HoldingsValuation, SourceAccount,
    Transaction, is_date,
};
use crate::{asset_classes, money::Cents};
use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};

pub const SOURCE: &str = "ofx";
// Traversal, raw-row conversion and dropping the tree are recursive.
const MAX_ELEMENT_DEPTH: usize = 64;

/// Source-account aliases can describe the same positions in a different order.
pub fn same_positions<'a>(
    left: impl IntoIterator<Item = &'a Holding>,
    right: impl IntoIterator<Item = &'a Holding>,
) -> bool {
    let fields = |h: &'a Holding| {
        (
            h.symbol.trim(),
            &h.name,
            &h.quantity,
            &h.price,
            h.value,
            h.cost_basis,
        )
    };
    let mut left: Vec<_> = left.into_iter().map(fields).collect();
    let mut right: Vec<_> = right.into_iter().map(fields).collect();
    left.sort_unstable();
    right.sort_unstable();
    left == right
}

pub fn parse_ofx(text: &str, file_name: Option<&str>) -> Result<Batch, ParseError> {
    let Some(start) = text.to_ascii_uppercase().find("<OFX>") else {
        return fail("the file has no <OFX> element");
    };
    let root = parse_tree(&text[start..])?;
    let signon = root.find_path(&["SIGNONMSGSRSV1", "SONRS"]);
    let fi = signon.and_then(|e| e.child("FI"));
    let institution = fi
        .and_then(|e| e.child_text("ORG"))
        .filter(|org| !org.is_empty());
    let institution_id = fi
        .and_then(|e| e.child_text("FID"))
        .filter(|id| !id.is_empty())
        .or_else(|| {
            signon
                .and_then(|e| e.child_text("INTU.BID"))
                .filter(|id| !id.is_empty())
        });
    let securities: HashMap<_, _> = root
        .descendants("SECINFO")
        .into_iter()
        .filter(|info| info.closed)
        .filter_map(|info| {
            let id = security_id(info)?;
            let ticker = info.child_text("TICKER").filter(|t| !t.is_empty());
            Some((id, (ticker, info.child_text("SECNAME"))))
        })
        .collect();

    let mut batch = Batch {
        source: SOURCE.into(),
        file_name: file_name.map(str::to_owned),
        ..Default::default()
    };
    let mut skipped = Vec::new();
    let mut portfolios = BTreeMap::new();
    let mut disputed_dates = HashMap::<String, HashSet<String>>::new();
    let statements = ["STMTRS", "CCSTMTRS", "INVSTMTRS"]
        .iter()
        .flat_map(|name| root.descendants(name));
    for statement in statements {
        let Some(account) = statement_account(statement, institution, institution_id) else {
            skipped.push(format!("a {} without an account number", statement.name));
            continue;
        };
        let currency = statement.child_text("CURDEF").unwrap_or("USD");
        if currency != "USD" {
            skipped.push(format!("a statement in {currency} for {}", account.name));
            continue;
        }
        let id = account.source_account_id.clone();
        let label = account.name.clone();
        if !batch.accounts.iter().any(|a| a.source_account_id == id) {
            batch.accounts.push(account);
        } else if card_legacy_id(&id).is_some() {
            return fail("the file repeats a card ID; import one card statement at a time");
        }

        let mut ids = SyntheticIds::default();
        let mut seen: HashSet<String> = batch
            .transactions
            .iter()
            .filter(|t| t.source_account_id == id)
            .map(|t| t.source_txn_id.clone())
            .collect();
        for row in statement.descendants("STMTTRN") {
            if !uses_statement_currency(row) {
                skipped.push(format!("a foreign-currency transaction on {label}"));
                continue;
            }
            let date = row.child_text("DTPOSTED").and_then(ofx_date);
            let amount = row.child_text("TRNAMT").and_then(cents_text);
            let (Some(date), Some(amount)) = (date, amount) else {
                skipped.push(format!(
                    "a transaction without a valid date or amount on {label}"
                ));
                continue;
            };
            let name = row
                .child_text("NAME")
                .or_else(|| row.find_path(&["PAYEE", "NAME"]).map(|e| e.text.as_str()));
            let memo = row.child_text("MEMO").filter(|m| Some(*m) != name);
            let description = [name, memo]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ");
            let txn_id = match row.child_text("FITID").filter(|f| !f.is_empty()) {
                Some(fitid) => fitid.to_owned(),
                None => ids.next(&date, amount, &description),
            };
            if !seen.insert(txn_id.clone()) {
                skipped.push(format!("a repeated FITID on {label}"));
                continue;
            }
            batch.transactions.push(Transaction {
                source_account_id: id.clone(),
                source_txn_id: txn_id,
                date,
                amount,
                description,
                merchant: None,
                pending: false,
                category_hint: row.child_text("TRNTYPE").map(str::to_owned),
                raw: row.to_json(),
            });
        }

        let mut ledger_date = None;
        if let Some(ledger) = statement.child("LEDGERBAL") {
            match (
                ledger.child_text("BALAMT").and_then(cents_text),
                ledger.child_text("DTASOF").and_then(ofx_date),
            ) {
                (Some(balance), Some(as_of)) if uses_statement_currency(ledger) => {
                    ledger_date = Some(as_of.clone());
                    batch.balances.push(Balance {
                        source_account_id: id.clone(),
                        as_of,
                        balance,
                    });
                }
                _ => skipped.push(format!("the ledger balance of {label}")),
            }
        }

        let Some(list) = statement.child("INVPOSLIST") else {
            continue;
        };
        let positions = list.descendants("INVPOS");
        let as_of = statement
            .child_text("DTASOF")
            .and_then(ofx_date)
            .or_else(|| {
                statement
                    .child("INVTRANLIST")?
                    .child_text("DTEND")
                    .and_then(ofx_date)
            })
            .or_else(|| {
                positions
                    .iter()
                    .filter_map(|p| ofx_date(p.child_text("DTPRICEASOF")?))
                    .max()
            });
        let Some(as_of) = as_of else {
            skipped.push(format!("undated investment positions on {label}"));
            continue;
        };
        let mut complete = statement.closed
            && list.closed
            && list.text.is_empty()
            && list.contents_closed()
            && list
                .children
                .iter()
                .all(|entry| entry.name == "INVPOS" || !entry.descendants("INVPOS").is_empty());
        if !complete {
            skipped.push(format!(
                "an incomplete investment positions list on {label}"
            ));
        }
        let mut holdings = Vec::new();
        let mut symbols = HashMap::new();
        let mut sweep_value = 0i128;
        let mut dollar_positions = 0i128;
        let mut has_money_market = false;
        for position in positions {
            if !uses_statement_currency(position) {
                complete = false;
                skipped.push(format!("a foreign-currency position on {label}"));
                continue;
            }
            let security = security_id(position);
            let quantity = position
                .child_text("UNITS")
                .and_then(|u| decimal_text(u, 8));
            let value = position.child_text("MKTVAL").and_then(cents_text);
            let (Some(security), Some(quantity), Some(value)) = (security, quantity, value) else {
                complete = false;
                skipped.push(format!(
                    "a position without a security, units or value on {label}"
                ));
                continue;
            };
            let known = securities
                .get(&security)
                .or_else(|| securities.get(&(security.0, None)));
            let ticker = known.and_then(|k| k.0);
            if !root.closed && ticker.is_none() {
                complete = false;
                skipped.push(format!(
                    "an unresolved security in a truncated statement on {label}"
                ));
                continue;
            }
            let symbol = ticker.unwrap_or(security.0);
            let price = position
                .child_text("UNITPRICE")
                .and_then(|p| decimal_text(p, 8));
            let name = known.and_then(|k| k.1);
            if value.0 > 0 && !asset_classes::is_exchange_traded_fund(symbol, name) {
                let dollar_position = price.as_deref() == Some("1");
                let labels =
                    [name, position.child_text("MEMO")].map(|s| s.map(str::to_ascii_lowercase));
                let labeled_core = labels.iter().flatten().any(|label| {
                    label.contains("core position")
                        || label
                            .split(|c: char| !c.is_ascii_alphanumeric())
                            .any(|word| word == "sweep")
                });
                if dollar_position && labeled_core {
                    sweep_value += i128::from(value.0);
                } else {
                    if dollar_position {
                        dollar_positions += i128::from(value.0);
                    }
                    has_money_market |= labeled_core
                        || asset_classes::guess(symbol, name)
                            .is_some_and(|(class, _)| class == asset_classes::MONEY_MARKET)
                        || labels.iter().flatten().any(|label| {
                            label.contains("money market") || label.contains("money-market")
                        });
                }
            }
            if let Some(&(original, index)) = symbols.get(symbol) {
                let holding: &mut Holding = &mut holdings[index];
                if original == security
                    && let Some(quantity) = add_quantities(&holding.quantity, &quantity)
                    && let Some(value) = holding.value.0.checked_add(value.0)
                {
                    holding.quantity = quantity;
                    holding.value.0 = value;
                    if holding.price != price {
                        holding.price = None;
                    }
                } else {
                    complete = false;
                    skipped.push(format!(
                        "an ambiguous repeated investment symbol on {label}"
                    ));
                }
                continue;
            }
            symbols.insert(symbol, (security, holdings.len()));
            holdings.push(Holding {
                source_account_id: id.clone(),
                as_of: as_of.clone(),
                symbol: symbol.to_owned(),
                name: name.map(str::to_owned),
                quantity,
                price,
                value,
                cost_basis: None,
            });
        }
        let cash = statement.child("INVBAL").filter(|_| complete);
        let available = cash
            .filter(|c| c.closed && c.contents_closed() && uses_statement_currency(c))
            .and_then(|c| c.child_text("AVAILCASH"))
            .and_then(cents_text);
        let mut valuation = None;
        if cash.is_some() && ledger_date.as_ref() != Some(&as_of) {
            let remaining = available
                .map(|cash| i128::from(cash.0) - sweep_value.min(i128::from(cash.0.max(0))));
            let overlap = remaining
                .is_some_and(|cash| cash > 0 && (has_money_market || dollar_positions == cash));
            let total = remaining.filter(|_| !overlap).and_then(|cash| {
                let positions: i128 = holdings.iter().map(|h| i128::from(h.value.0)).sum();
                i64::try_from(positions + cash).ok().map(Cents)
            });
            if overlap {
                batch.warnings.push(format!(
                    "The investment balance for {label} was deferred because available cash may overlap with its holdings."
                ));
            } else if total.is_none() {
                skipped.push(format!("the investment cash balance of {label}"));
            }
            valuation = Some(HoldingsValuation {
                source_account_id: id.clone(),
                as_of: as_of.clone(),
                total,
            });
        }
        // A later balance can come from a different observation. Keep the explicit
        // debit with these positions so Investments can value the statement itself.
        if let Some(debit) = available.filter(|value| value.is_negative()) {
            let mut symbol = "Cash debit".to_owned();
            while symbols.contains_key(symbol.as_str()) {
                symbol.push_str(" (OFX)");
            }
            holdings.push(Holding {
                source_account_id: id.clone(),
                as_of: as_of.clone(),
                symbol,
                name: Some("Broker-reported cash debit".into()),
                quantity: "0".into(),
                price: None,
                value: debit,
                cost_basis: Some(debit),
            });
        }
        let observation = complete.then_some((holdings, valuation));
        match portfolios.entry((id, as_of)) {
            Entry::Vacant(entry) => {
                entry.insert(observation);
            }
            Entry::Occupied(mut entry) => {
                if let (Some((old, valuation)), Some((new, other))) = (entry.get(), &observation) {
                    if valuation != other || !same_positions(old, new) {
                        batch.warnings.push(format!("Independent OFX statements reported conflicting portfolios for {label} on {}. The previous snapshot was kept.", entry.key().1));
                        let (account, date) = entry.key();
                        disputed_dates
                            .entry(account.clone())
                            .or_default()
                            .insert(date.clone());
                        entry.insert(None);
                    }
                } else {
                    entry.insert(None);
                }
            }
        }
    }
    batch.balances.retain(|b| {
        !disputed_dates
            .get(&b.source_account_id)
            .is_some_and(|dates| dates.contains(&b.as_of))
    });
    for ((id, as_of), observation) in portfolios {
        batch.holdings_snapshots.push(HoldingsSnapshot {
            source_account_id: id,
            as_of,
            complete: observation.is_some(),
        });
        if let Some((holdings, valuation)) = observation {
            batch.holdings.extend(holdings);
            batch.holdings_valuations.extend(valuation);
        }
    }
    if batch.accounts.is_empty() {
        return fail("the file holds no bank, card or investment statement");
    }
    if !skipped.is_empty() {
        batch
            .warnings
            .push(summarize("rows were skipped", &skipped));
    }
    batch.validate().map_err(|e| ParseError(e.to_string()))?;
    Ok(batch)
}

fn uses_statement_currency(row: &Element) -> bool {
    // ORIGCURRENCY describes the original amount after it was converted to CURDEF.
    row.child("CURRENCY").is_none_or(|currency| {
        currency
            .child_text("CURSYM")
            .unwrap_or(&currency.text)
            .eq_ignore_ascii_case("USD")
    })
}

fn security_id(element: &Element) -> Option<(&str, Option<&str>)> {
    let secid = element.child("SECID")?;
    let id = secid.child_text("UNIQUEID").filter(|id| !id.is_empty())?;
    Some((id, secid.child_text("UNIQUEIDTYPE")))
}

fn statement_account(
    statement: &Element,
    institution: Option<&str>,
    institution_id: Option<&str>,
) -> Option<SourceAccount> {
    let (from, kind) = if let Some(from) = statement.child("BANKACCTFROM") {
        let kind = match from.child_text("ACCTTYPE").unwrap_or("") {
            "SAVINGS" | "MONEYMRKT" | "CD" => AccountKind::Savings,
            "CREDITLINE" => AccountKind::Loan,
            _ => AccountKind::Checking,
        };
        (from, kind)
    } else if let Some(from) = statement.child("CCACCTFROM") {
        (from, AccountKind::CreditCard)
    } else {
        (statement.child("INVACCTFROM")?, AccountKind::Brokerage)
    };
    let number = from.child_text("ACCTID").filter(|a| !a.is_empty())?;
    // Institution, number and (for banks) type together, so a credit union's
    // share and draft accounts under one member number stay apart.
    let explicit_issuer = from
        .child_text("BANKID")
        .filter(|id| !id.is_empty())
        .or_else(|| from.child_text("BROKERID").filter(|id| !id.is_empty()));
    let mut id = [explicit_issuer, Some(number), from.child_text("ACCTTYPE")]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(":");
    if kind == AccountKind::CreditCard && explicit_issuer.is_none() {
        let key = serde_json::json!([institution.map(str::to_lowercase), institution_id, id]);
        id = format!(" card {key}");
    }
    let mask: String = number
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let label = match kind {
        AccountKind::Savings => "Savings",
        AccountKind::Loan => "Credit line",
        AccountKind::CreditCard => "Card",
        AccountKind::Brokerage => "Investment",
        _ => "Checking",
    };
    Some(SourceAccount {
        source_account_id: id,
        name: format!("{} {label} ...{mask}", institution.unwrap_or(""))
            .trim()
            .to_owned(),
        institution: institution.map(str::to_owned),
        kind,
        mask: (kind != AccountKind::CreditCard
            || (mask.len() == 4 && mask.bytes().all(|b| b.is_ascii_digit())))
        .then_some(mask),
    })
}

/// The previous unscoped identity and whether this card names an issuer.
pub fn card_legacy_id(source_id: &str) -> Option<(String, bool)> {
    let (org, fid, legacy): (Option<String>, Option<String>, String) =
        serde_json::from_str(source_id.strip_prefix(" card ")?).ok()?;
    Some((legacy, org.is_some() || fid.is_some()))
}

/// `20260131`, `20260131120000.000[-5:EST]` -> `2026-01-31`.
fn ofx_date(text: &str) -> Option<String> {
    let digits = text.get(..8)?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let iso = format!("{}-{}-{}", &digits[..4], &digits[4..6], &digits[6..]);
    is_date(&iso).then_some(iso)
}

#[derive(Debug, Default)]
struct Element {
    name: String,
    text: String,
    children: Vec<Element>,
    closed: bool,
}

impl Element {
    fn contents_closed(&self) -> bool {
        self.children.iter().all(|child| {
            (child.closed || (child.children.is_empty() && !child.text.is_empty()))
                && child.contents_closed()
        })
    }

    fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.name == name)
    }

    fn child_text(&self, name: &str) -> Option<&str> {
        self.child(name).map(|c| c.text.as_str())
    }

    fn find_path(&self, path: &[&str]) -> Option<&Element> {
        path.iter().try_fold(self, |element, name| {
            element
                .child(name)
                .or_else(|| element.descendants(name).into_iter().next())
        })
    }

    fn descendants(&self, name: &str) -> Vec<&Element> {
        let mut found = Vec::new();
        for child in &self.children {
            if child.name == name {
                found.push(child);
            } else {
                found.extend(child.descendants(name));
            }
        }
        found
    }

    fn to_json(&self) -> serde_json::Value {
        if self.children.is_empty() {
            return serde_json::Value::String(self.text.clone());
        }
        let mut map = serde_json::Map::new();
        for child in &self.children {
            map.insert(child.name.clone(), child.to_json());
        }
        serde_json::Value::Object(map)
    }
}

/// Builds the element tree. A leaf opened and given text is closed by the
/// next tag when the file leaves it open, which is how SGML OFX is written.
fn parse_tree(text: &str) -> Result<Element, ParseError> {
    let mut stack = vec![Element::default()];
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        let content = decode(rest[..open].trim());
        if !content.is_empty() {
            let top = stack.last_mut().expect("root stays on the stack");
            top.text.push_str(&content);
        }
        rest = &rest[open..];
        let close = if rest.starts_with("<!--") {
            rest.find("-->").map(|i| i + 3)
        } else {
            rest.find('>').map(|i| i + 1)
        };
        let Some(close) = close else {
            return fail("the file ends inside a tag");
        };
        let tag = &rest[1..close - 1];
        rest = &rest[close..];
        if tag.starts_with('?') || tag.starts_with('!') {
            continue;
        }
        // An open leaf with text is complete once another tag begins.
        if stack.len() > 1 && !stack.last().unwrap().text.is_empty() {
            let leaf_name = stack.last().unwrap().name.clone();
            if tag
                .strip_prefix('/')
                .map(str::trim)
                .map(str::to_ascii_uppercase)
                != Some(leaf_name)
            {
                close_top(&mut stack);
            }
        }
        if let Some(name) = tag.strip_prefix('/') {
            let name = name.trim().to_ascii_uppercase();
            let Some((depth, _)) = stack
                .iter()
                .enumerate()
                .skip(1)
                .rfind(|(_, e)| e.name == name)
            else {
                return fail(format!("</{name}> closes an element that is not open"));
            };
            stack[depth].closed = true;
            while stack.len() > depth {
                close_top(&mut stack);
            }
        } else {
            if stack.len() > MAX_ELEMENT_DEPTH {
                return fail("the file has too many nested OFX elements");
            }
            let self_closing = tag.ends_with('/');
            let Some(name) = tag.trim_end_matches('/').split_whitespace().next() else {
                return fail("an opening tag has no element name");
            };
            let element = Element {
                name: name.to_ascii_uppercase(),
                closed: self_closing,
                ..Default::default()
            };
            if self_closing {
                stack.last_mut().unwrap().children.push(element);
            } else {
                stack.push(element);
            }
        }
    }
    while stack.len() > 1 {
        close_top(&mut stack);
    }
    let root = stack.pop().unwrap();
    root.children
        .into_iter()
        .find(|e| e.name == "OFX")
        .ok_or_else(|| ParseError("the file has no <OFX> element".into()))
}

fn close_top(stack: &mut Vec<Element>) {
    let element = stack.pop().expect("caller keeps the root");
    stack
        .last_mut()
        .expect("root stays on the stack")
        .children
        .push(element);
}

fn decode(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let entity = rest.find(';').map(|end| (&rest[1..end], end));
        let decoded = entity.and_then(|(name, end)| {
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                _ => {
                    let code = name.strip_prefix('#')?;
                    let code = match code.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => code.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((c, end))
        });
        match decoded {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::money::Cents;

    const SGML: &str = "OFXHEADER:100\r\nDATA:OFXSGML\r\nVERSION:102\r\nCHARSET:1252\r\n\r\n\
<OFX>\r\n<SIGNONMSGSRSV1><SONRS><STATUS><CODE>0<SEVERITY>INFO</STATUS>\r\n\
<DTSERVER>20260201120000[-5:EST]<LANGUAGE>ENG<FI><ORG>Synthetic Bank<FID>1</FI><INTU.BID>1</SONRS></SIGNONMSGSRSV1>\r\n\
<BANKMSGSRSV1><STMTTRNRS><TRNUID>1<STMTRS><CURDEF>USD\r\n\
<BANKACCTFROM><BANKID>111<ACCTID>000123456789<ACCTTYPE>CHECKING</BANKACCTFROM>\r\n\
<BANKTRANLIST><DTSTART>20260101<DTEND>20260131\r\n\
<STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20260105120000.000[-5:EST]<TRNAMT>-42.10<FITID>F1<NAME>GROCER &amp; CO<MEMO>CARD 1234</STMTTRN>\r\n\
<STMTTRN><TRNTYPE>CREDIT<DTPOSTED>20260115<TRNAMT>+2500.00<FITID>F2<NAME>PAYROLL</STMTTRN>\r\n\
<STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20260116<TRNAMT>-3.000<NAME>FEE</STMTTRN>\r\n\
</BANKTRANLIST><LEDGERBAL><BALAMT>1834.55<DTASOF>20260131</LEDGERBAL></STMTRS></STMTTRNRS></BANKMSGSRSV1>\r\n\
<CREDITCARDMSGSRSV1><CCSTMTTRNRS><CCSTMTRS><CURDEF>USD<CCACCTFROM><ACCTID>4111000011119999</CCACCTFROM>\r\n\
<BANKTRANLIST><STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20260110<TRNAMT>-19.99<FITID>C1<NAME>STREAMING</STMTTRN></BANKTRANLIST>\r\n\
<LEDGERBAL><BALAMT>-19.99<DTASOF>20260131</LEDGERBAL></CCSTMTRS></CCSTMTTRNRS></CREDITCARDMSGSRSV1>\r\n\
</OFX>\r\n";

    const XML: &str = include_str!("../../tests/fixtures/brokerage-statement.xml");

    #[test]
    fn reads_sgml_bank_and_card_statements() {
        const CARD_ID: &str = " card [\"synthetic bank\",\"1\",\"4111000011119999\"]";
        let batch = parse_ofx(SGML, Some("download.qfx")).unwrap();
        let accounts: Vec<_> = batch
            .accounts
            .iter()
            .map(|a| (a.source_account_id.as_str(), a.name.as_str(), a.kind))
            .collect();
        assert_eq!(
            accounts,
            [
                (
                    "111:000123456789:CHECKING",
                    "Synthetic Bank Checking ...6789",
                    AccountKind::Checking
                ),
                (
                    CARD_ID,
                    "Synthetic Bank Card ...9999",
                    AccountKind::CreditCard
                ),
            ]
        );
        let rows: Vec<_> = batch
            .transactions
            .iter()
            .map(|t| {
                (
                    t.source_account_id.as_str(),
                    t.date.as_str(),
                    t.amount,
                    t.description.as_str(),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "111:000123456789:CHECKING",
                    "2026-01-05",
                    Cents(-4210),
                    "GROCER & CO CARD 1234"
                ),
                (
                    "111:000123456789:CHECKING",
                    "2026-01-15",
                    Cents(250_000),
                    "PAYROLL"
                ),
                (
                    "111:000123456789:CHECKING",
                    "2026-01-16",
                    Cents(-300),
                    "FEE"
                ),
                (CARD_ID, "2026-01-10", Cents(-1999), "STREAMING"),
            ]
        );
        assert_eq!(batch.transactions[0].source_txn_id, "F1");
        assert!(
            batch.transactions[2]
                .source_txn_id
                .starts_with("2026-01-16:-3.00:")
        );
        assert_eq!(
            batch.transactions[0].category_hint.as_deref(),
            Some("DEBIT")
        );
        assert_eq!(batch.transactions[0].raw["FITID"], "F1");
        let balances: Vec<_> = batch
            .balances
            .iter()
            .map(|b| (b.as_of.as_str(), b.balance))
            .collect();
        assert_eq!(
            balances,
            [("2026-01-31", Cents(183_455)), ("2026-01-31", Cents(-1999))]
        );
        assert_eq!(batch.file_name.as_deref(), Some("download.qfx"));
        assert!(batch.warnings.is_empty(), "{:?}", batch.warnings);
    }

    #[test]
    fn reads_xml_investment_positions_and_cash_rows() {
        let batch = parse_ofx(XML, None).unwrap();
        assert_eq!(batch.accounts[0].kind, AccountKind::Brokerage);
        assert_eq!(batch.accounts[0].source_account_id, "broker.example:Z123");
        assert_eq!(batch.accounts[0].name, "Investment ...Z123");
        assert_eq!(batch.transactions[0].amount, Cents(1234));
        let holdings: Vec<_> = batch
            .holdings
            .iter()
            .map(|h| {
                (
                    h.symbol.as_str(),
                    h.name.as_deref(),
                    h.as_of.as_str(),
                    h.quantity.as_str(),
                    h.price.as_deref(),
                    h.value,
                )
            })
            .collect();
        assert_eq!(
            holdings,
            [
                (
                    "VTI",
                    Some("Total Market ETF"),
                    "2026-01-31",
                    "10.12345679",
                    Some("250.1"),
                    Cents(253_198)
                ),
                ("000000000", None, "2026-01-31", "5", Some("1"), Cents(500)),
            ]
        );
    }

    #[test]
    fn skips_bad_rows_and_rejects_files_without_statements() {
        let broken = SGML.replace("<DTPOSTED>20260115", "<DTPOSTED>2026");
        let batch = parse_ofx(&broken, None).unwrap();
        assert_eq!(batch.transactions.len(), 3);
        assert_eq!(
            batch.warnings,
            [
                "1 rows were skipped: a transaction without a valid date or amount on Synthetic Bank Checking ...6789"
            ]
        );
        let euro = SGML.replace(
            "<CURDEF>USD\r\n<BANKACCTFROM>",
            "<CURDEF>EUR\r\n<BANKACCTFROM>",
        );
        let batch = parse_ofx(&euro, None).unwrap();
        assert_eq!(batch.accounts.len(), 1);
        assert!(batch.transactions.iter().all(|t| t.amount == Cents(-1999)));
        assert_eq!(
            batch.warnings,
            ["1 rows were skipped: a statement in EUR for Synthetic Bank Checking ...6789"]
        );
        assert!(parse_ofx("hello", None).is_err());
        assert!(parse_ofx("<OFX><SIGNONMSGSRSV1></SIGNONMSGSRSV1></OFX>", None).is_err());
        assert!(parse_ofx("<OFX><STMTRS", None).is_err());
    }

    #[test]
    fn rejects_tags_without_an_element_name() {
        for tag in ["<>", "< />", "</>"] {
            let text = SGML.replace("</OFX>", &format!("{tag}</OFX>"));
            assert!(parse_ofx(&text, None).is_err());
        }
    }

    #[test]
    fn skips_a_row_with_non_ascii_date_digits() {
        let text = SGML.replace("20260115", "202年15");
        let batch = parse_ofx(&text, None).unwrap();
        assert_eq!(batch.transactions.len(), 3);
        assert_eq!(batch.warnings.len(), 1);
    }

    #[test]
    fn accepts_64_levels_and_rejects_deeper_elements() {
        let text = |leaf: &str| {
            SGML.replace(
                "</OFX>",
                &format!(
                    "{}{leaf}{}</OFX>",
                    "<GROUP>".repeat(63),
                    "</GROUP>".repeat(63)
                ),
            )
        };
        assert!(parse_ofx(&text(""), None).is_ok());
        for leaf in ["<ITEM/>", "<ITEM></ITEM>"] {
            assert!(parse_ofx(&text(leaf), None).is_err());
        }
    }

    #[test]
    fn decodes_entities() {
        assert_eq!(
            decode("A &amp; B &lt;&#39;&#x41;&gt; &bogus; &"),
            "A & B <'A> &bogus; &"
        );
    }
}
