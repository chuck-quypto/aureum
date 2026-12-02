//! Bank CSV downloads read through a column mapping the owner saves once
//! per institution. Each file holds one account, chosen by the owner.

use super::common::{ParseError, SyntheticIds, cents_text, fail, summarize};
use super::{Batch, SourceAccount, Transaction};
use serde::{Deserialize, Serialize};

pub const SOURCE: &str = "csv";

type Record = (usize, Vec<String>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsvMapping {
    /// Lines before the header row, such as a bank's title or account line.
    #[serde(default)]
    pub skip_lines: usize,
    /// Column names as they appear in the header, matched ignoring case.
    pub date_column: String,
    pub date_format: DateOrder,
    pub amount: AmountColumns,
    pub description_column: String,
    /// The bank's own row id, when the file has one.
    #[serde(default)]
    pub id_column: Option<String>,
}

/// Order of the date parts. Any of `/`, `-` or `.` may separate them, and a
/// two-digit year means 20YY.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DateOrder {
    /// `2026-01-31`
    Ymd,
    /// `01/31/2026`, `1/31/26`
    Mdy,
    /// `31/01/2026`
    Dmy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AmountColumns {
    /// One signed column. Set `negate` when the bank shows money out as
    /// positive, as many card downloads do.
    Signed {
        column: String,
        #[serde(default)]
        negate: bool,
    },
    /// Separate unsigned columns for money out and money in.
    DebitCredit { debit: String, credit: String },
}

fn header_and_rows(
    text: &str,
    skip_lines: usize,
) -> Result<(Vec<String>, impl Iterator<Item = Record>), ParseError> {
    let records = records(text.strip_prefix('\u{feff}').unwrap_or(text))?;
    let mut lines = records
        .into_iter()
        .skip(skip_lines)
        .filter(|(_, fields)| fields.iter().any(|f| !f.trim().is_empty()));
    let Some((_, header)) = lines.next() else {
        return fail("the file has no header row");
    };
    Ok((header, lines))
}

/// Named columns available in the mapping picker.
pub fn column_names(text: &str, skip_lines: usize) -> Result<Vec<String>, ParseError> {
    let (header, _) = header_and_rows(text, skip_lines)?;
    Ok(header
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect())
}

pub fn parse_csv(
    text: &str,
    mapping: &CsvMapping,
    account: &SourceAccount,
    file_name: Option<&str>,
) -> Result<Batch, ParseError> {
    let (header, lines) = header_and_rows(text, mapping.skip_lines)?;
    let column = |name: &str, field: &str| {
        header
            .iter()
            .position(|h| h.trim().eq_ignore_ascii_case(name.trim()))
            .ok_or_else(|| {
                ParseError(format!(
                    "the column mapped to {field:?} is not in the header"
                ))
            })
    };
    let date_at = column(&mapping.date_column, "Date")?;
    let description_at = column(&mapping.description_column, "Description")?;
    let id_at = mapping
        .id_column
        .as_deref()
        .map(|c| column(c, "ID"))
        .transpose()?;
    let amount_at = match &mapping.amount {
        AmountColumns::Signed { column: c, negate } => (column(c, "Value")?, None, *negate),
        AmountColumns::DebitCredit { debit, credit } => (
            column(debit, "Debit")?,
            Some(column(credit, "Credit")?),
            false,
        ),
    };

    let mut ids = SyntheticIds::default();
    let mut transactions = Vec::new();
    let mut skipped = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (line, fields) in lines {
        let field = |at: usize| fields.get(at).map(|f| f.trim()).unwrap_or("");
        let Some(date) = parse_date(field(date_at), mapping.date_format) else {
            skipped.push(format!("line {line} has no valid date"));
            continue;
        };
        let amount = match amount_at {
            (at, None, negate) => cents_text(field(at)).map(|c| if negate { -c } else { c }),
            (debit, Some(credit), _) => match (field(debit), field(credit)) {
                ("", "") => None,
                (out, inn) => {
                    let out = if out.is_empty() {
                        Some(Default::default())
                    } else {
                        cents_text(out)
                    };
                    let inn = if inn.is_empty() {
                        Some(Default::default())
                    } else {
                        cents_text(inn)
                    };
                    out.zip(inn).map(|(o, i)| i.abs() - o.abs())
                }
            },
        };
        let Some(amount) = amount else {
            skipped.push(format!("line {line} has no readable amount"));
            continue;
        };
        let description = field(description_at).to_owned();
        let id = match id_at.map(field).filter(|id| !id.is_empty()) {
            Some(id) => id.to_owned(),
            None => ids.next(&date, amount, &description),
        };
        if !seen.insert(id.clone()) {
            skipped.push(format!("line {line} repeats an earlier id"));
            continue;
        }
        let raw = header
            .iter()
            .zip(&fields)
            .map(|(h, f)| (h.clone(), serde_json::Value::String(f.clone())))
            .collect();
        transactions.push(Transaction {
            source_account_id: account.source_account_id.clone(),
            source_txn_id: id,
            date,
            amount,
            description,
            merchant: None,
            pending: false,
            category_hint: None,
            raw: serde_json::Value::Object(raw),
        });
    }
    if transactions.is_empty() && !skipped.is_empty() {
        return fail(summarize(
            "rows could not be read; check the date format and amount columns",
            &skipped,
        ));
    }
    let batch = Batch {
        source: SOURCE.into(),
        file_name: file_name.map(str::to_owned),
        accounts: vec![account.clone()],
        transactions,
        warnings: if skipped.is_empty() {
            Vec::new()
        } else {
            vec![summarize("rows were skipped", &skipped)]
        },
        ..Default::default()
    };
    batch.validate().map_err(|e| ParseError(e.to_string()))?;
    Ok(batch)
}

/// No bank export comes close; a wider row is refused before it uses much memory.
const MAX_COLUMNS: usize = 1_000;

/// Splits RFC 4180 CSV into records, each with the line it starts on.
/// Quoted fields may hold commas, doubled quotes and line breaks.
pub(crate) fn records(text: &str) -> Result<Vec<Record>, ParseError> {
    let mut out = Vec::new();
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut line = 1;
    let mut start = 1;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                }
                '"' => quoted = false,
                _ => {
                    if c == '\n' {
                        line += 1;
                    }
                    field.push(c);
                }
            }
            continue;
        }
        match c {
            '"' if field.trim().is_empty() => {
                field.clear();
                quoted = true;
            }
            ',' => {
                fields.push(std::mem::take(&mut field));
                if fields.len() > MAX_COLUMNS {
                    return fail(format!(
                        "line {start} has more than {MAX_COLUMNS} columns, which is not a bank export"
                    ));
                }
            }
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' | '\r' => {
                fields.push(std::mem::take(&mut field));
                out.push((start, std::mem::take(&mut fields)));
                line += 1;
                start = line;
            }
            _ => field.push(c),
        }
    }
    if quoted {
        return fail(format!(
            "a quoted field starting on line {start} never closes"
        ));
    }
    if !field.is_empty() || !fields.is_empty() {
        fields.push(field);
        out.push((start, fields));
    }
    Ok(out)
}

