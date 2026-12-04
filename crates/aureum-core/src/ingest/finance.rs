//! ChatGPT Finance responses.
//!
//! Two inputs are accepted:
//! - [`parse_conversations`]: one or more stored ChatGPT conversations in
//!   which `@Finances` was asked about the accounts. Every Finances tool
//!   result in them is used, across all accounts and pages.
//! - [`parse_list_transactions`]: one `list_transactions` response copied
//!   from the Finance page, optionally with the `get_user_profile` response
//!   that names the accounts.
//!
//! Conversation exports supply data through Finance tool messages. Holdings
//! from a conversation require a matched request and all its pages before
//! they can replace a snapshot. Standalone results can also be imported.
//!
//! Amounts: Finance's `normalized_amount` and `amount_value` are already the
//! cash effect on the account (money in is positive), which is the
//! [`Batch`] convention for cards as well. A bare `amount` follows Plaid,
//! where money out is positive, so it is negated. Plaid-style balances
//! report a card or loan balance owed as positive, so those are negated too.

use super::common::{ParseError, cents_text, decimal_text, fail, summarize};
use super::{
    AccountKind, Balance, Batch, Holding, HoldingsSnapshot, HoldingsValuation, SourceAccount,
    Transaction, TransactionWindow, is_date,
};
use crate::money::Cents;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub const SOURCE: &str = "finance";

/// Reads stored conversations. `fallback_as_of` dates balances and holdings
/// that carry no date of their own; pass the day of the import.
pub fn parse_conversations(documents: &[&str], fallback_as_of: &str) -> Result<Batch, ParseError> {
    let mut collector = Collector::new(fallback_as_of)?;
    for (index, text) in documents.iter().enumerate() {
        let value: Value = serde_json::from_str(text)
            .map_err(|e| ParseError(format!("conversation {} is not JSON: {e}", index + 1)))?;
        collector.read_document(&value);
    }
    collector.finish()
}

/// Reads one direct `list_transactions` response. A `next_cursor` that is
/// not null means Finance has more rows; that is reported as a warning.
pub fn parse_list_transactions(
    response: &str,
    profile: Option<&str>,
    fallback_as_of: &str,
) -> Result<Batch, ParseError> {
    let mut collector = Collector::new(fallback_as_of)?;
    if let Some(profile) = profile {
        let value: Value = serde_json::from_str(profile)
            .map_err(|e| ParseError(format!("the profile response is not JSON: {e}")))?;
        collector.walk_result(&value, 0, None);
    }
    let value: Value = serde_json::from_str(response)
        .map_err(|e| ParseError(format!("the transactions response is not JSON: {e}")))?;
    if value.pointer("/structuredContent/transactions").is_none()
        && value.get("transactions").is_none()
    {
        return fail("the response has no transactions list; copy the list_transactions response");
    }
    collector.walk_result(&value, 0, None);
    collector.finish()
}

struct Collector {
    fallback_as_of: String,
    replies: Vec<Reply>,
    account_usd: HashMap<String, bool>,
    accounts: Vec<SourceAccount>,
    /// Accounts supplied without a type.
    placeholders: BTreeSet<String>,
    transactions: Vec<Transaction>,
    transaction_index: HashMap<(String, String), usize>,
    /// Plaid balances before signing. A foreign total also rules out a holdings-only valuation.
    balances: BTreeMap<(String, String), Option<Cents>>,
    transactions_pages: Vec<Page<Vec<(usize, String)>>>,
    holdings_pages: Vec<Page<HoldingsPage>>,
    /// A malformed result with no account roster can also affect a sibling result for this date.
    unscoped_holdings_dates: HashSet<String>,
    results: usize,
    duplicates: usize,
    skipped: Vec<String>,
    errors: usize,
}

#[derive(Clone, Copy)]
enum ReplyKind {
    Direct,
    Accounts,
    Transactions,
    InvestmentTransactions,
    Holdings,
}

struct Reply {
    kind: ReplyKind,
    page: Value,
    query: Option<Value>,
    standalone: bool,
    order: Option<RequestOrder>,
}

impl Reply {
    fn holdings_roster(&self) -> bool {
        matches!(self.kind, ReplyKind::Holdings)
            || (matches!(self.kind, ReplyKind::Direct)
                && self.page.get("holdings").is_some()
                && self.page.get("transactions").is_none()
                && self.page.get("institutions").is_none())
    }

    fn items(&self) -> Option<&[Value]> {
        self.page
            .as_array()
            .or_else(|| self.page.get("items")?.as_array())
            .map(Vec::as_slice)
    }

    fn accounts(&self, mut visit: impl FnMut(&Value, Option<String>, Option<bool>)) {
        let currency = declared_usd(&self.page);
        if matches!(self.kind, ReplyKind::Direct)
            && let Some(institutions) = self.page.get("institutions").and_then(Value::as_array)
        {
            for institution in institutions {
                let name = text(institution, &["name", "institution_name"]);
                for account in array(institution, "accounts") {
                    visit(
                        account,
                        name.clone(),
                        declared_usd(institution).or(currency),
                    );
                }
            }
            return;
        }
        let accounts = match self.kind {
            ReplyKind::Accounts => self.items().unwrap_or_default(),
            _ => array(&self.page, "accounts"),
        };
        for account in accounts {
            visit(account, None, currency);
        }
    }
}

struct Page<T> {
    cursor: Option<String>,
    next: Option<String>,
    /// The matched request, with pagination parameters removed.
    scope: Option<Map<String, Value>>,
    complete: bool,
    data: T,
}

impl<T> Page<T> {
    fn new(reply: &Value, query: Option<&Value>, data: T) -> Self {
        let cursor = query
            .and_then(|q| text(q, &["cursor"]))
            .or_else(|| text(reply, &["cursor"]));
        let next = text(reply, &["next_cursor"]);
        let mut scope = query.and_then(Value::as_object).cloned();
        if let Some(scope) = &mut scope {
            scope.remove("cursor");
            scope.remove("limit");
        }
        let complete = (next.is_some() || reply.get("next_cursor").is_none_or(Value::is_null))
            && [query, Some(reply)].into_iter().flatten().all(|page| {
                page.get("cursor").is_none_or(Value::is_null) || text(page, &["cursor"]).is_some()
            })
            && query.is_none_or(|q| {
                text(reply, &["cursor"]).is_none_or(|echo| text(q, &["cursor"]) == Some(echo))
            })
            && reply
                .get("has_more")
                .is_none_or(|value| value.as_bool() == Some(next.is_some()))
            && reply
                .pointer("/coverage/is_complete_for_query")
                .is_none_or(|value| value.as_bool() == Some(true))
            && reply.get("filtered") != Some(&Value::Bool(true))
            && reply.get("is_filtered") != Some(&Value::Bool(true))
            && reply.get("filters").is_none_or(|v| {
                v.is_null()
                    || v.as_object().is_some_and(Map::is_empty)
                    || v.as_array().is_some_and(Vec::is_empty)
            })
            && scope.as_ref().is_none_or(unfiltered_query);
        Self {
            cursor,
            next,
            scope,
            complete,
            data,
        }
    }
}

struct HoldingsPage {
    date: Option<String>,
    complete: bool,
    observations: BTreeMap<String, HoldingsObservation>,
    order: Option<RequestOrder>,
}

/// Only a single ordered conversation establishes which request came later.
#[derive(Clone, Copy)]
struct RequestOrder {
    conversation: usize,
    first_call: usize,
    last_reply: usize,
}

impl RequestOrder {
    fn through(self, other: Self) -> Option<Self> {
        (self.conversation == other.conversation).then_some(Self {
            first_call: self.first_call.min(other.first_call),
            last_reply: self.last_reply.max(other.last_reply),
            ..self
        })
    }
}

