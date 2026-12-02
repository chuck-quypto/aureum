//! SimpleFIN Bridge connection. The access URL is kept in the vault's meta
//! table, so it is encrypted with everything else. HTTP runs outside the
//! vault lock; only reading the URL and importing the result hold it.

use crate::vault::{CommandResult, Session, Worker};
use aureum_core::ingest::{
    Batch,
    simplefin::{self, AccountResponse},
};
use aureum_vault::{ImportSummary, MAX_INPUT_BYTES, Vault};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const ACCESS_KEY: &str = "simplefin_access";
const STATE_KEY: &str = "simplefin_state";
const DAY: u64 = 86_400;
/// The Bridge serves at most 90 days per request.
const MAX_SPAN_DAYS: u64 = 89;
/// Re-read this much before the last sync so late-posting rows are caught.
const OVERLAP_DAYS: u64 = 7;

#[derive(Default, Serialize, Deserialize)]
struct SyncState {
    last_sync_at: Option<String>,
    /// Unix seconds of the last complete sync per account.
    /// Older vaults replay the full window because a shared timestamp can hide gaps.
    #[serde(default)]
    checkpoints: BTreeMap<String, Option<u64>>,
}

#[derive(Serialize)]
pub struct SimplefinStatus {
    pub connected: bool,
    pub last_sync_at: Option<String>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(120)))
        .http_status_as_error(false)
        .build()
        .into()
}

fn read_body(mut response: ureq::http::Response<ureq::Body>) -> CommandResult<String> {
    let status = response.status();
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_INPUT_BYTES as u64)
        .read_to_string()
        .map_err(|e| format!("SimpleFIN's reply could not be read: {e}."))?;
    match status.as_u16() {
        200..=299 => Ok(body),
        403 => Err(
            "SimpleFIN refused the request. The token may already be used, or access was \
             revoked; make a new setup token and connect again."
                .into(),
        ),
        402 => Err("SimpleFIN says the subscription needs payment.".into()),
        code => Err(format!("SimpleFIN answered with HTTP {code}.")),
    }
}

/// Claims a setup token and returns the access URL.
fn claim(setup_token: &str) -> CommandResult<String> {
    let url = simplefin::claim_url(setup_token)
        .map_err(|e| format!("That is not a SimpleFIN setup token: {}.", e.0))?;
    let response = agent()
        .post(&url)
        .header("Content-Length", "0")
        .send_empty()
        .map_err(|e| format!("Could not reach SimpleFIN: {e}."))?;
    let access = read_body(response)?.trim().to_owned();
    simplefin::access_parts(&access).map_err(|e| format!("SimpleFIN's reply was odd: {}.", e.0))?;
    Ok(access)
}

fn fetch(access: &str, start: u64) -> CommandResult<String> {
    let (url, auth) = simplefin::access_parts(access).map_err(|e| e.0)?;
    let response = agent()
        .get(&format!("{url}/accounts"))
        .header("Authorization", &auth)
        .query("version", "2")
        .query("pending", "1")
        .query("start-date", start.to_string())
        .call()
        .map_err(|e| format!("Could not reach SimpleFIN: {e}."))?;
    read_body(response)
}

fn start_date(state: &SyncState, now: u64) -> u64 {
    let earliest = now.saturating_sub(MAX_SPAN_DAYS * DAY);
    let start = state
        .checkpoints
        .values()
        .copied()
        .min()
        .flatten()
        .map(|last| last.saturating_sub(OVERLAP_DAYS * DAY))
        .map_or(earliest, |s| s.max(earliest));
    // Pending reconciliation works in UTC dates, so cover the whole first day.
    start / DAY * DAY
}

fn parse_reply(body: &str, prior: Option<&AccountResponse>) -> CommandResult<AccountResponse> {
    let mut response =
        simplefin::parse_account_response_with_prior(body, &aureum_vault::today(), prior)
            .map_err(|e| format!("SimpleFIN's reply could not be read: {}.", e.0))?;
    response.batch.file_name = Some("SimpleFIN sync".into());
    Ok(response)
}

