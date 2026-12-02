//! The year-end tax packet: everything Aureum knows that the return
//! needs, on one page, with the forms to expect and what is still missing.
//!
//! Transactions count by their own date and, when split, by each part.
//! Retirement income is the plan's gross figure for the year, as the
//! forms report it. Interest and dividends, medical spending, giving and
//! payments to tax agencies come from categorized transactions. Withholding,
//! estimates and realized gains are the figures typed on the Taxes page for
//! that year.

use crate::{Result, Vault};
use aureum_core::{
    Cents,
    retirement::{Bucket, IncomeKind},
    tax_year as rules,
};
use rusqlite::params;
use serde::{Deserialize, Serialize};

/// Share of dividends assumed qualified, as on the 2026 options tab.
const DEFAULT_QUALIFIED_PERCENT: f64 = 80.0;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PacketLine {
    pub label: String,
    /// `social_security`, `ordinary`, `qualified_dividends`, `short_term_gains`
    /// or `capital_gains`.
    pub taxed_as: String,
    /// None when Aureum can't know it and nothing has been entered.
    pub amount: Option<Cents>,
    /// Where the figure comes from.
    pub source: String,
    /// The form that reports it.
    pub form: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PacketPayment {
    pub label: String,
    pub amount: Option<Cents>,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PacketSpending {
    pub label: String,
    pub amount: Cents,
    pub count: i64,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AgencyPayment {
    pub date: String,
    pub description: String,
    pub account: String,
    pub amount: Cents,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ExpectedForm {
    pub form: String,
    pub from: String,
    pub covers: String,
}

/// Figures typed on the packet for its year; none clears one.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PacketFigures {
    /// Net long-term gains; negative for a net loss.
    #[serde(default)]
    pub realized_gains: Option<Cents>,
    /// Net short-term gains, taxed as ordinary income.
    #[serde(default)]
    pub short_term_gains: Option<Cents>,
    #[serde(default)]
    pub federal_withholding: Option<Cents>,
    #[serde(default)]
    pub federal_estimates_paid: Option<Cents>,
    #[serde(default)]
    pub virginia_withholding: Option<Cents>,
    #[serde(default)]
    pub virginia_estimates_paid: Option<Cents>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TaxPacket {
    pub year: i32,
    pub as_of: String,
    /// The year is over, so the figures are final as far as Aureum goes.
    pub complete: bool,
    pub plan_name: String,
    pub income: Vec<PacketLine>,
    pub payments: Vec<PacketPayment>,
    pub spending: Vec<PacketSpending>,
    /// Transactions categorized as taxes: estimates, balances due, property tax.
    pub agency_payments: Vec<AgencyPayment>,
    pub forms: Vec<ExpectedForm>,
    /// What to enter or look up before filing.
    pub missing: Vec<String>,
    pub notes: Vec<String>,
}

fn month_number(month: &str) -> Option<i64> {
    let y: i64 = month.get(..4)?.parse().ok()?;
    let m: i64 = month.get(5..7)?.parse().ok()?;
    Some(y * 12 + m - 1)
}

/// `$12,345.67`.
pub(crate) fn money(c: Cents) -> String {
    let plain = Cents(c.0.abs()).to_string();
    let (whole, cents) = plain.split_once('.').unwrap_or((&plain, "00"));
    let mut grouped = String::new();
    for (i, ch) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    format!("{}${grouped}.{cents}", if c.0 < 0 { "-" } else { "" })
}

impl Vault {
    /// Saves figures typed on the packet into that year's tax settings.
    pub fn save_tax_packet_figures(&mut self, year: i32, figures: &PacketFigures) -> Result<()> {
        let mut settings = self.tax_year_settings_for(year)?;
        for (key, value) in [
            ("realized_gains", figures.realized_gains),
            ("short_term_gains", figures.short_term_gains),
        ] {
            match value {
                Some(c) => settings.overrides.insert(key.into(), c),
                None => settings.overrides.remove(key),
            };
        }
        // Start from what the packet shows, so last year's tax and AGI stay.
        let mut payments = self.payments_for(year, &settings)?;
        let text = |c: Option<Cents>| c.map(|c| c.to_string());
        payments.federal_withholding = text(figures.federal_withholding);
        payments.federal_estimates_paid = text(figures.federal_estimates_paid);
        payments.virginia_withholding = text(figures.virginia_withholding);
        payments.virginia_estimates_paid = text(figures.virginia_estimates_paid);
        settings.payments = Some(payments);
        self.save_tax_year_settings(&settings)
    }

    /// The packet for `year`, as of `today`.
    pub fn tax_packet(&self, year: i32, today: &str) -> Result<TaxPacket> {
        crate::check_date(today)?;
        let settings = self.tax_year_settings_for(year)?;
        let (start, end) = (format!("{year}-01-01"), format!("{year}-12-31"));
        let to = if today < end.as_str() {
            today
        } else {
            end.as_str()
        };
        let complete = today > end.as_str();
        let (plan, mut notes) = self.plan_for_tax_year()?;
        let entered = |key: &str| settings.overrides.get(key).copied();
        let mut income = Vec::new();
        let mut forms = Vec::new();
        let mut missing = Vec::new();

        // Retirement income, gross, from the plan's streams.
        let through = month_number(to).unwrap_or(0);
        for s in &plan.income {
            let (got, coming) = crate::tax_year::stream_payments(&plan, s, year, through);
            let amount = entered(&s.id).unwrap_or(Cents(got + if complete { coming } else { 0 }));
            if amount.0 == 0 && entered(&s.id).is_none() {
                continue;
            }
            let (taxed_as, form, from) = match s.kind {
                IncomeKind::SocialSecurity => (
                    "social_security",
                    "SSA-1099",
                    "Social Security Administration".to_owned(),
                ),
                _ => ("ordinary", "1099-R", s.name.clone()),
            };
            let before_premium =
                s.kind == IncomeKind::SocialSecurity && plan.part_b_monthly.is_some();
            income.push(PacketLine {
                label: s.name.clone(),
                taxed_as: taxed_as.into(),
                amount: Some(amount),
                source: if entered(&s.id).is_some() {
                    "As you entered it".into()
                } else if before_premium {
                    format!("The plan \"{}\", before Medicare premiums. Check it against box 5 of the form.", plan.name)
                } else {
                    format!("The plan \"{}\". Check it against the form's box 1.", plan.name)
                },
                form: form.into(),
            });
            forms.push(ExpectedForm {
                form: form.into(),
                from,
                covers: s.name.clone(),
            });
        }

        // Interest and dividends by account.
        let qualified = settings
            .qualified_percent
            .unwrap_or(DEFAULT_QUALIFIED_PERCENT)
            .clamp(0.0, 100.0)
            / 100.0;
        let mut stmt = self.conn.prepare(
            "SELECT a.name, COALESCE(a.institution, a.name),
                    a.kind IN ('checking', 'savings')
                    OR lower(t.description) LIKE '%interest%'
                    OR (lower(c.name) LIKE '%interest%' AND lower(c.name) NOT LIKE '%dividend%'),
                    COALESCE(SUM(COALESCE(s.amount_cents, t.amount_cents)), 0)
             FROM transactions t
             JOIN accounts a ON a.id = t.account_id
             LEFT JOIN splits s ON s.transaction_id = t.id
             JOIN categories c ON c.id = CASE WHEN s.transaction_id IS NULL THEN t.category_id ELSE s.category_id END
             WHERE a.tax_treatment = 'taxable' AND a.kind != 'income_stream'
               AND c.kind = 'income' AND t.pending = 0
               AND (lower(c.name) LIKE '%interest%' OR lower(c.name) LIKE '%dividend%')
               AND t.date >= ?1 AND t.date <= ?2
             GROUP BY a.id, 3
             ORDER BY a.name",
        )?;
        let rows = stmt.query_map(params![start, to], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        let (mut interest, mut dividends) = (0i64, 0i64);
        for row in rows {
            let (account, institution, is_interest, cents) = row?;
            if cents <= 0 {
                continue;
            }
            let form = if is_interest { "1099-INT" } else { "1099-DIV" };
            if is_interest {
                interest += cents;
            } else {
                dividends += cents;
            }
            if !forms.iter().any(|f| f.form == form && f.covers == account) {
                forms.push(ExpectedForm {
                    form: form.into(),
                    from: institution,
                    covers: account,
                });
            }
        }
        let txn_source = "Categorized transactions in taxable accounts";
        income.push(PacketLine {
            label: "Interest".into(),
            taxed_as: "ordinary".into(),
            amount: Some(entered("interest").unwrap_or(Cents(interest))),
            source: if entered("interest").is_some() {
                "As you entered it".into()
            } else {
                txn_source.into()
            },
            form: "1099-INT".into(),
        });
        let q = (dividends as f64 * qualified).round() as i64;
        income.push(PacketLine {
            label: "Qualified dividends".into(),
            taxed_as: "qualified_dividends".into(),
            amount: Some(entered("qualified_dividends").unwrap_or(Cents(q))),
            source: if entered("qualified_dividends").is_some() {
                "As you entered it".into()
            } else {
                format!(
                    "{}% of {}, an estimate; box 1b of each 1099-DIV has the real figure",
                    (qualified * 100.0).round(),
                    money(Cents(dividends))
                )
            },
            form: "1099-DIV".into(),
        });
        income.push(PacketLine {
            label: "Nonqualified dividends".into(),
            taxed_as: "ordinary".into(),
            amount: Some(entered("ordinary_dividends").unwrap_or(Cents(dividends - q))),
            source: if entered("ordinary_dividends").is_some() {
                "As you entered it".into()
            } else {
                "The rest of the dividends".into()
            },
            form: "1099-DIV".into(),
        });

        // IRA withdrawals: the required amount unless more was entered.
        let mut rmd = 0;
        for a in plan
            .accounts
            .iter()
            .filter(|a| a.bucket == Bucket::Traditional)
        {
            let Some(owner) = plan.people.iter().find(|p| p.id == a.owner) else {
                continue;
            };
            let account = self.account(a.account_id)?;
            let kind = aureum_core::ingest::AccountKind::parse(&account.kind)
                .unwrap_or(aureum_core::ingest::AccountKind::Other);
            let balance = self
                .balance_on(a.account_id, kind, &format!("{}-12-31", year - 1))?
                .or(account.balance)
                .unwrap_or(Cents::ZERO);
            rmd += rules::rmd_required(owner.birth_year, year, balance)
                .map_err(crate::Error::Invalid)?
                .0;
        }
        let withdrawals = entered("rmd");
        if withdrawals.is_some() || rmd > 0 {
            income.push(PacketLine {
                label: "IRA withdrawals and RMDs".into(),
                taxed_as: "ordinary".into(),
                amount: Some(withdrawals.unwrap_or(Cents(rmd))),
                source: if withdrawals.is_some() {
                    "As you entered it".into()
                } else {
                    "The required minimum distributions, assumed taken".into()
                },
                form: "1099-R".into(),
            });
        }
        let gains = entered("realized_gains");
        income.push(PacketLine {
            label: "Long-term capital gains".into(),
            taxed_as: "capital_gains".into(),
            amount: gains,
            source: if gains.is_some() {
                "As you entered it".into()
            } else {
                "Not entered. Each brokerage's 1099-B has it.".into()
            },
            form: "1099-B".into(),
        });
        // Short-term gains are taxed as ordinary income.
        if let Some(short) = entered("short_term_gains") {
            income.push(PacketLine {
                label: "Short-term capital gains".into(),
                taxed_as: "short_term_gains".into(),
                amount: Some(short),
                source: "As you entered it".into(),
                form: "1099-B".into(),
            });
        }
        if gains.is_none() {
            missing.push(
                "Realized capital gains and losses: enter them below from each brokerage's 1099-B."
                    .into(),
            );
        }
        if let Some(other) = entered("other_ordinary").filter(|c| c.0 != 0) {
            income.push(PacketLine {
                label: "Other taxable income".into(),
                taxed_as: "ordinary".into(),
                amount: Some(other),
                source: "As you entered it".into(),
                form: String::new(),
            });
        }

        // Accounts that send forms whether or not anything was taken.
        for a in self.accounts()?.into_iter().filter(|a| !a.archived) {
            let from = a.institution.clone().unwrap_or_else(|| a.name.clone());
            let form = match (a.tax_treatment.as_str(), a.kind.as_str()) {
                ("taxable", "brokerage") => "1099 composite (1099-DIV, 1099-B)",
                ("traditional", _) => "1099-R if anything was withdrawn or converted; 5498 in May",
                ("roth", _) => "5498 in May; 1099-R if anything was withdrawn",
                ("hsa", _) => "1099-SA and 5498-SA",
                _ => continue,
            };
            forms.retain(|f| {
                !(f.covers == a.name && f.form == "1099-DIV" && form.starts_with("1099 composite"))
            });
            forms.push(ExpectedForm {
                form: form.into(),
                from,
                covers: a.name.clone(),
            });
        }

        // Payments: typed on the Taxes page, or with the typed tax figures for that year.
        let payments = self.payments_for(year, &settings)?;
        let parse = |v: &Option<String>| v.as_deref().and_then(|s| s.parse::<Cents>().ok());
        let household = self.household()?;
        let virginia = household.state.as_deref() == Some("VA");
        let mut payment = |label: &str, v: &Option<String>| {
            let amount = parse(v);
            if amount.is_none() {
                missing.push(format!("{label}: enter it below."));
            }
            PacketPayment {
                label: label.into(),
                amount,
                source: if amount.is_some() {
                    "As you entered it".into()
                } else {
                    "Not entered".into()
                },
            }
        };
        let mut paid = vec![
            payment("Federal tax withheld", &payments.federal_withholding),
            payment(
                "Federal estimated payments",
                &payments.federal_estimates_paid,
            ),
        ];
        if virginia {
            paid.push(payment(
                "Virginia tax withheld",
                &payments.virginia_withholding,
            ));
            paid.push(payment(
                "Virginia estimated payments",
                &payments.virginia_estimates_paid,
            ));
        }

        // Spending the return may ask about.
        let mut spend = self.conn.prepare(
            "SELECT CASE WHEN c.name = 'Gifts and donations' OR p.name = 'Gifts and donations'
                         THEN 'giving' ELSE c.name END,
                    COALESCE(-SUM(COALESCE(s.amount_cents, t.amount_cents)), 0), count(*)
             FROM transactions t
             LEFT JOIN splits s ON s.transaction_id = t.id
             JOIN categories c ON c.id = CASE WHEN s.transaction_id IS NULL THEN t.category_id ELSE s.category_id END
             LEFT JOIN categories p ON p.id = c.parent_id
             WHERE t.pending = 0 AND t.date >= ?1 AND t.date <= ?2
               AND (p.name = 'Health' OR c.name = 'Health'
                    OR c.name = 'Gifts and donations' OR p.name = 'Gifts and donations'
                    OR c.name = 'Property tax')
             GROUP BY 1 ORDER BY 1",
        )?;
        let mut spending = Vec::new();
        for row in spend.query_map(params![start, to], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })? {
            let (name, cents, count) = row?;
            let (label, source) = match name.as_str() {
                "giving" => (
                    "Gifts and donations",
                    "Only gifts to qualified charities count, and only above the standard deduction or under the new deduction for non-itemizers.",
                ),
                "Property tax" => ("Property tax", "Counts only if you itemize."),
                "Health" => (
                    "Health, uncategorized",
                    "Medical costs count only above 7.5% of income, and only if you itemize.",
                ),
                _ => (
                    "",
                    "Medical costs count only above 7.5% of income, and only if you itemize.",
                ),
            };
            spending.push(PacketSpending {
                label: if label.is_empty() {
                    format!("Health: {name}")
                } else {
                    label.into()
                },
                amount: Cents(cents),
                count,
                source: source.into(),
            });
        }

        // Payments to tax agencies found among the transactions.
        let mut agencies = self.conn.prepare(
            "SELECT t.date, COALESCE(t.merchant, t.description), a.name, -COALESCE(s.amount_cents, t.amount_cents)
             FROM transactions t
             JOIN accounts a ON a.id = t.account_id
             LEFT JOIN splits s ON s.transaction_id = t.id
             JOIN categories c ON c.id = CASE WHEN s.transaction_id IS NULL THEN t.category_id ELSE s.category_id END
             LEFT JOIN categories p ON p.id = c.parent_id
             WHERE t.pending = 0 AND t.date >= ?1 AND t.date <= ?2
               AND (c.name = 'Taxes' OR p.name = 'Taxes')
             ORDER BY t.date",
        )?;
        let agency_payments = agencies
            .query_map(params![start, format!("{}-01-31", year + 1)], |r| {
                Ok(AgencyPayment {
                    date: r.get(0)?,
                    description: r.get(1)?,
                    account: r.get(2)?,
                    amount: Cents(r.get(3)?),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !agency_payments.is_empty() {
            notes.push("Payments categorized as Taxes through 31 January are listed so you can check the estimates you entered; a January payment counts toward the year before.".into());
        }

        if !complete {
            notes.push(format!(
                "{year} isn't over, so the figures run through {to}. Retirement income counts only payments already due."
            ));
        }
        notes.push("A checklist for filing, not a return.".into());
        Ok(TaxPacket {
            year,
            as_of: today.to_owned(),
            complete,
            plan_name: plan.name,
            income,
            payments: paid,
            spending,
            agency_payments,
            forms,
            missing,
            notes,
        })
    }
}

#[cfg(test)]
// Amounts are written dollars_cents, as 1_200_00.
#[allow(clippy::inconsistent_digit_grouping)]
mod tests {
    use super::*;

    #[test]
    fn money_groups_thousands() {
        assert_eq!(money(Cents(2_300_000)), "$23,000.00");
        assert_eq!(money(Cents(12_345_678_90)), "$12,345,678.90");
        assert_eq!(money(Cents(-99_95)), "-$99.95");
    }
}