type PositionsBySymbol = BTreeMap<String, (Holding, Option<String>)>;

fn latest_portfolio(
    mut candidates: BTreeMap<usize, PositionsBySymbol>,
    order: &[Option<RequestOrder>],
) -> Option<PositionsBySymbol> {
    let mut last_calls = HashMap::new();
    for request in candidates.keys().filter_map(|&i| order[i]) {
        let last = last_calls
            .entry(request.conversation)
            .or_insert(request.first_call);
        *last = (*last).max(request.first_call);
    }
    candidates.retain(|&i, _| order[i].is_none_or(|r| r.last_reply >= last_calls[&r.conversation]));
    let mut possible = candidates.into_values();
    let first = possible.next()?;
    possible.all(|p| p == first).then_some(first)
}

struct HoldingsObservation {
    date: Option<String>,
    complete: bool,
    rows: Vec<(Holding, Option<String>)>,
}

fn tool_request(message: &Value) -> Option<Value> {
    if message.pointer("/author/role").and_then(Value::as_str) != Some("assistant")
        || message["recipient"]
            .as_str()
            .is_some_and(|n| !finance_or_dispatcher(n))
    {
        return None;
    }
    let content = message.get("content")?;
    content
        .get("text")
        .into_iter()
        .chain(array(content, "parts"))
        .find_map(|value| {
            let request = serde_json::from_str::<Value>(value.as_str()?).ok()?;
            request
                .get("path")?
                .as_str()?
                .starts_with('/')
                .then_some(request)
        })
}

fn finance_request(request: &Value) -> bool {
    request["path"]
        .as_str()
        .is_some_and(|path| path.starts_with("/Finances/"))
}

fn finance_tool(name: &str) -> bool {
    name.eq_ignore_ascii_case("finances")
        || name.starts_with("Finances.")
        || name.starts_with("/Finances/")
}

fn finance_or_dispatcher(name: &str) -> bool {
    matches!(name, "api_tool" | "api_tool.call_tool") || finance_tool(name)
}

fn unfiltered_query(scope: &Map<String, Value>) -> bool {
    scope.iter().all(|(key, value)| match key.as_str() {
        "query_type" => true,
        "account_id" => value.is_null() || selected_accounts(value).is_some(),
        "date" => value.is_null() || date_window(value).is_some(),
        "as_of" => value.is_null() || value.as_str().is_some_and(is_date),
        "include_transfers"
            if scope.get("query_type").and_then(Value::as_str) == Some("transactions") =>
        {
            value.is_null() || value.is_boolean()
        }
        _ => value.is_null(),
    })
}

fn selected_accounts(value: &Value) -> Option<BTreeSet<String>> {
    let ids = match (value.get("op").and_then(Value::as_str), value.get("val")) {
        (Some("in"), Some(Value::Array(ids))) => ids.as_slice(),
        (Some("eq"), Some(id)) => std::slice::from_ref(id),
        (None, None) if value.is_string() => std::slice::from_ref(value),
        _ => return None,
    };
    ids.iter()
        .map(|id| {
            id.as_str()
                .filter(|id| !id.trim().is_empty())
                .map(str::to_owned)
        })
        .collect()
}

fn date_window(value: &Value) -> Option<(&str, &str)> {
    let dates = value.get("val")?;
    let (first, last) = match value.get("op")?.as_str()? {
        "between" => {
            let [first, last] = dates.as_array()?.as_slice() else {
                return None;
            };
            (first.as_str()?, last.as_str()?)
        }
        "eq" => (dates.as_str()?, dates.as_str()?),
        _ => return None,
    };
    (first <= last && is_date(first) && is_date(last)).then_some((first, last))
}

fn page_chains<T>(pages: &[Page<T>]) -> (Vec<Vec<usize>>, usize) {
    let mut continuations = HashMap::<&str, Vec<usize>>::new();
    for (index, page) in pages.iter().enumerate() {
        if let Some(cursor) = page.cursor.as_deref() {
            continuations.entry(cursor).or_default().push(index);
        }
    }
    let matching_page = |page: &Page<T>| {
        let mut matches = continuations
            .get(page.next.as_deref()?)?
            .iter()
            .copied()
            .filter(|&index| page.scope.is_some() && pages[index].scope == page.scope);
        let index = matches.next()?;
        matches.next().is_none().then_some(index)
    };
    let mut parents = vec![0; pages.len()];
    let next: Vec<_> = pages
        .iter()
        .map(|page| {
            let child = matching_page(page)?;
            parents[child] += 1;
            Some(child)
        })
        .collect();
    let next_page = |index: usize| next[index].filter(|&child| parents[child] == 1);
    let mut chains = Vec::new();
    for (root, page) in pages.iter().enumerate() {
        if page.cursor.is_some() {
            continue;
        }
        let mut chain = Vec::new();
        let mut seen = HashSet::new();
        let mut index = root;
        while pages[index].complete && seen.insert(index) {
            chain.push(index);
            if pages[index].next.is_none() {
                chains.push(chain);
                break;
            }
            let Some(next) = next_page(index) else { break };
            index = next;
        }
    }
    let unfollowed = pages
        .iter()
        .enumerate()
        .filter(|(index, page)| page.next.is_some() && next_page(*index).is_none())
        .count();
    (chains, unfollowed)
}

fn holdings_dates<'a>(
    pages: &'a [Page<HoldingsPage>],
    chain: &[usize],
    fallback: &'a str,
) -> Option<BTreeMap<&'a str, &'a str>> {
    let first = &pages[chain[0]];
    let selected = first
        .scope
        .as_ref()
        .and_then(|scope| selected_accounts(scope.get("account_id")?));
    let mut common_date = None;
    let mut dates = BTreeMap::new();
    for &index in chain {
        let page = &pages[index].data;
        if !page.complete
            || (selected.is_none() && !page.observations.keys().eq(first.data.observations.keys()))
        {
            return None;
        }
        if let Some(date) = page.date.as_deref() {
            if common_date.is_some_and(|other| other != date) {
                return None;
            }
            common_date = Some(date);
        }
        for (id, observation) in &page.observations {
            if selected.as_ref().is_some_and(|ids| !ids.contains(id)) {
                return None;
            }
            let date = dates.entry(id.as_str()).or_insert(None);
            if let Some(new) = observation.date.as_deref() {
                if date.is_some_and(|other| other != new) {
                    return None;
                }
                *date = Some(new);
            }
        }
    }
    if let Some(common) = common_date
        && dates.values().flatten().any(|&date| common != date)
    {
        return None;
    }
    Some(
        dates
            .into_iter()
            .map(|(id, date)| (id, date.or(common_date).unwrap_or(fallback)))
            .collect(),
    )
}

impl Collector {
    fn new(fallback_as_of: &str) -> Result<Collector, ParseError> {
        if !is_date(fallback_as_of) {
            return fail(format!(
                "fallback date {fallback_as_of:?} is not YYYY-MM-DD"
            ));
        }
        Ok(Collector {
            fallback_as_of: fallback_as_of.to_owned(),
            replies: Vec::new(),
            account_usd: HashMap::new(),
            accounts: Vec::new(),
            placeholders: BTreeSet::new(),
            transactions: Vec::new(),
            transaction_index: HashMap::new(),
            balances: BTreeMap::new(),
            transactions_pages: Vec::new(),
            holdings_pages: Vec::new(),
            unscoped_holdings_dates: HashSet::new(),
            results: 0,
            duplicates: 0,
            skipped: Vec::new(),
            errors: 0,
        })
    }

