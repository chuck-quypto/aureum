use crate::{Result, Vault, check_month, invalid, month_end, next_month};
use aureum_core::{Cents, ingest::AccountKind};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CashFlowMonth {
    pub month: String,
    /// Money in, from income categories.
    pub income: Cents,
    /// Net spending in expense categories (purchases minus refunds), positive.
    pub expenses: Cents,
    /// Uncategorized money in and out, shown so nothing silently disappears.
    pub uncategorized_in: Cents,
    pub uncategorized_out: Cents,
    /// `income - expenses + uncategorized_in - uncategorized_out`. Transfers are left out.
    pub net: Cents,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CategoryTotal {
    pub category_id: Option<i64>,
    /// Top-level category name, or "Uncategorized".
    pub category: String,
    pub kind: String,
    /// Signed total: negative for net spending, positive for income.
    pub total: Cents,
    pub children: Vec<CategoryTotal>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct NetWorthPoint {
    /// Month-end date.
    pub date: String,
    pub assets: Cents,
    pub liabilities: Cents,
    pub net_worth: Cents,
    /// Accounts with no balance known on this date.
    pub unknown_accounts: Vec<String>,
    /// Assets by how they are held: `cash`, `taxable`, `traditional`,
    /// `roth`, `hsa`, `income_streams` (deferred pay still to come) and `other`.
    pub by_treatment: std::collections::BTreeMap<String, Cents>,
    /// `by_treatment` without income streams: what can be spent or invested.
    pub savings_and_investments: Cents,
}

pub(crate) fn rolls_balance(kind: AccountKind) -> bool {
    !(kind.is_investment() || kind.is_income_stream() || kind == AccountKind::Property)
}

fn months(from: &str, to: &str) -> Result<Vec<String>> {
    check_month(from)?;
    check_month(to)?;
    if from > to {
        return invalid("The start month is after the end month.");
    }
    let mut out = vec![from.to_owned()];
    while out.last().map(String::as_str) != Some(to) {
        let next = next_month(out.last().unwrap());
        out.push(next);
        if out.len() > 1200 {
            return invalid("Choose a range of at most 100 years.");
        }
    }
    Ok(out)
}

/// category id, name, kind, parent id, parent name, total cents.
type TotalRow = (
    Option<i64>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<String>,
    i64,
);

impl Vault {
    pub fn cash_flow(&self, from: &str, to: &str) -> Result<Vec<CashFlowMonth>> {
        let mut stmt = self.conn.prepare(
            "SELECT
                COALESCE(sum(CASE WHEN c.kind = 'income' THEN l.amount_cents END), 0),
                COALESCE(sum(CASE WHEN c.kind = 'expense' THEN l.amount_cents END), 0),
                COALESCE(sum(CASE WHEN c.id IS NULL AND l.amount_cents > 0 THEN l.amount_cents END), 0),
                COALESCE(sum(CASE WHEN c.id IS NULL AND l.amount_cents < 0 THEN l.amount_cents END), 0)
             FROM ledger l LEFT JOIN categories c ON c.id = l.category_id
             WHERE l.date BETWEEN ?1 AND ?2",
        )?;
        months(from, to)?
            .into_iter()
            .map(|m| {
                let (income, expense, un_in, un_out): (i64, i64, i64, i64) = stmt
                    .query_row(params![format!("{m}-01"), month_end(&m)], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                    })?;
                Ok(CashFlowMonth {
                    month: m,
                    income: Cents(income),
                    expenses: Cents(-expense),
                    uncategorized_in: Cents(un_in),
                    uncategorized_out: Cents(-un_out),
                    net: Cents(income + expense + un_in + un_out),
                })
            })
            .collect()
    }

    /// Totals by top-level category (with children) for a date range.
    /// Transfers are included under their own kind so they can be shown or hidden.
    pub fn category_totals(&self, from: &str, to: &str) -> Result<Vec<CategoryTotal>> {
        crate::check_date(from)?;
        crate::check_date(to)?;
        let mut stmt = self.conn.prepare(
            "SELECT c.id, c.name, c.kind, c.parent_id, p.name, COALESCE(sum(l.amount_cents), 0)
             FROM ledger l
             LEFT JOIN categories c ON c.id = l.category_id
             LEFT JOIN categories p ON p.id = c.parent_id
             WHERE l.date BETWEEN ?1 AND ?2
             GROUP BY c.id",
        )?;
        let rows: Vec<TotalRow> = stmt
            .query_map(params![from, to], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut top: Vec<CategoryTotal> = Vec::new();
        for (id, name, kind, parent_id, parent_name, total) in rows {
            let (top_id, top_name) = match (parent_id, &parent_name) {
                (Some(p), Some(pn)) => (Some(p), pn.clone()),
                _ => (id, name.clone().unwrap_or_else(|| "Uncategorized".into())),
            };
            let kind = kind.unwrap_or_else(|| "uncategorized".into());
            let index = match top.iter().position(|t| t.category_id == top_id) {
                Some(i) => i,
                None => {
                    top.push(CategoryTotal {
                        category_id: top_id,
                        category: top_name,
                        kind: kind.clone(),
                        total: Cents::ZERO,
                        children: Vec::new(),
                    });
                    top.len() - 1
                }
            };
            top[index].total += Cents(total);
            if parent_id.is_some() {
                top[index].children.push(CategoryTotal {
                    category_id: id,
                    category: name.unwrap_or_default(),
                    kind,
                    total: Cents(total),
                    children: Vec::new(),
                });
            }
        }
        for t in &mut top {
            t.children.sort_by_key(|c| c.total);
        }
        top.sort_by_key(|t| t.total);
        Ok(top)
    }

    /// An account's balance at the end of `date`, if it can be known.
    ///
    /// For bank-like accounts, the nearest recorded balance is rolled
    /// forward or back through the transactions in between, so one current
    /// balance plus a year of transactions gives a year of history. For
    /// investment and property accounts, transactions do not capture market
    /// changes, so the latest balance on or before the date is used.
    pub fn balance_on(
        &self,
        account_id: i64,
        kind: AccountKind,
        date: &str,
    ) -> Result<Option<Cents>> {
        let before: Option<(String, i64)> = self
            .conn
            .query_row(
                "SELECT as_of, balance_cents FROM balances
                 WHERE account_id = ?1 AND as_of <= ?2 ORDER BY as_of DESC LIMIT 1",
                params![account_id, date],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let rolls = rolls_balance(kind);
        let sum_between = |after: &str, through: &str| -> Result<i64> {
            Ok(self.conn.query_row(
                "SELECT COALESCE(sum(amount_cents), 0) FROM transactions
                 WHERE account_id = ?1 AND date > ?2 AND date <= ?3",
                params![account_id, after, through],
                |r| r.get(0),
            )?)
        };
        if let Some((as_of, balance)) = before {
            return Ok(Some(if rolls {
                Cents(balance + sum_between(&as_of, date)?)
            } else {
                Cents(balance)
            }));
        }
        if !rolls {
            return Ok(None);
        }
        let after: Option<(String, i64)> = self
            .conn
            .query_row(
                "SELECT as_of, balance_cents FROM balances
                 WHERE account_id = ?1 AND as_of > ?2 ORDER BY as_of LIMIT 1",
                params![account_id, date],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((as_of, balance)) = after else {
            return Ok(None);
        };
        // Before the first transaction the account's history is unknown.
        let first: Option<String> = self.conn.query_row(
            "SELECT min(date) FROM transactions WHERE account_id = ?1",
            [account_id],
            |r| r.get(0),
        )?;
        if first.is_none_or(|f| f.as_str() > date) {
            return Ok(None);
        }
        Ok(Some(Cents(balance - sum_between(date, &as_of)?)))
    }

    pub fn net_worth(&self, from: &str, to: &str) -> Result<Vec<NetWorthPoint>> {
        let accounts: Vec<(i64, String, String, String)> = self
            .conn
            .prepare("SELECT id, name, kind, tax_treatment FROM accounts WHERE archived = 0")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        months(from, to)?
            .into_iter()
            .map(|m| {
                let date = month_end(&m);
                let mut point = NetWorthPoint {
                    date: date.clone(),
                    assets: Cents::ZERO,
                    liabilities: Cents::ZERO,
                    net_worth: Cents::ZERO,
                    unknown_accounts: Vec::new(),
                    by_treatment: Default::default(),
                    savings_and_investments: Cents::ZERO,
                };
                for (id, name, kind, treatment) in &accounts {
                    let kind = AccountKind::parse(kind).unwrap_or(AccountKind::Other);
                    match self.balance_on(*id, kind, &date)? {
                        Some(b) if b.is_negative() => point.liabilities += b,
                        Some(b) => {
                            point.assets += b;
                            let bucket = if kind.is_income_stream() {
                                "income_streams"
                            } else if matches!(
                                kind,
                                AccountKind::Checking | AccountKind::Savings | AccountKind::Cash
                            ) {
                                "cash"
                            } else if kind.is_investment() {
                                match treatment.as_str() {
                                    "traditional" | "roth" | "hsa" => treatment.as_str(),
                                    _ => "taxable",
                                }
                            } else {
                                "other"
                            };
                            *point.by_treatment.entry(bucket.into()).or_default() += b;
                        }
                        None => point.unknown_accounts.push(name.clone()),
                    }
                }
                point.net_worth = point.assets + point.liabilities;
                point.savings_and_investments = Cents(
                    point
                        .by_treatment
                        .iter()
                        .filter(|(k, _)| k.as_str() != "income_streams")
                        .map(|(_, c)| c.0)
                        .sum(),
                );
                Ok(point)
            })
            .collect()
    }
}
