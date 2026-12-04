//! Fidelity's Positions download (Accounts > Positions > Download), read for
//! the cost basis SimpleFIN does not send.

use super::common::{ParseError, decimal_text, fail};
use super::csv::records;
use crate::money::Cents;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Position {
    pub account_number: String,
    pub account_name: String,
    /// Without Fidelity's trailing `**` on money market funds.
    pub symbol: String,
    pub description: Option<String>,
    pub quantity: String,
    pub value: Option<Cents>,
    pub cost_basis: Option<Cents>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Positions {
    pub positions: Vec<Position>,
    pub unreadable_lots: Vec<UnreadableLot>,
    /// The download date from the file's footer, when it has one.
    pub downloaded: Option<String>,
}

/// Enough of a rejected row to keep a sibling lot from standing for the whole position.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct UnreadableLot {
    pub account_number: String,
    pub account_name: String,
    pub symbol: String,
}

pub fn parse_positions(text: &str) -> Result<Positions, ParseError> {
    let rows = records(text.strip_prefix('\u{feff}').unwrap_or(text))?;
    let Some(header_at) = rows.iter().position(|(_, r)| {
        let has = |name: &str| r.iter().any(|f| f.trim().eq_ignore_ascii_case(name));
        has("Symbol") && has("Quantity")
    }) else {
        return fail(
            "This does not look like a Fidelity Positions download: no Symbol and Quantity columns.",
        );
    };
    // Fidelity has changed the capitalization of its headings over time.
    let header: Vec<String> = rows[header_at]
        .1
        .iter()
        .map(|f| f.trim().to_ascii_lowercase())
        .collect();
    let column = |names: &[&str]| {
        header
            .iter()
            .position(|h| names.iter().any(|n| n.eq_ignore_ascii_case(h)))
    };
    let account = column(&["Account Number", "Account Name/Number"]);
    let account_name = column(&["Account Name"]);
    let symbol = column(&["Symbol"]).unwrap_or_default();
    let description = column(&["Description"]);
    let quantity = column(&["Quantity"]).unwrap_or_default();
    let value = column(&["Current Value"]);
    let basis = column(&["Cost Basis Total", "Cost Basis"]);
    let Some(account) = account else {
        return fail("The Positions download has no Account Number column.");
    };
    let get = |row: &[String], i: Option<usize>| -> Option<String> {
        let text = row.get(i?)?.trim();
        (!text.is_empty() && text != "--" && !text.eq_ignore_ascii_case("n/a"))
            .then(|| text.to_owned())
    };
    let money = |row: &[String], i| get(row, i).and_then(|t| Cents::parse_lenient(&t).ok());
    let mut positions = Vec::new();
    let mut unreadable_lots = Vec::new();
    let mut downloaded = None;
    for (_, row) in &rows[header_at + 1..] {
        if row.len() < 3 {
            let line = row.join(",");
            if let Some(date) = line.trim().strip_prefix("Date downloaded ") {
                downloaded = download_date(date);
                continue;
            }
        }
        let (Some(number), Some(sym)) = (
            get(row, Some(account)),
            get(row, Some(symbol)).filter(|s| !s.trim_end_matches('*').is_empty()),
        ) else {
            continue;
        };
        let raw_qty = get(row, Some(quantity));
        let qty = raw_qty
            .as_ref()
            .and_then(|q| decimal_text(&q.replace(',', ""), 8));
        let basis_text = get(row, basis);
        let cost_basis = basis_text
            .as_ref()
            .and_then(|t| Cents::parse_lenient(t).ok());
        if raw_qty.is_none()
            && basis_text.is_none()
            && (sym.eq_ignore_ascii_case("Pending Activity") || sym.ends_with("**"))
        {
            continue; // Fidelity lists unsized core cash and pending activity alongside lots.
        }
        let symbol = sym.trim_end_matches('*').to_owned();
        let account_name = mask_numbers(&get(row, account_name).unwrap_or_default());
        let Some(qty) = qty.filter(|_| basis_text.is_none() || cost_basis.is_some()) else {
            unreadable_lots.push(UnreadableLot {
                account_number: number,
                account_name,
                symbol,
            });
            continue;
        };
        positions.push(Position {
            account_number: number,
            account_name,
            symbol,
            description: get(row, description),
            quantity: qty,
            value: money(row, value),
            // Fidelity reports zero or no basis for cash and money market.
            cost_basis: cost_basis.filter(|c| c.0 > 0),
        });
    }
    Ok(Positions {
        positions,
        unreadable_lots,
        downloaded,
    })
}