    fn read_document(&mut self, value: &Value) {
        if let Some(documents) = value.as_array() {
            for document in documents {
                self.read_document(document);
            }
        } else if value.get("messages").is_some() || value.get("mapping").is_some() {
            if let Some(messages) = value.get("messages").and_then(Value::as_array) {
                self.walk_messages(messages.iter().map(|m| (m, None, None)).collect(), true);
            }
            if let Some(nodes) = value.get("mapping").and_then(Value::as_object) {
                self.walk_messages(
                    nodes
                        .iter()
                        .filter_map(|(id, node)| {
                            Some((
                                node.get("message")?,
                                Some(id.as_str()),
                                node.get("parent").and_then(Value::as_str),
                            ))
                        })
                        .collect(),
                    false,
                );
            }
        } else {
            self.walk_result(value, 0, None);
        }
    }

    /// No queries means a standalone result. A tool message may have an empty list.
    fn walk_result(&mut self, value: &Value, depth: usize, queries: Option<&[Value]>) {
        if depth > 64 {
            return;
        }
        match value {
            Value::String(text) => {
                let trimmed = text.trim_start();
                if (trimmed.starts_with('{') || trimmed.starts_with('['))
                    && let Ok(inner) = serde_json::from_str::<Value>(text)
                {
                    self.walk_result(&inner, depth + 1, queries);
                }
            }
            Value::Array(items) => items
                .iter()
                .for_each(|item| self.walk_result(item, depth + 1, queries)),
            Value::Object(map) => {
                if map.contains_key("author")
                    || map.contains_key("role")
                    || map.contains_key("conversation_id")
                    || map.contains_key("message")
                    || map.contains_key("mapping")
                    || map.contains_key("messages")
                    || self.read_object(map, queries)
                {
                    return;
                }
                for key in ["structuredContent", "results", "content", "text", "parts"] {
                    if let Some(item) = map.get(key) {
                        self.walk_result(item, depth + 1, queries);
                    }
                }
            }
            _ => {}
        }
    }

    fn walk_messages(
        &mut self,
        messages: Vec<(&Value, Option<&str>, Option<&str>)>,
        ordered: bool,
    ) {
        let conversation = self.replies.len();
        let calls: Vec<_> = messages
            .iter()
            .map(|(message, _, _)| tool_request(message))
            .collect();
        let mut by_id = HashMap::new();
        for (index, &(message, node, _)) in messages.iter().enumerate() {
            for id in [message["id"].as_str(), node].into_iter().flatten() {
                let entry = by_id.entry(id).or_insert(Some(index));
                if *entry != Some(index) {
                    *entry = None;
                }
            }
        }
        for (index, (message, _, parent)) in messages.into_iter().enumerate() {
            let author = &message["author"];
            let name = author["name"].as_str().filter(|n| !n.trim().is_empty());
            if author["role"].as_str() != Some("tool")
                || name.is_some_and(|n| !finance_or_dispatcher(n))
            {
                continue;
            }
            let parent = message
                .pointer("/metadata/parent_id")
                .or_else(|| message.get("parent_id"))
                .and_then(Value::as_str)
                .or(parent);
            let call_index = match parent {
                Some(parent) => by_id.get(parent).copied().flatten(),
                // Older ordered exports only preserve call/reply adjacency.
                None if ordered => index.checked_sub(1),
                None => None,
            };
            let call = call_index.and_then(|i| calls[i].as_ref());
            if call.is_some_and(|request| !finance_request(request)) {
                continue;
            }
            if call.is_none() && !name.is_some_and(finance_tool) {
                self.skipped
                    .push("a tool reply without a matching Finances request".into());
                continue;
            }
            let queries = call
                .filter(|request| {
                    request["path"]
                        .as_str()
                        .is_some_and(|path| path.ends_with("/query"))
                })
                .and_then(|request| request.pointer("/args/queries"))
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default();
            if let Some(content) = message.get("content") {
                let start = self.replies.len();
                self.walk_result(content, 0, Some(queries));
                if ordered && let Some(first_call) = call_index.filter(|&i| i < index) {
                    for reply in &mut self.replies[start..] {
                        reply.order = Some(RequestOrder {
                            conversation,
                            first_call,
                            last_reply: index,
                        });
                    }
                }
            }
        }
    }

    /// Handles a recognised Finance shape and returns true, or returns false
    /// so the walk continues into the object.
    fn read_object(&mut self, map: &Map<String, Value>, context: Option<&[Value]>) -> bool {
        let queries = context.unwrap_or_default();
        if map.get("isError") == Some(&Value::Bool(true))
            || map.get("is_error") == Some(&Value::Bool(true))
        {
            self.errors += 1;
            return true;
        }
        if let Some(query_type) = map.get("query_type").and_then(Value::as_str) {
            if let Some(result) = map.get("result") {
                let query = match map.get("index") {
                    Some(index) => index
                        .as_u64()
                        .and_then(|i| usize::try_from(i).ok())
                        .and_then(|i| queries.get(i)),
                    None if queries.len() == 1 => queries.first(),
                    None => None,
                }
                .filter(|query| {
                    query.get("query_type").and_then(Value::as_str) == Some(query_type)
                });
                self.results += 1;
                let kind = match query_type {
                    "accounts" | "balances" => ReplyKind::Accounts,
                    "transactions" => ReplyKind::Transactions,
                    "investment_transactions" => ReplyKind::InvestmentTransactions,
                    "holdings" | "investment_holdings" => ReplyKind::Holdings,
                    _ => {
                        self.walk_result(result, 1, context);
                        return true;
                    }
                };
                self.replies.push(Reply {
                    kind,
                    page: result.clone(),
                    query: query.cloned(),
                    standalone: context.is_none(),
                    order: None,
                });
            }
            return true;
        }
        if !(map.get("institutions").is_some_and(Value::is_array)
            || map.contains_key("transactions")
            || map.contains_key("holdings")
            || map
                .get("accounts")
                .and_then(Value::as_array)
                .is_some_and(|rows| rows.iter().any(|a| a.get("account_id").is_some())))
        {
            return false;
        }
        let mut matched = queries.iter().filter(|q| {
            matches!(
                q["query_type"].as_str(),
                Some("holdings" | "investment_holdings")
            )
        });
        let query = matched.next().filter(|_| matched.next().is_none()).cloned();
        self.results += 1;
        self.replies.push(Reply {
            kind: ReplyKind::Direct,
            page: Value::Object(map.clone()),
            query,
            standalone: context.is_none(),
            order: None,
        });
        true
    }

    fn read_reply(&mut self, reply: Reply) {
        let page = &reply.page;
        let query = reply.query.as_ref();
        let holdings_roster = reply.holdings_roster();
        let mut currencies = HashMap::new();
        reply.accounts(|item, institution, currency| {
            if let Some(usd) = account_currency(item)
                && let Some(id) = text(item, &["account_id", "id"])
            {
                currencies.insert(id, usd);
            }
            self.read_account(item, institution, currency, holdings_roster);
        });
        let holdings = match reply.kind {
            ReplyKind::Direct if !page.get("institutions").is_some_and(Value::is_array) => {
                if let Some(rows) = page.get("transactions") {
                    self.read_transactions(
                        page,
                        rows.as_array().map(Vec::as_slice),
                        None,
                        &currencies,
                    );
                }
                page.get("holdings")
                    .map(|rows| rows.as_array().map(Vec::as_slice))
            }
            ReplyKind::Transactions => {
                self.read_transactions(page, reply.items(), query, &currencies);
                None
            }
            ReplyKind::InvestmentTransactions => {
                for item in reply.items().unwrap_or_default() {
                    self.read_transaction(item, &currencies, declared_usd(page));
                }
                None
            }
            ReplyKind::Holdings => Some(reply.items()),
            _ => None,
        };
        if let Some(items) = holdings {
            self.read_holdings(page, items, query, reply.standalone, reply.order);
        }
    }

