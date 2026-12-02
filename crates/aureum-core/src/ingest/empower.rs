//! Empower's transaction download (Transactions > Download CSV), read for
//! its categories, which Aureum uses as hints on the same transactions.

use super::common::{ParseError, cents_text, fail};
use super::csv::records;
use crate::money::Cents;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EmpowerRow {
    pub date: String,
    pub account: String,
    pub description: String,
    pub category: String,
    pub amount: Cents,
}

pub fn parse_transactions(text: &str) -> Result<Vec<EmpowerRow>, ParseError> {
    let rows = records(text.strip_prefix('\u{feff}').unwrap_or(text))?;
    let Some(header_at) = rows.iter().position(|(_, r)| {
        r.iter().any(|f| f.trim().eq_ignore_ascii_case("category"))
            && r.iter().any(|f| f.trim().eq_ignore_ascii_case("amount"))
    }) else {
        return fail(
            "This does not look like an Empower transactions download: no Category and Amount columns.",
        );
    };
    let header: Vec<String> = rows[header_at]
        .1
        .iter()
        .map(|f| f.trim().to_lowercase())
        .collect();
    let column = |name: &str| header.iter().position(|h| h == name);
    let (Some(date_at), Some(description_at), Some(category_at), Some(amount_at)) = (
        column("date"),
        column("description"),
        column("category"),
        column("amount"),
    ) else {
        return fail("The Empower download needs Date, Description, Category and Amount columns.");
    };
    let account_at = column("account");
    let mut out = Vec::new();
    for (line, r) in &rows[header_at + 1..] {
        let field = |i: usize| r.get(i).map(|f| f.trim()).unwrap_or("");
        if r.iter().all(|f| f.trim().is_empty()) {
            continue;
        }
        let Some(date) = iso_date(field(date_at)) else {
            return fail(format!("line {line}: {:?} is not a date", field(date_at)));
        };
        let Some(amount) = cents_text(&field(amount_at).replace(['$', ','], "")) else {
            return fail(format!("line {line}: the amount is not a number"));
        };
        out.push(EmpowerRow {
            date,
            account: account_at.map(field).unwrap_or("").to_owned(),
            description: field(description_at).to_owned(),
            category: field(category_at).to_owned(),
            amount,
        });
    }
    Ok(out)
}

/// `2026-01-31` or `01/31/2026`.
fn iso_date(text: &str) -> Option<String> {
    let text = text.split_whitespace().next()?;
    let iso = if text.contains('/') {
        let parts: Vec<&str> = text.split('/').collect();
        let [m, d, y] = parts.as_slice() else {
            return None;
        };
        let y: u32 = y.parse().ok()?;
        let y = if y < 100 { y + 2000 } else { y };
        format!(
            "{y:04}-{:02}-{:02}",
            m.parse::<u32>().ok()?,
            d.parse::<u32>().ok()?
        )
    } else {
        text.to_owned()
    };
    super::is_date(&iso).then_some(iso)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_empower_downloads() {
        let text = "\u{feff}Date,Account,Description,Category,Tags,Amount\n\
                    2026-10-01,Chase Checking,Whole Foods,Groceries,,-45.10\n\
                    10/02/2026,Card,\"Payment, Thank You\",Credit Card Payments,,\"1,200.00\"\n\n";
        let rows = parse_transactions(text).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].category, "Groceries");
        assert_eq!(rows[0].amount, Cents(-4510));
        assert_eq!(rows[1].date, "2026-10-02");
        assert_eq!(rows[1].amount, Cents(120000));
        assert!(parse_transactions("a,b\n1,2\n").is_err());
    }
}
