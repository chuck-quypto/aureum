//! Suggested categories for merchants nothing else could place. The
//! suggester itself (a hosted model, later perhaps a local one) runs outside the vault; this module
//! picks what to ask about, stores the answers per merchant group, and uses
//! them: a confident answer categorizes the group's money out, a less sure
//! one waits on the Review page, and a merchant placed three times without
//! the owner changing it becomes a rule.

use crate::review::{self, GroupSuggestion, ReviewGroup, category_by_path, group_of};
use crate::{Result, Vault};
use aureum_core::suggest::Suggestion;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

/// Answers at or above this confidence categorize without asking.
pub const AUTO_CONFIDENCE: i64 = 80;
/// Transactions a suggestion must have placed before it becomes a rule.
const PROMOTE_AFTER: i64 = 3;
/// Rules made from suggestions sit behind the owner's own (100).
const SUGGESTED_RULE_PRIORITY: i64 = 500;

/// A merchant group to ask about. `text` is all the suggester sees.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct MerchantToSuggest {
    pub field: String,
    pub key: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct SuggestRun {
    /// Merchants asked about.
    pub asked: usize,
    /// Merchants given a category (any confidence).
    pub suggested: usize,
    /// Transactions categorized by confident suggestions.
    pub placed: usize,
    /// Suggestions that became rules.
    pub rules_added: usize,
}

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE merchant_suggestions (
    field        TEXT NOT NULL,
    key          TEXT NOT NULL,
    -- NULL when the suggester would not guess; kept so it is not asked again
    category_id  INTEGER REFERENCES categories(id) ON DELETE CASCADE,
    confidence   INTEGER NOT NULL,
    suggester    TEXT NOT NULL,
    suggested_at TEXT NOT NULL,
    PRIMARY KEY (field, key)
);
"#;

impl Vault {
    /// Uncategorized merchant groups of money out not yet asked about,
    /// largest first, up to `limit`.
    pub fn merchants_to_suggest(&self, limit: usize) -> Result<Vec<MerchantToSuggest>> {
        let rows = review::uncategorized(&self.conn)?;
        let asked = asked(&self.conn)?;
        let mut sizes: BTreeMap<(String, String), i64> = BTreeMap::new();
        for r in rows.iter().filter(|r| r.amount < 0) {
            let (field, key) = group_of(&r.description, r.merchant.as_deref());
            *sizes.entry((field.to_owned(), key)).or_default() += -r.amount;
        }
        let mut groups: Vec<_> = sizes
            .into_iter()
            .filter(|(k, _)| !asked.contains_key(k))
            .collect();
        groups.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        Ok(groups
            .into_iter()
            .take(limit)
            .map(|((field, key), _)| MerchantToSuggest {
                text: review::mask_numbers(&key),
                field,
                key,
            })
            .collect())
    }

    /// The expense category paths a suggester may pick from.
    pub fn suggestion_categories(&self) -> Result<Vec<String>> {
        Ok(self
            .categories()?
            .into_iter()
            .filter(|c| c.kind == "expense")
            .map(|c| c.path)
            .collect())
    }