    fn read_transactions(
        &mut self,
        page: &Value,
        items: Option<&[Value]>,
        query: Option<&Value>,
        currencies: &HashMap<String, bool>,
    ) {
        let mut result = Page::new(page, query, Vec::new());
        let selection = query.and_then(|q| selected_accounts(q.get("account_id")?));
        let dates = query.and_then(|q| date_window(q.get("date")?));
        result.complete &= items.is_some();
        let page_usd = declared_usd(page);
        for item in items.unwrap_or_default() {
            if let Some(index) = self.read_transaction(item, currencies, page_usd) {
                let row = &self.transactions[index];
                result.complete &= selection
                    .as_ref()
                    .is_none_or(|ids| ids.contains(&row.source_account_id))
                    && dates
                        .is_none_or(|(first, last)| (first..=last).contains(&row.date.as_str()));
                if query.is_some() {
                    result.data.push((index, row.date.clone()));
                }
            } else {
                result.complete = false;
            }
        }
        self.transactions_pages.push(result);
    }

    fn in_usd(&self, id: &str, local: Option<bool>, page: Option<bool>) -> bool {
        // An explicit row or local account currency can identify a converted amount.
        // Otherwise both defaults must allow USD; older exports can omit both.
        local.unwrap_or_else(|| page != Some(false) && self.account_usd.get(id) != Some(&false))
    }

    fn read_account(
        &mut self,
        item: &Value,
        institution: Option<String>,
        page_usd: Option<bool>,
        holdings_roster: bool,
    ) {
        let Some(id) = text(item, &["account_id", "id"]) else {
            self.skipped.push("an account without an id".into());
            return;
        };
        let mask = text(item, &["mask"]);
        let name = text(
            item,
            &["name", "official_name", "display_name", "account_name"],
        )
        .unwrap_or_else(|| format!("Account {}", mask.as_deref().unwrap_or(&id)));
        let source_kind = text(item, &["type"]);
        let subtype = text(item, &["subtype"]);
        let kind = account_kind(source_kind.as_deref(), subtype.as_deref());
        let account = SourceAccount {
            source_account_id: id.clone(),
            name,
            institution: institution.or_else(|| text(item, &["institution_name"])),
            kind,
            mask,
        };
        // An entry without a type (a bare balance row) only stands in until
        // the account's details turn up.
        // A generic investment roster entry does not distinguish a brokerage from an IRA.
        let typed = source_kind.is_some()
            && !(holdings_roster && kind == AccountKind::Brokerage && subtype.is_none());
        match self.accounts.iter_mut().find(|a| a.source_account_id == id) {
            Some(existing) if typed && self.placeholders.remove(&id) => *existing = account,
            Some(existing) => {
                existing.institution = existing.institution.take().or(account.institution);
                existing.mask = existing.mask.take().or(account.mask);
            }
            None => {
                if !typed {
                    self.placeholders.insert(id.clone());
                }
                self.accounts.push(account);
            }
        }

        let balances = item.get("balances").unwrap_or(item);
        if let Some(current) = ["current", "current_balance", "balance"]
            .iter()
            .find_map(|key| balances.get(*key).filter(|v| !v.is_null()))
        {
            let as_of = date_of(balances, &["last_updated_datetime", "as_of", "date"])
                .unwrap_or_else(|| self.fallback_as_of.clone());
            if !self.in_usd(&id, account_currency(item), page_usd) {
                self.balances.entry((id, as_of)).or_insert(None);
                self.skipped.push("a balance without a USD amount".into());
                return;
            }
            let Some(balance) = value_cents(current) else {
                self.skipped.push("a balance that is not an amount".into());
                return;
            };
            self.balances.insert((id, as_of), Some(balance));
        }
    }

    /// Makes sure a row's account is listed, naming it from the row if needed.
    fn ensure_account(&mut self, id: &str, item: &Value, kind: AccountKind) {
        if self.accounts.iter().any(|a| a.source_account_id == id) {
            return;
        }
        self.placeholders.insert(id.to_owned());
        self.accounts.push(SourceAccount {
            source_account_id: id.to_owned(),
            name: text(item, &["account_name"]).unwrap_or_else(|| format!("Account {id}")),
            institution: None,
            kind,
            mask: None,
        });
    }

    fn read_transaction(
        &mut self,
        item: &Value,
        currencies: &HashMap<String, bool>,
        page_usd: Option<bool>,
    ) -> Option<usize> {
        let account = text(item, &["account_id"]);
        let id = text(item, &["transaction_id", "id"]);
        let date = date_of(
            item,
            &["date", "authorized_date", "datetime", "posted_datetime"],
        );
        let (Some(account), Some(id), Some(date)) = (account, id, date) else {
            self.skipped
                .push("a transaction without an account, id or valid date".into());
            return None;
        };
        let local = declared_usd(item).or_else(|| currencies.get(&account).copied());
        if !self.in_usd(&account, local, page_usd) {
            self.skipped
                .push("a transaction without a USD amount".into());
            return None;
        }
        let amount = match (item.get("normalized_amount"), item.get("amount_value")) {
            (Some(v), _) | (None, Some(v)) if !v.is_null() => value_cents(v),
            _ => item.get("amount").and_then(value_cents).map(|c| -c),
        };
        let Some(amount) = amount else {
            self.skipped
                .push("a transaction without a readable amount".into());
            return None;
        };
        self.ensure_account(&account, item, AccountKind::Other);
        let row = Transaction {
            source_account_id: account.clone(),
            source_txn_id: id.clone(),
            date,
            amount,
            description: text(
                item,
                &[
                    "name",
                    "display_name",
                    "original_description",
                    "merchant_name",
                ],
            )
            .unwrap_or_default(),
            merchant: text(item, &["merchant_name"]),
            pending: item
                .get("pending")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            category_hint: category(item),
            raw: item.clone(),
        };
        match self.transaction_index.get(&(account.clone(), id.clone())) {
            Some(&index) => {
                self.duplicates += 1;
                merge_duplicate(&mut self.transactions[index], row).then_some(index)
            }
            None => {
                let index = self.transactions.len();
                self.transaction_index.insert((account, id), index);
                self.transactions.push(row);
                Some(index)
            }
        }
    }

