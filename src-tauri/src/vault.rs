//! Session state: the open vault, idle locking and the commands the
//! frontend calls. Each command uses the vault opened at unlock; only
//! unlock, create, restore and passphrase change take a passphrase.

use crate::{
    import::{ImportFile, ImportPreview},
    sharing::{Mode, StopSharingAttempt},
};
use aureum_core::{Cents, cockpit, ingest, retirement};
use aureum_vault::{
    AccountUpdate, ClaudeEdits, EditsBy, EditsPreview, HistoryTrim, HoldingInput, LegacyTrimCutoff,
    LocalVault, MergeChoice, MergeReview, NewAccount, NewTransaction, PreparedRestore, Rule,
    RuleSuggestion, SplitInput, TransactionFilter, TransactionUpdate, Vault, VirtualEntry,
    VirtualSchedule, VirtualScheduleRow,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tauri::Emitter;

pub type CommandResult<T> = std::result::Result<T, String>;

type RetirementSnapshot = (BTreeMap<i64, Cents>, aureum_vault::Household);

fn retirement_snapshot(vault: &Vault) -> aureum_vault::Result<RetirementSnapshot> {
    Ok((vault.latest_balances()?, vault.household()?))
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum UnlockError {
    Message(String),
    LegacyTrimOpening {
        message: String,
        account_id: i64,
        opening_date: String,
        next_day: String,
    },
}

impl From<String> for UnlockError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<aureum_vault::Error> for UnlockError {
    fn from(error: aureum_vault::Error) -> Self {
        let message = error.to_string();
        match error {
            aureum_vault::Error::LegacyTrimOpening {
                account_id,
                opening_date,
                next_day,
            } => Self::LegacyTrimOpening {
                message,
                account_id,
                opening_date,
                next_day,
            },
            _ => Self::Message(message),
        }
    }
}
pub(crate) const LOCKED: &str = "The vault is locked.";

#[derive(Clone, Copy, Debug, Serialize)]
pub struct SessionPolicy {
    pub idle_seconds: u64,
    pub lock_on_focus_loss: bool,
}

#[cfg(test)]
impl UnlockError {
    fn into_message(self) -> String {
        match self {
            Self::Message(message) | Self::LegacyTrimOpening { message, .. } => message,
        }
    }
}

impl Default for SessionPolicy {
    fn default() -> Self {
        Self {
            idle_seconds: 1200,
            lock_on_focus_loss: false,
        }
    }
}

impl SessionPolicy {
    pub fn from_values(idle: Option<&str>, focus: Option<&str>) -> Self {
        let defaults = Self::default();
        Self {
            idle_seconds: idle
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|s| (1..=86400).contains(s))
                .unwrap_or(defaults.idle_seconds),
            lock_on_focus_loss: focus
                .and_then(|s| s.parse::<bool>().ok())
                .unwrap_or(defaults.lock_on_focus_loss),
        }
    }

    #[cfg(not(test))]
    pub fn from_env() -> Self {
        Self::from_values(
            std::env::var("AUREUM_IDLE_SECONDS").ok().as_deref(),
            std::env::var("AUREUM_LOCK_ON_FOCUS_LOSS").ok().as_deref(),
        )
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct SessionStatus {
    pub exists: bool,
    pub unlocked: bool,
    /// Why the vault last locked: `startup`, `manual`, `idle`, `session-lock`, ...
    pub reason: &'static str,
    pub idle_seconds: u64,
    pub sharing: crate::sharing::SharingStatus,
    /// The open vault is the made-up demo household, not the owner's own.
    pub demo: bool,
}

pub(crate) struct Session {
    id: u64,
    pub vault: Option<Vault>,
    generation: u64,
    pub(crate) simplefin_sync_id: u64,
    edits_preview_sequence: u64,
    previewed_edits: Option<PreviewedEdits>,
    // Revoke command access as soon as a lock arrives, even if close is
    // queued behind an upload or another checkout transition.
    pending_locks: usize,
    pub last_activity: Instant,
    pub reason: &'static str,
}

impl Session {
    pub(crate) fn active_vault(&mut self) -> CommandResult<&mut Vault> {
        if self.pending_locks != 0 {
            return Err(LOCKED.into());
        }
        self.last_activity = Instant::now();
        self.vault.as_mut().ok_or_else(|| LOCKED.to_owned())
    }

    pub(crate) fn open(&mut self, mut vault: Vault) {
        // Older builds could split one SimpleFIN account in two; fold them back.
        // A read-only copy refuses the write, which is fine.
        let _ = vault.merge_simplefin_duplicates();
        self.id += 1;
        self.vault = Some(vault);
        self.generation += 1;
        self.simplefin_sync_id = 0;
        self.previewed_edits = None;
        self.last_activity = Instant::now();
        if self.pending_locks == 0 {
            self.reason = "unlocked";
        }
    }

    pub(crate) fn take_vault(&mut self) -> Option<Vault> {
        self.previewed_edits = None;
        self.vault.take()
    }
}

#[derive(Clone)]
pub struct Worker {
    pinned_session: Option<u64>,
    pub(crate) dir: PathBuf,
    pub(crate) policy: SessionPolicy,
    /// Serialize opens, closes and file replacements, including shared checkouts.
    /// Lock order is transition, checkin, sharing, then session.
    pub(crate) vault_transition: Arc<Mutex<()>>,
    pub(crate) sharing: Arc<Mutex<crate::sharing::Sharing>>,
    pub(crate) session: Arc<Mutex<Session>>,
    pub(crate) checkin: Arc<Mutex<Option<std::thread::JoinHandle<()>>>>,
    #[cfg(test)]
    pub(crate) sharing_step: Arc<dyn Fn(&str) + Send + Sync>,
}

fn err(e: impl std::fmt::Display) -> String {
    let text = e.to_string();
    if text.contains("readonly database") {
        "This is a read-only copy, so changes can't be saved. Lock it and unlock normally once the other computer is done.".into()
    } else {
        text
    }
}

impl Worker {
    pub fn start(dir: PathBuf, policy: SessionPolicy) -> std::io::Result<Self> {
        Ok(Self {
            pinned_session: None,
            vault_transition: Arc::new(Mutex::new(())),
            sharing: Arc::new(Mutex::new(crate::sharing::Sharing::load(&dir))),
            checkin: Arc::new(Mutex::new(None)),
            #[cfg(test)]
            sharing_step: Arc::new(|_| {}),
            dir,
            policy,
            session: Arc::new(Mutex::new(Session {
                id: 0,
                vault: None,
                generation: 0,
                simplefin_sync_id: 0,
                edits_preview_sequence: 0,
                previewed_edits: None,
                pending_locks: 0,
                last_activity: Instant::now(),
                reason: "startup",
            })),
        })
    }

    pub(crate) fn guard(&self) -> CommandResult<MutexGuard<'_, Session>> {
        let session = self
            .session
            .lock()
            .map_err(|_| "The session is unavailable; restart Aureum.".to_owned())?;
        if self
            .pinned_session
            .is_some_and(|id| id != session.id || session.vault.is_none())
        {
            return Err("The vault session changed while the request was in progress.".into());
        }
        Ok(session)
    }

    /// Bind later vault accesses to this unlock without holding the mutex across HTTP.
    pub(crate) fn pin_session(&self) -> CommandResult<Self> {
        let mut session = self.guard()?;
        if session.vault.is_none() {
            return Err("The vault is locked.".into());
        }
        session.last_activity = Instant::now();
        Ok(Self {
            pinned_session: Some(session.id),
            ..self.clone()
        })
    }

    pub(crate) fn begin_transition(&self) -> CommandResult<MutexGuard<'_, ()>> {
        self.vault_transition
            .lock()
            .map_err(|_| "The session is unavailable; restart Aureum.".to_owned())
    }

    pub fn status(&self) -> CommandResult<SessionStatus> {
        let (unlocked, reason, demo) = {
            let session = self.guard()?;
            let unlocked = session.vault.is_some() && session.pending_locks == 0;
            let demo = unlocked
                && session
                    .vault
                    .as_ref()
                    .is_some_and(|v| v.is_demo().unwrap_or(false));
            (unlocked, session.reason, demo)
        };
        let mut status = self.session_status(unlocked, reason);
        status.demo = demo;
        Ok(status)
    }

    fn session_status(&self, unlocked: bool, reason: &'static str) -> SessionStatus {
        let sharing = self.sharing_status();
        SessionStatus {
            exists: sharing.folder.is_some() || Vault::exists(&self.dir),
            unlocked,
            reason,
            idle_seconds: self.policy.idle_seconds,
            sharing,
            demo: false,
        }
    }

    /// The demo vault's folder, beside the owner's vault and never inside it.
    pub(crate) fn demo_dir(&self) -> PathBuf {
        self.dir.with_file_name("aureum-demo")
    }

    /// Closes whatever vault is open and opens a freshly built demo
    /// household. Every opening starts the demo over, so this also resets it.
    pub fn open_demo(&self) -> CommandResult<SessionStatus> {
        self.lock("demo")?;
        let _transition = self.begin_transition()?;
        let mut slot = self.checkin_slot()?;
        self.join_checkin(&mut slot);
        if self.guard()?.vault.is_some() {
            return Err("Another vault opened while the demo was being prepared.".into());
        }
        let dir = self.demo_dir();
        if dir.exists() {
            std::fs::remove_dir_all(&dir)
                .map_err(|e| format!("The previous demo could not be cleared: {e}"))?;
        }
        let vault = Vault::create_demo(&dir).map_err(err)?;
        self.set_open(vault)
    }

    /// Runs `f` with the open vault and counts as activity.
    pub fn with<T>(
        &self,
        f: impl FnOnce(&mut Vault) -> aureum_vault::Result<T>,
    ) -> CommandResult<T> {
        self.with_result(|vault| f(vault).map_err(err))
    }

    /// Like [`Worker::with`] for closures that already produce a message.
    pub fn with_result<T>(
        &self,
        f: impl FnOnce(&mut Vault) -> CommandResult<T>,
    ) -> CommandResult<T> {
        f(self.guard()?.active_vault()?)
    }

    async fn simulate<S: Send + 'static, T: Send + 'static>(
        &self,
        read: impl FnOnce(&Vault) -> aureum_vault::Result<S> + Send,
        run: impl FnOnce(&S) -> CommandResult<T> + Send + 'static,
    ) -> CommandResult<T> {
        let (snapshot, generation) = {
            let mut session = self.guard()?;
            let vault = session.active_vault()?;
            (read(vault).map_err(err)?, session.generation)
        };
        let result = tokio::task::spawn_blocking(move || run(&snapshot)).await;
        let session = self.guard()?;
        if session.vault.is_none() || session.pending_locks != 0 || session.generation != generation
        {
            return Err("The vault session changed during the simulation.".into());
        }
        result.map_err(|_| "The retirement simulation could not finish.".to_owned())?
    }

    // Only locking may recover this guard. Commands must keep seeing the poison until restart.
    fn guard_for_lock(&self) -> MutexGuard<'_, Session> {
        self.session.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn close_with_session(
        &self,
        mut session: MutexGuard<'_, Session>,
        reason: &'static str,
    ) -> CommandResult<SessionStatus> {
        session.pending_locks += 1;
        if session.vault.is_some() || session.reason == "startup" {
            session.reason = reason;
        }
        let reason = session.reason;
        drop(session);
        #[cfg(test)]
        (self.sharing_step)("lock requested");
        let mut slot = self.checkin_slot()?;
        let closing = {
            let mut sharing = self.sharing()?;
            let mut session = self.guard_for_lock();
            session.pending_locks -= 1;
            session
                .take_vault()
                .map(|v| (v, std::mem::replace(&mut sharing.mode, Mode::Local)))
        };
        #[cfg(test)]
        (self.sharing_step)("vault removed");
        if let Some((vault, Mode::CheckedOut(holder))) = closing {
            self.checkin_closed(vault, holder, &mut slot)?;
        }
        Ok(self.session_status(false, reason))
    }

    pub fn lock(&self, reason: &'static str) -> CommandResult<SessionStatus> {
        // Use pending_locks + checkin_slot rather than vault_transition so lock
        // revokes command access immediately even while restore waits for check-in.
        self.close_with_session(self.guard_for_lock(), reason)
    }

    pub fn lock_and_notify<R: tauri::Runtime>(
        &self,
        app: &tauri::AppHandle<R>,
        reason: &'static str,
    ) -> CommandResult<SessionStatus> {
        let session = self.guard_for_lock();
        let was_unlocked = session.vault.is_some() && session.pending_locks == 0;
        let status = self.close_with_session(session, reason)?;
        if was_unlocked {
            app.emit("vault-locked", &status).map_err(err)?;
        }
        Ok(status)
    }

    pub fn window_inactive(&self) -> CommandResult<Option<SessionStatus>> {
        if self.policy.lock_on_focus_loss {
            let session = self.guard_for_lock();
            if session.vault.is_some() && session.pending_locks == 0 {
                return Ok(Some(self.close_with_session(session, "window-inactive")?));
            }
        }
        Ok(None)
    }

    /// Locks a poisoned session immediately, or a healthy one after the timeout. Returns the status
    /// only when this call locked it.
    pub fn expire_idle(&self) -> CommandResult<Option<SessionStatus>> {
        let session = self.guard_for_lock();
        if session.vault.is_some()
            && (self.session.is_poisoned()
                || (session.pending_locks == 0
                    && session.last_activity.elapsed()
                        >= Duration::from_secs(self.policy.idle_seconds)))
        {
            Ok(Some(self.close_with_session(session, "idle")?))
        } else {
            Ok(None)
        }
    }

    pub(crate) fn set_open(&self, vault: Vault) -> CommandResult<SessionStatus> {
        self.guard()?.open(vault);
        self.status()
    }

    pub fn create(&self, passphrase: &str) -> CommandResult<SessionStatus> {
        let _transition = self.begin_transition()?;
        let _slot = self.checkin_slot()?;
        if self.sharing()?.is_shared() {
            return Err(
                "This computer uses a shared vault; stop sharing first to create a new one.".into(),
            );
        }
        let mut vault = Vault::create(&self.dir, passphrase).map_err(err)?;
        let name = self.sharing()?.name();
        vault.meta_set("session_user", &name).map_err(err)?;
        self.set_open(vault)
    }

    /// Opens the vault and takes the automatic backup for this session.
    #[cfg(test)]
    pub fn unlock(&self, passphrase: &str) -> CommandResult<SessionStatus> {
        self.unlock_with(passphrase, None)
    }

    #[cfg(test)]
    pub fn unlock_with(
        &self,
        passphrase: &str,
        mode: Option<&str>,
    ) -> CommandResult<SessionStatus> {
        self.unlock_with_trim_cutoff(passphrase, mode, &[])
            .map_err(UnlockError::into_message)
    }

    /// `mode` is `read-only` or `take-over` for a shared vault someone else holds.
    pub fn unlock_with_trim_cutoff(
        &self,
        passphrase: &str,
        mode: Option<&str>,
        cutoffs: &[LegacyTrimCutoff],
    ) -> Result<SessionStatus, UnlockError> {
        let _transition = self.begin_transition()?;
        let mut slot = self.checkin_slot()?;
        if self.guard()?.vault.is_some() {
            return Ok(self.status()?);
        }
        self.join_checkin(&mut slot);
        if mode == Some("read-only") {
            return self.unlock_read_only(passphrase, cutoffs);
        }
        let local = LocalVault::lock(&self.dir)?;
        let mut sharing = self.sharing()?;
        sharing.reload_settings()?;
        let take_over = mode == Some("take-over");
        let stopped_sharing =
            self.finish_stop_sharing(&mut sharing, StopSharingAttempt::Resume { take_over })?;
        if sharing.is_shared() || (take_over && !stopped_sharing) {
            return self.unlock_shared(sharing, local, passphrase, take_over, cutoffs);
        }
        let name = sharing.name();
        drop(sharing);
        let mut vault = local.open_with_trim_cutoff(passphrase, cutoffs)?;
        vault.backup("automatic")?;
        vault.meta_set("session_user", &name)?;
        Ok(self.set_open(vault)?)
    }

    #[cfg(test)]
    pub fn restore(&self, id: &str, passphrase: &str) -> CommandResult<SessionStatus> {
        self.restore_with(id, passphrase, &[], |backup| backup.install())
            .map_err(UnlockError::into_message)
    }

    fn restore_with(
        &self,
        id: &str,
        passphrase: &str,
        cutoffs: &[LegacyTrimCutoff],
        install: impl FnOnce(PreparedRestore<'_>) -> aureum_vault::Result<Vault>,
    ) -> Result<SessionStatus, UnlockError> {
        let _transition = self.begin_transition()?;
        let _slot = self.finish_checkin()?;
        let backup = PreparedRestore::with_trim_cutoffs(&self.dir, id, passphrase, cutoffs)?;
        {
            let mut sharing = self.sharing()?;
            let mut session = self.guard()?;
            if session.pending_locks != 0 {
                return Err(LOCKED.to_owned().into());
            }
            sharing.prepare_replacement()?;
            // If replacement fails after close, stop renewing the checkout.
            // Its dirty flag stays on disk for recovery at the next unlock.
            let mode = std::mem::replace(&mut sharing.mode, Mode::Local);
            if let Some(v) = session.take_vault() {
                session.reason = "restore";
                v.close().map_err(err)?;
            }
            let vault = install(backup)?;
            sharing.mode = mode;
            sharing.force_push = sharing.is_shared();
            session.open(vault);
        }
        Ok(self.status()?)
    }

    pub fn change_passphrase(&self, current: &str, new_passphrase: &str) -> CommandResult<()> {
        let _transition = self.begin_transition()?;
        let _slot = self.finish_checkin()?;
        let mut sharing = self.sharing()?;
        let mut session = self.guard()?;
        let vault = session.active_vault()?;
        sharing.prepare_replacement()?;
        vault.verify_passphrase(current).map_err(err)?;
        match vault.change_passphrase(new_passphrase) {
            Ok(()) => {
                session.generation += 1;
                session.previewed_edits = None;
                #[cfg(test)]
                (self.sharing_step)("vault rekeyed");
                sharing.force_push = sharing.is_shared();
                Ok(())
            }
            Err(e) => {
                if matches!(e, aureum_vault::Error::InterruptedPassphraseChange(_)) {
                    drop(session.take_vault());
                    session.reason = "passphrase-change";
                    sharing.mode = Mode::Local;
                }
                Err(err(e))
            }
        }
    }
}

pub(crate) type State<'a> = tauri::State<'a, Worker>;

// Session

#[tauri::command]
pub async fn vault_status(worker: State<'_>) -> CommandResult<SessionStatus> {
    worker.refresh_sharing();
    worker.status()
}

#[tauri::command]
pub async fn create_vault(worker: State<'_>, passphrase: String) -> CommandResult<SessionStatus> {
    let passphrase = zeroize::Zeroizing::new(passphrase);
    worker.create(&passphrase)
}

#[tauri::command]
pub async fn unlock_vault(
    worker: State<'_>,
    passphrase: String,
    mode: Option<String>,
    trim_cutoffs: Option<Vec<LegacyTrimCutoff>>,
) -> Result<SessionStatus, UnlockError> {
    let passphrase = zeroize::Zeroizing::new(passphrase);
    worker.unlock_with_trim_cutoff(
        &passphrase,
        mode.as_deref(),
        trim_cutoffs.as_deref().unwrap_or_default(),
    )
}

#[tauri::command]
pub fn lock_vault<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    worker: State<'_>,
) -> CommandResult<SessionStatus> {
    worker.lock_and_notify(&app, "manual")
}

/// Keeps the session alive while the owner is reading without saving.
#[tauri::command]
pub fn touch_session(worker: State<'_>) -> CommandResult<()> {
    worker.with(|_| Ok(()))
}

#[tauri::command]
pub async fn backup_now(worker: State<'_>) -> CommandResult<aureum_vault::BackupInfo> {
    worker.with(|v| v.backup("manual"))
}

#[tauri::command]
pub fn list_backups(worker: State<'_>) -> CommandResult<Vec<aureum_vault::BackupInfo>> {
    worker.with(|v| v.backups())
}

#[tauri::command]
pub async fn restore_backup(
    worker: State<'_>,
    id: String,
    passphrase: String,
    trim_cutoffs: Option<Vec<LegacyTrimCutoff>>,
) -> Result<SessionStatus, UnlockError> {
    let passphrase = zeroize::Zeroizing::new(passphrase);
    worker.restore_with(
        &id,
        &passphrase,
        trim_cutoffs.as_deref().unwrap_or_default(),
        |backup| backup.install(),
    )
}

#[tauri::command]
pub async fn change_passphrase<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    worker: State<'_>,
    current: String,
    new_passphrase: String,
) -> CommandResult<()> {
    let current = zeroize::Zeroizing::new(current);
    let new_passphrase = zeroize::Zeroizing::new(new_passphrase);
    if let Err(e) = worker.change_passphrase(&current, &new_passphrase) {
        let status = worker.status()?;
        if !status.unlocked && status.reason == "passphrase-change" {
            app.emit("vault-locked", &status).map_err(err)?;
        }
        return Err(e);
    }
    Ok(())
}