    /// Stores a suggester's answers for the merchants it was asked about
    /// and applies them.
    pub fn record_suggestions(
        &mut self,
        suggester: &str,
        asked: &[MerchantToSuggest],
        answers: &[Suggestion],
    ) -> Result<SuggestRun> {
        let by_text: HashMap<&str, &Suggestion> =
            answers.iter().map(|s| (s.merchant.as_str(), s)).collect();
        let now = crate::now_utc();
        let tx = self.tx()?;
        let mut run = SuggestRun {
            asked: asked.len(),
            ..Default::default()
        };
        {
            let mut insert = tx.prepare(
                "INSERT OR REPLACE INTO merchant_suggestions
                    (field, key, category_id, confidence, suggester, suggested_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for m in asked {
                let Some(answer) = by_text.get(m.text.as_str()) else {
                    continue;
                };
                let category_id = match &answer.category {
                    Some(path) => category_by_path(&tx, path)?,
                    None => None,
                };
                if category_id.is_some() {
                    run.suggested += 1;
                }
                insert.execute(params![
                    m.field,
                    m.key,
                    category_id,
                    answer.confidence,
                    suggester,
                    now
                ])?;
            }
        }
        let (placed, rules) = apply_suggestions(&tx)?;
        run.placed = placed;
        run.rules_added = rules;
        tx.commit()?;
        Ok(run)
    }
}

/// (field, key) to (category, confidence, suggester).
type Asked = HashMap<(String, String), (Option<i64>, i64, String)>;

fn asked(conn: &Connection) -> Result<Asked> {
    let mut stmt = conn.prepare(
        "SELECT field, key, category_id, confidence, suggester FROM merchant_suggestions",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            (r.get::<_, String>(0)?, r.get::<_, String>(1)?),
            (r.get(2)?, r.get(3)?, r.get(4)?),
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Adds the stored suggestion to each review group that has one.
pub(crate) fn with_suggestions(
    conn: &Connection,
    mut groups: Vec<ReviewGroup>,
) -> Result<Vec<ReviewGroup>> {
    let asked = asked(conn)?;
    let paths: HashMap<i64, String> = paths(conn)?;
    for g in &mut groups {
        if let Some((Some(category_id), confidence, suggester)) =
            asked.get(&(g.field.clone(), g.key.clone()))
        {
            g.suggestion = Some(GroupSuggestion {
                category_id: *category_id,
                category: paths.get(category_id).cloned().unwrap_or_default(),
                confidence: *confidence,
                suggester: suggester.clone(),
            });
        }
    }
    Ok(groups)
}

fn paths(conn: &Connection) -> Result<HashMap<i64, String>> {
    let mut stmt = conn.prepare(
        "SELECT c.id, CASE WHEN p.name IS NULL THEN c.name ELSE p.name || ' / ' || c.name END
         FROM categories c LEFT JOIN categories p ON p.id = c.parent_id",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The confidence of the suggestion that placed each of these transactions.
pub(crate) fn confidences(conn: &Connection, ids: &[i64]) -> Result<HashMap<i64, i64>> {
    let asked = asked(conn)?;
    let mut out = HashMap::new();
    let mut stmt = conn.prepare("SELECT description, merchant FROM transactions WHERE id = ?1")?;
    for id in ids {
        let row: Option<(String, Option<String>)> = stmt
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        if let Some((description, merchant)) = row {
            let (field, key) = group_of(&description, merchant.as_deref());
            if let Some((_, confidence, _)) = asked.get(&(field.to_owned(), key)) {
                out.insert(*id, *confidence);
            }
        }
    }
    Ok(out)
}

/// Categorizes uncategorized money out from confidently suggested
/// merchants, then turns suggestions that have placed enough transactions
/// without a correction into rules. Returns (placed, rules added).
pub(crate) fn apply_suggestions(tx: &rusqlite::Connection) -> Result<(usize, usize)> {
    let asked = asked(tx)?;
    if asked.is_empty() {
        return Ok((0, 0));
    }
    let mut placed = 0;
    {
        let mut set = tx.prepare(
            "UPDATE transactions SET category_id = ?2, category_by = 'suggester' WHERE id = ?1",
        )?;
        for r in review::uncategorized(tx)?.iter().filter(|r| r.amount < 0) {
            let (field, key) = group_of(&r.description, r.merchant.as_deref());
            if let Some((Some(category_id), confidence, _)) = asked.get(&(field.to_owned(), key))
                && *confidence >= AUTO_CONFIDENCE
            {
                set.execute(params![r.id, category_id])?;
                placed += 1;
            }
        }
    }

    // Per merchant group: transactions the suggestion placed and still holds,
    // and whether the owner moved any of them elsewhere.
    let mut held: HashMap<(String, String), i64> = HashMap::new();
    let mut corrected: HashMap<(String, String), bool> = HashMap::new();
    {
        let mut stmt = tx.prepare(
            "SELECT description, merchant, category_id, category_by FROM transactions
             WHERE category_by IN ('suggester', 'user', 'group')",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let description: String = r.get(0)?;
            let merchant: Option<String> = r.get(1)?;
            let category_id: Option<i64> = r.get(2)?;
            let by: String = r.get(3)?;
            let (field, key) = group_of(&description, merchant.as_deref());
            let group = (field.to_owned(), key);
            let Some((Some(suggested), _, _)) = asked.get(&group) else {
                continue;
            };
            if by == "suggester" && category_id == Some(*suggested) {
                *held.entry(group).or_default() += 1;
            } else if by != "suggester" && category_id != Some(*suggested) {
                corrected.insert(group, true);
            }
        }
    }
    let mut rules = 0;
    for ((field, key), count) in held {
        if count < PROMOTE_AFTER || corrected.contains_key(&(field.clone(), key.clone())) {
            continue;
        }
        let exists: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM rules WHERE field = ?1 AND lower(pattern) = ?2)",
            params![field, key],
            |r| r.get(0),
        )?;
        if exists {
            continue;
        }
        let Some((Some(category_id), _, _)) = asked.get(&(field.clone(), key.clone())) else {
            continue;
        };
        tx.execute(
            "INSERT INTO rules (priority, field, pattern, category_id, origin)
             VALUES (?1, ?2, ?3, ?4, 'suggester')",
            params![SUGGESTED_RULE_PRIORITY, field, key, category_id],
        )?;
        rules += 1;
    }
    Ok((placed, rules))
}