    fn read_holdings(
        &mut self,
        page: &Value,
        items: Option<&[Value]>,
        query: Option<&Value>,
        standalone: bool,
        order: Option<RequestOrder>,
    ) {
        let page_date = date_of(page, &["as_of"]);
        let query_date = query.and_then(|q| date_of(q, &["as_of"]));
        let securities = securities(page);
        let mut accounts: BTreeMap<_, Vec<_>> = BTreeMap::new();
        let mut unidentified = items.is_none();
        if items.is_none() {
            self.skipped.push("an unreadable holdings list".into());
        }
        for item in items.unwrap_or_default() {
            let Some(id) = text(item, &["account_id"]) else {
                self.skipped.push("a holding without an account".into());
                unidentified = true;
                continue;
            };
            accounts.entry(id).or_default().push(item);
        }
        let roster: BTreeMap<_, _> = array(page, "accounts")
            .iter()
            .filter_map(|a| Some((text(a, &["account_id", "id"])?, a)))
            .collect();
        for id in roster.keys() {
            accounts.entry(id.clone()).or_default();
        }
        let selected = query.and_then(|q| selected_accounts(q.get("account_id")?));
        // An unidentified position could belong to any account in this result.
        if unidentified && roster.is_empty() && selected.is_none() {
            self.unscoped_holdings_dates
                .insert(page_date.as_ref().unwrap_or(&self.fallback_as_of).clone());
        }
        for id in selected.into_iter().flatten() {
            accounts.entry(id).or_default();
        }
        let mut observations = BTreeMap::new();
        for (id, items) in accounts {
            let as_of = page_date
                .clone()
                .or_else(|| {
                    items
                        .iter()
                        .filter_map(|item| date_of(item, &["as_of"]))
                        .max()
                })
                .or_else(|| query_date.clone());
            let mut complete = !unidentified;
            let mut rows = Vec::new();
            for item in items {
                self.ensure_account(&id, item, AccountKind::Brokerage);
                let security_id = text(item, &["security_id"]);
                let security = security_id.as_ref().and_then(|key| securities.get(key));
                let local = declared_usd(item)
                    .or_else(|| security.and_then(declared_usd))
                    .or_else(|| roster.get(&id).and_then(|a| account_currency(a)));
                if !self.in_usd(&id, local, declared_usd(page)) {
                    self.skipped
                        .push("a holding without a USD valuation".into());
                    complete = false;
                    continue;
                }
                if let Some(holding) = Self::read_holding(
                    item,
                    security,
                    &id,
                    as_of.as_deref().unwrap_or(&self.fallback_as_of),
                ) {
                    rows.push((holding, security_id));
                } else {
                    self.skipped
                        .push("a holding without a symbol, quantity or value".into());
                    complete = false;
                }
            }
            observations.insert(
                id,
                HoldingsObservation {
                    date: as_of,
                    complete,
                    rows,
                },
            );
        }
        let complete = (standalone || query.is_some())
            && !unidentified
            && (page.get("as_of").is_none_or(Value::is_null) || page_date.is_some())
            && !(page_date.is_some() && query_date.is_some() && page_date != query_date);
        self.holdings_pages.push(Page::new(
            page,
            query,
            HoldingsPage {
                date: page_date.or(query_date),
                complete,
                observations,
                order,
            },
        ));
    }

    fn read_holding(
        item: &Value,
        security: Option<&Value>,
        account: &str,
        as_of: &str,
    ) -> Option<Holding> {
        let symbol = text(item, &["ticker_symbol", "symbol"])
            .or_else(|| security.and_then(|s| text(s, &["ticker_symbol", "symbol"])))
            .or_else(|| text(item, &["security_name", "name"]))
            .or_else(|| security.and_then(|s| text(s, &["name"])))
            .or_else(|| text(item, &["security_id"]))?;
        let name = text(item, &["security_name", "name"])
            .or_else(|| security.and_then(|s| text(s, &["name"])));
        let quantity = item.get("quantity").and_then(value_decimal)?;
        let value = ["institution_value", "value", "market_value"]
            .iter()
            .find_map(|key| item.get(*key).and_then(value_cents))?;
        Some(Holding {
            source_account_id: account.to_owned(),
            as_of: as_of.to_owned(),
            symbol,
            name,
            quantity,
            price: ["institution_price", "price"]
                .iter()
                .find_map(|key| item.get(*key).and_then(value_decimal)),
            value,
            cost_basis: item.get("cost_basis").and_then(value_cents),
        })
    }

    fn transaction_windows(&self, chains: Vec<Vec<usize>>) -> Vec<TransactionWindow> {
        let mut windows = Vec::new();
        for chain in chains {
            // A copied response can supply rows, but without its request the filters are unknown.
            let Some(scope) = &self.transactions_pages[chain[0]].scope else {
                continue;
            };
            let includes_transfers = scope.get("include_transfers") == Some(&Value::Bool(true));
            let rows = chain
                .into_iter()
                .flat_map(|index| &self.transactions_pages[index].data);
            let mut ranges = BTreeMap::new();
            for (index, date) in rows {
                let row = &self.transactions[*index];
                if &row.date != date {
                    continue;
                }
                let date = date.as_str();
                let (first, last) = ranges.entry(&row.source_account_id).or_insert((date, date));
                *first = (*first).min(date);
                *last = (*last).max(date);
            }
            windows.extend(
                ranges
                    .into_iter()
                    .map(|(id, (first, last))| TransactionWindow {
                        source_account_id: id.clone(),
                        first_date: first.into(),
                        last_date: last.into(),
                        includes_transfers,
                    }),
            );
        }
        windows
    }

    fn finish(mut self) -> Result<Batch, ParseError> {
        // A later profile can supply the currency omitted by an earlier money row.
        // Only replies already accepted by the message/request matcher supply defaults.
        let replies = std::mem::take(&mut self.replies);
        let mut confirmed_types = HashSet::new();
        let mut page_defaults = HashMap::new();
        for reply in &replies {
            let holdings_roster = reply.holdings_roster();
            reply.accounts(|account, _, page_usd| {
                let Some(id) = text(account, &["account_id", "id"]) else {
                    return;
                };
                if !holdings_roster && text(account, &["type"]).is_some() {
                    confirmed_types.insert(id.clone());
                }
                let account_usd = account_currency(account);
                if let Some(usd) = account_usd.or(page_usd) {
                    let defaults = if account_usd.is_some() {
                        &mut self.account_usd
                    } else {
                        &mut page_defaults
                    };
                    defaults
                        .entry(id)
                        .and_modify(|known| *known &= usd)
                        .or_insert(usd);
                }
            });
        }
        for (id, usd) in page_defaults {
            self.account_usd.entry(id).or_insert(usd);
        }
        for reply in replies {
            self.read_reply(reply);
        }
        if self.results == 0 && self.skipped.is_empty() {
            return fail(if self.errors > 0 {
                "every Finances result in the input is an error".to_owned()
            } else {
                "no Finances results were found in the input".to_owned()
            });
        }
        let mut warnings = Vec::new();
        if self.errors > 0 {
            warnings.push(format!(
                "{} Finances results were errors and were skipped",
                self.errors
            ));
        }
        if self.duplicates > 0 {
            warnings.push(format!(
                "{} rows appeared more than once and were merged",
                self.duplicates
            ));
        }
        if !self.skipped.is_empty() {
            warnings.push(summarize("rows were skipped", &self.skipped));
        }
        let (transaction_chains, transaction_gaps) = page_chains(&self.transactions_pages);
        let (holdings_chains, holdings_gaps) = page_chains(&self.holdings_pages);
        let transaction_windows = self.transaction_windows(transaction_chains);
        let unfollowed = transaction_gaps + holdings_gaps;
        if unfollowed > 0 {
            warnings.push(format!(
                "{unfollowed} result pages say Finance has more rows that are not in this import; \
                 check coverage and ask Finances for the rest"
            ));
        }
        let (holdings, holdings_snapshots) = self.collect_holdings(holdings_chains, &mut warnings);
        confirmed_types.extend(
            holdings_snapshots
                .iter()
                .filter(|s| s.complete)
                .map(|s| s.source_account_id.clone()),
        );
        // A filtered or unfinished securities request is not a new account profile.
        for s in &holdings_snapshots {
            if !s.complete && !confirmed_types.contains(&s.source_account_id) {
                self.placeholders.insert(s.source_account_id.clone());
            }
        }
        let mut placeholders: Vec<_> = self
            .accounts
            .iter()
            .filter(|a| self.placeholders.contains(&a.source_account_id))
            .collect();
        placeholders.sort_by(|a, b| a.name.cmp(&b.name));
        for account in placeholders {
            warnings.push(format!(
                "{} came without account details. If the account is new, its default type is {}.",
                account.name,
                account.kind.as_str()
            ));
        }
        let mut holdings_valuations = Vec::new();
        let balances = self
            .balances
            .into_iter()
            .filter_map(|((id, as_of), balance)| {
                let Some(balance) = balance else {
                    holdings_valuations.push(HoldingsValuation {
                        source_account_id: id,
                        as_of,
                        total: None,
                    });
                    return None;
                };
                let owed = !self.placeholders.contains(&id)
                    && self
                        .accounts
                        .iter()
                        .any(|a| a.source_account_id == id && a.kind.is_liability());
                Some(Balance {
                    source_account_id: id,
                    as_of,
                    balance: if owed { -balance } else { balance },
                })
            })
            .collect();
        let batch = Batch {
            source: SOURCE.into(),
            file_name: None,
            accounts: self.accounts,
            untyped_accounts: self.placeholders,
            transactions: self.transactions,
            transaction_windows,
            balances,
            holdings,
            holdings_snapshots,
            holdings_valuations,
            warnings,
        };
        batch.validate().map_err(|e| ParseError(e.to_string()))?;
        Ok(batch)
    }

