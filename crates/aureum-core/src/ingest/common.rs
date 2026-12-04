//! Small helpers the source parsers share: decimal text, dates and
//! synthesized row ids.

use crate::money::Cents;
use std::collections::HashMap;

/// Why a file could not be read at all. Rows that are merely odd become
/// warnings on the [`Batch`](super::Batch) instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError(pub String);

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParseError {}

pub(crate) fn fail<T>(message: impl Into<String>) -> Result<T, ParseError> {
    Err(ParseError(message.into()))
}

/// Rewrites a decimal such as `+0012.3400` or `1e-7` as plain text with at
/// most `places` fraction digits, rounding half away from zero beyond that.
pub(crate) fn decimal_text(text: &str, places: usize) -> Option<String> {
    Some(format_decimal(decimal_scaled(text, places)?, places))
}

pub(crate) fn add_quantities(left: &str, right: &str) -> Option<String> {
    let total = decimal_scaled(left, 8)?.checked_add(decimal_scaled(right, 8)?)?;
    Some(format_decimal(total, 8))
}

fn decimal_scaled(text: &str, places: usize) -> Option<i128> {
    let text = text.trim();
    if text.contains(['e', 'E']) {
        let value: f64 = text.parse().ok()?;
        if !value.is_finite() {
            return None;
        }
        return decimal_scaled(&format!("{value:.places$}"), places);
    }
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    if (whole.is_empty() && fraction.is_empty())
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !fraction.bytes().all(|b| b.is_ascii_digit())
        || whole.trim_start_matches('0').len() + places > 36
    {
        return None;
    }
    let kept = &fraction[..fraction.len().min(places)];
    let digits = format!("{whole}{kept:0<places$}");
    let mut scaled: i128 = if digits.is_empty() {
        0
    } else {
        digits.parse().ok()?
    };
    if fraction.as_bytes().get(places).is_some_and(|&b| b >= b'5') {
        scaled += 1;
    }
    Some(if negative { -scaled } else { scaled })
}

fn format_decimal(scaled: i128, places: usize) -> String {
    let unit = 10u128.pow(places as u32);
    let mut out = String::new();
    if scaled < 0 {
        out.push('-');
    }
    let scaled = scaled.unsigned_abs();
    out.push_str(&(scaled / unit).to_string());
    let fraction = format!("{:0places$}", scaled % unit);
    let fraction = fraction.trim_end_matches('0');
    if !fraction.is_empty() {
        out.push('.');
        out.push_str(fraction);
    }
    out
}

/// Reads an amount, rounding stray digits past the cent (`-12.500`).
pub(crate) fn cents_text(text: &str) -> Option<Cents> {
    Cents::parse_lenient(text)
        .ok()
        .or_else(|| Cents::parse(&decimal_text(text, 2)?).ok())
}

/// Days since 1970-01-01 for a valid `YYYY-MM-DD` date.
pub(crate) fn day_number(date: &str) -> Option<i64> {
    if !super::is_date(date) {
        return None;
    }
    let year: i64 = date[..4].parse().ok()?;
    let month: i64 = date[5..7].parse().ok()?;
    let day: i64 = date[8..].parse().ok()?;
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some(era * 146_097 + day_of_era - 719_468)
}

/// Builds ids for rows whose source gives none, from date, amount,
/// description and how many identical rows came before in the same file.
/// Downloading the same period again yields the same ids.
#[derive(Default)]
pub(crate) struct SyntheticIds {
    seen: HashMap<String, usize>,
}

impl SyntheticIds {
    pub(crate) fn next(&mut self, date: &str, amount: Cents, description: &str) -> String {
        let words: Vec<&str> = description.split_whitespace().collect();
        let key = format!("{date}|{amount}|{}", words.join(" "));
        let occurrence = self.seen.entry(key.clone()).or_insert(0);
        *occurrence += 1;
        format!("{date}:{amount}:{:016x}:{occurrence}", fnv1a(&key))
    }
}

fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Counts skipped rows and lists up to five distinct reasons. Reasons name
/// positions and fields, never the source's values.
pub(crate) fn summarize(what: &str, reasons: &[String]) -> String {
    let mut distinct: Vec<(&str, usize)> = Vec::new();
    for reason in reasons {
        match distinct.iter_mut().find(|(r, _)| r == reason) {
            Some((_, count)) => *count += 1,
            None => distinct.push((reason, 1)),
        }
    }
    let shown: Vec<String> = distinct
        .iter()
        .take(5)
        .map(|(reason, count)| match count {
            1 => reason.to_string(),
            n => format!("{reason} (x{n})"),
        })
        .collect();
    let more = match distinct.len().saturating_sub(shown.len()) {
        0 => String::new(),
        n => format!(" and {n} other reasons"),
    };
    format!("{} {what}: {}{more}", reasons.len(), shown.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimals_are_normalized_and_rounded() {
        assert_eq!(decimal_text("+0012.3400", 8).as_deref(), Some("12.34"));
        assert_eq!(decimal_text("-0.000", 8).as_deref(), Some("0"));
        assert_eq!(decimal_text(".5", 8).as_deref(), Some("0.5"));
        assert_eq!(
            decimal_text("1.123456789", 8).as_deref(),
            Some("1.12345679")
        );
        assert_eq!(decimal_text("1e-7", 8).as_deref(), Some("0.0000001"));
        assert_eq!(decimal_text("-12.505", 2).as_deref(), Some("-12.51"));
        assert_eq!(decimal_text("12a", 2), None);
        assert_eq!(cents_text("-12.500"), Some(Cents(-1250)));
        assert_eq!(cents_text("$1,000.00"), Some(Cents(100_000)));
    }

    #[test]
    fn summaries_group_repeated_reasons() {
        let reasons = ["a".to_string(), "b".into(), "a".into()];
        assert_eq!(
            summarize("rows were skipped", &reasons),
            "3 rows were skipped: a (x2); b"
        );
    }

    #[test]
    fn day_numbers_count_from_1970() {
        assert_eq!(day_number("1970-01-01"), Some(0));
        assert_eq!(
            day_number("2024-03-01"),
            Some(day_number("2024-02-28").unwrap() + 2)
        );
        assert_eq!(day_number("2026-02-30"), None);
    }

    #[test]
    fn synthetic_ids_are_stable_and_count_repeats() {
        let mut ids = SyntheticIds::default();
        let first = ids.next("2026-01-02", Cents(-500), "COFFEE  SHOP");
        let second = ids.next("2026-01-02", Cents(-500), "COFFEE SHOP");
        assert_ne!(first, second);
        assert!(second.ends_with(":2"));
        let mut again = SyntheticIds::default();
        assert_eq!(
            again.next("2026-01-02", Cents(-500), " COFFEE SHOP "),
            first
        );
    }
}
