//! Exact USD amounts as signed integer cents.
//!
//! `Cents` is used everywhere inside Rust. It crosses the IPC boundary and
//! JSON files as a decimal string such as `"-12.34"`.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{fmt, iter::Sum, ops::Neg, str::FromStr};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Cents(pub i64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseCentsError(pub String);

impl fmt::Display for ParseCentsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "not a USD amount: {:?}", self.0)
    }
}

impl std::error::Error for ParseCentsError {}

impl Cents {
    pub const ZERO: Cents = Cents(0);

    pub fn checked_add(self, other: Cents) -> Option<Cents> {
        self.0.checked_add(other.0).map(Cents)
    }

    pub fn checked_sub(self, other: Cents) -> Option<Cents> {
        self.0.checked_sub(other.0).map(Cents)
    }

    pub fn abs(self) -> Cents {
        Cents(self.0.abs())
    }

    pub fn is_negative(self) -> bool {
        self.0 < 0
    }

    /// Parses an exact decimal with at most two fraction digits: `12`, `-12.3`, `0.05`.
    pub fn parse(text: &str) -> Result<Cents, ParseCentsError> {
        let error = || ParseCentsError(text.chars().take(40).collect());
        let (negative, unsigned) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text.strip_prefix('+').unwrap_or(text)),
        };
        let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
        if whole.is_empty() && fraction.is_empty()
            || !whole.bytes().all(|b| b.is_ascii_digit())
            || !fraction.bytes().all(|b| b.is_ascii_digit())
            || fraction.len() > 2
            || whole.len() > 17
            || (unsigned.ends_with('.'))
        {
            return Err(error());
        }
        let dollars: i64 = if whole.is_empty() {
            0
        } else {
            whole.parse().map_err(|_| error())?
        };
        let pennies: i64 = match fraction.len() {
            0 => 0,
            1 => fraction.parse::<i64>().map_err(|_| error())? * 10,
            _ => fraction.parse().map_err(|_| error())?,
        };
        let magnitude = dollars
            .checked_mul(100)
            .and_then(|d| d.checked_add(pennies))
            .ok_or_else(error)?;
        Ok(Cents(if negative { -magnitude } else { magnitude }))
    }

    /// Parses amounts as banks and spreadsheets write them: `$1,234.56`,
    /// `(12.00)`, `-$5`, ` 3.1 `. Amounts with more than two fraction digits
    /// are rejected rather than rounded.
    pub fn parse_lenient(text: &str) -> Result<Cents, ParseCentsError> {
        let trimmed = text.trim();
        let (parenthesized, inner) =
            match trimmed.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
                Some(inner) => (true, inner.trim()),
                None => (false, trimmed),
            };
        let cleaned: String = inner
            .chars()
            .filter(|c| !matches!(c, '$' | ',' | ' ' | '\u{a0}'))
            .collect();
        let cents = Cents::parse(&cleaned).map_err(|_| ParseCentsError(text.to_owned()))?;
        Ok(if parenthesized { -cents.abs() } else { cents })
    }

    /// Converts a JSON number such as `12.3` or `-0.05` exactly, using its
    /// shortest decimal text. Numbers with more than two fraction digits are
    /// rounded half away from zero, because providers sometimes send floats
    /// like `12.300000000000001`.
    pub fn from_json_number(number: &serde_json::Number) -> Result<Cents, ParseCentsError> {
        let text = number.to_string();
        if let Ok(cents) = Cents::parse(&text) {
            return Ok(cents);
        }
        let value = number
            .as_f64()
            .ok_or_else(|| ParseCentsError(text.clone()))?;
        let scaled = (value * 100.0).round();
        if !scaled.is_finite() || scaled.abs() > 9.0e15 {
            return Err(ParseCentsError(text));
        }
        Ok(Cents(scaled as i64))
    }
}

impl Cents {
    /// Dollars for a sentence, with thousands separators, such as `$58,181.00`.
    pub fn usd(self) -> String {
        let magnitude = self.0.unsigned_abs();
        let whole = (magnitude / 100).to_string();
        let mut grouped = String::new();
        for (i, digit) in whole.chars().enumerate() {
            if i > 0 && (whole.len() - i).is_multiple_of(3) {
                grouped.push(',');
            }
            grouped.push(digit);
        }
        let sign = if self.0 < 0 { "-" } else { "" };
        format!("{sign}${grouped}.{:02}", magnitude % 100)
    }
}