// Accounts

#[tauri::command]
pub fn accounts(worker: State<'_>) -> CommandResult<Vec<aureum_vault::Account>> {
    worker.with(|v| v.accounts())
}

#[tauri::command]
pub fn add_account(worker: State<'_>, account: NewAccount) -> CommandResult<i64> {
    worker.with(|v| v.add_account(account))
}

#[tauri::command]
/// Updates account details, or imports a card the owner explicitly selected for this account.
pub fn update_account(
    worker: State<'_>,
    id: i64,
    update: AccountUpdate,
    ofx_card: Option<OfxCardImport>,
) -> CommandResult<Option<ImportPreview>> {
    if let Some(OfxCardImport { file, apply }) = ofx_card {
        if file.text.len() > aureum_vault::MAX_INPUT_BYTES {
            return Err("The OFX file is larger than 50 MB.".into());
        }
        let session = worker.pin_session()?;
        let batch = ingest::ofx::parse_ofx(&file.text, Some(&file.name)).map_err(err)?;
        return session.with(|v| {
            Ok(Some(ImportPreview {
                summary: v.import_ofx_card(&batch, id, apply)?,
                batch_coverage: ingest::coverage(&batch),
            }))
        });
    }
    worker.with(|v| v.update_account(id, update))?;
    Ok(None)
}

#[derive(Deserialize)]
pub struct OfxCardImport {
    file: ImportFile,
    apply: bool,
}

#[tauri::command]
pub fn delete_account(worker: State<'_>, id: i64) -> CommandResult<()> {
    worker.with(|v| v.delete_account(id))
}

#[tauri::command]
pub fn merge_accounts(worker: State<'_>, from: i64, into: i64) -> CommandResult<()> {
    worker.with(|v| {
        if let Some(conflict) = v
            .account_merge_review(from, into)?
            .conflicts
            .into_iter()
            .next()
        {
            return Err(aureum_vault::Error::Invalid(conflict));
        }
        v.merge_accounts(from, into)
    })
}

#[tauri::command]
pub fn merge_account_overlaps(
    worker: State<'_>,
    from: i64,
    into: i64,
) -> CommandResult<MergeReview> {
    worker.with(|v| v.account_merge_review(from, into))
}

#[tauri::command]
pub fn merge_accounts_reviewed(
    worker: State<'_>,
    from: i64,
    into: i64,
    generation: String,
    choices: Vec<MergeChoice>,
) -> CommandResult<()> {
    worker.with(|v| v.merge_accounts_with_review(from, into, &generation, &choices))
}

#[tauri::command]
pub fn balances(
    worker: State<'_>,
    account_id: i64,
) -> CommandResult<Vec<aureum_vault::BalancePoint>> {
    worker.with(|v| v.balances(account_id))
}

#[tauri::command]
pub fn set_balance(
    worker: State<'_>,
    account_id: i64,
    as_of: String,
    balance: Cents,
) -> CommandResult<()> {
    worker.with(|v| v.set_balance(account_id, &as_of, balance))
}

#[tauri::command]
pub fn delete_balance(worker: State<'_>, account_id: i64, as_of: String) -> CommandResult<()> {
    worker.with(|v| v.delete_balance(account_id, &as_of))
}

// Transactions, categories and rules

#[tauri::command]
pub fn transactions(
    worker: State<'_>,
    filter: TransactionFilter,
) -> CommandResult<aureum_vault::TransactionPage> {
    worker.with(|v| v.transactions(&filter))
}

#[tauri::command]
pub fn update_transaction(
    worker: State<'_>,
    id: i64,
    update: TransactionUpdate,
) -> CommandResult<()> {
    worker.with(|v| v.update_transaction(id, update))
}

#[tauri::command]
pub fn add_transaction(worker: State<'_>, transaction: NewTransaction) -> CommandResult<i64> {
    worker.with(|v| v.add_transaction(transaction))
}

#[tauri::command]
pub fn delete_transaction(worker: State<'_>, id: i64) -> CommandResult<()> {
    worker.with(|v| v.delete_transaction(id))
}

#[tauri::command]
pub fn set_splits(worker: State<'_>, id: i64, parts: Vec<SplitInput>) -> CommandResult<()> {
    worker.with(|v| v.set_splits(id, parts))
}

#[tauri::command]
pub fn categories(worker: State<'_>) -> CommandResult<Vec<aureum_vault::Category>> {
    worker.with(|v| v.categories())
}

#[tauri::command]
pub fn add_category(
    worker: State<'_>,
    name: String,
    parent_id: Option<i64>,
    kind: String,
) -> CommandResult<i64> {
    worker.with(|v| v.add_category(&name, parent_id, &kind))
}

#[tauri::command]
pub fn rename_category(worker: State<'_>, id: i64, name: String) -> CommandResult<()> {
    worker.with(|v| v.rename_category(id, &name))
}

#[tauri::command]
pub fn set_category_kind(worker: State<'_>, id: i64, kind: String) -> CommandResult<()> {
    worker.with(|v| v.set_category_kind(id, &kind))
}

#[tauri::command]
pub fn delete_category(worker: State<'_>, id: i64) -> CommandResult<()> {
    worker.with(|v| v.delete_category(id))
}

#[tauri::command]
pub fn rules(worker: State<'_>) -> CommandResult<Vec<Rule>> {
    worker.with(|v| v.rules())
}

#[tauri::command]
pub fn save_rule(worker: State<'_>, rule: Rule) -> CommandResult<i64> {
    worker.with(|v| v.save_rule(rule))
}

#[tauri::command]
pub fn delete_rule(worker: State<'_>, id: i64) -> CommandResult<()> {
    worker.with(|v| v.delete_rule(id))
}

#[tauri::command]
pub fn virtual_schedules(worker: State<'_>) -> CommandResult<Vec<VirtualScheduleRow>> {
    worker.with(|v| v.virtual_schedules())
}

#[tauri::command]
pub fn save_virtual_schedule(worker: State<'_>, schedule: VirtualSchedule) -> CommandResult<i64> {
    worker.with(|v| v.save_virtual_schedule(schedule))
}

#[tauri::command]
pub fn delete_virtual_schedule(worker: State<'_>, id: i64) -> CommandResult<()> {
    worker.with(|v| v.delete_virtual_schedule(id))
}

#[tauri::command]
pub fn big_ticket_funding(
    worker: State<'_>,
    amount: Cents,
) -> CommandResult<aureum_vault::Funding> {
    worker.with(|v| v.big_ticket_funding(amount))
}

#[tauri::command]
pub fn income_watch(worker: State<'_>) -> CommandResult<aureum_vault::IncomeWatch> {
    worker.with(|v| v.income_watch(&aureum_vault::today()))
}

#[tauri::command]
pub fn recurring_bills(
    worker: State<'_>,
    today: Option<String>,
) -> CommandResult<aureum_vault::RecurringBillsWatch> {
    let today = today.unwrap_or_else(aureum_vault::today);
    worker.with(|v| v.recurring_bills(&today))
}

#[tauri::command]
pub async fn preview_post_import_starter(
    worker: State<'_>,
) -> CommandResult<aureum_vault::StarterPreview> {
    worker.with(|v| v.preview_post_import_starter())
}

#[tauri::command]
pub async fn apply_post_import_starter(
    worker: State<'_>,
    selection: aureum_vault::StarterSelection,
) -> CommandResult<aureum_vault::StarterApplied> {
    worker.with(|v| v.apply_post_import_starter(&selection))
}

#[tauri::command]
pub fn cash_forecast(
    worker: State<'_>,
    today: Option<String>,
    days: Option<u32>,
    cushion_cents: Option<i64>,
) -> CommandResult<aureum_vault::CashForecast> {
    let today = today.unwrap_or_else(aureum_vault::today);
    worker.with(|v| v.cash_forecast(&today, days.unwrap_or(90), cushion_cents.unwrap_or(0)))
}

#[tauri::command]
pub fn money_flow(worker: State<'_>, month: String) -> CommandResult<aureum_vault::MoneyFlow> {
    worker.with(|v| v.money_flow(&month))
}

#[tauri::command]
pub fn outlook(worker: State<'_>, last_year: i32) -> CommandResult<aureum_vault::Outlook> {
    worker.with(|v| v.outlook(&aureum_vault::today(), last_year))
}

#[tauri::command]
pub fn what_changed(worker: State<'_>) -> CommandResult<aureum_vault::WhatChanged> {
    worker.with(|v| v.what_changed(&aureum_vault::today()))
}

#[tauri::command]
pub fn tax_packet(worker: State<'_>, year: i32) -> CommandResult<aureum_vault::TaxPacket> {
    worker.with(|v| v.tax_packet(year, &aureum_vault::today()))
}

#[tauri::command]
pub fn save_tax_packet_figures(
    worker: State<'_>,
    year: i32,
    figures: aureum_vault::PacketFigures,
) -> CommandResult<aureum_vault::TaxPacket> {
    worker.with(|v| {
        v.save_tax_packet_figures(year, &figures)?;
        v.tax_packet(year, &aureum_vault::today())
    })
}