    fn collect_holdings(
        &mut self,
        holdings_chains: Vec<Vec<usize>>,
        warnings: &mut Vec<String>,
    ) -> (Vec<Holding>, Vec<HoldingsSnapshot>) {
        let mut dated = vec![None; self.holdings_pages.len()];
        let mut chain_dates = Vec::new();
        let mut order = Vec::new();
        for chain in holdings_chains {
            if let Some(dates) = holdings_dates(&self.holdings_pages, &chain, &self.fallback_as_of)
            {
                let dates: BTreeMap<_, _> = dates
                    .into_iter()
                    .map(|(id, date)| (id.to_owned(), date.to_owned()))
                    .collect();
                let first = self.holdings_pages[chain[0]].data.order;
                order.push(first.and_then(|first| {
                    chain[1..].iter().try_fold(first, |combined, &i| {
                        combined.through(self.holdings_pages[i].data.order?)
                    })
                }));
                for index in chain {
                    dated[index] = Some(chain_dates.len());
                }
                chain_dates.push(dates);
            }
        }
        let mut portfolios = BTreeMap::<_, BTreeMap<usize, PositionsBySymbol>>::new();
        let mut incomplete = BTreeSet::new();
        for (page, index) in std::mem::take(&mut self.holdings_pages)
            .into_iter()
            .zip(dated)
        {
            let dates = index.map(|index| &chain_dates[index]);
            for (id, observation) in page.data.observations {
                let as_of = dates
                    .and_then(|dates| dates.get(&id))
                    .cloned()
                    .or(observation.date)
                    .unwrap_or_else(|| self.fallback_as_of.clone());
                let complete = dates.is_some()
                    && observation.complete
                    && !self.unscoped_holdings_dates.contains(&as_of);
                let account = self.accounts.iter().find(|a| a.source_account_id == id);
                if account.is_none() {
                    if !complete {
                        continue;
                    }
                    self.ensure_account(&id, &Value::Null, AccountKind::Other);
                } else if observation.complete
                    && observation.rows.is_empty()
                    && account.is_some_and(|a| !a.kind.is_investment())
                    && !self.placeholders.contains(&id)
                {
                    continue;
                }
                let key = (id, as_of.clone());
                let candidates = portfolios.entry(key.clone()).or_default();
                let Some(chain) = index.filter(|_| complete) else {
                    incomplete.insert(key);
                    continue;
                };
                let positions = candidates.entry(chain).or_default();
                for (mut row, security) in observation.rows {
                    row.as_of.clone_from(&as_of);
                    let symbol = row.symbol.trim().to_owned();
                    let position = (row, security);
                    if positions
                        .get(&symbol)
                        .is_some_and(|other| other != &position)
                    {
                        if incomplete.insert(key.clone()) {
                            warnings.push("A Finance holdings request repeated a symbol with conflicting positions. Its previous valuation was kept.".into());
                        }
                    } else {
                        positions.insert(symbol, position);
                    }
                }
            }
        }
        let mut holdings = Vec::new();
        let mut snapshots = Vec::new();
        for (key, candidates) in portfolios {
            let mut complete = false;
            if !incomplete.contains(&key) {
                if let Some(positions) = latest_portfolio(candidates, &order) {
                    holdings.extend(positions.into_values().map(|(h, _)| h));
                    complete = true;
                } else {
                    warnings.push("Independent Finance requests reported conflicting holdings for the same account and date. Its previous valuation was kept.".into());
                }
            }
            snapshots.push(HoldingsSnapshot {
                source_account_id: key.0,
                as_of: key.1,
                complete,
            });
        }
        (holdings, snapshots)
    }
}

/// Maps Plaid's account `type` and `subtype`, which Finance passes through.
pub fn account_kind(kind: Option<&str>, subtype: Option<&str>) -> AccountKind {
    let subtype = subtype.unwrap_or("").to_ascii_lowercase();
    match kind.unwrap_or("").to_ascii_lowercase().as_str() {
        "depository" => match subtype.as_str() {
            "savings" | "money market" | "cd" => AccountKind::Savings,
            _ => AccountKind::Checking,
        },
        "credit" => AccountKind::CreditCard,
        "loan" => AccountKind::Loan,
        "investment" | "brokerage" => {
            let retirement = [
                "401",
                "403",
                "457",
                "ira",
                "roth",
                "pension",
                "retirement",
                "sep",
                "simple",
                "keogh",
                "tsp",
                "529",
                "hsa",
            ];
            if retirement.iter().any(|r| subtype.contains(r)) {
                AccountKind::Retirement
            } else {
                AccountKind::Brokerage
            }
        }
        _ => AccountKind::Other,
    }
}

/// Finance can omit linked transfers even when the rest of a query is complete.
pub fn is_transfer(raw: Option<&Value>, category: Option<&str>) -> bool {
    category.is_some_and(|label| {
        let label = label.to_ascii_uppercase();
        label.starts_with("TRANSFER")
            || label == "LOAN_PAYMENTS_CREDIT_CARD_PAYMENT"
            || label.contains("CREDIT CARD PAYMENT")
    }) || raw.is_some_and(|row| {
        ["is_linked_transfer", "is_transfer"]
            .iter()
            .any(|key| row[*key].as_bool() == Some(true))
            || text(row, &["linked_transfer_id", "transfer_id"]).is_some()
            || row["linked_transfer"].is_object()
            || row["linked_transfer"].as_bool() == Some(true)
    })
}

/// Sparse copies can omit the transfer metadata seen on another copy of the same payment.
pub fn preserve_transfer(
    raw: &mut Value,
    category: Option<&str>,
    previous: Option<&Value>,
    previous_category: Option<&str>,
) {
    if is_transfer(previous, previous_category)
        && !is_transfer(Some(raw), category)
        && !["is_transfer", "is_linked_transfer", "linked_transfer"]
            .iter()
            .any(|key| raw[*key].as_bool() == Some(false))
        && (raw.is_object() || raw.is_null())
    {
        raw["is_transfer"] = Value::Bool(true);
    }
}

/// Merge observations of one identity. Only a matching posting date contributes to query coverage.
pub fn merge_duplicate(saved: &mut Transaction, mut incoming: Transaction) -> bool {
    if saved.pending && !incoming.pending {
        preserve_transfer(
            &mut incoming.raw,
            incoming.category_hint.as_deref(),
            Some(&saved.raw),
            saved.category_hint.as_deref(),
        );
        *saved = incoming;
        return true;
    }
    if saved.pending == incoming.pending
        && is_transfer(Some(&incoming.raw), incoming.category_hint.as_deref())
        && !is_transfer(Some(&saved.raw), saved.category_hint.as_deref())
    {
        saved.raw = incoming.raw;
        saved.category_hint = incoming.category_hint.or(saved.category_hint.take());
    }
    saved.date == incoming.date
}

fn array<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// The first key holding non-empty text (or a number, for ids).
fn text(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| match value.get(*key)? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

fn date_of(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        let text = value.get(*key)?.as_str()?;
        let date = text.get(..10)?;
        is_date(date).then(|| date.to_owned())
    })
}