fn has_new_accounts(batch: &Batch, state: &SyncState) -> bool {
    batch
        .accounts
        .iter()
        .any(|a| !state.checkpoints.contains_key(&a.source_account_id))
}

fn sync_state(v: &Vault) -> aureum_vault::Result<SyncState> {
    Ok(v.meta_get(STATE_KEY)?
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default())
}

fn active_sync(session: &mut Session, sync_id: u64) -> CommandResult<&mut Vault> {
    if session.simplefin_sync_id != sync_id {
        return Err(
            "The SimpleFIN connection changed or a newer SimpleFIN sync replaced this request."
                .into(),
        );
    }
    session.active_vault()
}

impl Worker {
    pub fn simplefin_status(&self) -> CommandResult<SimplefinStatus> {
        self.with(|v| {
            Ok(SimplefinStatus {
                connected: v.meta_exists(ACCESS_KEY)?,
                last_sync_at: sync_state(v)?.last_sync_at,
            })
        })
    }

    fn simplefin_connect(
        &self,
        claim_access: impl FnOnce() -> CommandResult<String>,
    ) -> CommandResult<SimplefinStatus> {
        // Fail before spending the one-time token if the vault is locked.
        let session = self.pin_session()?;
        let access = claim_access()?;
        let mut guard = session.guard()?;
        guard.simplefin_sync_id += 1;
        let v = guard.active_vault()?;
        v.meta_delete(STATE_KEY).map_err(|e| e.to_string())?;
        v.meta_set(ACCESS_KEY, &access).map_err(|e| e.to_string())?;
        Ok(SimplefinStatus {
            connected: true,
            last_sync_at: None,
        })
    }

    fn simplefin_sync(
        &self,
        mut fetch: impl FnMut(&str, u64) -> CommandResult<String>,
    ) -> CommandResult<ImportSummary> {
        let session = self.pin_session()?;
        let (access, state, sync_id) = {
            let mut guard = session.guard()?;
            let v = guard.active_vault()?;
            let access = v
                .meta_get(ACCESS_KEY)
                .map_err(|e| e.to_string())?
                .ok_or("SimpleFIN is not connected.")?;
            let state = sync_state(v).map_err(|e| e.to_string())?;
            guard.simplefin_sync_id += 1;
            (access, state, guard.simplefin_sync_id)
        };
        let started = now();
        let start = start_date(&state, started);
        let mut response = parse_reply(&fetch(&access, start)?, None)?;
        // An account linked since the last sync gets the full window, once.
        let earliest = start_date(&SyncState::default(), started);
        if start > earliest && has_new_accounts(&response.batch, &state) {
            {
                let mut guard = session.guard()?;
                active_sync(&mut guard, sync_id)?;
            }
            response = parse_reply(&fetch(&access, earliest)?, Some(&response))?;
        }
        let mut summary = {
            let mut guard = session.guard()?;
            import_response(active_sync(&mut guard, sync_id)?, &response, started)?
        };
        // Ask about merchants nothing else placed, when a key is set.
        if session.suggester_status()?.configured {
            match session.suggest_categories() {
                Ok(run) => summary.categorized_by_suggester += run.placed as i64,
                Err(e) => summary
                    .warnings
                    .push(format!("Category suggestions were skipped: {e}")),
            }
        }
        // The summary can contain account names, and suggestions may have waited on HTTP.
        session.with(|_| Ok(summary))
    }

    pub fn simplefin_disconnect(&self) -> CommandResult<()> {
        let mut guard = self.guard()?;
        guard.simplefin_sync_id += 1;
        let v = guard.active_vault()?;
        v.meta_delete(STATE_KEY).map_err(|e| e.to_string())?;
        v.meta_delete(ACCESS_KEY).map_err(|e| e.to_string())
    }
}