#[tauri::command]
pub fn rmd_tracker(worker: State<'_>, year: i32) -> CommandResult<aureum_vault::RmdTracker> {
    worker.with(|v| v.rmd_tracker(year, &aureum_vault::today()))
}

#[tauri::command]
pub fn save_rmd_figures(
    worker: State<'_>,
    year: i32,
    account_id: i64,
    figures: aureum_vault::RmdFigures,
) -> CommandResult<aureum_vault::RmdTracker> {
    worker.with(|v| {
        v.save_rmd_figures(year, account_id, figures)?;
        v.rmd_tracker(year, &aureum_vault::today())
    })
}

#[tauri::command]
pub fn survivor_view(worker: State<'_>) -> CommandResult<aureum_vault::SurvivorView> {
    worker.with(|v| v.survivor_view(&aureum_vault::today()))
}

#[tauri::command]
pub fn household_summary(worker: State<'_>) -> CommandResult<aureum_vault::HouseholdSummary> {
    worker.with(|v| v.household_summary(&aureum_vault::today()))
}

#[tauri::command]
pub fn save_summary_notes(
    worker: State<'_>,
    notes: aureum_vault::SummaryNotes,
) -> CommandResult<aureum_vault::HouseholdSummary> {
    worker.with(|v| {
        v.save_summary_notes(notes)?;
        v.household_summary(&aureum_vault::today())
    })
}

#[tauri::command]
pub fn january_review(worker: State<'_>, year: i32) -> CommandResult<aureum_vault::JanuaryReview> {
    worker.with(|v| v.january_review(year, &aureum_vault::today()))
}

#[tauri::command]
pub fn save_review_targets(
    worker: State<'_>,
    year: i32,
    everyday_monthly: aureum_core::Cents,
    big_ticket_yearly: aureum_core::Cents,
) -> CommandResult<aureum_vault::JanuaryReview> {
    worker.with(|v| {
        let today = aureum_vault::today();
        v.save_review_targets(year, everyday_monthly, big_ticket_yearly, &today)?;
        v.january_review(year, &today)
    })
}

#[tauri::command]
pub fn mark_changes_seen(worker: State<'_>) -> CommandResult<()> {
    worker.with(|v| v.mark_changes_seen(&aureum_vault::today()))
}

#[tauri::command]
pub fn lumpy_bills(worker: State<'_>) -> CommandResult<Vec<aureum_vault::LumpyBill>> {
    worker.with(|v| v.lumpy_bills(&aureum_vault::today()))
}

#[tauri::command]
pub fn virtual_entries(
    worker: State<'_>,
    from: String,
    to: String,
    category_id: Option<i64>,
) -> CommandResult<Vec<VirtualEntry>> {
    worker.with(|v| v.virtual_entries(&from, &to, category_id))
}

#[tauri::command]
pub fn run_rules(worker: State<'_>, apply: bool) -> CommandResult<aureum_vault::RuleRun> {
    worker.with(|v| v.run_rules(apply))
}

// Review queue

#[tauri::command]
pub fn review_queue(worker: State<'_>) -> CommandResult<aureum_vault::ReviewQueue> {
    worker.with(|v| v.review_queue())
}

#[tauri::command]
pub fn categorize_group(
    worker: State<'_>,
    field: String,
    key: String,
    ids: Vec<i64>,
    category_id: i64,
    always: bool,
) -> CommandResult<usize> {
    worker.with(|v| v.categorize_group(&field, &key, &ids, category_id, always))
}

#[tauri::command]
pub fn add_starter_rules(worker: State<'_>) -> CommandResult<usize> {
    worker.with(|v| v.add_starter_rules())
}

#[tauri::command]
pub fn import_amazon_orders(
    worker: State<'_>,
    text: String,
    apply: bool,
) -> CommandResult<aureum_vault::AmazonImport> {
    if text.len() > aureum_vault::MAX_INPUT_BYTES {
        return Err("The Amazon order file is larger than 50 MB.".into());
    }
    worker.with(|v| v.import_amazon_orders(&text, apply))
}

#[tauri::command]
pub fn apply_merchant_list(worker: State<'_>) -> CommandResult<usize> {
    worker.with(|v| v.apply_merchant_list())
}

#[tauri::command]
pub fn match_transfers(
    worker: State<'_>,
    apply: bool,
) -> CommandResult<Vec<aureum_vault::TransferMatch>> {
    worker.with(|v| v.match_transfers(apply))
}

/// Writes the uncategorized merchant names (no amounts or accounts) to the
/// Downloads folder for drafting rules, and returns the file's path.
#[tauri::command]
pub fn save_merchant_names<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    worker: State<'_>,
) -> CommandResult<String> {
    use tauri::Manager;
    let names = worker.with(|v| v.merchant_names())?;
    let dir = app
        .path()
        .download_dir()
        .map_err(|e| format!("Could not find the Downloads folder: {e}"))?;
    let path = dir.join("aureum-merchant-names.json");
    let text = serde_json::to_string_pretty(&names).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("Could not save the merchant list: {e}"))?;
    Ok(path.display().to_string())
}

/// Writes a read-only copy of what the owner sees (accounts, balances,
/// imports, coverage, monthly cash flow, category totals and the review
/// queue) to the Downloads folder, so Claude can check it without
/// screenshots. Returns the file's path.
#[tauri::command]
pub fn save_review_copy<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    worker: State<'_>,
    from_month: String,
    to_month: String,
) -> CommandResult<String> {
    use tauri::Manager;
    let copy = worker.with(|v| {
        let to_date = aureum_vault::month_end(&to_month);
        let mut review = serde_json::to_value(v.review_queue()?).unwrap_or_default();
        if let Some(groups) = review.get_mut("groups").and_then(|g| g.as_array_mut()) {
            groups.truncate(40);
        }
        Ok(serde_json::json!({
            "saved_at": aureum_vault::now_utc(),
            "months": [from_month, to_month],
            "accounts": v.accounts()?,
            "imports": v.imports()?.into_iter().take(15).collect::<Vec<_>>(),
            "coverage": v.coverage()?,
            "net_worth": v.net_worth(&from_month, &to_month)?,
            "cash_flow": v.cash_flow(&from_month, &to_month)?,
            "category_totals": v.category_totals(&format!("{from_month}-01"), &to_date)?,
            "review": review,
        }))
    })?;
    let dir = app
        .path()
        .download_dir()
        .map_err(|e| format!("Could not find the Downloads folder: {e}"))?;
    let path = dir.join("aureum-review-copy.json");
    let text = serde_json::to_string_pretty(&copy).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("Could not save the copy: {e}"))?;
    Ok(path.display().to_string())
}

/// Writes the transactions matching the owner's current filter (up to
/// 5,000) to the Downloads folder, so Claude can read them without
/// screenshots. Returns the file's path.
#[tauri::command]
pub fn save_transactions_copy<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    worker: State<'_>,
    filter: aureum_vault::TransactionFilter,
) -> CommandResult<String> {
    use tauri::Manager;
    let filter = aureum_vault::TransactionFilter {
        limit: Some(5000),
        offset: None,
        ..filter
    };
    let page = worker.with(|v| v.transactions(&filter))?;
    let rows: Vec<serde_json::Value> = page
        .rows
        .iter()
        .map(|r| {
            serde_json::json!({
                "id": r.id,
                "date": r.date,
                "account": r.account_name,
                "amount": r.amount,
                "description": r.description,
                "merchant": r.merchant,
                "category": r.category,
                "categorized_by": r.category_by,
                "note": r.note,
                "splits": r.splits,
                "budget_date": r.budget_date,
                "income_stream": r.income_stream,
            })
        })
        .collect();
    let copy = serde_json::json!({
        "saved_at": aureum_vault::now_utc(),
        "filter": serde_json::to_value(&filter).unwrap_or_default(),
        "count": rows.len(),
        "rows": rows,
    });
    let dir = app
        .path()
        .download_dir()
        .map_err(|e| format!("Could not find the Downloads folder: {e}"))?;
    let path = dir.join("aureum-transactions-copy.json");
    let text = serde_json::to_string_pretty(&copy).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("Could not save the copy: {e}"))?;
    Ok(path.display().to_string())
}

const EDITS_FILE: &str = "aureum-edits-from-claude.json";

/// Reads the edits Claude saved to the Downloads folder.
fn claude_edits(dir: &Path) -> CommandResult<ClaudeEdits> {
    let text = std::fs::read_to_string(dir.join(EDITS_FILE))
        .map_err(|_| format!("There is no {EDITS_FILE} in your Downloads folder."))?;
    serde_json::from_str(&text)
        .map_err(|e| format!("{EDITS_FILE} is not in the expected shape ({e})."))
}

#[derive(Debug, Serialize)]
pub struct TrimPreview {
    #[serde(flatten)]
    counts: HistoryTrim,
    preview: String,
}

struct PreviewedEdits {
    id: String,
    generation: u64,
    changes: u64,
    by: EditsBy,
    edits: ClaudeEdits,
}

#[derive(Debug, Serialize)]
pub struct ClaudeEditsPreview {
    preview_id: String,
    #[serde(flatten)]
    edits: EditsPreview,
}

impl Session {
    pub(crate) fn preview_edits(
        &mut self,
        edits: ClaudeEdits,
        by: EditsBy,
    ) -> CommandResult<(String, EditsPreview)> {
        let vault = self.active_vault()?;
        let preview = vault.preview_edits_by(&edits, by).map_err(err)?;
        let changes = vault.changes();
        self.edits_preview_sequence += 1;
        let id = format!("{}:{}", self.generation, self.edits_preview_sequence);
        self.previewed_edits = Some(PreviewedEdits {
            id: id.clone(),
            generation: self.generation,
            changes,
            by,
            edits,
        });
        Ok((id, preview))
    }
}

impl Worker {
    fn preview_claude_edits(
        &self,
        read: impl FnOnce() -> CommandResult<ClaudeEdits>,
    ) -> CommandResult<ClaudeEditsPreview> {
        let pinned = self.pin_session()?;
        let proposed = read()?;
        let (preview_id, edits) = pinned.guard()?.preview_edits(proposed, EditsBy::Claude)?;
        Ok(ClaudeEditsPreview { preview_id, edits })
    }

    fn apply_claude_edits(&self, preview_id: &str) -> CommandResult<EditsPreview> {
        self.apply_reviewed_edits(preview_id, EditsBy::Claude)
    }

    pub(crate) fn apply_reviewed_edits(
        &self,
        preview_id: &str,
        by: EditsBy,
    ) -> CommandResult<EditsPreview> {
        let mut session = self.guard()?;
        let changes = session.active_vault()?.changes();
        if !session
            .previewed_edits
            .as_ref()
            .is_some_and(|preview| preview.id == preview_id && preview.by == by)
        {
            return Err(match by {
                EditsBy::Claude => "Load and preview the edits before applying them.",
                EditsBy::Guide => "Ask the guide for a fresh preview before applying the edits.",
            }
            .into());
        }
        let edits = session
            .previewed_edits
            .take()
            .expect("the preview id matched");
        if edits.generation != session.generation || edits.changes != changes {
            return Err(match by {
                EditsBy::Claude => "The vault changed after this preview. Load and preview the edits again.",
                EditsBy::Guide => "The vault changed after this preview. Ask the guide to preview the edits again.",
            }.into());
        }
        session
            .active_vault()?
            .apply_edits_by(&edits.edits, by)
            .map_err(err)
    }

    fn trim_history(
        &self,
        before: &str,
        apply: bool,
        reviewed: Option<&str>,
    ) -> CommandResult<TrimPreview> {
        let mut session = self.guard()?;
        let generation = session.generation;
        let vault = session.active_vault()?;
        let preview = format!("{generation}:{}:{before}", vault.changes());
        if apply && reviewed != Some(preview.as_str()) {
            return Err(
                "History may have changed. Check what will be removed again before continuing."
                    .into(),
            );
        }
        let counts = vault.trim_history(before, apply).map_err(err)?;
        Ok(TrimPreview { counts, preview })
    }
}

/// Shows what Claude's edits file would change, without changing anything.
#[tauri::command]
pub fn preview_claude_edits<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    worker: State<'_>,
) -> CommandResult<ClaudeEditsPreview> {
    use tauri::Manager;
    worker.preview_claude_edits(|| {
        let dir = app
            .path()
            .download_dir()
            .map_err(|e| format!("Could not find the Downloads folder: {e}"))?;
        claude_edits(&dir)
    })
}

/// Makes every previewed edit, or none.
#[tauri::command]
pub fn apply_claude_edits(worker: State<'_>, preview_id: String) -> CommandResult<EditsPreview> {
    worker.apply_claude_edits(&preview_id)
}

/// Reads a drafted rules file: a JSON list of
/// `{field, pattern, category, merchant}`.
fn rule_suggestions(text: &str) -> CommandResult<Vec<RuleSuggestion>> {
    serde_json::from_str(text)
        .map_err(|e| format!("That file is not a list of suggested rules ({e})."))
}

#[tauri::command]
pub fn check_rule_suggestions(
    worker: State<'_>,
    text: String,
) -> CommandResult<Vec<aureum_vault::CheckedSuggestion>> {
    let suggestions = rule_suggestions(&text)?;
    worker.with(|v| v.check_rule_suggestions(suggestions))
}

#[tauri::command]
pub fn apply_empower_hints(
    worker: State<'_>,
    text: String,
) -> CommandResult<aureum_vault::EmpowerHints> {
    worker.with(|v| v.apply_empower_hints(&text))
}

#[tauri::command]
pub fn empower_history_plan(
    worker: State<'_>,
    text: String,
) -> CommandResult<Vec<aureum_vault::EmpowerAccountPlan>> {
    worker.with(|v| v.empower_history_plan(&text))
}

#[tauri::command]
pub fn import_empower_history(
    worker: State<'_>,
    text: String,
    choices: Vec<aureum_vault::EmpowerChoice>,
) -> CommandResult<aureum_vault::ImportSummary> {
    worker.with(|v| v.import_empower_history(&text, &choices))
}

#[tauri::command]
pub fn trim_history(
    worker: State<'_>,
    before: String,
    apply: bool,
    preview: Option<String>,
) -> CommandResult<TrimPreview> {
    worker.trim_history(&before, apply, preview.as_deref())
}

#[tauri::command]
pub fn import_balance_history(
    worker: State<'_>,
    text: String,
) -> CommandResult<aureum_vault::BalanceHistory> {
    worker.with(|v| v.import_balance_history(&text))
}

#[tauri::command]
pub fn add_rule_suggestions(
    worker: State<'_>,
    suggestions: Vec<RuleSuggestion>,
) -> CommandResult<usize> {
    worker.with(|v| v.add_rule_suggestions(suggestions))
}

// Budgets and reports

#[tauri::command]
pub fn budget_report(
    worker: State<'_>,
    month: String,
) -> CommandResult<aureum_vault::BudgetReport> {
    worker.with(|v| v.budget_report(&month))
}

#[tauri::command]
pub fn set_budget(
    worker: State<'_>,
    category_id: i64,
    month: String,
    amount: Cents,
    rollover: bool,
) -> CommandResult<()> {
    worker.with(|v| v.set_budget(category_id, &month, amount, rollover))
}

