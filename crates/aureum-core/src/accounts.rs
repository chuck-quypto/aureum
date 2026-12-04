use crate::{MoneyInput, MoneyOutput, money_from_cents, roundtrip_usd};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Nature {
    Cash,
    Investment,
    Credit,
    Loan,
    Property,
}

impl Nature {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cash => "cash",
            Self::Investment => "investment",
            Self::Credit => "credit",
            Self::Loan => "loan",
            Self::Property => "property",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationKind {
    Manual,
    Opening,
    Source,
}

impl ObservationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Opening => "opening",
            Self::Source => "source",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Observation {
    pub id: String,
    pub as_of: Option<String>,
    pub kind: ObservationKind,
    pub entered: MoneyOutput,
    pub value: MoneyOutput,
    pub superseded: bool,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub nature: Nature,
    pub observations: Vec<Observation>,
    pub selected_observation_id: Option<String>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct NetWorth {
    pub assets: MoneyOutput,
    pub liabilities: MoneyOutput,
    pub net_worth: MoneyOutput,
    pub missing_accounts: Vec<String>,
    pub accounts: Vec<Account>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report: Option<crate::reports::Report>,
}

pub fn normalize(nature: Nature, input: MoneyInput) -> Result<MoneyOutput, &'static str> {
    let cents = roundtrip_usd(input)?
        .cents
        .parse::<i64>()
        .map_err(|_| "INVALID_USD_AMOUNT")?;
    let cents = if matches!(nature, Nature::Credit | Nature::Loan) {
        cents.checked_neg().ok_or("USD_AMOUNT_OUT_OF_RANGE")?
    } else {
        cents
    };
    Ok(money_from_cents(i128::from(cents)))
}

pub fn validate_date(date: Option<&str>) -> Result<(), &'static str> {
    let Some(date) = date else { return Ok(()) };
    let bytes = date.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
    {
        return Err("INVALID_OBSERVATION_DATE");
    }
    let year: u32 = date[..4].parse().map_err(|_| "INVALID_OBSERVATION_DATE")?;
    let month: usize = date[5..7].parse().map_err(|_| "INVALID_OBSERVATION_DATE")?;
    let day: u32 = date[8..].parse().map_err(|_| "INVALID_OBSERVATION_DATE")?;
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if year == 0 || !(1..=12).contains(&month) || day == 0 || day > days[month - 1] {
        return Err("INVALID_OBSERVATION_DATE");
    }
    Ok(())
}

pub fn summarize(mut accounts: Vec<Account>) -> Result<NetWorth, &'static str> {
    let (mut assets, mut liabilities) = (0i128, 0i128);
    let mut missing_accounts = Vec::new();
    let mut ids = std::collections::HashSet::new();
    for account in &mut accounts {
        if !ids.insert(account.id.clone()) {
            return Err("DUPLICATE_ACCOUNT");
        }
        for observation in &account.observations {
            validate_date(observation.as_of.as_deref())?;
        }
        // Known dates outrank undated entries; same-date ties use the last saved observation.
        let selected = account
            .observations
            .iter()
            .filter(|o| !o.superseded)
            .max_by_key(|o| o.as_of.as_deref());
        account.selected_observation_id = selected.map(|o| o.id.clone());
        if let Some(selected) = selected {
            let cents = selected
                .value
                .cents
                .parse::<i64>()
                .map_err(|_| "INVALID_ACCOUNT_VALUE")? as i128;
            let total = if cents >= 0 {
                &mut assets
            } else {
                &mut liabilities
            };
            *total = total.checked_add(cents).ok_or("NET_WORTH_OUT_OF_RANGE")?;
        } else {
            missing_accounts.push(account.id.clone());
        }
    }
    Ok(NetWorth {
        assets: money_from_cents(assets),
        liabilities: money_from_cents(liabilities),
        net_worth: money_from_cents(
            assets
                .checked_add(liabilities)
                .ok_or("NET_WORTH_OUT_OF_RANGE")?,
        ),
        missing_accounts,
        accounts,
        report: None,
    })
}