fn parse_date(text: &str, order: DateOrder) -> Option<String> {
    // Some banks append a time: `01/31/2026 00:00:00`.
    let date = text.split_whitespace().next()?;
    let parts: Vec<&str> = date.split(['/', '-', '.']).collect();
    let [a, b, c] = parts.as_slice() else {
        return None;
    };
    let (year, month, day) = match order {
        DateOrder::Ymd => (a, b, c),
        DateOrder::Mdy => (c, a, b),
        DateOrder::Dmy => (c, b, a),
    };
    let number = |s: &str| {
        (!s.is_empty() && s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<u32>().ok())
            .flatten()
    };
    let full_year = match year.len() {
        2 => number(year)? + 2000,
        4 => number(year)?,
        _ => return None,
    };
    let iso = format!("{full_year:04}-{:02}-{:02}", number(month)?, number(day)?);
    super::is_date(&iso).then_some(iso)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::AccountKind;
    use crate::money::Cents;

    fn account() -> SourceAccount {
        SourceAccount {
            source_account_id: "chk".into(),
            name: "Checking".into(),
            institution: Some("Synthetic Bank".into()),
            kind: AccountKind::Checking,
            mask: Some("1234".into()),
        }
    }

    fn signed(column: &str, negate: bool) -> CsvMapping {
        CsvMapping {
            skip_lines: 0,
            date_column: "Date".into(),
            date_format: DateOrder::Mdy,
            amount: AmountColumns::Signed {
                column: column.into(),
                negate,
            },
            description_column: "Description".into(),
            id_column: None,
        }
    }

    #[test]
    fn reads_signed_amounts_quotes_and_synthesizes_stable_ids() {
        let text = "\u{feff}Date,Description,Amount\r\n\
                    01/02/2026,\"COFFEE, \"\"THE\"\" SHOP\",-4.50\r\n\
                    1/2/26,COFFEE SHOP,\"$1,000.00\"\r\n\
                    01/02/2026,\"COFFEE, \"\"THE\"\" SHOP\",-4.50\r\n\
                    \r\n";
        let batch = parse_csv(text, &signed("amount", false), &account(), Some("chk.csv")).unwrap();
        let rows: Vec<_> = batch
            .transactions
            .iter()
            .map(|t| (t.date.as_str(), t.description.as_str(), t.amount))
            .collect();
        assert_eq!(
            rows,
            [
                ("2026-01-02", "COFFEE, \"THE\" SHOP", Cents(-450)),
                ("2026-01-02", "COFFEE SHOP", Cents(100_000)),
                ("2026-01-02", "COFFEE, \"THE\" SHOP", Cents(-450)),
            ]
        );
        // Identical rows get distinct ids, and the ids survive a re-download.
        assert_ne!(
            batch.transactions[0].source_txn_id,
            batch.transactions[2].source_txn_id
        );
        let again = parse_csv(text, &signed("Amount", false), &account(), None).unwrap();
        assert_eq!(again.transactions, batch.transactions);
        assert_eq!(batch.file_name.as_deref(), Some("chk.csv"));
        assert_eq!(batch.transactions[1].raw["Amount"], "$1,000.00");
        assert!(batch.warnings.is_empty());
    }

    #[test]
    fn reads_debit_credit_columns_ids_and_preamble() {
        let text = "Account: ...1234\nExported 2026-02-01\n\
                    Posted,Ref,Memo,Withdrawal,Deposit\n\
                    2026-01-05,A1,Payroll,,2500.00\n\
                    2026-01-06,A2,Rent,1200.00,\n\
                    2026-01-07,A3,Fee,(5.00),\n\
                    Total,,,,\n";
        let mapping = CsvMapping {
            skip_lines: 2,
            date_column: "Posted".into(),
            date_format: DateOrder::Ymd,
            amount: AmountColumns::DebitCredit {
                debit: "Withdrawal".into(),
                credit: "Deposit".into(),
            },
            description_column: "Memo".into(),
            id_column: Some("Ref".into()),
        };
        let batch = parse_csv(text, &mapping, &account(), None).unwrap();
        let rows: Vec<_> = batch
            .transactions
            .iter()
            .map(|t| (t.source_txn_id.as_str(), t.amount))
            .collect();
        assert_eq!(
            rows,
            [
                ("A1", Cents(250_000)),
                ("A2", Cents(-120_000)),
                ("A3", Cents(-500))
            ]
        );
        assert_eq!(
            batch.warnings,
            ["1 rows were skipped: line 7 has no valid date"]
        );
    }

    #[test]
    fn picker_columns_map_the_same_records_the_importer_reads() {
        let text = "\u{feff}\r\n\"Synthetic\r\nexport\"\r\n , \r\n\
                    Date,\"Payee, detail\",\"Bank \"\"row\"\"\nID\", Amount ,\r\n\
                    01/02/26,Test shop,R1,-4.50,\r\n";
        let mut mapping = signed("Amount", false);
        mapping.skip_lines = 2;
        let columns = column_names(text, mapping.skip_lines).unwrap();
        assert_eq!(
            columns,
            ["Date", "Payee, detail", "Bank \"row\"\nID", "Amount"]
        );
        mapping.description_column = columns[1].clone();
        mapping.id_column = Some(columns[2].clone());
        let batch = parse_csv(text, &mapping, &account(), None).unwrap();
        assert_eq!(batch.transactions.len(), 1);
        assert_eq!(batch.transactions[0].description, "Test shop");
        assert_eq!(batch.transactions[0].source_txn_id, "R1");
        assert_eq!(batch.transactions[0].amount, Cents(-450));
    }

    #[test]
    fn negates_card_downloads_and_reads_day_first_dates() {
        let text = "Date,Description,Amount\n31.01.2026,Groceries,45.10\n01.02.2026,Payment,-500\n";
        let mut mapping = signed("Amount", true);
        mapping.date_format = DateOrder::Dmy;
        let batch = parse_csv(text, &mapping, &account(), None).unwrap();
        let rows: Vec<_> = batch
            .transactions
            .iter()
            .map(|t| (t.date.as_str(), t.amount))
            .collect();
        assert_eq!(
            rows,
            [("2026-01-31", Cents(-4510)), ("2026-02-01", Cents(50_000))]
        );
    }

    #[test]
    fn explains_a_wrong_mapping() {
        let text = "Date,Description,Amount\n2026-01-31,X,1\n";
        let err = parse_csv(text, &signed("Value", false), &account(), None).unwrap_err();
        assert!(err.0.contains("\"Value\" is not in the header"), "{err}");
        let err = parse_csv(text, &signed("Amount", false), &account(), None).unwrap_err();
        assert!(err.0.contains("check the date format"), "{err}");
        assert!(parse_csv("", &signed("Amount", false), &account(), None).is_err());
        assert!(
            parse_csv(
                "Date,\"Description\nX",
                &signed("Amount", false),
                &account(),
                None
            )
            .is_err()
        );
    }

    #[test]
    fn multiline_rows_preserve_text_and_report_duplicate_ids_by_physical_line() {
        let text = "Date,Description,Amount,Id\r\n\
                    02/29/24 12:00:00,\"first\r\nsecond\",1.01,A\r\n\
                    03/01/24,repeat,9.99,A\r\n\
                    03/01/24,no bank id,2.02,";
        let mut mapping = signed("Amount", false);
        mapping.id_column = Some("Id".into());
        let batch = parse_csv(text, &mapping, &account(), None).unwrap();
        assert_eq!(batch.transactions.len(), 2);
        let first = &batch.transactions[0];
        assert_eq!(first.source_txn_id, "A");
        assert_eq!(first.date, "2024-02-29");
        assert_eq!(first.description, "first\r\nsecond");
        assert_eq!(first.amount, Cents(101));
        let last = &batch.transactions[1];
        assert!(!last.source_txn_id.is_empty());
        assert_ne!(last.source_txn_id, "A");
        assert_eq!(last.amount, Cents(202));
        assert_eq!(
            batch.warnings,
            ["1 rows were skipped: line 4 repeats an earlier id"]
        );
    }

    #[test]
    fn debit_credit_rows_net_both_columns_and_skip_unreadable_amounts() {
        let mut mapping = signed("Amount", false);
        mapping.amount = AmountColumns::DebitCredit {
            debit: "Debit".into(),
            credit: "Credit".into(),
        };
        let text = "Date,Description,Debit,Credit\n\
                    1/1/26,adjustment,5.05,2.50\n\
                    1/2/26,blank,,\n\
                    1/3/26,bad debit,oops,1.00\n\
                    1/4/26,bad credit,1.00,oops";
        let batch = parse_csv(text, &mapping, &account(), None).unwrap();
        assert_eq!(batch.transactions.len(), 1);
        assert_eq!(batch.transactions[0].amount, Cents(-255));
        assert_eq!(
            batch.warnings,
            [concat!(
                "3 rows were skipped: line 3 has no readable amount; ",
                "line 4 has no readable amount; line 5 has no readable amount"
            )]
        );
    }

    #[test]
    fn a_missing_column_error_keeps_header_contents_private() {
        let text = "Sample Household,Example Store,12.34\n";
        let mut mapping = signed("Amount", false);
        mapping.date_column = "Private saved heading".into();
        let error = parse_csv(text, &mapping, &account(), None).unwrap_err();
        assert!(error.0.contains("Date"));
        assert!(!error.0.contains("Private saved heading"));
        assert!(!error.0.contains("Sample Household"));
        assert!(!error.0.contains("Example Store"));
        assert!(!error.0.contains("12.34"));
    }

    #[test]
    fn missing_column_error_keeps_a_mistaken_header_private() {
        let text = "01/02/26,Synthetic payee,-42.25\r\n";
        let err = parse_csv(text, &signed("Amount", false), &account(), None).unwrap_err();
        assert_eq!(err.0, "the column mapped to \"Date\" is not in the header");
    }

    #[test]
    fn mappings_round_trip_as_json() {
        let mapping = signed("Amount", true);
        let json = serde_json::to_string(&mapping).unwrap();
        assert!(
            json.contains(r#""amount":{"kind":"signed","column":"Amount","negate":true}"#),
            "{json}"
        );
        assert_eq!(serde_json::from_str::<CsvMapping>(&json).unwrap(), mapping);
    }

    #[test]
    fn refuses_absurdly_wide_rows() {
        let wide = ",".repeat(MAX_COLUMNS + 5);
        let err = records(&wide).unwrap_err();
        assert!(err.to_string().contains("columns"), "{err}");
        assert!(records(&",".repeat(MAX_COLUMNS - 1)).is_ok());
    }
}