#[tauri::command]
pub fn delete_budget(worker: State<'_>, category_id: i64, month: String) -> CommandResult<()> {
    worker.with(|v| v.delete_budget(category_id, &month))
}

#[tauri::command]
pub fn copy_budgets(worker: State<'_>, from: String, to: String) -> CommandResult<usize> {
    worker.with(|v| v.copy_budgets(&from, &to))
}

#[tauri::command]
pub fn budgets_from_average(worker: State<'_>, month: String) -> CommandResult<usize> {
    worker.with(|v| v.budgets_from_average(&month))
}

#[tauri::command]
pub fn cash_flow(
    worker: State<'_>,
    from: String,
    to: String,
) -> CommandResult<Vec<aureum_vault::CashFlowMonth>> {
    worker.with(|v| v.cash_flow(&from, &to))
}

#[tauri::command]
pub fn category_totals(
    worker: State<'_>,
    from: String,
    to: String,
) -> CommandResult<Vec<aureum_vault::CategoryTotal>> {
    worker.with(|v| v.category_totals(&from, &to))
}

#[tauri::command]
pub fn net_worth(
    worker: State<'_>,
    from: String,
    to: String,
) -> CommandResult<Vec<aureum_vault::NetWorthPoint>> {
    worker.with(|v| v.net_worth(&from, &to))
}

// Investments

#[tauri::command]
pub fn investments(worker: State<'_>) -> CommandResult<aureum_vault::InvestmentReport> {
    worker.with(|v| v.investment_report())
}

#[tauri::command]
pub fn set_holdings(
    worker: State<'_>,
    account_id: i64,
    as_of: String,
    rows: Vec<HoldingInput>,
) -> CommandResult<()> {
    worker.with(|v| v.set_holdings(account_id, &as_of, rows))
}

#[tauri::command]
pub fn allocation(worker: State<'_>) -> CommandResult<aureum_vault::AllocationReport> {
    worker.with(|v| v.allocation())
}

#[tauri::command]
pub fn allocation_policy(worker: State<'_>) -> CommandResult<aureum_core::allocation::Policy> {
    worker.with(|v| v.allocation_policy())
}

#[tauri::command]
pub fn set_allocation_policy(
    worker: State<'_>,
    policy: aureum_core::allocation::Policy,
) -> CommandResult<()> {
    worker.with(|v| v.set_allocation_policy(&policy))
}

#[tauri::command]
pub fn mix_target(worker: State<'_>) -> CommandResult<Option<aureum_vault::MixTarget>> {
    worker.with(|v| v.mix_target())
}

#[tauri::command]
pub fn set_mix_target(worker: State<'_>, target: aureum_vault::MixTarget) -> CommandResult<()> {
    worker.with(|v| v.set_mix_target(&target))
}

#[tauri::command]
pub fn performance(worker: State<'_>) -> CommandResult<aureum_vault::PerformanceReport> {
    worker.with(|v| v.performance())
}

#[tauri::command]
pub fn confirm_legacy_return_history(
    worker: State<'_>,
    first_retained: Option<String>,
) -> CommandResult<()> {
    worker.with(|v| v.confirm_legacy_return_history(first_retained.as_deref()))
}

#[tauri::command]
pub fn set_cost_basis(
    worker: State<'_>,
    account_id: i64,
    symbol: String,
    quantity: String,
    cost_basis: aureum_core::Cents,
) -> CommandResult<()> {
    worker.with(|v| v.set_cost_basis(account_id, &symbol, &quantity, cost_basis))
}

#[tauri::command]
pub fn cost_basis_preview(
    worker: State<'_>,
    text: String,
) -> CommandResult<aureum_vault::BasisPreview> {
    worker.with(|v| v.cost_basis_preview(&text))
}

#[tauri::command]
pub fn save_cost_basis(
    worker: State<'_>,
    text: String,
    as_of: String,
    links: Vec<aureum_vault::BasisLink>,
) -> CommandResult<usize> {
    worker.with(|v| v.save_cost_basis(&text, &as_of, &links))
}

// Planning and taxes

#[tauri::command]
pub fn profile(worker: State<'_>) -> CommandResult<aureum_vault::ProfileStatus> {
    worker.with(|v| v.profile())
}

#[tauri::command]
pub fn save_profile(worker: State<'_>, profile: aureum_vault::Profile) -> CommandResult<()> {
    worker.with(|v| v.save_profile(&profile))
}

#[tauri::command]
pub fn finish_setup(
    worker: State<'_>,
    profile: aureum_vault::Profile,
    state: Option<String>,
    state_tax_override_bps: Option<u32>,
    monthly_spending_floor: Option<Cents>,
) -> CommandResult<aureum_vault::ProfileStatus> {
    worker.with(|v| {
        v.finish_setup(
            &profile,
            state,
            state_tax_override_bps,
            monthly_spending_floor,
        )
    })
}

/// Opens the demo household, starting it over.
#[tauri::command]
pub async fn open_demo(worker: State<'_>) -> CommandResult<SessionStatus> {
    worker.open_demo()
}

#[tauri::command]
pub fn household(worker: State<'_>) -> CommandResult<aureum_vault::Household> {
    worker.with(|v| v.household())
}

#[tauri::command]
pub fn save_household(worker: State<'_>, household: aureum_vault::Household) -> CommandResult<()> {
    worker.with(|v| v.save_household(&household))
}

#[tauri::command]
pub fn retirement_plans(worker: State<'_>) -> CommandResult<Vec<aureum_vault::PlanRecord>> {
    worker.with(|v| v.retirement_plans())
}

#[tauri::command]
pub fn retirement_template(worker: State<'_>) -> CommandResult<aureum_vault::PlanTemplate> {
    worker.with(|v| v.retirement_draft())
}

#[tauri::command]
pub fn save_retirement_plan(
    worker: State<'_>,
    id: i64,
    plan: aureum_core::retirement::Plan,
) -> CommandResult<i64> {
    worker.with(|v| v.save_retirement_plan(id, &plan))
}

#[tauri::command]
pub fn delete_retirement_plan(worker: State<'_>, id: i64) -> CommandResult<()> {
    worker.with(|v| v.delete_retirement_plan(id))
}

#[tauri::command]
pub async fn retirement_projection(
    worker: State<'_>,
    plan: aureum_core::retirement::Plan,
) -> CommandResult<aureum_core::retirement::Projection> {
    worker.with(|v| v.retirement_projection(&plan))
}

#[tauri::command]
pub async fn decumulation_cockpit(
    worker: State<'_>,
    mut plan: retirement::Plan,
    upcoming_year: i32,
    overrides: Option<cockpit::WhatIf>,
) -> CommandResult<cockpit::Cockpit> {
    worker
        .simulate(retirement_snapshot, move |(balances, household)| {
            plan.state_tax_override_bps = household.state_tax_override_bps;
            cockpit::project(&plan, balances, upcoming_year, overrides)
        })
        .await
}

#[tauri::command]
pub async fn roth_ladder_preview(
    worker: State<'_>,
    mut plan: retirement::Plan,
    upcoming_year: i32,
    request: Option<cockpit::RothLadderRequest>,
) -> CommandResult<cockpit::RothLadderReport> {
    worker
        .simulate(retirement_snapshot, move |(balances, household)| {
            plan.state_tax_override_bps = household.state_tax_override_bps;
            cockpit::roth_ladder(&plan, balances, upcoming_year, request)
        })
        .await
}

#[tauri::command]
pub async fn stress_test_preview(
    worker: State<'_>,
    mut plan: retirement::Plan,
    upcoming_year: i32,
    request: cockpit::StressRequest,
) -> CommandResult<cockpit::StressTestReport> {
    worker
        .simulate(retirement_snapshot, move |(balances, household)| {
            plan.state_tax_override_bps = household.state_tax_override_bps;
            cockpit::stress_test(&plan, balances, upcoming_year, request)
        })
        .await
}

#[tauri::command]
pub async fn healthcare_preview(
    worker: State<'_>,
    mut plan: retirement::Plan,
    upcoming_year: i32,
    request: cockpit::HealthcareRequest,
) -> CommandResult<cockpit::HealthcareReport> {
    worker
        .simulate(retirement_snapshot, move |(balances, household)| {
            plan.state_tax_override_bps = household.state_tax_override_bps;
            cockpit::healthcare_preview(&plan, balances, upcoming_year, request)
        })
        .await
}

#[tauri::command]
pub async fn drawdown_strategy_preview(
    worker: State<'_>,
    mut plan: retirement::Plan,
    upcoming_year: i32,
    request: cockpit::DrawdownStrategyRequest,
) -> CommandResult<cockpit::DrawdownStrategyReport> {
    worker
        .simulate(retirement_snapshot, move |(balances, household)| {
            plan.state_tax_override_bps = household.state_tax_override_bps;
            cockpit::drawdown_strategy(&plan, balances, upcoming_year, request)
        })
        .await
}

#[tauri::command]
pub async fn rebalance_refill_preview(
    worker: State<'_>,
    mut plan: retirement::Plan,
    upcoming_year: i32,
    request: cockpit::RebalanceRefillRequest,
) -> CommandResult<cockpit::RebalanceRefillReport> {
    request.validate()?;
    worker
        .simulate(
            |vault| Ok((vault.household()?, vault.rebalance_snapshot()?)),
            move |(household, portfolio)| {
                plan.state_tax_override_bps = household.state_tax_override_bps;
                cockpit::rebalance_refill(&plan, portfolio, upcoming_year, request)
            },
        )
        .await
}

#[tauri::command]
pub async fn giving_capgains_preview(
    worker: State<'_>,
    mut plan: retirement::Plan,
    upcoming_year: i32,
    request: cockpit::GivingCapGainsRequest,
) -> CommandResult<cockpit::GivingCapGainsReport> {
    request.validate()?;
    worker
        .simulate(retirement_snapshot, move |(balances, household)| {
            plan.state_tax_override_bps = household.state_tax_override_bps;
            cockpit::giving_capgains(&plan, balances, upcoming_year, request)
        })
        .await
}

#[tauri::command]
pub async fn harvest_planner_preview(
    worker: State<'_>,
    request: cockpit::HarvestPlannerRequest,
) -> CommandResult<cockpit::HarvestPlannerReport> {
    request.validate()?;
    worker
        .simulate(
            |vault| vault.harvest_snapshot(&aureum_vault::today()),
            move |snapshot| cockpit::harvest_planner(snapshot, request),
        )
        .await
}

#[tauri::command]
pub async fn legacy_heir_preview(
    worker: State<'_>,
    plan: retirement::Plan,
    upcoming_year: i32,
    request: cockpit::LegacyHeirRequest,
) -> CommandResult<cockpit::LegacyHeirReport> {
    worker
        .simulate(Vault::latest_balances, move |balances| {
            cockpit::legacy_heir(&plan, balances, upcoming_year, request)
        })
        .await
}

fn rmd_schedule_balances(
    vault: &Vault,
    plan: &retirement::Plan,
    today: &str,
    year: i32,
) -> aureum_vault::Result<BTreeMap<i64, Cents>> {
    let prior_year_end = format!("{}-12-31", year - 1);
    let kind = ingest::AccountKind::Retirement;
    plan.accounts
        .iter()
        .filter(|account| account.bucket == retirement::Bucket::Traditional)
        .map(|account| {
            let id = account.account_id;
            let balance = match vault.balance_on(id, kind, &prior_year_end)? {
                Some(balance) => balance,
                None => vault.balance_on(id, kind, today)?.unwrap_or_default(),
            };
            Ok((id, balance))
        })
        .collect()
}

#[tauri::command]
pub async fn rmd_schedule_preview(
    worker: State<'_>,
    plan: retirement::Plan,
    request: cockpit::RmdScheduleRequest,
) -> CommandResult<cockpit::RmdScheduleReport> {
    request.validate()?;
    worker
        .simulate(
            move |vault| {
                let today = aureum_vault::today();
                let year = today[..4]
                    .parse()
                    .expect("today starts with the calendar year");
                let balances = rmd_schedule_balances(vault, &plan, &today, year)?;
                Ok((plan, year, balances))
            },
            move |(plan, year, balances)| cockpit::rmd_schedule(plan, balances, *year, request),
        )
        .await
}

fn claiming_birth_months(
    plan: &retirement::Plan,
    household: &aureum_vault::Household,
) -> BTreeMap<String, u32> {
    plan.people
        .iter()
        .filter_map(|person| {
            let member = household
                .people
                .iter()
                .find(|member| member.id == person.id)?;
            let mut date = member.birth_date.as_deref()?.split('-');
            let year = date.next()?.parse::<i32>().ok()?;
            let month = date.next()?.parse::<u32>().ok()?;
            (year == person.birth_year).then(|| (person.id.clone(), month))
        })
        .collect()
}

#[tauri::command]
pub async fn ss_claiming_preview(
    worker: State<'_>,
    mut plan: retirement::Plan,
    request: Option<cockpit::ClaimingRequest>,
) -> CommandResult<cockpit::SocialSecurityClaimingReport> {
    worker
        .simulate(retirement_snapshot, move |(balances, household)| {
            plan.state_tax_override_bps = household.state_tax_override_bps;
            cockpit::ss_claiming(
                &plan,
                balances,
                &claiming_birth_months(&plan, household),
                request,
            )
        })
        .await
}

#[tauri::command]
pub async fn survivor_penalty_preview(
    worker: State<'_>,
    mut plan: retirement::Plan,
    upcoming_year: i32,
    request: cockpit::SurvivorPenaltyRequest,
) -> CommandResult<cockpit::SurvivorPenaltyReport> {
    request.validate()?;
    worker
        .simulate(retirement_snapshot, move |(balances, household)| {
            plan.state_tax_override_bps = household.state_tax_override_bps;
            cockpit::survivor_penalty(&plan, balances, upcoming_year, request)
        })
        .await
}

#[tauri::command]
pub async fn cash_flow_calendar_preview(
    worker: State<'_>,
    mut plan: retirement::Plan,
    upcoming_year: i32,
    request: cockpit::CashFlowCalendarRequest,
) -> CommandResult<cockpit::CashFlowCalendarReport> {
    request.validate()?;
    worker
        .simulate(retirement_snapshot, move |(balances, household)| {
            plan.state_tax_override_bps = household.state_tax_override_bps;
            cockpit::cash_flow_calendar(&plan, balances, upcoming_year, request)
        })
        .await
}