fn value_cents(value: &Value) -> Option<Cents> {
    match value {
        Value::Number(n) => Cents::from_json_number(n).ok(),
        Value::String(s) => cents_text(s),
        _ => None,
    }
}

fn declared_usd(source: &Value) -> Option<bool> {
    let mut codes = ["iso_currency_code", "unofficial_currency_code"]
        .into_iter()
        .filter_map(|key| source.get(key).filter(|v| !v.is_null()))
        .peekable();
    codes.peek()?;
    Some(codes.all(|v| {
        v.as_str()
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("USD"))
    }))
}

fn account_currency(account: &Value) -> Option<bool> {
    account
        .get("balances")
        .and_then(declared_usd)
        .or_else(|| declared_usd(account))
}

fn value_decimal(value: &Value) -> Option<String> {
    match value {
        Value::Number(n) => decimal_text(&n.to_string(), 8),
        Value::String(s) => decimal_text(s, 8),
        _ => None,
    }
}

fn category(item: &Value) -> Option<String> {
    match item
        .get("personal_finance_category")
        .or_else(|| item.get("category"))?
    {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Array(parts) => {
            let parts: Vec<&str> = parts.iter().filter_map(Value::as_str).collect();
            (!parts.is_empty()).then(|| parts.join(" > "))
        }
        object @ Value::Object(_) => text(object, &["detailed", "primary"]),
        _ => None,
    }
}