impl fmt::Display for Cents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let magnitude = self.0.unsigned_abs();
        write!(
            f,
            "{}{}.{:02}",
            if self.0 < 0 { "-" } else { "" },
            magnitude / 100,
            magnitude % 100
        )
    }
}

impl FromStr for Cents {
    type Err = ParseCentsError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Cents::parse(s)
    }
}

impl Neg for Cents {
    type Output = Cents;
    fn neg(self) -> Cents {
        Cents(-self.0)
    }
}

impl std::ops::Add for Cents {
    type Output = Cents;
    fn add(self, other: Cents) -> Cents {
        Cents(self.0 + other.0)
    }
}

impl std::ops::Sub for Cents {
    type Output = Cents;
    fn sub(self, other: Cents) -> Cents {
        Cents(self.0 - other.0)
    }
}

impl std::ops::AddAssign for Cents {
    fn add_assign(&mut self, other: Cents) {
        self.0 += other.0;
    }
}

impl Sum for Cents {
    fn sum<I: Iterator<Item = Cents>>(iter: I) -> Cents {
        iter.fold(Cents::ZERO, |a, b| a + b)
    }
}

impl Serialize for Cents {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Cents {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Cents::parse(&text).map_err(serde::de::Error::custom)
    }
}

impl From<Cents> for crate::MoneyOutput {
    fn from(c: Cents) -> Self {
        crate::money_from_cents(i128::from(c.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usd_groups_thousands() {
        assert_eq!(Cents(5_818_100).usd(), "$58,181.00");
        assert_eq!(Cents(-123_456_789).usd(), "-$1,234,567.89");
        assert_eq!(Cents(5).usd(), "$0.05");
        assert_eq!(Cents(100_000).usd(), "$1,000.00");
    }

    #[test]
    fn parses_strict_decimals() {
        assert_eq!(Cents::parse("12").unwrap(), Cents(1200));
        assert_eq!(Cents::parse("-12.3").unwrap(), Cents(-1230));
        assert_eq!(Cents::parse("0.05").unwrap(), Cents(5));
        assert_eq!(Cents::parse(".5").unwrap(), Cents(50));
        assert_eq!(Cents::parse("+7.01").unwrap(), Cents(701));
        for bad in ["", "-", "1.", "1.234", "1e3", "NaN", "1,000", "$1", "--1"] {
            assert!(Cents::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parses_bank_formats() {
        assert_eq!(Cents::parse_lenient("$1,234.56").unwrap(), Cents(123456));
        assert_eq!(Cents::parse_lenient("(12.00)").unwrap(), Cents(-1200));
        assert_eq!(Cents::parse_lenient("-$5").unwrap(), Cents(-500));
        assert_eq!(Cents::parse_lenient(" 3.1 ").unwrap(), Cents(310));
        assert!(Cents::parse_lenient("1.005").is_err());
    }

    #[test]
    fn json_numbers_are_exact_or_rounded_from_float_noise() {
        let n = |s: &str| serde_json::from_str::<serde_json::Number>(s).unwrap();
        assert_eq!(Cents::from_json_number(&n("12.3")).unwrap(), Cents(1230));
        assert_eq!(Cents::from_json_number(&n("-42")).unwrap(), Cents(-4200));
        assert_eq!(
            Cents::from_json_number(&n("12.300000000000001")).unwrap(),
            Cents(1230)
        );
    }

    #[test]
    fn displays_and_serializes_as_decimal_strings() {
        assert_eq!(Cents(-5).to_string(), "-0.05");
        assert_eq!(Cents(123456).to_string(), "1234.56");
        assert_eq!(serde_json::to_string(&Cents(-1230)).unwrap(), "\"-12.30\"");
        assert_eq!(
            serde_json::from_str::<Cents>("\"9.99\"").unwrap(),
            Cents(999)
        );
        assert!(serde_json::from_str::<Cents>("9.99").is_err());
    }
}