/// Linked accounts can carry a full account number in their name; keep
/// only the last four digits of any run of five or more.
fn mask_numbers(name: &str) -> String {
    let mut out = String::new();
    let mut digits = String::new();
    let flush = |digits: &mut String, out: &mut String| {
        if digits.len() >= 5 {
            out.push('…');
            out.push_str(&digits[digits.len() - 4..]);
        } else {
            out.push_str(digits);
        }
        digits.clear();
    };
    for c in name.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else {
            flush(&mut digits, &mut out);
            out.push(c);
        }
    }
    flush(&mut digits, &mut out);
    out
}

/// `Oct-29-2026 10:15 a.m ET` as `2026-10-29`.
fn download_date(text: &str) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let date = text.trim().trim_matches('"').split_whitespace().next()?;
    let mut parts = date.split('-');
    let month = parts.next()?;
    let month = MONTHS.iter().position(|m| *m == month)? + 1;
    let day: u32 = parts.next()?.parse().ok()?;
    let year: u32 = parts.next()?.parse().ok()?;
    ((1..=31).contains(&day) && year > 1900).then(|| format!("{year:04}-{month:02}-{day:02}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\u{feff}Account Number,Account Name,Symbol,Description,Quantity,Last Price,Last Price Change,Current Value,Today's Gain/Loss Dollar,Today's Gain/Loss Percent,Total Gain/Loss Dollar,Total Gain/Loss Percent,Percent Of Account,Cost Basis Total,Average Cost Basis,Type\r
Z11111111,Individual,SPAXX**,HELD IN MONEY MARKET,,,,$1520.33,,,,,3.10%,,,Cash,\r
Z11111111,Individual,FXAIX,FIDELITY 500 INDEX FUND,\"1,200.125\",$210.50,+$1.20,\"$252,626.31\",+$1440.15,+0.57%,\"+$102,626.31\",+68.41%,96.90%,\"$150,000.00\",$124.99,Cash,\r
Z11111111,Individual,Pending Activity,,,,,$-25.00,,,,,,,,,\r
236222222,ROTH IRA,VXUS,VANGUARD TOTAL INTL,50,$70.00,,$3500.00,,,,,100%,--,--,Margin,\r
\r
\"The data and information in this spreadsheet is provided to you solely for your use.\"\r
\"Brokerage services are provided by Fidelity Brokerage Services LLC (FBS).\"\r
\"Date downloaded Oct-29-2026 10:15 a.m ET\"\r
";

    #[test]
    fn reads_positions_and_basis() {
        let p = parse_positions(SAMPLE).unwrap();
        assert_eq!(p.downloaded.as_deref(), Some("2026-10-29"));
        assert_eq!(p.positions.len(), 2);
        let fxaix = &p.positions[0];
        assert_eq!(fxaix.account_number, "Z11111111");
        assert_eq!(fxaix.symbol, "FXAIX");
        assert_eq!(fxaix.quantity, "1200.125");
        assert_eq!(fxaix.value, Some(Cents(25_262_631)));
        assert_eq!(fxaix.cost_basis, Some(Cents(15_000_000)));
        assert_eq!(p.positions[1].cost_basis, None);
        assert_eq!(p.positions[1].account_name, "ROTH IRA");
    }

    #[test]
    fn reads_the_2026_layout() {
        let text = "\u{feff}Account number,Account name,Symbol,Description,Quantity,Last price,Last price change,Current value,Today's gain/loss dollar,Today's gain/loss percent,Total gain/loss dollar,Total gain/loss percent,Percent of account,Cost basis total,Average cost basis,Type\r
123456731,Joint WROS,SPAXX**,HELD IN MONEY MARKET,,,,$1520.33,,,,,3.10%,,,Cash,\r
123453550,Rollover IRA,ALGRX,ALGER FOCUS EQUITY CL I,100.125,$50.00,+$1.00,$5006.25,$1.00,0.02%,+$1006.25,+25.16%,40.00%,$4000.00,$39.95,Cash,\r
a1b2c3d4-0000-1111-2222-33334444485a,Jane Doe - Brokerage Account - 987654321,**,,--,--,--,$5.00,--,,--,--,--,--,--,,\r
\r
\"Brokerage services are provided by Fidelity Brokerage Services LLC (FBS), 900 Salem Street.\"\r
\r
\"Date downloaded Oct-29-2026 3:52 p.m ET\"\r
";
        let p = parse_positions(text).unwrap();
        assert_eq!(p.downloaded.as_deref(), Some("2026-10-29"));
        assert_eq!(p.positions.len(), 1);
        assert_eq!(p.positions[0].symbol, "ALGRX");
        assert_eq!(p.positions[0].cost_basis, Some(Cents(400_000)));
        assert_eq!(
            mask_numbers("Jane Doe - Brokerage Account - 987654321"),
            "Jane Doe - Brokerage Account - …4321"
        );
    }

    #[test]
    fn other_files_are_refused() {
        assert!(parse_positions("Date,Amount,Description\n2026-01-01,1,x\n").is_err());
    }
}