fn securities(page: &Value) -> HashMap<String, Value> {
    array(page, "securities")
        .iter()
        .filter_map(|s| Some((text(s, &["security_id"])?, s.clone())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const TODAY: &str = "2026-10-29";

    fn profile() -> Value {
        json!({"isError": false, "structuredContent": {"institutions": [
            {"name": "Synthetic Bank", "accounts": [
                {"account_id": "bank", "name": "Synthetic checking", "type": "depository",
                 "subtype": "checking", "mask": "1234",
                 "balances": {"current": 1500.25, "iso_currency_code": "USD"}},
                {"account_id": "card", "name": "Synthetic card", "type": "credit",
                 "subtype": "credit card", "balances": {"current": 300.1}},
            ]},
            {"name": "Synthetic Broker", "accounts": [
                {"account_id": "ira", "name": "Synthetic IRA", "type": "investment", "subtype": "ira"},
            ]},
        ]}})
    }

    /// Mirrors the shape in `fixtures/finance-query-native.mjs`.
    fn query_page(
        accounts: &[&str],
        cursor: Option<&str>,
        next: Option<&str>,
        items: Value,
    ) -> (Value, Value) {
        let request = json!({"path": "/Finances/synthetic/query", "args": {"queries": [{
            "query_type": "transactions",
            "account_id": {"op": "in", "val": accounts},
            "date": {"op": "between", "val": ["2025-10-01", "2026-10-31"]},
            "cursor": cursor, "limit": 100}]}});
        let response = json!({"results": [{"index": 0, "query_type": "transactions", "is_error": false,
            "result": {"items": items, "next_cursor": next, "has_more": next.is_some()}}]});
        (request, response)
    }

    fn item(account: &str, id: &str, date: &str, raw: f64, pending: bool) -> Value {
        json!({"account_id": account, "account_name": "From row", "transaction_id": id, "date": date,
               "name": format!("RAW {id}"), "merchant_name": format!("Merchant {id}"),
               "amount": raw, "normalized_amount": -raw, "iso_currency_code": "USD",
               "unofficial_currency_code": null, "pending": pending,
               "personal_finance_category": {"primary": "FOOD", "detailed": "FOOD_COFFEE"}})
    }

    /// A conversation in the layout the backend stores, with tool results as text.
    fn conversation(id: &str, pages: Vec<(Value, Value)>) -> String {
        let mut messages = vec![json!({"id": "user", "author": {"role": "user"},
            "content": {"content_type": "text", "parts": ["@Finances list my transactions"]}})];
        for (i, (request, response)) in pages.into_iter().enumerate() {
            messages.push(
                json!({"id": format!("call-{i}"), "author": {"role": "assistant"},
                "recipient": "api_tool.call_tool",
                "content": {"content_type": "code", "text": request.to_string()}}),
            );
            messages.push(json!({"id": format!("result-{i}"), "author": {"role": "tool", "name": "api_tool.call_tool"},
                "content": {"content_type": "code", "text": response.to_string()}}));
        }
        json!({"conversation_id": id, "messages": messages}).to_string()
    }

    #[test]
    fn reads_every_page_and_account_across_conversations() {
        let first = conversation(
            "c1",
            vec![
                (
                    json!({"path":"/Finances/synthetic/get_user_profile"}),
                    profile(),
                ),
                query_page(
                    &["bank", "card"],
                    None,
                    Some("p2"),
                    json!([
                        item("bank", "t1", "2026-01-02", -2500.0, false),
                        item("card", "t2", "2026-01-03", 19.99, false),
                    ]),
                ),
                query_page(
                    &["bank", "card"],
                    Some("p2"),
                    None,
                    json!([item("bank", "t3", "2026-03-01", 4.5, true),]),
                ),
            ],
        );
        // The second conversation repeats a row and finishes a pending one.
        let second = conversation(
            "c2",
            vec![query_page(
                &["bank"],
                None,
                None,
                json!([
                    item("bank", "t3", "2026-03-01", 4.5, false),
                    item("bank", "t1", "2026-01-02", -2500.0, false),
                ]),
            )],
        );
        let batch = parse_conversations(&[&first, &second], TODAY).unwrap();

        assert_eq!(batch.source, "finance");
        let ids: Vec<_> = batch
            .accounts
            .iter()
            .map(|a| (a.source_account_id.as_str(), a.kind))
            .collect();
        assert_eq!(
            ids,
            [
                ("bank", AccountKind::Checking),
                ("card", AccountKind::CreditCard),
                ("ira", AccountKind::Retirement)
            ]
        );
        assert_eq!(
            batch.accounts[0].institution.as_deref(),
            Some("Synthetic Bank")
        );
        assert_eq!(batch.accounts[0].mask.as_deref(), Some("1234"));

        let rows: Vec<_> = batch
            .transactions
            .iter()
            .map(|t| (t.source_txn_id.as_str(), t.amount, t.pending))
            .collect();
        // Income into checking is positive; a card charge lowers the card balance.
        assert_eq!(
            rows,
            [
                ("t1", Cents(250_000), false),
                ("t2", Cents(-1999), false),
                ("t3", Cents(-450), false)
            ]
        );
        let t1 = &batch.transactions[0];
        assert_eq!(t1.description, "RAW t1");
        assert_eq!(t1.merchant.as_deref(), Some("Merchant t1"));
        assert_eq!(t1.category_hint.as_deref(), Some("FOOD_COFFEE"));
        assert_eq!(t1.raw["transaction_id"], "t1");

        // Card balance owed is negative under the batch convention.
        let balances: Vec<_> = batch
            .balances
            .iter()
            .map(|b| (b.source_account_id.as_str(), b.as_of.as_str(), b.balance))
            .collect();
        assert_eq!(
            balances,
            [
                ("bank", TODAY, Cents(150_025)),
                ("card", TODAY, Cents(-30_010))
            ]
        );

        assert_eq!(
            batch.warnings,
            ["2 rows appeared more than once and were merged"]
        );
    }

    #[test]
    fn signs_balances_from_the_account_kind_wherever_it_appears() {
        let balances = json!({"results": [{"query_type": "balances", "is_error": false,
            "result": {"items": [{"account_id": "card", "balances": {"current": 50, "last_updated_datetime": "2026-10-01T10:00:00Z"}}]}}]});
        let doc = conversation(
            "c",
            vec![
                (
                    json!({"path":"/Finances/synthetic/query","args":{"queries":[{"query_type":"balances"}]}}),
                    balances,
                ),
                (
                    json!({"path":"/Finances/synthetic/get_user_profile"}),
                    profile(),
                ),
            ],
        );
        let batch = parse_conversations(&[&doc], TODAY).unwrap();
        let card: Vec<_> = batch
            .balances
            .iter()
            .filter(|b| b.source_account_id == "card")
            .map(|b| (b.as_of.as_str(), b.balance))
            .collect();
        assert_eq!(
            card,
            [("2026-10-01", Cents(-5000)), (TODAY, Cents(-30_010))]
        );
    }

    #[test]
    fn reports_unfollowed_pages_and_rows_without_account_details() {
        let doc = conversation(
            "c",
            vec![query_page(
                &["x"],
                None,
                Some("more"),
                json!([
                    item("x", "t1", "2026-01-02", 1.0, false),
                    {"account_id": "x", "transaction_id": "bad", "date": "2026-13-01", "normalized_amount": 1},
                    {"account_id": "x", "transaction_id": "eur", "date": "2026-01-01", "normalized_amount": 1, "iso_currency_code": "EUR"},
                ]),
            )],
        );
        let batch = parse_conversations(&[&doc], TODAY).unwrap();
        assert_eq!(batch.accounts[0].name, "From row");
        assert_eq!(batch.accounts[0].kind, AccountKind::Other);
        assert_eq!(batch.transactions.len(), 1);
        assert!(
            batch
                .warnings
                .iter()
                .any(|w| w.starts_with("2 rows were skipped")),
            "{:?}",
            batch.warnings
        );
        assert!(
            batch
                .warnings
                .iter()
                .any(|w| w.starts_with("1 result pages say Finance has more rows"))
        );
        assert!(
            batch
                .warnings
                .iter()
                .any(|w| w.starts_with("From row came without account details"))
        );
    }

    #[test]
    fn reads_the_backend_mapping_layout_and_holdings() {
        let holdings = json!({"results": [{"query_type": "holdings", "is_error": false, "result": {
            "accounts": [{"account_id": "ira", "name": "IRA", "type": "investment", "subtype": "roth"}],
            "securities": [{"security_id": "s1", "ticker_symbol": "VTI", "name": "Total Market"}],
            "items": [{"account_id": "ira", "security_id": "s1", "quantity": 10.5,
                       "institution_price": 250.123, "institution_value": 2626.29,
                       "cost_basis": 2000, "institution_price_as_of": "2026-10-28"},
                      {"account_id": "ira", "security_name": "Cash", "quantity": "12.00", "institution_value": "12.00"}]}}]});
        let request = json!({"path":"/Finances/synthetic/query","args":{"queries":[{"query_type":"holdings"}]}});
        let doc = json!({"title": "x", "mapping": {
            "call": {"message":{"author":{"role":"assistant"},"recipient":"api_tool.call_tool","content":{"text":request.to_string()}}},
            "a": {"parent":"call","message": {"author": {"role": "tool"}, "content": {"content_type": "text", "parts": [holdings.to_string()]}}},
        }}).to_string();
        let batch = parse_conversations(&[&doc], TODAY).unwrap();
        assert_eq!(batch.accounts[0].kind, AccountKind::Retirement);
        let h: Vec<_> = batch
            .holdings
            .iter()
            .map(|h| {
                (
                    h.symbol.as_str(),
                    h.as_of.as_str(),
                    h.quantity.as_str(),
                    h.price.as_deref(),
                    h.value,
                    h.cost_basis,
                )
            })
            .collect();
        assert_eq!(
            h,
            [
                ("Cash", TODAY, "12", None, Cents(1200), None),
                (
                    "VTI",
                    TODAY,
                    "10.5",
                    Some("250.123"),
                    Cents(262_629),
                    Some(Cents(200_000))
                ),
            ]
        );
    }

    #[test]
    fn an_account_observation_dates_its_undated_siblings_across_price_dates() {
        let page = json!({"holdings":[
            {"account_id":"A","symbol":"A1","quantity":"1","value":"10.00","as_of":"2026-01-31"},
            {"account_id":"A","symbol":"A2","quantity":"2","value":"20.00","price_as_of":"2026-01-29"},
            {"account_id":"B","symbol":"B1","quantity":"3","value":"30.00","as_of":"2026-02-03"}]});
        let batch = parse_conversations(&[&page.to_string()], TODAY).unwrap();
        let observations: Vec<_> = batch
            .holdings
            .iter()
            .map(|h| (h.symbol.as_str(), h.as_of.as_str()))
            .collect();
        assert_eq!(
            observations,
            [
                ("A1", "2026-01-31"),
                ("A2", "2026-01-31"),
                ("B1", "2026-02-03")
            ]
        );
    }

    #[test]
    fn rejects_input_without_finance_results() {
        let err = parse_conversations(&[r#"{"messages": []}"#], TODAY).unwrap_err();
        assert!(err.0.contains("no Finances results"));
        assert!(parse_conversations(&["not json"], TODAY).is_err());
        assert!(parse_conversations(&["{}"], "today").is_err());
    }

    /// Mirrors `frontend/tests/finance-adapter.test.ts`.
    const DIRECT: &str = r#"{"isError":false,"structuredContent":{"transactions":[
      {"id":"native-a","transaction_id":"native-a","date":"2026-10-02","display_name":"Synthetic income","amount_value":1234.5,"amount_label":"$1,234.50","iso_currency_code":"USD","unofficial_currency_code":null,"pending":false,"account_id":"bank"},
      {"id":"native-b","transaction_id":"native-b","date":"2026-10-03","display_name":"Synthetic purchase","amount_value":-1.99,"amount_label":"-$1.99","iso_currency_code":"USD","unofficial_currency_code":null,"pending":true,"account_id":"card"}
    ],"next_cursor":null}}"#;

    #[test]
    fn reads_a_direct_list_transactions_response() {
        let profile = profile().to_string();
        let batch = parse_list_transactions(DIRECT, Some(&profile), TODAY).unwrap();
        let rows: Vec<_> = batch
            .transactions
            .iter()
            .map(|t| {
                (
                    t.source_account_id.as_str(),
                    t.description.as_str(),
                    t.amount,
                    t.pending,
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("bank", "Synthetic income", Cents(123_450), false),
                ("card", "Synthetic purchase", Cents(-199), true)
            ]
        );
        assert!(batch.warnings.is_empty(), "{:?}", batch.warnings);
    }

    #[test]
    fn a_direct_response_with_more_pages_is_a_warning() {
        let paged = DIRECT.replace(r#""next_cursor":null"#, r#""next_cursor":"abc""#);
        let batch = parse_list_transactions(&paged, None, TODAY).unwrap();
        assert_eq!(batch.transactions.len(), 2);
        assert!(batch.warnings.iter().any(|w| w.contains("more rows")));
        // Without the profile the accounts are placeholders.
        assert_eq!(batch.accounts[0].kind, AccountKind::Other);
        let profile = profile().to_string();
        assert!(parse_list_transactions(&profile, None, TODAY).is_err());
    }

    #[test]
    fn maps_plaid_account_types() {
        assert_eq!(
            account_kind(Some("depository"), Some("money market")),
            AccountKind::Savings
        );
        assert_eq!(
            account_kind(Some("depository"), Some("cash management")),
            AccountKind::Checking
        );
        assert_eq!(
            account_kind(Some("investment"), Some("401k")),
            AccountKind::Retirement
        );
        assert_eq!(
            account_kind(Some("investment"), Some("brokerage")),
            AccountKind::Brokerage
        );
        assert_eq!(
            account_kind(Some("loan"), Some("mortgage")),
            AccountKind::Loan
        );
        assert_eq!(account_kind(None, None), AccountKind::Other);
    }
}
