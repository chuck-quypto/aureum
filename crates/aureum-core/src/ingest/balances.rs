//! A balance history file: `Date,Account,Balance`, one row per account and
//! day, for accounts whose past values transactions cannot rebuild
//! (investments). Account is the Aureum account's name.

use super::common::{ParseError, cents_text, fail};
use super::csv::records;
use crate::money::Cents;

#[derive(Clone, Debug, PartialEq)]
pub struct BalanceRow {
    pub date: String,
    pub account: String,
    pub balance: Cents,
}

pub fn parse(text: &str) -> Result<Vec<BalanceRow>, ParseError> {
    let rows = records(text.strip_prefix('\u{feff}').unwrap_or(text))?;
    let Some((_, header)) = rows.first() else {
        return fail("The balance history file is empty.");
    };
    let header: Vec<String> = header.iter().map(|h| h.trim().to_lowercase()).collect();
    let column = |name: &str| header.iter().position(|h| h == name);
    let (Some(date_at), Some(account_at), Some(balance_at)) =
        (column("date"), column("account"), column("balance"))
    else {
        return fail("A balance history file needs Date, Account and Balance columns.");
    };
    let mut out = Vec::new();
    for (line, r) in &rows[1..] {
        let field = |i: usize| r.get(i).map(|f| f.trim()).unwrap_or("");
        if r.iter().all(|f| f.trim().is_empty()) {
            continue;
        }
        let date = field(date_at);
        if !super::is_date(date) {
            return fail(format!("line {line}: {date:?} is not a YYYY-MM-DD date"));
        }
        let Some(balance) = cents_text(&field(balance_at).replace(['$', ','], "")) else {
            return fail(format!("line {line}: the balance is not a number"));
        };
        out.push(BalanceRow {
            date: date.to_owned(),
            account: field(account_at).to_owned(),
            balance,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_balance_after_valid_rows_fails_the_import() {
        for invalid in ["2024-02-29,B", "2024-02-29,B,unavailable"] {
            let text = format!("Date,Account,Balance\n2024-02-28,A,10.00\n,,\n{invalid}");
            assert_eq!(
                parse(&text).unwrap_err().0,
                "line 4: the balance is not a number"
            );
        }
    }

    #[test]
    fn reads_balance_history() {
        let rows = parse("Date,Account,Balance\n2025-01-31,\"Joint, WROS (6731)\",\"1,234.50\"\n")
            .unwrap();
        assert_eq!(rows[0].account, "Joint, WROS (6731)");
        assert_eq!(rows[0].balance, Cents(123_450));
        assert!(parse("Date,Account,Balance\n01/31/2025,A,1\n").is_err());
        assert!(parse("a,b\n").is_err());
    }
}