fn import_response(
    v: &mut Vault,
    response: &AccountResponse,
    started: u64,
) -> CommandResult<ImportSummary> {
    let mut state = sync_state(v).map_err(|e| e.to_string())?;
    let summary = v.import_simplefin(response).map_err(|e| e.to_string())?;
    state.checkpoints.retain(|id, checkpoint| {
        checkpoint.is_some_and(|latest| latest > started) || !response.confirms_unlinked(id)
    });
    for account in &response.batch.accounts {
        let id = &account.source_account_id;
        if summary.deferred_accounts.contains(id) {
            continue;
        }
        let checkpoint = state.checkpoints.entry(id.clone()).or_default();
        if response.complete_accounts.contains(id) {
            *checkpoint = (*checkpoint).max(Some(started));
        }
    }
    state.last_sync_at = Some(aureum_vault::now_utc());
    let json = serde_json::to_string(&state).map_err(|e| e.to_string())?;
    v.meta_set(STATE_KEY, &json).map_err(|e| e.to_string())?;
    Ok(summary)
}

type State<'a> = tauri::State<'a, Worker>;

#[tauri::command]
pub fn simplefin_status(worker: State<'_>) -> CommandResult<SimplefinStatus> {
    worker.simplefin_status()
}

#[tauri::command]
pub async fn simplefin_connect(
    worker: State<'_>,
    setup_token: String,
) -> CommandResult<SimplefinStatus> {
    worker.simplefin_connect(|| claim(&setup_token))
}

#[tauri::command]
pub async fn simplefin_sync(worker: State<'_>) -> CommandResult<ImportSummary> {
    worker.simplefin_sync(fetch)
}