#[tauri::command]
pub async fn checkin_packet_preview(
    worker: State<'_>,
    mut plan: retirement::Plan,
    upcoming_year: i32,
    request: Option<cockpit::CheckInRequest>,
) -> CommandResult<cockpit::CheckInPacket> {
    let request = request.unwrap_or_default();
    let include_rebalance = request.rebalance.is_some();
    if let Some(harvest) = request.harvest {
        harvest.validate()?;
    }
    let include_harvest = request.harvest.is_some();
    if let Some(rmd) = request.rmd_schedule {
        rmd.validate()?;
    }
    let include_rmd = request.rmd_schedule.is_some();
    worker
        .simulate(
            move |vault| {
                let today = aureum_vault::today();
                let (balances, household) = retirement_snapshot(vault)?;
                plan.state_tax_override_bps = household.state_tax_override_bps;
                let birth_months = claiming_birth_months(&plan, &household);
                let rmd_balances = include_rmd
                    .then(|| {
                        let year = today[..4]
                            .parse()
                            .expect("today starts with the calendar year");
                        rmd_schedule_balances(vault, &plan, &today, year)
                    })
                    .transpose()?;
                Ok((
                    plan,
                    balances,
                    birth_months,
                    include_rebalance
                        .then(|| vault.rebalance_snapshot())
                        .transpose()?,
                    include_harvest
                        .then(|| vault.harvest_snapshot(&today))
                        .transpose()?,
                    rmd_balances,
                    today,
                ))
            },
            move |(plan, balances, birth_months, portfolio, harvest, rmd_balances, today)| {
                cockpit::checkin_packet(
                    plan,
                    balances,
                    birth_months,
                    upcoming_year,
                    today,
                    request,
                    cockpit::CheckInSnapshots {
                        rebalance: portfolio.as_ref(),
                        harvest: harvest.as_ref(),
                        rmd_balances: rmd_balances.as_ref(),
                    },
                )
            },
        )
        .await
}

#[tauri::command]
pub async fn checkin_snapshot_diff_preview(
    worker: State<'_>,
    mut plan: retirement::Plan,
    upcoming_year: i32,
    prior_json: String,
    request: Option<cockpit::CheckInRequest>,
) -> CommandResult<cockpit::CheckInSnapshotDiff> {
    if prior_json.len() > 64 * 1024 {
        return Err("Choose a check-in snapshot of 64 KiB or less.".into());
    }
    let prior = serde_json::from_str::<cockpit::CheckInSnapshot>(&prior_json)
        .map_err(|_| "Use valid Check-In Snapshot JSON exported by Aureum.")?;
    prior.validate()?;

    let overrides = request.and_then(|request| request.overrides);
    let today = aureum_vault::today();
    worker
        .simulate(retirement_snapshot, move |(balances, household)| {
            plan.state_tax_override_bps = household.state_tax_override_bps;
            let current =
                cockpit::checkin_snapshot(&plan, balances, upcoming_year, &today, overrides)?;
            cockpit::checkin_snapshot_diff(prior, current)
        })
        .await
}

#[tauri::command]
pub fn apply_decumulation_cockpit(
    worker: State<'_>,
    id: i64,
    plan: retirement::Plan,
    upcoming_year: i32,
    overrides: cockpit::WhatIf,
) -> CommandResult<retirement::Plan> {
    worker.with(|v| v.apply_decumulation_cockpit(id, &plan, upcoming_year, overrides))
}

#[tauri::command]
pub async fn retirement_monte_carlo(
    worker: State<'_>,
    mut plan: aureum_core::retirement::Plan,
    seed: u64,
) -> CommandResult<aureum_core::retirement::MonteCarlo> {
    worker
        .simulate(retirement_snapshot, move |(balances, household)| {
            plan.state_tax_override_bps = household.state_tax_override_bps;
            retirement::monte_carlo(&plan, balances, seed)
        })
        .await
}

#[tauri::command]
pub fn tax_facts(worker: State<'_>) -> CommandResult<Option<serde_json::Value>> {
    worker.with(|v| v.tax_facts())
}

#[tauri::command]
pub fn save_tax_facts(worker: State<'_>, facts: serde_json::Value) -> CommandResult<()> {
    worker.with(|v| v.save_tax_facts(&facts))
}

#[tauri::command]
pub fn tax_projection(
    worker: State<'_>,
    facts: serde_json::Value,
) -> CommandResult<aureum_core::tax_projection::Projection> {
    worker.with(|v| v.tax_projection(&facts))
}

#[tauri::command]
pub fn tax_year(worker: State<'_>) -> CommandResult<aureum_vault::TaxYear> {
    worker.with(|v| v.tax_year())
}

#[tauri::command]
pub fn save_tax_year_settings(
    worker: State<'_>,
    settings: aureum_vault::TaxYearSettings,
) -> CommandResult<aureum_vault::TaxYear> {
    worker.with(|v| {
        v.save_tax_year_settings(&settings)?;
        v.tax_year()
    })
}

#[tauri::command]
pub fn set_category_tier(
    worker: State<'_>,
    category_id: i64,
    tier: Option<String>,
) -> CommandResult<()> {
    worker.with(|v| v.set_category_tier(category_id, tier.as_deref()))
}

#[tauri::command]
pub fn set_transaction_big_ticket(
    worker: State<'_>,
    transaction_id: i64,
    big_ticket: Option<bool>,
) -> CommandResult<()> {
    worker.with(|v| v.set_transaction_big_ticket(transaction_id, big_ticket))
}

#[tauri::command]
pub fn set_category_recurring(
    worker: State<'_>,
    category_id: i64,
    recurring: Option<bool>,
) -> CommandResult<()> {
    worker.with(|v| v.set_category_recurring(category_id, recurring))
}

#[tauri::command]
pub fn two_budgets(worker: State<'_>, year: i32) -> CommandResult<aureum_vault::TwoBudgets> {
    worker.with(|v| v.two_budgets(year, &aureum_vault::today()))
}

#[tauri::command]
pub fn save_decum_project(
    worker: State<'_>,
    project: aureum_vault::DecumProject,
) -> CommandResult<i64> {
    worker.with(|v| v.save_decum_project(&project))
}

#[tauri::command]
pub fn decum_projects(
    worker: State<'_>,
    year: i32,
) -> CommandResult<Vec<aureum_vault::DecumProject>> {
    worker.with(|v| v.decum_projects(year))
}

#[tauri::command]
pub fn delete_decum_project(worker: State<'_>, id: i64) -> CommandResult<()> {
    worker.with(|v| v.delete_decum_project(id))
}

#[tauri::command]
pub fn set_transaction_decum_project(
    worker: State<'_>,
    transaction_id: i64,
    project_id: Option<i64>,
) -> CommandResult<()> {
    worker.with(|v| v.set_transaction_decum_project(transaction_id, project_id))
}

/// What the active plan says the portfolio pays for in each of `years`,
/// with any notes on why a year has no figure.
#[tauri::command]
pub fn plan_decum(
    worker: State<'_>,
    years: Vec<i32>,
) -> CommandResult<(Vec<aureum_vault::PlanDecum>, Vec<String>)> {
    worker.with(|v| {
        let mut notes = Vec::new();
        let mut out = Vec::new();
        for y in years {
            if let Some(d) = v.plan_decum(y, &mut notes)? {
                out.push(d);
            }
        }
        notes.dedup();
        Ok((out, notes))
    })
}

#[tauri::command]
pub async fn sustainable_decum_rate(
    worker: State<'_>,
    mut plan: aureum_core::retirement::Plan,
) -> CommandResult<Option<f64>> {
    worker
        .simulate(retirement_snapshot, move |(balances, household)| {
            plan.state_tax_override_bps = household.state_tax_override_bps;
            retirement::sustainable_decum_rate(&plan, balances, retirement::DECUM_TARGET_PERCENT)
        })
        .await
}

#[tauri::command]
pub fn decum_history(worker: State<'_>) -> CommandResult<Vec<aureum_vault::DecumYear>> {
    worker.with(|v| v.decum_history(&aureum_vault::today()))
}

#[tauri::command]
pub fn decum_limits(worker: State<'_>) -> CommandResult<aureum_vault::DecumLimits> {
    worker.with(|v| v.decum_limits())
}

#[tauri::command]
pub fn save_decum_limits(
    worker: State<'_>,
    limits: aureum_vault::DecumLimits,
) -> CommandResult<()> {
    worker.with(|v| v.save_decum_limits(&limits))
}

#[tauri::command]
pub fn save_decum_funding(
    worker: State<'_>,
    funding: aureum_vault::DecumFunding,
) -> CommandResult<i64> {
    worker.with(|v| v.save_decum_funding(&funding))
}

#[tauri::command]
pub fn delete_decum_funding(worker: State<'_>, id: i64) -> CommandResult<()> {
    worker.with(|v| v.delete_decum_funding(id))
}

#[tauri::command]
pub fn set_active_retirement_plan(worker: State<'_>, id: i64) -> CommandResult<()> {
    worker.with(|v| v.set_active_retirement_plan(id))
}

#[tauri::command]
pub fn draft_tiers(worker: State<'_>, apply: bool) -> CommandResult<Vec<aureum_vault::TierDraft>> {
    worker.with(|v| v.draft_tiers(apply))
}

#[tauri::command]
pub fn tier_report(
    worker: State<'_>,
    from_month: String,
    to_month: String,
) -> CommandResult<aureum_vault::TierReport> {
    worker.with(|v| v.tier_report(&from_month, &to_month))
}

