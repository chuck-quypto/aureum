//! The bundled merchant list: well-known chains and services with the
//! category each belongs in, so a Longhorn Steakhouse charge is placed
//! without asking the owner. The list is `data/merchants.txt`, updated with
//! each release.

use std::collections::HashMap;
use std::sync::OnceLock;

/// One merchant on the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merchant {
    /// Display name, such as "Longhorn Steakhouse".
    pub name: &'static str,
    /// Category path in the default tree, such as "Food / Restaurants".
    pub category: &'static str,
}

/// Payment processors and bank phrases put before the merchant name, in
/// normalized form (lowercase words). Dropped before matching.
const LEADING: &[&str] = &[
    "purchase authorized on",
    "recurring payment authorized on",
    "recurring payment",
    "debit card purchase",
    "debit card",
    "debit purchase",
    "pos purchase",
    "pos debit",
    "pos",
    "checkcard",
    "check card",
    "visa purchase",
    "visa debit",
    "ach debit",
    "ach",
    "purchase",
    "preauthorized debit",
    "web pmt",
    "sq",
    "tst",
    "paypal",
    "pp",
    "py",
    "sp",
    "dd",
    "in",
    "ckc",
    "fs",
    "sqr",
    "squ",
    "toast",
    "clover",
    "bt",
    "ls",
    "pay",
    "apple pay",
    "google pay",
];

const LIST: &str = include_str!("../data/merchants.txt");

/// Lowercases, drops apostrophes and turns every other non-alphanumeric
/// character into a space, so "McDonald's #123" becomes "mcdonalds 123".
pub fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = true;
    for c in text.chars() {
        if c == '\'' || c == '\u{2019}' {
            continue;
        }
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
            space = false;
        } else if !space {
            out.push(' ');
            space = true;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

struct Entry {
    tokens: Vec<String>,
    merchant: Merchant,
}

struct Index {
    /// Entries by first token.
    by_first: HashMap<String, Vec<Entry>>,
    count: usize,
}

fn index() -> &'static Index {
    static INDEX: OnceLock<Index> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut by_first: HashMap<String, Vec<Entry>> = HashMap::new();
        let mut seen = std::collections::HashSet::new();
        let mut category = "";
        let mut count = 0;
        for line in LIST.lines() {
            let line = line.trim();
            if let Some(path) = line.strip_prefix("## ") {
                category = path.trim();
                continue;
            }
            if line.is_empty() || line.starts_with('#') || category.is_empty() {
                continue;
            }
            let mut parts = line.split('|').map(str::trim);
            let name = parts.next().unwrap_or("");
            if name.is_empty() {
                continue;
            }
            count += 1;
            for pattern in std::iter::once(name).chain(parts) {
                let key = normalize(pattern);
                if key.is_empty() || !seen.insert(key.clone()) {
                    continue;
                }
                let tokens: Vec<String> = key.split(' ').map(str::to_owned).collect();
                by_first.entry(tokens[0].clone()).or_default().push(Entry {
                    tokens,
                    merchant: Merchant { name, category },
                });
            }
        }
        Index { by_first, count }
    })
}

/// How many merchants the list holds.
pub fn len() -> usize {
    index().count
}

/// The words of `text` after the bank phrases and processor prefixes in
/// front of the merchant, and leading tokens holding digits (dates, card
/// numbers), are dropped.
fn merchant_words(text: &str) -> Vec<String> {
    let words: Vec<String> = normalize(text).split(' ').map(str::to_owned).collect();
    let mut start = 0;
    'strip: while start < words.len() {
        for lead in LEADING {
            let lead: Vec<&str> = lead.split(' ').collect();
            // Keep at least one word after the prefix.
            if words.len() > start + lead.len()
                && words[start..start + lead.len()]
                    .iter()
                    .zip(&lead)
                    .all(|(w, l)| w == l)
            {
                start += lead.len();
                continue 'strip;
            }
        }
        if words.len() > start + 1 && words[start].chars().any(|c| c.is_ascii_digit()) {
            start += 1;
            continue;
        }
        break;
    }
    words[start..].to_vec()
}

/// The longest list entry in `words`. A one-word entry must be the first
/// word; a longer one may start anywhere. Ties go to the earlier start.
fn find(words: &[String]) -> Option<&'static Merchant> {
    let idx = index();
    let mut best: Option<(usize, usize, &'static Merchant)> = None;
    for start in 0..words.len() {
        let Some(entries) = idx.by_first.get(&words[start]) else {
            continue;
        };
        for e in entries {
            let n = e.tokens.len();
            if (n == 1 && start != 0) || start + n > words.len() {
                continue;
            }
            if words[start..start + n] == e.tokens[..]
                && best.is_none_or(|(len, s, _)| n > len || (n == len && start < s))
            {
                best = Some((n, start, &e.merchant));
            }
        }
    }
    best.map(|(_, _, m)| m)
}

