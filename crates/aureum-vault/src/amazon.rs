//! Amazon order history: each card charge from Amazon is matched to the
//! shipment (or order) it paid for by amount and date, then split into its
//! items, each categorized from its product name. Charges that match nothing
//! are left as they are.

use crate::review::list_category;
use crate::{Error, Result, Vault};
use aureum_core::Cents;
use aureum_core::ingest::amazon::{self, Charge};
use rusqlite::params;
use serde::Serialize;
use std::collections::{HashMap, HashSet};

/// A charge may post this many days before or after the ship date.
const DAYS_BEFORE: i64 = 2;
const DAYS_AFTER: i64 = 7;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AmazonPart {
    pub name: String,
    pub amount: Cents,
    /// None keeps the charge's own category.
    pub category: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AmazonMatch {
    pub transaction_id: i64,
    pub date: String,
    pub amount: Cents,
    pub order_id: String,
    pub parts: Vec<AmazonPart>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AmazonImport {
    pub items: usize,
    pub matches: Vec<AmazonMatch>,
    /// Shipments dated inside Aureum's history that matched no charge.
    pub unmatched: usize,
    /// Items given a category from their name.
    pub items_categorized: usize,
    pub applied: bool,
}

struct Candidate {
    id: i64,
    day: i64,
    date: String,
    amount: i64,
    category_id: Option<i64>,
}

impl Vault {
    /// Matches an Amazon order history to Amazon card charges. With `apply`
    /// false nothing changes and the result is a preview.
    pub fn import_amazon_orders(&mut self, text: &str, apply: bool) -> Result<AmazonImport> {
        let items = amazon::parse_order_history(text).map_err(|e| Error::Invalid(e.to_string()))?;
        let (shipments, orders) =
            amazon::charges(&items).map_err(|e| Error::Invalid(e.to_string()))?;
        let tx = self.tx()?;
        let candidates: Vec<Candidate> = tx
            .prepare(
                "SELECT t.id, CAST(julianday(t.date) AS INTEGER), t.date, t.amount_cents, t.category_id
                 FROM transactions t
                 WHERE t.amount_cents < 0 AND t.pending = 0
                   AND (lower(t.description) LIKE '%amazon%' OR lower(t.description) LIKE '%amzn%'
                        OR lower(COALESCE(t.merchant, '')) LIKE '%amazon%')
                   AND (t.category_by IS NULL OR t.category_by NOT IN ('user', 'amazon', 'guide'))
                   AND NOT EXISTS (SELECT 1 FROM splits s WHERE s.transaction_id = t.id)
                 ORDER BY t.date, t.id",
            )?
            .query_map([], |r| {
                Ok(Candidate {
                    id: r.get(0)?,
                    day: r.get(1)?,
                    date: r.get(2)?,
                    amount: r.get(3)?,
                    category_id: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let (first, last): (Option<String>, Option<String>) =
            tx.query_row("SELECT min(date), max(date) FROM transactions", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        let mut day_of = tx.prepare("SELECT CAST(julianday(?1) AS INTEGER)")?;
        let mut used: HashSet<i64> = HashSet::new();
        let mut matched_orders: HashSet<String> = HashSet::new();
        let mut found: Vec<(&Candidate, &Charge)> = Vec::new();
        let mut unmatched = 0;
        let mut find = |charge: &Charge, used: &mut HashSet<i64>| -> Result<Option<usize>> {
            let day: i64 = day_of.query_row([&charge.date], |r| r.get(0))?;
            Ok(candidates
                .iter()
                .enumerate()
                .filter(|(_, c)| {
                    !used.contains(&c.id)
                        && -c.amount == charge.total.0
                        && c.day >= day - DAYS_BEFORE
                        && c.day <= day + DAYS_AFTER
                })
                .min_by_key(|(_, c)| ((c.day - day).abs(), c.id))
                .map(|(i, _)| i))
        };
        let mut missed = Vec::new();
        for s in &shipments {
            match find(s, &mut used)? {
                Some(i) => {
                    used.insert(candidates[i].id);
                    matched_orders.insert(s.order_id.clone());
                    found.push((&candidates[i], s));
                }
                None => missed.push(s),
            }
        }
        for o in &orders {
            if matched_orders.contains(&o.order_id) {
                continue;
            }
            if let Some(i) = find(o, &mut used)? {
                used.insert(candidates[i].id);
                matched_orders.insert(o.order_id.clone());
                found.push((&candidates[i], o));
            }
        }
        for s in missed {
            let inside = first.as_deref().is_some_and(|f| s.date.as_str() >= f)
                && last.as_deref().is_some_and(|l| s.date.as_str() <= l);
            if inside && !matched_orders.contains(&s.order_id) {
                unmatched += 1;
            }
        }
        drop(day_of);

        let mut cache = HashMap::new();
        let mut matches = Vec::new();
        let mut items_categorized = 0;
        for (c, charge) in found {
            let mut parts = Vec::new();
            let mut ids = Vec::new();
            for (name, amount) in &charge.items {
                let path = amazon::item_category(name);
                let id = match path {
                    Some(p) => list_category(&tx, &mut cache, p)?,
                    None => None,
                };
                if id.is_some() {
                    items_categorized += 1;
                }
                ids.push(id);
                parts.push(AmazonPart {
                    name: name.clone(),
                    amount: *amount,
                    category: id.and(path.map(str::to_owned)),
                });
            }
            write_parts(&tx, c, &charge.items, &ids)?;
            matches.push(AmazonMatch {
                transaction_id: c.id,
                date: c.date.clone(),
                amount: Cents(c.amount),
                order_id: charge.order_id.clone(),
                parts,
            });
        }
        if apply {
            tx.commit()?;
        }
        Ok(AmazonImport {
            items: items.len(),
            matches,
            unmatched,
            items_categorized,
            applied: apply,
        })
    }
}

fn note_for(name: &str) -> String {
    let name: String = name.chars().take(200).collect();
    format!("Amazon: {name}")
}

/// One item sets the charge's category and note; several become splits.
/// Either way the charge is marked `category_by = 'amazon'`.
fn write_parts(
    tx: &rusqlite::Connection,
    c: &Candidate,
    items: &[(String, Cents)],
    ids: &[Option<i64>],
) -> Result<()> {
    if items.len() == 1 {
        tx.execute(
            "UPDATE transactions SET category_id = COALESCE(?2, category_id), category_by = 'amazon',
                    note = COALESCE(note, ?3)
             WHERE id = ?1",
            params![c.id, ids[0], note_for(&items[0].0)],
        )?;
        return Ok(());
    }
    for (position, ((name, amount), id)) in items.iter().zip(ids).enumerate() {
        tx.execute(
            "INSERT INTO splits (transaction_id, position, category_id, amount_cents, note)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                c.id,
                position as i64,
                id.or(c.category_id),
                -amount.0,
                note_for(name)
            ],
        )?;
    }
    tx.execute(
        "UPDATE transactions SET category_by = 'amazon' WHERE id = ?1",
        [c.id],
    )?;
    Ok(())
}