#[tauri::command]
pub fn big_ticket_candidates(
    worker: State<'_>,
    from: String,
    to: String,
    threshold: Option<Cents>,
) -> CommandResult<Vec<aureum_vault::BigTicketCandidate>> {
    worker.with(|v| {
        v.big_ticket_candidates(
            &from,
            &to,
            threshold.unwrap_or(aureum_vault::DEFAULT_BIG_TICKET_THRESHOLD),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_checking(worker: &Worker) -> i64 {
        worker
            .with(|v| {
                v.add_account(NewAccount {
                    name: "Checking".into(),
                    kind: "checking".into(),
                    institution: None,
                    tax_treatment: None,
                })
            })
            .unwrap()
    }

    fn sample_deposit(worker: &Worker, account_id: i64, date: &str) -> i64 {
        worker
            .with(|v| {
                v.add_transaction(NewTransaction {
                    account_id,
                    date: date.into(),
                    amount: Cents(10_000),
                    description: "Sample deposit".into(),
                    category_id: None,
                    note: None,
                })
            })
            .unwrap()
    }

    #[test]
    fn unlock_exposes_the_cutoff_needed_for_one_legacy_opening() {
        let error = UnlockError::from(aureum_vault::Error::LegacyTrimOpening {
            account_id: 17,
            opening_date: "2025-01-01".into(),
            next_day: "2025-01-02".into(),
        });
        let json = serde_json::to_value(error).unwrap();
        assert_eq!(json["account_id"], 17);
        assert_eq!(json["opening_date"], "2025-01-01");
        assert_eq!(json["next_day"], "2025-01-02");
        assert!(json["message"].as_str().unwrap().contains("cutoff"));
    }

    #[test]
    fn legacy_return_confirmation_updates_performance_and_january_review() {
        use tauri::Manager;

        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        let passphrase = "synthetic passphrase";
        worker.create(passphrase).unwrap();
        worker
            .with(|v| {
                let id = v.add_account(NewAccount {
                    name: "IRA".into(),
                    kind: "retirement".into(),
                    institution: None,
                    tax_treatment: None,
                })?;
                v.set_balance(id, "2024-12-31", Cents(10_000))?;
                v.set_balance(id, "2025-12-31", Cents(11_000))?;
                v.meta_set("schema_version", "17")
            })
            .unwrap();
        worker.lock("manual").unwrap();
        let app = tauri::test::mock_app();
        app.manage(worker.clone());
        let status = tauri::async_runtime::block_on(unlock_vault(
            app.state(),
            passphrase.into(),
            None,
            None,
        ))
        .unwrap();
        assert!(status.unlocked);
        assert!(
            performance(app.state())
                .unwrap()
                .legacy_trim_warning
                .is_some()
        );

        let january = || {
            worker
                .with(|v| v.january_review(2026, "2026-01-15"))
                .unwrap()
        };
        let review = january();
        assert_eq!(review.return_percent, None);
        assert!(
            review
                .notes
                .iter()
                .any(|note| note.contains("on Investments"))
        );
        assert!(!review.notes.iter().any(|note| note.contains("no balances")));

        confirm_legacy_return_history(app.state(), None).unwrap();
        let report = performance(app.state()).unwrap();
        assert!(report.legacy_trim_warning.is_none());
        assert_eq!(report.household.since_start.as_deref(), Some("10.00"));
        assert_eq!(january().return_percent, Some(10.0));
    }

    #[test]
    fn account_merge_commands_send_overlaps_and_apply_review_choices() {
        use aureum_core::ingest::{AccountKind, Batch, SourceAccount, Transaction};
        use tauri::Manager;

        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("synthetic passphrase").unwrap();
        let import = |source: &str| {
            worker
                .with(|v| {
                    v.import(&Batch {
                        source: source.into(),
                        accounts: vec![SourceAccount {
                            source_account_id: "card".into(),
                            name: source.into(),
                            institution: None,
                            kind: AccountKind::CreditCard,
                            mask: None,
                        }],
                        transactions: vec![Transaction {
                            source_account_id: "card".into(),
                            source_txn_id: "payment".into(),
                            date: "2025-01-01".into(),
                            amount: Cents(-500),
                            description: "Example".into(),
                            merchant: None,
                            pending: false,
                            category_hint: None,
                            raw: serde_json::Value::Null,
                        }],
                        ..Default::default()
                    })
                })
                .unwrap()
                .coverage[0]
                .account_id
        };
        let from = import("finance");
        let into = import("ofx");
        let app = tauri::test::mock_app();
        app.manage(worker);
        let review = merge_account_overlaps(app.state(), from, into).unwrap();
        let [discarded, kept] = review.rows.as_slice() else {
            panic!("expected two overlaps")
        };
        let json = serde_json::to_value(&review.rows).unwrap();
        assert_eq!(json[0]["amount"], "-5.00");
        assert_eq!(json[0]["pending"], false);
        assert!(review.conflicts.is_empty());
        assert_eq!(discarded.account_id, from);
        assert_eq!(kept.account_id, into);
        let choices = vec![(discarded.id, Some(kept.id)), (kept.id, None)];
        assert!(
            merge_accounts_reviewed(app.state(), from, into, "stale".into(), choices.clone())
                .unwrap_err()
                .contains("history has changed")
        );
        assert_eq!(accounts(app.state()).unwrap().len(), 2);
        merge_accounts_reviewed(app.state(), from, into, review.generation.clone(), choices)
            .unwrap();
        let accounts = accounts(app.state()).unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!((accounts[0].id, accounts[0].transaction_count), (into, 1));
        assert_eq!(
            serde_json::to_value(&accounts[0]).unwrap()["holdings_conflicts"],
            serde_json::json!([])
        );
    }

    #[test]
    fn the_desktop_merge_command_requires_reconciling_conflicting_saved_basis() {
        use tauri::Manager;

        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("synthetic passphrase").unwrap();
        let add = |name: &str, basis: Cents| {
            worker
                .with(|v| {
                    let id = v.add_account(NewAccount {
                        name: name.into(),
                        kind: "brokerage".into(),
                        institution: None,
                        tax_treatment: None,
                    })?;
                    v.set_holdings(
                        id,
                        "2025-01-01",
                        vec![HoldingInput {
                            symbol: "FUND".into(),
                            name: None,
                            quantity: "100".into(),
                            price: None,
                            value: Cents(10_000_000),
                            cost_basis: None,
                        }],
                    )?;
                    v.set_cost_basis(id, "FUND", "100", basis)?;
                    Ok(id)
                })
                .unwrap()
        };
        let from = add("Outgoing brokerage", Cents(5_000_000));
        let into = add("Destination brokerage", Cents(6_000_000));
        let app = tauri::test::mock_app();
        app.manage(worker);
        let review = merge_account_overlaps(app.state(), from, into).unwrap();
        assert!(review.conflicts[0].contains("Saved cost basis differs for FUND"));
        let error = merge_accounts_reviewed(app.state(), from, into, review.generation, vec![])
            .unwrap_err();
        assert!(error.contains("Saved cost basis differs for FUND"));
        assert!(
            merge_accounts(app.state(), from, into)
                .unwrap_err()
                .contains("Saved cost basis differs for FUND")
        );
        assert_eq!(accounts(app.state()).unwrap().len(), 2);
    }

    #[test]
    fn trim_requires_the_preview_for_the_current_rows_and_session() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        let passphrase = "synthetic passphrase";
        worker.create(passphrase).unwrap();
        let id = sample_checking(&worker);
        sample_deposit(&worker, id, "2024-12-31");
        worker
            .with(|v| v.set_balance(id, "2024-12-25", Cents(50_000)))
            .unwrap();
        let before = "2025-01-01";
        let first = worker.trim_history(before, false, None).unwrap();
        assert_eq!((first.counts.transactions, first.counts.balances), (1, 0));
        assert!(worker.trim_history(before, true, None).is_err());

        let added = sample_deposit(&worker, id, "2024-12-24");
        worker
            .with(|v| {
                v.import_balance_history("Date,Account,Balance\n2024-12-01,Checking,250.00\n")
            })
            .unwrap();
        assert!(
            worker
                .trim_history(before, true, Some(&first.preview))
                .is_err()
        );
        assert_eq!(worker.with(|v| v.account(id)).unwrap().transaction_count, 2);
        assert_eq!(worker.with(|v| v.balances(id)).unwrap().len(), 2);

        let second = worker.trim_history(before, false, None).unwrap();
        worker
            .with(|v| {
                v.update_transaction(
                    added,
                    TransactionUpdate {
                        date: Some("2024-12-23".into()),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        assert!(
            worker
                .trim_history(before, true, Some(&second.preview))
                .is_err()
        );
        let third = worker.trim_history(before, false, None).unwrap();
        assert_eq!(second.counts, third.counts);

        worker.lock("manual").unwrap();
        worker.unlock(passphrase).unwrap();
        assert!(
            worker
                .trim_history(before, true, Some(&third.preview))
                .is_err()
        );
        let fresh = worker.trim_history(before, false, None).unwrap();
        assert_eq!(fresh.counts, third.counts);
        let applied = worker
            .trim_history(before, true, Some(&fresh.preview))
            .unwrap();
        assert_eq!(applied.counts, fresh.counts);
        assert_eq!(worker.with(|v| v.account(id)).unwrap().transaction_count, 0);
    }

    #[test]
    fn a_reused_transaction_id_requires_a_fresh_claude_preview() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("synthetic passphrase").unwrap();
        let checking = sample_checking(&worker);
        let add_payment = |description: &str| {
            worker
                .with(|v| {
                    v.add_transaction(NewTransaction {
                        account_id: checking,
                        date: "2026-01-02".into(),
                        amount: Cents(-2_000),
                        description: description.into(),
                        category_id: None,
                        note: None,
                    })
                })
                .unwrap()
        };
        let id = add_payment("First payee");
        let load = |note: &str| {
            worker
                .preview_claude_edits(|| {
                    Ok(serde_json::from_value(serde_json::json!({
                        "transactions": [{"id": id, "date": "2026-01-02", "amount": "-20.00",
                                          "category": "Food / Restaurants", "note": note}]
                    }))
                    .unwrap())
                })
                .unwrap()
        };

        let first = load("First payment note");
        assert_eq!(first.edits.transactions[0].description, "First payee");
        worker.with(|v| v.delete_transaction(id)).unwrap();
        assert_eq!(add_payment("Different payee"), id);
        assert!(
            worker
                .apply_claude_edits(&first.preview_id)
                .unwrap_err()
                .contains("vault changed")
        );
        let row = &worker
            .with(|v| v.transactions(&Default::default()))
            .unwrap()
            .rows[0];
        assert_eq!(row.description, "Different payee");
        assert!(row.note.is_none());
        assert!(row.category_id.is_none());

        let fresh = load("Different payment note");
        assert_eq!(fresh.edits.transactions[0].description, "Different payee");
        assert!(worker.apply_claude_edits(&first.preview_id).is_err());
        assert_eq!(
            worker
                .apply_claude_edits(&fresh.preview_id)
                .unwrap()
                .transactions[0]
                .note
                .as_deref(),
            Some("Different payment note")
        );
    }

    #[test]
    fn apply_uses_the_previewed_edits_even_if_the_download_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("synthetic passphrase").unwrap();
        let checking = sample_checking(&worker);
        let id = sample_deposit(&worker, checking, "2026-01-02");
        let file = dir.path().join(EDITS_FILE);
        let mut payload = serde_json::json!({"transactions": [{
            "id": id, "date": "2026-01-02", "amount": "100.00",
            "category": "Food / Restaurants", "note": "reviewed note",
        }]});
        std::fs::write(&file, payload.to_string()).unwrap();
        assert!(worker.apply_claude_edits("unreviewed").is_err());
        let preview = worker
            .preview_claude_edits(|| claude_edits(dir.path()))
            .unwrap();
        assert_eq!(
            preview.edits.transactions[0].note.as_deref(),
            Some("reviewed note")
        );

        payload["transactions"][0]["note"] = "replacement note".into();
        payload["budgets"] = serde_json::json!([{
            "category": "Food / Restaurants", "month": "2026-01", "amount": "50.00"
        }]);
        std::fs::write(&file, payload.to_string()).unwrap();
        let applied = worker.apply_claude_edits(&preview.preview_id).unwrap();
        assert!(applied.budgets.is_empty());
        assert_eq!(
            applied.transactions[0].note.as_deref(),
            Some("reviewed note")
        );
        assert!(worker.apply_claude_edits(&preview.preview_id).is_err());

        let next = worker
            .preview_claude_edits(|| claude_edits(dir.path()))
            .unwrap();
        assert_eq!(next.edits.budgets.len(), 1);
        worker
            .with(|v| {
                v.update_transaction(
                    id,
                    TransactionUpdate {
                        amount: Some(Cents(11_000)),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        assert_eq!(
            worker.apply_claude_edits(&next.preview_id).unwrap_err(),
            "The vault changed after this preview. Load and preview the edits again."
        );
        let rows = worker
            .with(|v| v.transactions(&Default::default()))
            .unwrap()
            .rows;
        assert_eq!(rows[0].note.as_deref(), Some("reviewed note"));
    }

    #[test]
    fn rekey_invalidates_a_claude_preview_even_at_the_same_change_count() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        let passphrase = "synthetic passphrase";
        worker.create(passphrase).unwrap();
        let checking = sample_checking(&worker);
        let id = sample_deposit(&worker, checking, "2026-01-02");
        let load = || {
            worker
                .preview_claude_edits(|| {
                    Ok(serde_json::from_value(serde_json::json!({
                        "transactions": [{"id":id,"date":"2026-01-02","amount":"100.00",
                                          "category":"Food / Restaurants","note":"reviewed note"}]
                    }))
                    .unwrap())
                })
                .unwrap()
        };
        let preview = load();
        let reviewed_count = worker.with(|v| Ok(v.changes())).unwrap();
        worker
            .change_passphrase(passphrase, "new synthetic passphrase")
            .unwrap();
        worker
            .with(|v| {
                for _ in v.changes()..reviewed_count {
                    v.meta_set("test_rekey_counter", "synthetic write")?;
                }
                assert_eq!(v.changes(), reviewed_count);
                Ok(())
            })
            .unwrap();

        assert!(worker.apply_claude_edits(&preview.preview_id).is_err());
        assert!(
            worker
                .with(|v| v.transactions(&Default::default()))
                .unwrap()
                .rows[0]
                .note
                .is_none()
        );
        let new_preview = load();
        assert_eq!(
            worker
                .apply_claude_edits(&new_preview.preview_id)
                .unwrap()
                .transactions[0]
                .note
                .as_deref(),
            Some("reviewed note")
        );
    }

    fn poison_open_session(worker: &Worker) {
        worker.create("correct horse battery").unwrap();
        std::thread::scope(|scope| {
            let command = scope.spawn(|| worker.with_result::<()>(|_| panic!("synthetic panic")));
            assert!(command.join().is_err());
        });
        assert!(worker.session.is_poisoned());
        assert!(worker.with_result(|_| Ok(())).is_err());
    }

    fn assert_poisoned_vault_closed(worker: &Worker) {
        let session = worker.session.lock().err().expect("session stays poisoned");
        assert!(session.into_inner().vault.is_none());
        assert!(worker.with(|v| v.accounts()).is_err());
        assert!(worker.unlock("correct horse battery").is_err());
    }

    #[test]
    fn manual_lock_after_panic_closes_the_vault_and_emits_once() {
        use tauri::{Listener, Manager};

        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        poison_open_session(&worker);
        let app = tauri::test::mock_app();
        app.manage(worker.clone());
        let (send, events) = std::sync::mpsc::channel();
        app.listen("vault-locked", move |event| {
            send.send(event.payload().to_owned()).unwrap();
        });

        let status = lock_vault(app.handle().clone(), app.state()).unwrap();
        assert!(!status.unlocked);
        assert_eq!(status.reason, "manual");
        let payload: serde_json::Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(payload, serde_json::to_value(&status).unwrap());
        assert_poisoned_vault_closed(&worker);
        lock_vault(app.handle().clone(), app.state()).unwrap();
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn idle_tick_after_panic_closes_the_vault_immediately_and_reports_once() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        poison_open_session(&worker);

        let status = worker.expire_idle().unwrap().unwrap();
        assert!(!status.unlocked);
        assert_eq!(status.reason, "idle");
        assert_poisoned_vault_closed(&worker);
        assert_eq!(worker.expire_idle().unwrap(), None);
    }

    #[test]
    fn simulation_uses_snapshot_off_thread_and_discards_it_after_lock_or_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        let passphrase = "synthetic passphrase";
        worker.create(passphrase).unwrap();
        let id = worker
            .with(|v| {
                let id = v.add_account(NewAccount {
                    name: "Test".into(),
                    kind: "checking".into(),
                    institution: None,
                    tax_treatment: None,
                })?;
                v.set_balance(id, "2026-01-01", Cents(12345))?;
                Ok(id)
            })
            .unwrap();
        let caller = std::thread::current().id();
        let balance = tauri::async_runtime::block_on(worker.simulate(
            retirement_snapshot,
            move |(balances, _)| {
                assert_ne!(caller, std::thread::current().id());
                Ok(balances[&id])
            },
        ))
        .unwrap();
        assert_eq!(balance, Cents(12345));

        for reopen in [false, true] {
            worker.unlock(passphrase).unwrap();
            let other = worker.clone();
            let result = tauri::async_runtime::block_on(worker.simulate(
                retirement_snapshot,
                move |(balances, _)| {
                    // A mutex regression should fail here instead of hanging on lock().
                    drop(other.session.try_lock().unwrap());
                    other.lock("manual").unwrap();
                    if reopen {
                        other.unlock(passphrase).unwrap();
                    }
                    Ok(balances[&id])
                },
            ));
            assert_eq!(
                result.unwrap_err(),
                "The vault session changed during the simulation."
            );
        }
    }

    #[test]
    fn cockpit_previews_match_in_a_shared_read_only_copy_and_preserve_the_saved_plan() {
        use tauri::Manager;

        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        let owner = Worker::start(dir.path().join("owner"), SessionPolicy::default()).unwrap();
        let passphrase = "synthetic passphrase";
        owner.create(passphrase).unwrap();
        let id = sample_checking(&owner);
        let calendar_year = aureum_vault::today()[..4].parse::<i32>().unwrap();
        // At age 75 the Uniform Lifetime divisor is 24.6.
        let prior_year_balance = Cents(246_000);
        let synthetic_traditional_balance = Cents(100_000);
        let plan = owner
            .with(|v| {
                v.set_balance(id, "2026-01-01", Cents(8_000_000))?;
                let traditional_id = v.add_account(NewAccount {
                    name: "Synthetic traditional IRA".into(),
                    kind: "retirement".into(),
                    institution: None,
                    tax_treatment: Some("traditional".into()),
                })?;
                v.set_balance(
                    traditional_id,
                    &format!("{}-12-31", calendar_year - 1),
                    prior_year_balance,
                )?;
                v.set_balance(
                    traditional_id,
                    &format!("{calendar_year}-01-01"),
                    synthetic_traditional_balance,
                )?;
                let investment_id = v.add_account(NewAccount {
                    name: "Synthetic brokerage".into(),
                    kind: "brokerage".into(),
                    institution: None,
                    tax_treatment: None,
                })?;
                v.set_holdings(
                    investment_id,
                    "2026-01-01",
                    vec![HoldingInput {
                        symbol: "VOO".into(),
                        name: None,
                        quantity: "1.0".into(),
                        price: None,
                        value: Cents(12_345),
                        cost_basis: None,
                    }],
                )?;
                let mut policy = v.allocation_policy()?;
                policy.note = "Synthetic allocation".into();
                policy.targets.push(aureum_core::allocation::Target {
                    class_id: "bonds".into(),
                    percent: "100".into(),
                });
                v.set_allocation_policy(&policy)?;
                let mut household = v.household()?;
                household.people[0].birth_date = Some("1965-10-20".into());
                household.people[1].birth_date = Some("1966-04-20".into());
                v.save_household(&household)?;
                let mut plan = v.retirement_template()?.plan;
                plan.income.push(retirement::Stream {
                    id: "ss".into(),
                    name: "Social Security".into(),
                    kind: retirement::IncomeKind::SocialSecurity,
                    owner: plan.people[0].id.clone(),
                    monthly: Cents(318_000),
                    start: "2031-01".into(),
                    end: None,
                    cola: true,
                    earns_percent: None,
                    already_paying: None,
                });
                v.save_retirement_plan(0, &plan)?;
                Ok(v.retirement_plans()?.remove(0).plan)
            })
            .unwrap();
        let request = cockpit::StressRequest {
            scenario: cockpit::StressScenario::Gfc2008 {},
            guardrail_spending_cut_bps: Some(1000),
        };
        let healthcare_request = cockpit::HealthcareRequest {
            pre65_annual_per_person: plan.income[0].monthly,
            healthcare_excess_inflation_bps: 200,
            ltc_start_age: Some(75),
            ltc_years: 2,
            ltc_annual_cost: plan.income[0].monthly,
        };
        let drawdown_request = cockpit::DrawdownStrategyRequest {
            what_if: Some(cockpit::WhatIf {
                spending_delta_percent: -10.0,
                ..Default::default()
            }),
            ..Default::default()
        };
        let rebalance_request = cockpit::RebalanceRefillRequest {
            target_cash_months: 60,
            ..Default::default()
        };
        let giving_request = cockpit::GivingCapGainsRequest {
            annual_giving: plan.income[0].monthly,
            bunch_years: 2,
            extra_ltcg_harvest: plan.income[0].monthly,
            ..Default::default()
        };
        let legacy_request = cockpit::LegacyHeirRequest {
            conversion_shift_cents: Cents(synthetic_traditional_balance.0 / 2),
            ..Default::default()
        };
        let rmd_request = cockpit::RmdScheduleRequest {
            horizon_years: 2,
            ytd_rmd_taken_cents: Cents(3_500),
            ..Default::default()
        };
        let preview = |worker: &Worker| {
            let data = |worker: &Worker| {
                worker
                    .with(|v| {
                        Ok((
                            v.latest_balances()?,
                            v.allocation_policy()?,
                            v.investments()?,
                        ))
                    })
                    .unwrap()
            };
            let before = data(worker);
            let changes_before = worker.with_result(|v| Ok(v.changes())).unwrap();
            let app = tauri::test::mock_app();
            app.manage(worker.clone());
            let report = tauri::async_runtime::block_on(stress_test_preview(
                app.state(),
                plan.clone(),
                plan.first_year,
                request,
            ))
            .unwrap();
            let claiming = tauri::async_runtime::block_on(ss_claiming_preview(
                app.state(),
                plan.clone(),
                Some(cockpit::ClaimingRequest {
                    primary_claim_age: 70,
                    spouse_claim_age: None,
                }),
            ))
            .unwrap();
            assert_eq!(claiming.baseline_primary_age, Some(65));
            assert!(!claiming.uses_estimated_claim_dates);
            assert_eq!(claiming.strategies[3].primary_age, Some(70));
            let survivor = tauri::async_runtime::block_on(survivor_penalty_preview(
                app.state(),
                plan.clone(),
                plan.first_year,
                cockpit::SurvivorPenaltyRequest::default(),
            ))
            .unwrap();
            assert!(survivor.is_joint_plan);
            assert!(survivor.ss_income_drop_cents >= Cents::ZERO);
            let invalid_survivor = tauri::async_runtime::block_on(survivor_penalty_preview(
                app.state(),
                plan.clone(),
                plan.first_year,
                cockpit::SurvivorPenaltyRequest {
                    survivor_spending_ratio_bps: 4_999,
                    ..Default::default()
                },
            ));
            assert_eq!(
                invalid_survivor.unwrap_err(),
                "Set survivor spending between 50% and 100% of joint spending."
            );
            let calendar_request = cockpit::CashFlowCalendarRequest {
                opening_cash_buffer_cents: Some(Cents(500_000)),
                minimum_buffer_months: 6,
                use_quarterly_estimated_tax: true,
                ..Default::default()
            };
            let calendar = tauri::async_runtime::block_on(cash_flow_calendar_preview(
                app.state(),
                plan.clone(),
                plan.first_year,
                calendar_request,
            ))
            .unwrap();
            assert_eq!(calendar.year, plan.first_year);
            assert_eq!(calendar.months.len(), 12);
            assert_eq!(calendar.opening_cash_buffer_cents, Cents(500_000));
            assert_eq!(
                calendar
                    .months
                    .iter()
                    .map(|row| row.inflows_cents)
                    .sum::<Cents>(),
                calendar.total_inflows_cents
            );
            assert_eq!(
                calendar
                    .months
                    .iter()
                    .map(|row| row.federal_tax_payment_cents)
                    .sum::<Cents>(),
                calendar.total_federal_tax_cents
            );
            let invalid_calendar = tauri::async_runtime::block_on(cash_flow_calendar_preview(
                app.state(),
                plan.clone(),
                plan.first_year,
                cockpit::CashFlowCalendarRequest {
                    minimum_buffer_months: 0,
                    ..Default::default()
                },
            ));
            assert_eq!(
                invalid_calendar.unwrap_err(),
                "Set the minimum cash buffer between 1 and 24 months."
            );
            let healthcare = tauri::async_runtime::block_on(healthcare_preview(
                app.state(),
                plan.clone(),
                plan.first_year,
                healthcare_request,
            ))
            .unwrap();
            assert!(healthcare.recommended_ltc_reserve > Cents::ZERO);
            assert!(healthcare.total_pre65_bridge_cost > Cents::ZERO);
            let invalid = tauri::async_runtime::block_on(healthcare_preview(
                app.state(),
                plan.clone(),
                plan.first_year,
                cockpit::HealthcareRequest {
                    ltc_start_age: None,
                    ..healthcare_request
                },
            ));
            assert_eq!(
                invalid.unwrap_err(),
                "Choose a long-term care start age from 65 to 100."
            );
            let drawdown = tauri::async_runtime::block_on(drawdown_strategy_preview(
                app.state(),
                plan.clone(),
                plan.first_year,
                drawdown_request,
            ))
            .unwrap();
            assert_eq!(drawdown.order_comparisons.len(), 4);
            assert_eq!(drawdown.spending_comparisons.len(), 4);
            assert_eq!(
                drawdown.order_comparisons[0].ending_net_worth_delta,
                Cents::ZERO
            );
            let invalid = tauri::async_runtime::block_on(drawdown_strategy_preview(
                app.state(),
                plan.clone(),
                plan.first_year,
                cockpit::DrawdownStrategyRequest {
                    what_if: Some(cockpit::WhatIf {
                        retirement_year_shift: -4,
                        ..Default::default()
                    }),
                    ..drawdown_request
                },
            ));
            assert_eq!(
                invalid.unwrap_err(),
                "The retirement year shift must be between -3 and +5 years."
            );
            let rebalance = tauri::async_runtime::block_on(rebalance_refill_preview(
                app.state(),
                plan.clone(),
                plan.first_year,
                rebalance_request,
            ))
            .unwrap();
            assert_eq!(rebalance.current_cash, before.0[&id]);
            assert!(rebalance.has_allocation_policy);
            assert!(rebalance.rebalance_needed);
            assert!(rebalance.allocation_drifts.iter().any(|row| {
                row.asset_class == "US stocks"
                    && row.action == "trim"
                    && row.current_value == before.2.holdings[0].value
            }));
            let invalid = tauri::async_runtime::block_on(rebalance_refill_preview(
                app.state(),
                plan.clone(),
                plan.first_year,
                cockpit::RebalanceRefillRequest {
                    drift_threshold_bps: 49,
                    ..rebalance_request
                },
            ));
            assert_eq!(
                invalid.unwrap_err(),
                "Choose a drift band from 0.50% to 20.00%."
            );
            let giving = tauri::async_runtime::block_on(giving_capgains_preview(
                app.state(),
                plan.clone(),
                plan.first_year,
                giving_request,
            ))
            .unwrap();
            assert_eq!(giving.plan_year, plan.first_year);
            assert_eq!(
                giving.cap_gain_preview.harvest_amount,
                giving_request.extra_ltcg_harvest
            );
            assert_eq!(giving.strategies.len(), 3);
            let invalid = tauri::async_runtime::block_on(giving_capgains_preview(
                app.state(),
                plan.clone(),
                plan.first_year,
                cockpit::GivingCapGainsRequest {
                    extra_ltcg_harvest: Cents(-1),
                    ..giving_request
                },
            ));
            assert_eq!(
                invalid.unwrap_err(),
                "Extra long-term gains must be between $0 and $5,000,000."
            );
            let legacy = tauri::async_runtime::block_on(legacy_heir_preview(
                app.state(),
                plan.clone(),
                plan.first_year,
                legacy_request,
            ))
            .unwrap();
            assert_eq!(legacy.pretax_cents, synthetic_traditional_balance);
            assert_eq!(
                legacy
                    .conversion_comparison
                    .as_ref()
                    .unwrap()
                    .net_family_bequest_delta_cents,
                Cents(6_500)
            );
            let invalid = tauri::async_runtime::block_on(legacy_heir_preview(
                app.state(),
                plan.clone(),
                plan.first_year,
                cockpit::LegacyHeirRequest {
                    spread_years: 11,
                    ..legacy_request
                },
            ));
            assert_eq!(
                invalid.unwrap_err(),
                "Choose between 1 and 10 years for distributions."
            );
            let mut rmd_plan = plan.clone();
            rmd_plan.people[0].birth_year = calendar_year - 75;
            let rmd = tauri::async_runtime::block_on(rmd_schedule_preview(
                app.state(),
                rmd_plan,
                rmd_request,
            ))
            .unwrap();
            assert_eq!(rmd.as_of_year, calendar_year);
            assert_eq!(rmd.starting_pretax_cents, prior_year_balance);
            assert_eq!(rmd.current_year_rmd_required_cents, Cents(10_000));
            assert_eq!(rmd.current_year_rmd_remaining_cents, Cents(6_500));
            assert_eq!(rmd.potential_penalty_25pct_cents, Cents(1_625));
            assert_eq!(rmd.corrected_penalty_10pct_cents, Cents(650));
            let invalid = tauri::async_runtime::block_on(rmd_schedule_preview(
                app.state(),
                plan.clone(),
                cockpit::RmdScheduleRequest {
                    horizon_years: 0,
                    ..rmd_request
                },
            ));
            assert_eq!(
                invalid.unwrap_err(),
                "Choose between 1 and 15 years for the RMD schedule."
            );
            let packet = tauri::async_runtime::block_on(checkin_packet_preview(
                app.state(),
                plan.clone(),
                plan.first_year,
                Some(cockpit::CheckInRequest {
                    stress_test: Some(request),
                    ss_claiming: Some(cockpit::ClaimingRequest {
                        primary_claim_age: 70,
                        spouse_claim_age: None,
                    }),
                    healthcare: Some(healthcare_request),
                    drawdown: Some(drawdown_request),
                    rebalance: Some(rebalance_request),
                    giving: Some(giving_request),
                    harvest: Some(cockpit::HarvestPlannerRequest::default()),
                    legacy: Some(legacy_request),
                    rmd_schedule: Some(rmd_request),
                    survivor: Some(cockpit::SurvivorPenaltyRequest::default()),
                    calendar: Some(calendar_request),
                    ..Default::default()
                }),
            ))
            .unwrap();
            assert!(packet.markdown.contains("2008 GFC"));
            assert!(packet.markdown.contains("Survivor / Widow's Tax Penalty"));
            assert!(
                packet
                    .markdown
                    .contains("12-Month Cash-Flow & Tax Calendar")
            );
            assert!(
                packet
                    .html
                    .contains("<h2>12-Month Cash-Flow &amp; Tax Calendar</h2>")
            );
            assert!(packet.markdown.contains("| Custom | 70 / — |"));
            assert!(packet.markdown.contains("| Saved plan | 65 / — |"));
            assert!(
                packet
                    .html
                    .contains("<h2>Healthcare &amp; LTC Cushion</h2>")
            );
            assert!(
                packet
                    .html
                    .contains("<h2>Withdrawal &amp; Spending Strategy</h2>")
            );
            assert!(
                packet
                    .html
                    .contains("<h2>Cash Refill &amp; Portfolio Rebalancing</h2>")
            );
            assert!(packet.markdown.contains("| US stocks | 100.00% | 0.00% |"));
            assert!(
                packet
                    .html
                    .contains("<h2>Giving &amp; Tax-Bracket Headroom</h2>")
            );
            assert!(
                packet
                    .html
                    .contains("<h2>Tax-Loss Harvesting &amp; Wash-Sale Guardrail</h2>")
            );
            assert!(
                packet
                    .html
                    .contains("<h2>Legacy &amp; Inherited-IRA Heir Tax-Burden</h2>")
            );
            assert!(!packet.html.contains("<script"));
            assert!(packet.html.contains("<h2>RMD &amp; QCD Schedule</h2>"));
            assert!(packet.markdown.contains(&format!("| {calendar_year} |")));
            assert!(packet.markdown.contains(&prior_year_balance.usd()));

            let compare = |prior_json, request| {
                tauri::async_runtime::block_on(checkin_snapshot_diff_preview(
                    app.state(),
                    plan.clone(),
                    plan.first_year,
                    prior_json,
                    request,
                ))
            };
            let prior_json = serde_json::to_string(&packet.snapshot).unwrap();
            let same = compare(prior_json.clone(), None).unwrap();
            assert_eq!(same.spending_delta_cents, Cents::ZERO);
            assert!(same.guardrail_changes.iter().all(|row| !row.changed));

            let mut exact_limit = prior_json.clone();
            exact_limit.push_str(&" ".repeat(64 * 1024 - exact_limit.len()));
            let diff = compare(
                exact_limit,
                Some(cockpit::CheckInRequest {
                    overrides: Some(cockpit::WhatIf {
                        spending_delta_percent: 10.0,
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
            )
            .unwrap();
            assert_eq!(diff.prior_date, packet.generated_date);
            assert_eq!(diff.portfolio_delta_cents, Cents::ZERO);
            assert!(diff.spending_delta_cents > Cents::ZERO);

            let mut unknown_field = serde_json::to_value(&packet.snapshot).unwrap();
            unknown_field["extra"] = serde_json::json!(true);
            let unsupported_schema =
                prior_json.replace("aureum-checkin-snapshot/1", "aureum-checkin-snapshot/2");
            for (json, expected) in [
                ("{".into(), "valid Check-In Snapshot JSON"),
                (unknown_field.to_string(), "valid Check-In Snapshot JSON"),
                (unsupported_schema, "schema aureum-checkin-snapshot/1"),
                ("é".repeat(32 * 1024 + 1), "64 KiB"),
            ] {
                let error = compare(json, None).unwrap_err();
                assert!(error.contains(expected), "Expected {expected}, got {error}");
            }
            assert_eq!(worker.with(|v| v.retirement_plans()).unwrap()[0].plan, plan);
            assert_eq!(data(worker), before);
            assert_eq!(
                worker.with_result(|v| Ok(v.changes())).unwrap(),
                changes_before
            );
            serde_json::to_value((
                report, claiming, survivor, calendar, healthcare, drawdown, rebalance, giving,
                legacy, rmd, packet, diff,
            ))
            .unwrap()
        };

        let writable = preview(&owner);
        owner.start_sharing(shared.clone()).unwrap();
        let reader = Worker::start(dir.path().join("reader"), SessionPolicy::default()).unwrap();
        reader.use_shared_vault(shared).unwrap();
        let status = reader.unlock_with(passphrase, Some("read-only")).unwrap();
        assert_eq!(status.sharing.mode, "read-only");
        assert_eq!(preview(&reader), writable);
        reader.lock("manual").unwrap();
        owner.lock("manual").unwrap();
        owner.wait_for_checkin();
    }

    #[test]
    fn harvest_preview_reads_the_same_holdings_and_acquisitions_in_shared_read_only_copies() {
        use tauri::Manager;

        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        let owner = Worker::start(dir.path().join("owner"), SessionPolicy::default()).unwrap();
        let passphrase = "synthetic passphrase";
        owner.create(passphrase).unwrap();
        let today = aureum_vault::today();
        owner
            .with(|v| {
                let brokerage = v.add_account(NewAccount {
                    name: "Sample brokerage".into(),
                    kind: "brokerage".into(),
                    institution: None,
                    tax_treatment: None,
                })?;
                let ira = v.add_account(NewAccount {
                    name: "Sample Roth IRA".into(),
                    kind: "retirement".into(),
                    institution: None,
                    tax_treatment: Some("roth".into()),
                })?;
                let holding = |symbol: &str| HoldingInput {
                    symbol: symbol.into(),
                    name: None,
                    quantity: "10".into(),
                    price: None,
                    value: Cents(100_000),
                    cost_basis: None,
                };
                v.set_holdings(
                    brokerage,
                    &today,
                    vec![
                        holding("SYN"),
                        holding("SYNSAFE"),
                        HoldingInput {
                            cost_basis: Some(Cents(175_000)),
                            ..holding("SYNBUY")
                        },
                    ],
                )?;
                v.set_cost_basis(brokerage, "SYN", "10", Cents(200_000))?;
                v.set_cost_basis(brokerage, "SYNSAFE", "10", Cents(300_000))?;
                v.set_holdings(
                    ira,
                    &today,
                    vec![HoldingInput {
                        cost_basis: Some(Cents(400_000)),
                        ..holding("SYN")
                    }],
                )?;

                let account = ingest::SourceAccount {
                    source_account_id: "sample-roth".into(),
                    name: "Sample Roth IRA".into(),
                    institution: None,
                    kind: ingest::AccountKind::Retirement,
                    mask: None,
                };
                use ingest::csv::{AmountColumns, CsvMapping, DateOrder, parse_csv};
                let csv = parse_csv(
                    &format!(
                        "Trade Date,Action,Symbol,Amount\n{today},YOU BOUGHT SAMPLE,SYNBUY,-1.00"
                    ),
                    &CsvMapping {
                        skip_lines: 0,
                        date_column: "Trade Date".into(),
                        date_format: DateOrder::Ymd,
                        amount: AmountColumns::Signed {
                            column: "Amount".into(),
                            negate: false,
                        },
                        description_column: "Action".into(),
                        id_column: None,
                    },
                    &account,
                    None,
                )
                .unwrap();
                v.import_batch(&csv, Some((ira, None)), true)?;
                let mut event = aureum_core::investment_activity::parse(include_str!(
                    "../../fixtures/investment-events.json"
                ))
                .unwrap()
                .events
                .into_iter()
                .find(|event| event.details.kind() == "reinvestment")
                .unwrap();
                event.as_of.clone_from(&today);
                let mut raw = serde_json::to_value(event).unwrap();
                raw["ticker"] = serde_json::json!("SYN");
                let transaction = |id: &str, raw| ingest::Transaction {
                    source_account_id: account.source_account_id.clone(),
                    source_txn_id: id.into(),
                    date: today.clone(),
                    amount: Cents::ZERO,
                    description: "Sample activity".into(),
                    merchant: None,
                    pending: false,
                    category_hint: None,
                    raw,
                };
                let batch = ingest::Batch {
                    source: "sample-investment-history".into(),
                    transactions: vec![
                        transaction("reinvestment", raw),
                        transaction(
                            "cash-dividend",
                            serde_json::json!({"Action":"Dividend", "Symbol":"SYNSAFE"}),
                        ),
                        ingest::Transaction {
                            pending: true,
                            ..transaction(
                                "pending-buy",
                                serde_json::json!({"Action":"BUY", "Symbol":"SYNSAFE"}),
                            )
                        },
                    ],
                    accounts: vec![account],
                    ..Default::default()
                };
                v.link_source(&batch.source, "sample-roth", ira)?;
                v.import(&batch)?;
                Ok(())
            })
            .unwrap();

        let preview = |worker: &Worker| {
            let before = worker.with(|v| v.investments()).unwrap();
            let app = tauri::test::mock_app();
            app.manage(worker.clone());
            let report = tauri::async_runtime::block_on(harvest_planner_preview(
                app.state(),
                cockpit::HarvestPlannerRequest::default(),
            ))
            .unwrap();
            assert_eq!(worker.with(|v| v.investments()).unwrap(), before);
            assert_eq!(report.taxable_holdings_scanned, 3);
            assert_eq!(report.unmatched_harvestable_loss, Cents(200_000));
            assert_eq!(report.wash_sale_blocked_loss, Cents(175_000));
            assert_eq!(report.estimated_tax_savings, Cents(48_000));
            assert!(
                report.candidates[1]
                    .wash_sale_note
                    .contains("Sample Roth IRA")
            );
            assert!(report.candidates[1].safe_after_date.is_some());
            assert_eq!(report.candidates[2].symbol, "SYNBUY");
            assert!(report.candidates[2].wash_sale_risk);
            report
        };

        let writable = preview(&owner);
        owner.start_sharing(shared.clone()).unwrap();
        let reader = Worker::start(dir.path().join("reader"), SessionPolicy::default()).unwrap();
        reader.use_shared_vault(shared).unwrap();
        let status = reader.unlock_with(passphrase, Some("read-only")).unwrap();
        assert_eq!(status.sharing.mode, "read-only");
        assert_eq!(preview(&reader), writable);
        reader.lock("manual").unwrap();
        owner.lock("manual").unwrap();
        owner.wait_for_checkin();
    }

    #[test]
    fn rejected_tax_year_payments_keep_the_previous_settings_readable() {
        use tauri::Manager;

        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("synthetic tax year passphrase").unwrap();
        worker
            .with(|v| {
                let account = v.add_account(NewAccount {
                    name: "Sample checking".into(),
                    kind: "checking".into(),
                    institution: None,
                    tax_treatment: None,
                })?;
                v.set_balance(account, &aureum_vault::today(), Cents(10_000))
            })
            .unwrap();
        let app = tauri::test::mock_app();
        assert!(app.manage(worker));

        let settings = aureum_vault::TaxYearSettings {
            payments: Some(aureum_core::tax_projection::Payments {
                federal_withholding: Some("42.00".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let saved = save_tax_year_settings(app.state(), settings).unwrap();
        assert_eq!(saved.federal_payments.withholding.amount, "42.00");

        let mut invalid = saved.settings.clone();
        invalid.payments.as_mut().unwrap().federal_withholding = Some("-0.01".into());
        let error = save_tax_year_settings(app.state(), invalid).unwrap_err();
        assert!(error.contains("federal withholding"), "{error}");
        assert_eq!(tax_year(app.state()).unwrap().settings, saved.settings);
    }

    #[test]
    fn unlock_once_then_commands_use_the_open_vault_until_lock() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        assert!(!worker.status().unwrap().exists);
        assert!(worker.with(|v| v.accounts()).is_err());
        worker.create("correct horse battery").unwrap();
        worker
            .with(|v| {
                v.add_account(NewAccount {
                    name: "Cash".into(),
                    kind: "cash".into(),
                    institution: None,
                    tax_treatment: None,
                })
            })
            .unwrap();
        let status = worker.lock("manual").unwrap();
        assert!(!status.unlocked);
        assert_eq!(status.reason, "manual");
        assert_eq!(
            worker.with(|v| v.accounts()).unwrap_err(),
            "The vault is locked."
        );
        assert_eq!(
            worker.unlock("wrong passphrase").unwrap_err(),
            "That passphrase does not open this vault."
        );
        worker.unlock("correct horse battery").unwrap();
        assert_eq!(worker.with(|v| v.accounts()).unwrap().len(), 1);
        // Unlock took an automatic backup.
        assert!(
            worker
                .with(|v| v.backups())
                .unwrap()
                .iter()
                .any(|b| b.kind == "automatic")
        );
    }

    #[test]
    fn settings_restores_a_set_aside_with_only_the_rekey_companion_matching() {
        use aureum_vault::KEY_FILE;
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let live = dir.path().join("vault");
        let shared = dir.path().join("shared");
        fs::create_dir(&shared).unwrap();
        let worker = Worker::start(live.clone(), SessionPolicy::default()).unwrap();
        let old = "original synthetic passphrase";
        let new = "replacement synthetic passphrase";
        worker.create(old).unwrap();
        worker.start_sharing(shared.clone()).unwrap();
        let key = live.join(KEY_FILE);
        let original = fs::read(&key).unwrap();
        worker
            .with(|v| {
                v.meta_set("note", "set aside")?;
                v.change_passphrase(new)
            })
            .unwrap();
        drop(worker); // Interrupted before shared check-in.

        // Recreate the instant after the database rename but before the key rename.
        let companion = format!("{KEY_FILE}.rekey");
        fs::rename(&key, live.join(&companion)).unwrap();
        fs::write(&key, &original).unwrap();
        let peer = Worker::start(dir.path().join("peer"), SessionPolicy::default()).unwrap();
        peer.use_shared_vault(shared).unwrap();
        peer.unlock(old).unwrap();
        peer.with(|v| v.meta_set("note", "current")).unwrap();
        peer.lock("manual").unwrap();
        peer.wait_for_checkin();

        let worker = Worker::start(live, SessionPolicy::default()).unwrap();
        worker.unlock(old).unwrap();
        let backup = worker
            .with(|v| v.backups())
            .unwrap()
            .into_iter()
            .find(|b| b.kind == "set-aside")
            .unwrap();
        let folder = worker.dir.join("backups").join(&backup.id);
        let replacement = fs::read(folder.join(&companion)).unwrap();

        assert_eq!(
            worker.restore(&backup.id, old).unwrap_err(),
            "That passphrase does not open this vault."
        );
        assert_eq!(
            worker.with(|v| v.meta_get("note")).unwrap().as_deref(),
            Some("current")
        );
        let backups = worker.with(|v| v.backups()).unwrap();
        assert!(!backups.iter().any(|b| b.kind == "before-restore"));

        let status = worker.restore(&backup.id, new).unwrap();
        assert!(status.unlocked);
        assert_eq!(status.sharing.mode, "checked-out");
        assert_eq!(
            worker.with(|v| v.meta_get("note")).unwrap().as_deref(),
            Some("set aside")
        );
        assert_eq!(fs::read(&key).unwrap(), replacement);
        assert_eq!(fs::read(folder.join(KEY_FILE)).unwrap(), original);
        assert_eq!(fs::read(folder.join(companion)).unwrap(), replacement);
        worker.lock("manual").unwrap();
        worker.wait_for_checkin();
        peer.unlock(new).unwrap();
        assert_eq!(
            peer.with(|v| v.meta_get("note")).unwrap().as_deref(),
            Some("set aside")
        );
    }

    #[test]
    fn unlock_waits_for_restore_to_publish_the_replacement() {
        use std::sync::{Barrier, mpsc};

        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        let pass = "synthetic passphrase";
        worker.create(pass).unwrap();
        worker.with(|v| v.meta_set("note", "backup")).unwrap();
        let backup = worker.with(|v| v.backup("manual")).unwrap();
        worker.with(|v| v.meta_set("note", "live")).unwrap();
        let opener = worker.clone();
        let at_replacement = Barrier::new(2);
        let (opened, observed) = mpsc::channel();
        std::thread::scope(|scope| {
            let unlock = scope.spawn(|| {
                at_replacement.wait();
                let status = opener.unlock_with(pass, None).unwrap();
                opened.send(()).unwrap();
                let note = opener.with(|v| v.meta_get("note")).unwrap();
                (status, note)
            });
            worker
                .restore_with(&backup.id, pass, &[], |prepared| {
                    at_replacement.wait();
                    assert_eq!(
                        observed.recv_timeout(Duration::from_millis(200)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    );
                    prepared.install()
                })
                .unwrap();
            let (status, note) = unlock.join().unwrap();
            assert!(status.unlocked);
            assert_eq!(note.as_deref(), Some("backup"));
        });
        // Opening the old database, even briefly, would take an automatic backup.
        let backups = worker.with(|v| v.backups()).unwrap();
        assert!(!backups.iter().any(|b| b.kind == "automatic"));
        let undo = backups.iter().find(|b| b.kind == "before-restore").unwrap();
        worker.restore(&undo.id, pass).unwrap();
        assert_eq!(
            worker.with(|v| v.meta_get("note")).unwrap().as_deref(),
            Some("live")
        );
    }

    #[test]
    fn idle_sessions_lock() {
        let dir = tempfile::tempdir().unwrap();
        let policy = SessionPolicy::from_values(Some("1"), None);
        let worker = Worker::start(dir.path().join("vault"), policy).unwrap();
        worker.create("correct horse battery").unwrap();
        assert_eq!(worker.expire_idle().unwrap(), None);
        worker.guard().unwrap().last_activity -= Duration::from_secs(2);
        let locked = worker.expire_idle().unwrap().unwrap();
        assert_eq!(locked.reason, "idle");
        assert_eq!(worker.expire_idle().unwrap(), None);
    }

    #[test]
    fn policy_values_are_bounded() {
        let p = SessionPolicy::from_values(Some("0"), Some("yes"));
        assert_eq!(p.idle_seconds, 1200);
        assert!(!p.lock_on_focus_loss);
        let p = SessionPolicy::from_values(Some("60"), Some("true"));
        assert_eq!(p.idle_seconds, 60);
        assert!(p.lock_on_focus_loss);
    }
}

fn this_month() -> String {
    aureum_vault::today()[..7].to_owned()
}

#[tauri::command]
pub fn category_health(worker: State<'_>) -> CommandResult<Vec<aureum_vault::HealthProposal>> {
    worker.with(|v| v.category_health(&this_month()))
}

#[tauri::command]
pub fn accept_health_proposal(
    worker: State<'_>,
    key: String,
    choice: aureum_vault::HealthChoice,
) -> CommandResult<usize> {
    worker.with(|v| v.accept_health_proposal(&key, &this_month(), &choice))
}

#[tauri::command]
pub fn dismiss_health_proposal(worker: State<'_>, key: String) -> CommandResult<()> {
    worker.with(|v| v.dismiss_health_proposal(&key, &this_month()))
}

#[tauri::command]
pub fn income_streams(worker: State<'_>) -> CommandResult<Vec<aureum_vault::IncomeStream>> {
    worker.with(|v| v.income_streams())
}

#[tauri::command]
pub fn save_income_stream(
    worker: State<'_>,
    stream: aureum_vault::IncomeStream,
) -> CommandResult<i64> {
    worker.with(|v| v.save_income_stream(stream))
}

#[tauri::command]
pub fn delete_income_stream(worker: State<'_>, id: i64) -> CommandResult<()> {
    worker.with(|v| v.delete_income_stream(id))
}

#[tauri::command]
pub fn draft_income_streams(worker: State<'_>) -> CommandResult<Vec<aureum_vault::IncomeStream>> {
    worker.with(|v| v.draft_income_streams())
}

#[tauri::command]
pub fn match_income_streams(worker: State<'_>) -> CommandResult<usize> {
    worker.with(|v| v.match_income_streams())
}

#[tauri::command]
pub fn count_toward_income_stream(
    worker: State<'_>,
    transaction_id: i64,
    stream_id: Option<i64>,
) -> CommandResult<()> {
    worker.with(|v| v.count_toward_income_stream(transaction_id, stream_id))
}

#[tauri::command]
pub fn set_everyday_interest(
    worker: State<'_>,
    account_id: i64,
    everyday: bool,
) -> CommandResult<()> {
    worker.with(|v| v.set_everyday_interest(account_id, everyday))
}

#[tauri::command]
pub fn everyday_income(
    worker: State<'_>,
    month: String,
) -> CommandResult<aureum_vault::EverydayIncome> {
    worker.with(|v| v.everyday_income(&month, &aureum_vault::today()))
}