#[tauri::command]
pub fn simplefin_disconnect(worker: State<'_>) -> CommandResult<()> {
    worker.simplefin_disconnect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::SessionPolicy;
    use aureum_core::Cents;

    const RESPONSE: &str = r#"{"errors":[],"accounts":[{"org":{"name":"Bank"},"id":"A1",
        "name":"Checking","currency":"USD","balance":"100.00","balance-date":1767225600,
        "transactions":[{"id":"T1","posted":1767139200,"amount":"-5.00",
        "description":"COFFEE"}]}]}"#;

    fn parse(body: &str) -> CommandResult<AccountResponse> {
        parse_reply(body, None)
    }

    impl Worker {
        fn import_simplefin(
            &self,
            response: &AccountResponse,
            started: u64,
        ) -> CommandResult<ImportSummary> {
            self.with_result(|v| import_response(v, response, started))
        }
    }

    #[test]
    fn a_locked_or_reopened_vault_cannot_receive_an_earlier_claim_or_sync() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        let passphrase = "synthetic passphrase";
        assert!(
            worker
                .simplefin_connect(|| panic!("claimed while locked"))
                .is_err()
        );
        worker.create(passphrase).unwrap();
        let reopen = || {
            worker.lock("manual").unwrap();
            worker.unlock(passphrase).unwrap();
        };
        let access = "https://u:p@bridge.example/simplefin";
        let claim = worker.simplefin_connect(|| {
            reopen();
            Ok(access.into())
        });
        assert!(claim.is_err());
        assert!(!worker.simplefin_status().unwrap().connected);

        worker.simplefin_connect(|| Ok(access.into())).unwrap();
        let sync = worker.simplefin_sync(|_, _| {
            reopen();
            Ok(RESPONSE.into())
        });
        assert!(sync.is_err());
        assert!(worker.simplefin_status().unwrap().last_sync_at.is_none());
        assert!(worker.with(|v| v.accounts()).unwrap().is_empty());
        let retry = worker.simplefin_sync(|_, _| Ok(RESPONSE.into())).unwrap();
        assert_eq!(retry.added, 1);
    }

    #[test]
    fn disconnect_and_reconnect_reject_a_reply_from_the_former_connection() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("synthetic passphrase").unwrap();
        let old = "https://u:p@bridge.example/old";
        let new = "https://u:p@bridge.example/new";
        for change in ["disconnect", "reconnect", "replace"] {
            worker.simplefin_connect(|| Ok(old.into())).unwrap();
            let result = worker.simplefin_sync(|access, _| {
                assert_eq!(access, old);
                if change != "replace" {
                    worker.simplefin_disconnect().unwrap();
                }
                if change != "disconnect" {
                    worker.simplefin_connect(|| Ok(new.into())).unwrap();
                }
                Ok(RESPONSE.into())
            });
            assert!(result.is_err());
            let status = worker.simplefin_status().unwrap();
            assert_eq!(status.connected, change != "disconnect");
            assert!(status.last_sync_at.is_none());
            assert!(worker.with(|v| v.accounts()).unwrap().is_empty());
            assert!(
                worker
                    .with(|v| sync_state(v))
                    .unwrap()
                    .checkpoints
                    .is_empty()
            );
        }
        let summary = worker
            .simplefin_sync(|access, _| {
                assert_eq!(access, new);
                Ok(RESPONSE.replace("A1", "A2"))
            })
            .unwrap();
        assert_eq!(summary.added, 1);
        let state = worker.with(|v| sync_state(v)).unwrap();
        assert!(state.last_sync_at.is_some());
        assert!(state.checkpoints["A2"].is_some());
        assert!(!state.checkpoints.contains_key("A1"));
    }

    #[test]
    fn a_slow_sync_cannot_overwrite_a_newer_sync_or_delete_its_pending_note() {
        use aureum_vault::{TransactionFilter, TransactionUpdate};

        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("synthetic passphrase").unwrap();
        worker
            .simplefin_connect(|| Ok("https://u:p@bridge.example/simplefin".into()))
            .unwrap();
        let other = serde_json::json!({"id":"B1", "name":"Savings", "transactions":[]});
        let mut initial: serde_json::Value = serde_json::from_str(RESPONSE).unwrap();
        initial["accounts"]
            .as_array_mut()
            .unwrap()
            .push(other.clone());
        worker
            .simplefin_sync(|_, _| Ok(initial.to_string()))
            .unwrap();
        let older = serde_json::json!({"accounts": [{
            "id": "A1", "name": "Checking", "balance": "100.00", "balance-date": 1767225600,
            "transactions": [{"id":"T1","posted":1767139200,"amount":"-5.00"},
                             {"id":"T2","posted":1767312000,"amount":"-3.00"}]
        }]});
        let mut newer = older.clone();
        newer["accounts"][0]["balance"] = "120.00".into();
        newer["accounts"][0]["transactions"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id":"P", "posted":0, "transacted_at":1767225600, "amount":"-7.00"
            }));
        newer["accounts"].as_array_mut().unwrap().push(other);
        let filter = TransactionFilter::default();
        let mut newest_checkpoints = BTreeMap::new();
        let sync = worker.simplefin_sync(|_, _| {
            worker.simplefin_sync(|_, _| Ok(newer.to_string())).unwrap();
            newest_checkpoints = worker.with(|v| Ok(sync_state(v)?.checkpoints)).unwrap();
            worker
                .with(|v| {
                    let pending = v
                        .transactions(&filter)?
                        .rows
                        .into_iter()
                        .find(|r| r.pending)
                        .unwrap();
                    v.update_transaction(
                        pending.id,
                        TransactionUpdate {
                            note: Some("keep this note".into()),
                            ..Default::default()
                        },
                    )?;
                    Ok(())
                })
                .unwrap();
            Ok(older.to_string())
        });
        let accounts = worker.with(|v| v.accounts()).unwrap();
        assert_eq!(accounts.len(), 2);
        let account = accounts.iter().find(|a| a.name == "Checking").unwrap();
        assert_eq!(account.balance, Some(Cents(12_000)));
        let rows = worker.with(|v| v.transactions(&filter)).unwrap().rows;
        assert_eq!(rows.len(), 3);
        let pending = rows.iter().find(|r| r.pending).unwrap();
        assert_eq!(pending.note.as_deref(), Some("keep this note"));
        assert!(newest_checkpoints["A1"].is_some());
        assert!(newest_checkpoints["B1"].is_some());
        assert_eq!(
            worker.with(|v| Ok(sync_state(v)?.checkpoints)).unwrap(),
            newest_checkpoints
        );
        assert!(sync.unwrap_err().contains("newer SimpleFIN sync"));
    }

    #[test]
    fn start_date_covers_ninety_days_then_overlaps_the_last_sync() {
        let now = 1_000 * DAY;
        assert_eq!(start_date(&SyncState::default(), now), now - 89 * DAY);
        let recent = SyncState {
            checkpoints: BTreeMap::from([("A".into(), Some(now - 2 * DAY))]),
            ..SyncState::default()
        };
        assert_eq!(start_date(&recent, now), now - 9 * DAY);
        let old = SyncState {
            checkpoints: BTreeMap::from([("A".into(), Some(now - 400 * DAY))]),
            ..SyncState::default()
        };
        assert_eq!(start_date(&old, now), now - 89 * DAY);
        let legacy: SyncState = serde_json::from_str(
            r#"{"last_sync":86227200,"last_sync_at":"2026-01-01T00:00:00Z","known":["A"]}"#,
        )
        .unwrap();
        assert_eq!(start_date(&legacy, now), now - 89 * DAY);
        assert_eq!(legacy.last_sync_at.as_deref(), Some("2026-01-01T00:00:00Z"));
    }

    #[test]
    fn requests_all_of_the_first_utc_day_used_for_pending_cleanup() {
        let midnight = 20_000 * DAY;
        let afternoon = midnight + 14 * 3_600;
        let first = start_date(&SyncState::default(), afternoon);
        assert_eq!(first, midnight - MAX_SPAN_DAYS * DAY);
        assert!(afternoon - first < 90 * DAY);

        let state = SyncState {
            checkpoints: BTreeMap::from([("A".into(), Some(afternoon - DAY))]),
            ..SyncState::default()
        };
        let first = start_date(&state, afternoon);
        assert_eq!(first, midnight - (OVERLAP_DAYS + 1) * DAY);
    }

    #[test]
    fn a_response_imports_and_records_the_sync() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("correct horse battery").unwrap();
        worker
            .with(|v| v.meta_set(ACCESS_KEY, "https://u:p@bridge.example/simplefin"))
            .unwrap();
        let response = parse(RESPONSE).unwrap();
        assert!(has_new_accounts(&response.batch, &SyncState::default()));
        let summary = worker.import_simplefin(&response, 1_767_225_600).unwrap();
        assert_eq!(summary.added, 1);
        assert_eq!(summary.new_accounts.len(), 1);
        let state = worker.with(|v| sync_state(v)).unwrap();
        assert!(!has_new_accounts(&response.batch, &state));
        let again = worker.import_simplefin(&response, 1_767_225_600).unwrap();
        assert_eq!(again.skipped, 1);
        let status = worker.simplefin_status().unwrap();
        assert!(status.connected);
        assert!(status.last_sync_at.is_some());
        worker.simplefin_disconnect().unwrap();
        assert!(!worker.simplefin_status().unwrap().connected);
    }

    #[test]
    fn a_balance_only_reply_keeps_the_history_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("synthetic passphrase").unwrap();
        let first = 1_767_225_600;
        worker
            .import_simplefin(&parse(RESPONSE).unwrap(), first)
            .unwrap();
        let mut body =
            serde_json::json!({"accounts":[{"id":"A1","balance":"120.00","balance-date":first}]});
        let summary = worker
            .import_simplefin(&parse(&body.to_string()).unwrap(), first + DAY)
            .unwrap();
        assert_eq!(summary.balances, 1);
        assert_eq!(
            worker.with(|v| sync_state(v)).unwrap().checkpoints["A1"],
            Some(first)
        );
        body["accounts"][0]["transactions"] = serde_json::json!([]);
        worker
            .import_simplefin(&parse(&body.to_string()).unwrap(), first + 2 * DAY)
            .unwrap();
        assert_eq!(
            worker.with(|v| sync_state(v)).unwrap().checkpoints["A1"],
            Some(first + 2 * DAY)
        );
    }

    #[test]
    fn partial_sync_keeps_the_failed_accounts_fetch_window() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("correct horse battery").unwrap();
        let sync = |response, started| {
            worker
                .import_simplefin(&parse(response).unwrap(), started)
                .unwrap()
        };
        let first = 20_000 * DAY;
        let initial = r#"{"accounts":[{"id":"A","name":"Checking","transactions":[]},
                                        {"id":"B","name":"Savings","transactions":[]}]}"#;
        sync(initial, first);

        let partial = r#"{
            "errlist":[{"code":"act.missingdata","msg":"Incomplete history","account_id":"A"}],
            "accounts":[{"id":"A","name":"Checking","transactions":[]},
                        {"id":"B","name":"Savings","transactions":[
                            {"id":"B1","posted":1728864000,"amount":"25.00"}]}]
        }"#;
        let summary = sync(partial, first + 10 * DAY);
        assert_eq!(summary.added, 1);
        assert_eq!(summary.warnings, ["SimpleFIN: Incomplete history"]);

        let state = worker.with(|v| sync_state(v)).unwrap();
        assert_eq!(start_date(&state, first + 11 * DAY), first - 7 * DAY);

        let recovered = r#"{
            "errlist":[{"code":"act.failed","msg":"Savings unavailable","account_id":"B"}],
            "accounts":[{"id":"A","name":"Checking","transactions":[
                {"id":"A1","posted":1728086400,"amount":"-12.00"}]}]
        }"#;
        let summary = sync(recovered, first + 11 * DAY);
        assert_eq!(summary.added, 1);
        let state = worker.with(|v| sync_state(v)).unwrap();
        assert_eq!(start_date(&state, first + 12 * DAY), first + 3 * DAY);
    }

    #[test]
    fn malformed_simplefin_transaction_keeps_pending_rows_and_the_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("correct horse battery").unwrap();
        let first = 1_767_225_600;
        let initial = parse(
            r#"{"accounts":[{"id":"A","transactions":[
                {"id":"first","posted":1767225600,"amount":"-2.00"},
                {"id":"pending","posted":0,"transacted_at":1767312000,"amount":"-8.00"}
            ]},{"id":"B","transactions":[]}]}"#,
        )
        .unwrap();
        worker.import_simplefin(&initial, first).unwrap();

        let partial = parse(
            r#"{"accounts":[{"id":"A","transactions":[
                {"id":"first","posted":1767225600,"amount":"-3.00"},
                {"id":"pending","posted":1767312000,"amount":"invalid"},
                {"id":"last","posted":1767398400,"amount":"-4.00"}
            ]},{"id":"B","transactions":[]}]}"#,
        )
        .unwrap();
        let summary = worker.import_simplefin(&partial, first + DAY).unwrap();
        assert_eq!(
            (summary.added, summary.updated, summary.pending_replaced),
            (1, 1, 0)
        );
        let state = worker.with(|v| sync_state(v)).unwrap();
        assert_eq!(state.checkpoints["A"], Some(first));
        assert_eq!(state.checkpoints["B"], Some(first + DAY));
    }

    #[test]
    fn complete_sync_retires_unlinked_checkpoints_after_a_connection_error() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("correct horse battery").unwrap();
        let first = 20_000 * DAY;
        let initial = parse(
            r#"{
            "errlist":[{"conn_id":"bank-a","account_id":"retired","msg":"Incomplete history"}],
            "accounts":[{"conn_id":"bank-a","id":"healthy","transactions":[]},
                        {"conn_id":"bank-a","id":"retired","transactions":[]},
                        {"conn_id":"bank-b","id":"recovering","transactions":[]}]
        }"#,
        )
        .unwrap();
        let healthy = &initial.batch.accounts[0].source_account_id;
        let retired = &initial.batch.accounts[1].source_account_id;
        let recovering = &initial.batch.accounts[2].source_account_id;
        worker.import_simplefin(&initial, first).unwrap();

        let partial = parse(
            r#"{
            "errlist":[{"conn_id":"bank-b","code":"con.auth","msg":"Connection unavailable"}],
            "accounts":[{"conn_id":"bank-a","id":"healthy","transactions":[]}]
        }"#,
        )
        .unwrap();
        worker.import_simplefin(&partial, first + DAY).unwrap();
        let state = worker.with(|v| sync_state(v)).unwrap();
        assert_eq!(state.checkpoints[healthy], Some(first + DAY));
        assert_eq!(state.checkpoints[recovering], Some(first));

        let complete = parse(
            r#"{
            "errlist":[],
            "accounts":[{"conn_id":"bank-a","id":"healthy","transactions":[]},
                        {"conn_id":"bank-b","id":"recovering","transactions":[]}]
        }"#,
        )
        .unwrap();
        let finished = first + 2 * DAY;
        worker.import_simplefin(&complete, finished).unwrap();
        let state = worker.with(|v| sync_state(v)).unwrap();
        assert!(!state.checkpoints.contains_key(retired));
        assert_eq!(state.checkpoints[healthy], Some(finished));
        assert_eq!(state.checkpoints[recovering], Some(finished));
        assert_eq!(start_date(&state, finished + DAY), finished - 7 * DAY);
    }

    #[test]
    fn unrelated_connection_failure_still_relinks_a_legacy_account() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("correct horse battery").unwrap();
        let first = 1_767_225_600;
        let legacy = parse(
            r#"{"accounts":[{"id":"A","name":"Checking","org":{"name":"Bank A"},
                "transactions":[{"id":"T1","posted":1767225600,"amount":"-2.00"}]}]}"#,
        )
        .unwrap();
        worker.import_simplefin(&legacy, first).unwrap();
        let original = worker.with(|v| v.accounts()).unwrap().pop().unwrap();

        let mut reply = serde_json::json!({
            "connections": [{"conn_id":"bank-a","org_name":"Bank A"},
                            {"conn_id":"bank-b","org_name":"Bank B"}],
            "accounts": [{"conn_id":"bank-a","id":"A","name":"Checking","transactions":[
                {"id":"T1","posted":1767225600,"amount":"-3.00"}]},
                {"conn_id":"bank-a","id":"savings","name":"Savings"}]
        });
        reply["errlist"] = serde_json::json!([{"conn_id":"bank-b","msg":"Connection unavailable"}]);
        let partial = parse(&reply.to_string()).unwrap();
        let scoped = &partial.batch.accounts[0].source_account_id;
        let summary = worker.import_simplefin(&partial, first + DAY).unwrap();
        assert_eq!(summary.new_accounts, ["Savings"]);
        assert_eq!((summary.added, summary.updated), (0, 1));
        let account = worker.with(|v| v.account(original.id)).unwrap();
        assert_eq!(account.name, original.name);
        assert_eq!(account.sources, [format!("simplefin:{scoped}")]);
        assert_eq!(worker.with(|v| v.accounts()).unwrap().len(), 2);
    }

    #[test]
    fn backfill_relinks_a_legacy_account_when_connection_metadata_is_omitted() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("synthetic passphrase").unwrap();
        worker
            .simplefin_connect(|| Ok("https://u:p@bridge.example/simplefin".into()))
            .unwrap();
        worker.simplefin_sync(|_, _| Ok(RESPONSE.into())).unwrap();
        let original = worker.with(|v| v.accounts()).unwrap().pop().unwrap();

        let recent = serde_json::json!({
            "errlist": [{"conn_id":"offline","msg":"Connection unavailable"}],
            "connections": [{"conn_id":"bank","org_name":"Bank"},
                            {"conn_id":"offline","org_name":"Other Bank"}],
            "accounts": [{"conn_id":"bank","id":"A1","name":"Checking",
                "transactions":[{"id":"T1","posted":1767139200,"amount":"-8.00"}]}]
        });
        let mut backfill = recent.clone();
        backfill.as_object_mut().unwrap().remove("connections");
        backfill["accounts"].as_array_mut().unwrap().push(
            serde_json::json!({"conn_id":"bank","id":"S","name":"Savings","transactions":[]}),
        );
        let mut replies = [recent.to_string(), backfill.to_string()].into_iter();
        let mut starts = Vec::new();
        let summary = worker
            .simplefin_sync(|_, start| {
                starts.push(start);
                Ok(replies.next().unwrap())
            })
            .unwrap();
        assert_eq!(starts.len(), 2);
        assert!(starts[1] < starts[0]);
        assert_eq!(summary.new_accounts, ["Savings"]);
        assert!(summary.deferred_accounts.is_empty());
        let accounts = worker.with(|v| v.accounts()).unwrap();
        assert_eq!(accounts.len(), 2);
        assert!(
            accounts
                .iter()
                .any(|a| a.id == original.id && a.name == original.name)
        );
    }

    #[test]
    fn v2_connections_keep_their_own_rows_and_checkpoints() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("correct horse battery").unwrap();
        let started = 1_767_225_600;
        let fixture = include_str!("../../fixtures/simplefin-v2-multiple-connections.json");
        let mut response: serde_json::Value = serde_json::from_str(fixture).unwrap();
        let mut legacy_savings = response["accounts"][2].clone();
        let mut legacy_checking = response["accounts"][0].clone();
        legacy_savings.as_object_mut().unwrap().remove("conn_id");
        legacy_savings["org"] = serde_json::json!({"name": "Bank A"});
        legacy_checking.as_object_mut().unwrap().remove("conn_id");
        legacy_checking["name"] = "Legacy Checking".into();
        legacy_checking["balance"] = "50.00".into();
        let legacy = serde_json::json!({"accounts": [legacy_savings, legacy_checking]});
        worker
            .import_simplefin(&parse(&legacy.to_string()).unwrap(), started - DAY)
            .unwrap();
        let savings_id = worker
            .with(|v| v.accounts())
            .unwrap()
            .into_iter()
            .find(|a| a.name == "Savings")
            .unwrap()
            .id;

        let partial = parse(fixture).unwrap();
        let a = &partial.batch.accounts[0].source_account_id;
        let b = &partial.batch.accounts[1].source_account_id;
        let savings = &partial.batch.accounts[2].source_account_id;
        let summary = worker.import_simplefin(&partial, started).unwrap();
        assert_eq!(summary.added, 2);
        assert_eq!(summary.skipped, 1);
        assert_eq!(summary.new_accounts, ["A Checking", "B Checking"]);
        let state = worker.with(|v| sync_state(v)).unwrap();
        assert_eq!(state.checkpoints[a], None);
        assert_eq!(state.checkpoints[b], Some(started));
        assert_eq!(state.checkpoints[savings], Some(started));
        assert!(!state.checkpoints.contains_key("savings"));
        assert!(!state.checkpoints.contains_key("shared"));

        response["errlist"] = serde_json::json!([{
            "conn_id": "bank-b", "account_id": "shared", "code": "act.failed", "msg": "B Checking unavailable"
        }]);
        response["accounts"].as_array_mut().unwrap().truncate(1);
        let recovered = parse(&response.to_string()).unwrap();
        let retried = worker.import_simplefin(&recovered, started + DAY).unwrap();
        assert_eq!(retried.skipped, 1);
        let state = worker.with(|v| sync_state(v)).unwrap();
        assert_eq!(state.checkpoints[a], Some(started + DAY));
        assert_eq!(state.checkpoints[b], Some(started));

        let accounts = worker.with(|v| v.accounts()).unwrap();
        let account = |name| {
            accounts
                .iter()
                .find(|account| account.name == name)
                .unwrap()
        };
        assert_eq!(accounts.len(), 4);
        let checking_a = account("A Checking");
        let checking_b = account("B Checking");
        assert_eq!(checking_a.balance, Some(Cents(10_000)));
        assert_eq!(checking_b.balance, Some(Cents(20_000)));
        assert_eq!(checking_a.balance_as_of, checking_b.balance_as_of);
        assert_eq!(checking_a.transaction_count, 1);
        assert_eq!(checking_b.transaction_count, 1);
        assert_eq!(account("Legacy Checking").balance, Some(Cents(5_000)));
        assert_eq!(account("Savings").id, savings_id);
    }
}