/// The merchant a bank transaction is from, looking at the bank's merchant
/// name first and then the description.
pub fn lookup(description: &str, merchant: Option<&str>) -> Option<&'static Merchant> {
    for text in merchant.into_iter().chain(std::iter::once(description)) {
        if let Some(m) = find(&merchant_words(text)) {
            return Some(m);
        }
        // A processor prefix can also be a word of the name ("PAYPAL *" vs
        // "PayPal Giving Fund"); try the text as it stands.
        let words: Vec<String> = normalize(text).split(' ').map(str::to_owned).collect();
        if let Some(m) = find(&words) {
            return Some(m);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn category(description: &str) -> Option<&'static str> {
        lookup(description, None).map(|m| m.category)
    }

    #[test]
    fn normalizes_punctuation_and_case() {
        assert_eq!(normalize("McDONALD'S #1234"), "mcdonalds 1234");
        assert_eq!(normalize("TST* Carytown-Burgers"), "tst carytown burgers");
        assert_eq!(normalize("AT&T*BILL"), "at t bill");
        assert_eq!(normalize("  "), "");
    }

    #[test]
    fn finds_well_known_chains_in_bank_text() {
        let cases = [
            ("LONGHORN STEAK 5432 RICHMOND VA", "Food / Restaurants"),
            ("LONGHORN STEAKHOUSE #0123", "Food / Restaurants"),
            ("TST* OLIVE GARDEN 0012", "Food / Restaurants"),
            ("SQ *STARBUCKS", "Food / Coffee"),
            (
                "PURCHASE AUTHORIZED ON 10/12 SHELL OIL 57444 RICHMOND VA",
                "Transportation / Fuel",
            ),
            ("POS DEBIT HARRIS TEETER 0123", "Food / Groceries"),
            ("MCDONALD'S F12345", "Food / Restaurants"),
            ("UBER *EATS PENDING", "Food / Restaurants"),
            ("UBER *TRIP HELP.UBER.COM", "Transportation"),
            ("NETFLIX.COM", "Entertainment / Subscriptions"),
            ("AMZN Mktp US*AB12CD", "Shopping / General merchandise"),
            ("Amazon Prime*AB12CD", "Entertainment / Subscriptions"),
            (
                "DOMINION ENERGY VA BILLPAY 1234567",
                "Utilities / Electric and gas",
            ),
            ("CVS/PHARMACY #01234", "Health / Pharmacy"),
            ("THE HOME DEPOT #4602", "Shopping / Home goods"),
            ("DD *DOORDASH CHIPOTLE", "Food / Restaurants"),
            ("WALMART.COM AA", "Shopping / General merchandise"),
            ("WAL-MART #1234", "Shopping / General merchandise"),
            ("E-ZPASS VA REPLENISH", "Transportation / Parking and tolls"),
            ("MARRIOTT COURTYARD RICHMOND", "Travel"),
            ("DELTA AIR LINES 0062", "Travel"),
        ];
        for (description, want) in cases {
            assert_eq!(category(description), Some(want), "{description}");
        }
    }

    #[test]
    fn one_word_names_match_only_at_the_start() {
        assert_eq!(
            category("TARGET 00012345"),
            Some("Shopping / General merchandise")
        );
        assert_eq!(category("ZELLE TO JOHN TARGET"), None);
        assert_eq!(category("BALDINOS SUBS"), None);
    }

    #[test]
    fn leaves_person_to_person_and_unknown_text_alone() {
        for d in [
            "ZELLE PAYMENT TO JANE DOE",
            "VENMO *JOHN",
            "ONLINE TRANSFER TO SAV 1234",
            "CHECK 1043",
        ] {
            assert_eq!(category(d), None, "{d}");
        }
    }

    #[test]
    fn bank_merchant_name_is_tried_first() {
        let m = lookup("POS 1234 XYZ", Some("Longhorn Steakhouse")).unwrap();
        assert_eq!(m.name, "Longhorn Steakhouse");
    }

    #[test]
    fn list_is_large_and_well_formed() {
        assert!(len() > 1500, "only {} merchants", len());
        const PATHS: &[&str] = &[
            "Food / Groceries",
            "Food / Coffee",
            "Food / Restaurants",
            "Transportation",
            "Transportation / Fuel",
            "Transportation / Parking and tolls",
            "Transportation / Car maintenance",
            "Transportation / Car payment",
            "Utilities / Electric and gas",
            "Utilities / Water",
            "Utilities / Internet and phone",
            "Entertainment / Subscriptions",
            "Entertainment / Events",
            "Entertainment / Hobbies",
            "Shopping / General merchandise",
            "Shopping / Clothing",
            "Shopping / Home goods",
            "Housing / Maintenance",
            "Health / Pharmacy",
            "Health / Medical",
            "Health / Health insurance",
            "Personal care",
            "Insurance",
            "Travel",
            "Taxes",
            "Fees and charges",
            "Gifts and donations",
            "Education",
            "Other expenses",
        ];
        let mut category = "";
        for line in LIST.lines() {
            if let Some(path) = line.strip_prefix("## ") {
                category = path;
                assert!(PATHS.contains(&path), "unknown section {path}");
            } else if !line.is_empty() && !line.starts_with('#') {
                assert!(!category.is_empty(), "{line} has no section");
                assert!(
                    line.split('|').all(|p| !normalize(p).is_empty()),
                    "empty pattern in {line}"
                );
            }
        }
    }
}
