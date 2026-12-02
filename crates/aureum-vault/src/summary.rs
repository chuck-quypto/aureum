//! The household summary: one printable page a spouse could manage from
//! alone. Every open account and where it is held, each income stream and
//! what happens to it if its owner dies, whom to call about each, the
//! monthly picture and the plan.

use crate::Result;
use aureum_core::{Cents, retirement::IncomeKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const KEY: &str = "household_summary";

/// What only the owner knows: whom to call about each account and stream,
/// and anything else a spouse should know.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SummaryNotes {
    /// Keyed `account:<id>` or `stream:<id>`.
    #[serde(default)]
    pub contacts: BTreeMap<String, String>,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SummaryPerson {
    pub name: String,
    pub birth_date: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SummaryAccount {
    pub key: String,
    pub name: String,
    pub institution: Option<String>,
    /// Last digits of the account number, when the feed gives them.
    pub mask: Option<String>,
    pub kind: String,
    pub tax_treatment: String,
    /// From the plan; none for an account not in it.
    pub owner: Option<String>,
    pub balance: Option<Cents>,
    pub balance_as_of: Option<String>,
    pub contact: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SummaryStream {
    pub key: String,
    pub name: String,
    pub kind: IncomeKind,
    pub owner: String,
    pub monthly: Cents,
    /// `YYYY-MM`.
    pub start: String,
    pub end: Option<String>,
    pub if_owner_dies: String,
    pub contact: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SummaryMonthly {
    /// Months averaged, up to the last twelve.
    pub months: usize,
    pub income: Cents,
    pub everyday: Cents,
    pub big_ticket: Cents,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SummaryPlan {
    pub name: String,
    /// The plan's monthly spending in this year's dollars.
    pub monthly_spending: Cents,
    pub runs_short: Option<i32>,
    /// Balance at the plan's end, in today's dollars.
    pub ending_today: Cents,
    pub last_year: i32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HouseholdSummary {
    pub as_of: String,
    pub people: Vec<SummaryPerson>,
    pub accounts: Vec<SummaryAccount>,
    /// Sum of the accounts' latest balances.
    pub total: Cents,
    pub streams: Vec<SummaryStream>,
    pub monthly: SummaryMonthly,
    pub plan: Option<SummaryPlan>,
    pub notes: String,
    pub warnings: Vec<String>,
}

impl crate::Vault {
    fn summary_notes(&self) -> Result<SummaryNotes> {
        Ok(self
            .meta_get(KEY)?
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default())
    }

    /// Saves whom to call and the general notes. A blank contact clears
    /// it; contacts not sent, say for an archived account, are kept.
    pub fn save_summary_notes(&mut self, notes: SummaryNotes) -> Result<()> {
        let mut saved = self.summary_notes()?;
        for (key, value) in notes.contacts {
            if value.trim().is_empty() {
                saved.contacts.remove(&key);
            } else {
                saved.contacts.insert(key, value);
            }
        }
        saved.notes = notes.notes;
        let json =
            serde_json::to_string(&saved).map_err(|e| crate::Error::Invalid(e.to_string()))?;
        self.meta_set(KEY, &json)
    }

    pub fn household_summary(&self, today: &str) -> Result<HouseholdSummary> {
        crate::check_date(today)?;
        let year: i32 = today[..4].parse().unwrap_or(2026);
        let saved = self.summary_notes()?;
        let contact = |key: &str| saved.contacts.get(key).cloned().unwrap_or_default();
        let household = self.household()?;
        // Accounts and contacts show even when no plan can be drafted.
        let (plan, mut warnings) = match self.plan_for_tax_year() {
            Ok((p, w)) => (Some(p), w),
            Err(e) => (
                None,
                vec![format!(
                    "There's no retirement plan to read income streams and owners from: {e}"
                )],
            ),
        };
        let person_name = |id: &str| {
            household
                .people
                .iter()
                .find(|h| h.id == id)
                .map(|h| h.name.clone())
                .or_else(|| {
                    plan.as_ref()?
                        .people
                        .iter()
                        .find(|p| p.id == id)
                        .map(|p| p.name.clone())
                })
                .unwrap_or_else(|| id.to_owned())
        };

        let mut accounts = Vec::new();
        let mut total = 0;
        for a in self.accounts()?.into_iter().filter(|a| !a.archived) {
            total += a.balance.map_or(0, |b| b.0);
            let key = format!("account:{}", a.id);
            accounts.push(SummaryAccount {
                contact: contact(&key),
                key,
                owner: plan
                    .as_ref()
                    .and_then(|p| p.accounts.iter().find(|p| p.account_id == a.id))
                    .map(|p| person_name(&p.owner)),
                name: a.name,
                institution: a.institution,
                mask: a.mask,
                kind: a.kind,
                tax_treatment: a.tax_treatment,
                balance: a.balance,
                balance_as_of: a.balance_as_of,
            });
        }
        accounts.sort_by(|a, b| {
            (a.institution.as_deref().unwrap_or("~"), &a.name)
                .cmp(&(b.institution.as_deref().unwrap_or("~"), &b.name))
        });

        let this_month = &today[..7];
        let now = crate::tax_year::month_number(this_month).unwrap_or(0);
        let streams = plan
            .iter()
            .flat_map(|plan| plan.income.iter().map(move |s| (plan, s)))
            .filter(|(_, s)| s.end.as_deref().is_none_or(|e| e >= this_month))
            .map(|(plan, s)| {
                // This month's payment, or the first one for a stream yet to start.
                let m = now.max(crate::tax_year::month_number(&s.start).unwrap_or(now));
                // Keyed by the payer's name: drafted stream ids are positions
                // that can shift as payouts start and end.
                let key = format!("stream:{}", s.name.trim().to_lowercase());
                SummaryStream {
                    contact: contact(&key),
                    key,
                    name: s.name.clone(),
                    kind: s.kind,
                    owner: person_name(&s.owner),
                    monthly: Cents(crate::tax_year::stream_monthly(
                        plan,
                        s,
                        (m / 12) as i32,
                        m,
                    )),
                    start: s.start.clone(),
                    end: s.end.clone(),
                    if_owner_dies: match s.kind {
                        IncomeKind::SocialSecurity => "Stops. The survivor keeps the larger of the two benefits; call Social Security.",
                        IncomeKind::Pension => "The plan assumes it keeps paying the survivor in full. Confirm with the payer.",
                        IncomeKind::DeferredComp => "Goes on to the beneficiary on the plan's schedule. Confirm with the plan.",
                        IncomeKind::Other => "Check with the payer.",
                    }
                    .to_owned(),
                }
            })
            .collect();

        let report = self.tier_report(
            &crate::next_month(&format!("{}-{}", year - 1, &this_month[5..])),
            this_month,
        )?;
        // Months before any history count for nothing, not as zeros.
        let with_history = report
            .months
            .iter()
            .skip_while(|m| m.recurring_income.0 == 0 && m.everyday.0 == 0 && m.big_ticket.0 == 0)
            .count();
        let months = with_history.max(1) as i64;
        let monthly = SummaryMonthly {
            months: with_history,
            income: Cents(report.total.recurring_income.0 / months),
            everyday: Cents(report.total.everyday.0 / months),
            big_ticket: Cents(report.total.big_ticket.0 / months),
        };

        let plan_summary = match plan
            .as_ref()
            .map(|plan| (plan, self.retirement_projection(plan)))
        {
            None => None,
            Some((plan, Ok(p))) => Some(SummaryPlan {
                name: plan.name.clone(),
                monthly_spending: Cents(
                    (plan.monthly_spending.0 as f64
                        * (1.0 + plan.assumptions.inflation_percent / 100.0)
                            .powi(year - plan.dollars_year))
                    .round() as i64,
                ),
                runs_short: p.runs_short,
                // The plan's dollars are its `dollars_year`'s; show this year's.
                ending_today: Cents(
                    (p.years.last().map_or(0, |r| r.ending_total_today.0) as f64
                        * (1.0 + plan.assumptions.inflation_percent / 100.0)
                            .powi(year - plan.dollars_year))
                    .round() as i64,
                ),
                last_year: p.years.last().map_or(year, |r| r.year),
            }),
            Some((_, Err(e))) => {
                warnings.push(format!("The retirement plan can't be projected: {e}"));
                None
            }
        };
        let no_contact = accounts.iter().filter(|a| a.contact.is_empty()).count();
        if no_contact > 0 {
            warnings.push(if no_contact == 1 {
                "1 account has no one to call yet.".to_owned()
            } else {
                format!("{no_contact} accounts have no one to call yet.")
            });
        }
        Ok(HouseholdSummary {
            as_of: today.to_owned(),
            people: household
                .people
                .iter()
                .map(|p| SummaryPerson {
                    name: p.name.clone(),
                    birth_date: p.birth_date.clone(),
                })
                .collect(),
            accounts,
            total: Cents(total),
            streams,
            monthly,
            plan: plan_summary,
            notes: saved.notes,
            warnings,
        })
    }
}
