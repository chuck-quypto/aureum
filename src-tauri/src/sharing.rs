//! A vault shared between two computers through a folder on the home
//! network, one person at a time. See `aureum_vault::share` for the files in
//! the shared folder; this module is the session side.
//!
//! The local vault folder stays the working copy. Unlocking checks the vault
//! out (takes the lock and copies the shared vault here if it changed);
//! locking, idling out, sleep and closing check it back in on a background
//! thread, and a check-in also happens every ten minutes while it is open.
//! The other computer can open a read-only copy meanwhile.

use crate::vault::{CommandResult, SessionStatus, State, UnlockError, Worker};
use aureum_vault::share::{self, Claim, Holder, Push, ShareInfo};
use aureum_vault::{LegacyTrimCutoff, LocalVault, Vault};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::MutexGuard,
    thread::JoinHandle,
    time::{Duration, Instant},
};

const SETTINGS_FILE: &str = "sharing.json";
const READ_ONLY_DIR: &str = "read-only-copy";
const CHECKIN_DIR: &str = "checkin";
const HEARTBEAT_EVERY: Duration = Duration::from_secs(60);
const CHECKIN_EVERY: Duration = Duration::from_secs(600);

/// Build metadata an install script may publish in the shared folder (`installer/latest.json`).
#[derive(Deserialize)]
struct SharedBuild {
    commit: String,
    commit_time: u64,
}

/// This computer's sharing settings, kept beside the local vault and never
/// copied to the shared folder.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Settings {
    pub shared_folder: Option<PathBuf>,
    pub name: Option<String>,
    /// The shared generation the local copy was taken from.
    pub base_generation: u64,
    /// True while checked out or when a closed copy still needs to be uploaded.
    pub dirty: bool,
    pub notice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stop_pending: Option<StopSharing>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StopSharing {
    holder: Holder,
    saved: String,
}

pub(crate) enum StopSharingAttempt {
    CheckedOut,
    Resume { take_over: bool },
}

#[derive(Clone, Debug)]
pub enum Mode {
    Local,
    CheckedOut(Holder),
    ReadOnly(String),
}

pub struct Sharing {
    path: PathBuf,
    pub settings: Settings,
    pub mode: Mode,
    /// `Vault::changes()` at the last save, to skip saving when nothing changed.
    pub baseline: u64,
    /// Save at the next check-in even if no row changed through this
    /// connection (a restore or passphrase change replaced the file).
    pub force_push: bool,
    last_heartbeat: Instant,
    last_checkin: Instant,
    pub saving: bool,
    seen: Seen,
}

/// What the shared folder looked like when it was last read.
#[derive(Clone, Debug, Default)]
struct Seen {
    reachable: Option<bool>,
    holder: Option<Holder>,
    info: Option<ShareInfo>,
    update: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct SharingStatus {
    pub folder: Option<String>,
    pub name: String,
    pub computer: String,
    /// `local`, `checked-out` or `read-only`.
    pub mode: &'static str,
    pub read_only_from: Option<String>,
    /// Someone else's lock, as last seen.
    pub holder: Option<Holder>,
    pub holder_stale: bool,
    pub last_saved: Option<ShareInfo>,
    pub reachable: Option<bool>,
    pub saving: bool,
    pub stop_pending: bool,
    pub notice: Option<String>,
    /// The other computer reports a newer build.
    pub update: bool,
}

impl Sharing {
    pub fn load(dir: &Path) -> Sharing {
        let path = dir.join(SETTINGS_FILE);
        let settings = Self::read_settings(&path).unwrap_or_default();
        Sharing {
            path,
            settings,
            mode: Mode::Local,
            baseline: 0,
            force_push: false,
            last_heartbeat: Instant::now(),
            last_checkin: Instant::now(),
            saving: false,
            seen: Seen::default(),
        }
    }

    pub fn save(&self) -> CommandResult<()> {
        self.write_settings(&self.settings)
    }

    fn write_settings(&self, settings: &Settings) -> CommandResult<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let text = serde_json::to_vec_pretty(settings).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &self.path).map_err(|e| e.to_string())
    }

    pub(crate) fn reload_settings(&mut self) -> CommandResult<()> {
        self.settings = Self::read_settings(&self.path)?;
        Ok(())
    }

    fn read_settings(path: &Path) -> CommandResult<Settings> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| "This computer's sharing settings are damaged.".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(format!(
                "Couldn't read this computer's sharing settings ({e})."
            )),
        }
    }

    pub fn name(&self) -> String {
        self.settings
            .name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .or_else(|| std::env::var("USERNAME").ok())
            .or_else(|| std::env::var("USER").ok())
            .unwrap_or_else(|| "Someone".into())
    }

    pub fn folder(&self) -> Option<&Path> {
        self.settings.shared_folder.as_deref()
    }

    pub fn is_shared(&self) -> bool {
        self.settings.shared_folder.is_some()
    }

    pub(crate) fn prepare_replacement(&mut self) -> CommandResult<()> {
        match &self.mode {
            Mode::ReadOnly(_) => Err("This is a read-only copy, so it can't be changed.".into()),
            Mode::Local if self.is_shared() => Err(crate::vault::LOCKED.into()),
            Mode::Local => Ok(()),
            Mode::CheckedOut(_) => {
                self.settings.dirty = true;
                self.save()
            }
        }
    }

    pub fn status(&self) -> SharingStatus {
        let my_computer = computer();
        let holder = self
            .seen
            .holder
            .clone()
            .filter(|h| !matches!(&self.mode, Mode::CheckedOut(me) if me.session == h.session))
            .filter(|h| h.computer != my_computer);
        SharingStatus {
            folder: self.folder().map(|p| p.display().to_string()),
            name: self.name(),
            computer: my_computer,
            mode: match self.mode {
                Mode::Local if self.is_shared() => "locked",
                Mode::Local => "local",
                Mode::CheckedOut(_) => "checked-out",
                Mode::ReadOnly(_) => "read-only",
            },
            read_only_from: match &self.mode {
                Mode::ReadOnly(from) => Some(from.clone()),
                _ => None,
            },
            holder_stale: holder
                .as_ref()
                .is_some_and(|h| h.is_stale(share::unix_now())),
            holder,
            last_saved: self.seen.info.clone().filter(|i| i.generation > 0),
            reachable: self.seen.reachable,
            saving: self.saving,
            stop_pending: self.settings.stop_pending.is_some(),
            notice: self.settings.notice.clone(),
            update: self.seen.update,
        }
    }

    /// Reads the lock and save counter from the shared folder.
    fn look(&mut self) {
        let Some(folder) = self.folder().map(Path::to_path_buf) else {
            self.seen = Seen::default();
            return;
        };
        if !folder.is_dir() {
            self.seen = Seen {
                reachable: Some(false),
                ..Seen::default()
            };
            return;
        }
        self.seen = Seen {
            reachable: Some(true),
            holder: share::holder(&folder).ok().flatten(),
            info: share::info(&folder).ok(),
            update: std::fs::read(folder.join("installer").join("latest.json"))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .is_some_and(newer_than_this_build),
        };
    }
}

fn newer_than_this_build(build: SharedBuild) -> bool {
    let built: u64 = env!("AUREUM_COMMIT_TIME").parse().unwrap_or(0);
    build.commit != env!("AUREUM_COMMIT") && build.commit_time > built
}

pub fn computer() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "this computer".into())
}

fn session_id() -> String {
    let mut bytes = [0u8; 8];
    let _ = getrandom::fill(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn app_version() -> String {
    format!("{} ({})", env!("CARGO_PKG_VERSION"), env!("AUREUM_COMMIT"))
}

fn unreachable(folder: &Path, e: impl std::fmt::Display) -> String {
    format!(
        "Can't reach the shared folder {}: {e}. Check that the other computer is on and awake, or open a read-only copy.",
        folder.display()
    )
}

pub fn held_message(h: &Holder) -> String {
    format!(
        "{} has the vault open on {}. You can open a read-only copy until they lock it.",
        h.name, h.computer
    )
}

#[cfg(all(test, not(windows)))]
static BLOCKED_UPLOADS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

fn upload(
    folder: &Path,
    source: &Path,
    closed: Option<&LocalVault>,
    me: &Holder,
    base: u64,
) -> CommandResult<u64> {
    #[cfg(all(test, not(windows)))]
    if BLOCKED_UPLOADS.lock().unwrap().iter().any(|p| p == folder) {
        return Err(
            "Couldn't save to the shared folder (simulated upload block). Your changes are safe on this computer and will be retried at the next check-in or unlock."
                .into(),
        );
    }
    let saved = aureum_vault::now_utc();
    let result = match closed {
        Some(closed) => share::push_locked(folder, closed, me, base, &saved),
        None => share::push(folder, source, me, base, &saved),
    };
    match result {
        Ok(Push::Saved(generation)) => Ok(generation),
        Ok(Push::Conflict) => Err(
            "Couldn't save because the shared vault changed or another session took over. Your changes are still on this computer. Unlock again to recover them.".into(),
        ),
        Err(e) => Err(format!(
            "Couldn't save to the shared folder ({e}). Your changes are safe on this computer and will be retried at the next check-in or unlock."
        )),
    }
}

impl Worker {
    pub(crate) fn sharing(&self) -> CommandResult<MutexGuard<'_, Sharing>> {
        self.sharing
            .lock()
            .map_err(|_| "The session is unavailable; restart Aureum.".to_owned())
    }

    pub(crate) fn checkin_slot(&self) -> CommandResult<MutexGuard<'_, Option<JoinHandle<()>>>> {
        self.checkin
            .lock()
            .map_err(|_| "Restart Aureum to resume shared vault check-ins.".into())
    }

    pub(crate) fn finish_checkin(&self) -> CommandResult<MutexGuard<'_, Option<JoinHandle<()>>>> {
        let mut slot = self.checkin_slot()?;
        self.join_checkin(&mut slot);
        Ok(slot)
    }

    pub(crate) fn join_checkin(&self, slot: &mut Option<JoinHandle<()>>) {
        if let Some(handle) = slot.take() {
            #[cfg(test)]
            (self.sharing_step)("waiting for checkin");
            let _ = handle.join();
        }
    }

    /// Waits for a check-in still copying to the shared folder.
    pub fn wait_for_checkin(&self) {
        drop(self.finish_checkin());
    }

    /// Records the snapshot's change count after the upload succeeds.
    /// A clean close only releases the shared lock.
    fn spawn_checkin(
        &self,
        folder: PathBuf,
        source: PathBuf,
        me: Holder,
        base: u64,
        snapshot_changes: Option<u64>,
        closed: Option<LocalVault>,
    ) -> JoinHandle<()> {
        let sharing = self.sharing.clone();
        #[cfg(test)]
        let step = self.sharing_step.clone();
        std::thread::spawn(move || {
            let release = closed.is_some();
            #[cfg(test)]
            if !release {
                step("periodic upload");
            }
            let result = match snapshot_changes {
                Some(changes) => upload(&folder, &source, closed.as_ref(), &me, base)
                    .map(|generation| Some((generation, changes))),
                None => Ok(None),
            };
            let Ok(mut s) = sharing.lock() else { return };
            s.saving = false;
            // A replaced vault may still have the old change count when its push fails.
            s.force_push |= result.is_err();
            match result {
                Ok(saved) => {
                    if let Some((generation, changes)) = saved {
                        s.settings.base_generation = generation;
                        s.baseline = changes;
                        s.force_push = false;
                        if s.settings
                            .notice
                            .as_deref()
                            .is_some_and(|n| n.starts_with("Couldn't save"))
                        {
                            s.settings.notice = None;
                        }
                    }
                    if release {
                        s.settings.dirty = false;
                        let _ = share::release(&folder, &me.session);
                    }
                }
                Err(notice) => s.settings.notice = Some(notice),
            }
            let _ = s.save();
            // The next process must read the outcome of this check-in before opening the vault.
            drop(closed);
        })
    }

    pub(crate) fn checkin_closed(
        &self,
        vault: Vault,
        me: Holder,
        slot: &mut Option<JoinHandle<()>>,
    ) -> CommandResult<()> {
        // The session is already locked. Use the last upload's actual result.
        self.join_checkin(slot);
        let mut s = self.sharing()?;
        let folder = s.folder().ok_or("Sharing is off.")?.to_owned();
        let changes = vault.changes();
        let pending = (s.force_push || changes != s.baseline).then_some(changes);
        let closed = match vault.close_with_ownership() {
            Ok(closed) => closed,
            Err(e) => {
                s.settings.notice = Some(format!(
                    "Couldn't close the vault cleanly ({e}). Your changes are kept on this computer and will be saved the next time you unlock."
                ));
                return s.save();
            }
        };
        s.saving = true;
        let base = s.settings.base_generation;
        *slot = Some(self.spawn_checkin(folder, self.dir.clone(), me, base, pending, Some(closed)));
        Ok(())
    }

    /// Unlock for a shared vault: check out (or take over), bring the local
    /// copy up to date, and open it.
    pub(crate) fn unlock_shared(
        &self,
        mut s: MutexGuard<'_, Sharing>,
        local: LocalVault,
        passphrase: &str,
        take_over: bool,
        cutoffs: &[LegacyTrimCutoff],
    ) -> Result<SessionStatus, UnlockError> {
        let folder = s
            .folder()
            .map(Path::to_path_buf)
            .ok_or_else(|| "Sharing is off.".to_owned())?;
        if !folder.is_dir() {
            s.look();
            return Err(unreachable(&folder, "the folder is not there").into());
        }
        let me = Holder {
            name: s.name(),
            computer: computer(),
            session: session_id(),
            app_version: app_version(),
            since: aureum_vault::now_utc(),
            heartbeat: 0,
        };
        match share::claim(&folder, &me, take_over) {
            Ok(Claim::Claimed) => {}
            Ok(Claim::Held(h)) => {
                let message = held_message(&h);
                s.look();
                return Err(message.into());
            }
            Err(e) => return Err(unreachable(&folder, e).into()),
        }
        let opened = (|| {
            let mut vault = self.check_out(&mut s, local, &folder, &me, passphrase, cutoffs)?;
            vault.meta_set("session_user", &me.name)?;
            let mut session = self.guard()?;
            let settings = Settings {
                dirty: true,
                ..s.settings.clone()
            };
            s.write_settings(&settings)?;
            s.settings = settings;
            s.baseline = vault.changes();
            s.force_push = !cutoffs.is_empty();
            s.mode = Mode::CheckedOut(me.clone());
            s.last_heartbeat = Instant::now();
            s.last_checkin = Instant::now();
            session.open(vault);
            Ok(())
        })();
        if let Err(error) = opened {
            let _ = share::release(&folder, &me.session);
            s.look();
            return Err(error);
        }
        s.look();
        drop(s);
        Ok(self.status()?)
    }

    fn check_out(
        &self,
        s: &mut Sharing,
        mut local: LocalVault,
        folder: &Path,
        me: &Holder,
        passphrase: &str,
        cutoffs: &[LegacyTrimCutoff],
    ) -> Result<Vault, UnlockError> {
        let shared = share::info(folder).map_err(|e| unreachable(folder, e))?;
        if s.settings.dirty
            && Vault::exists(&self.dir)
            && shared.generation == s.settings.base_generation
        {
            // Changes from a session that couldn't save: replay any WAL before uploading.
            local = local
                .open_with_trim_cutoff(passphrase, cutoffs)?
                .close_with_ownership()?;
            s.settings.base_generation =
                upload(folder, &self.dir, Some(&local), me, shared.generation)?;
            s.settings.notice = None;
            s.settings.dirty = false;
            s.save()?;
        }
        let shared = share::info(folder).map_err(|e| unreachable(folder, e))?;
        let vault = if !Vault::exists(&self.dir) || shared.generation != s.settings.base_generation
        {
            let (generation, vault, kept) = share::checkout_with_trim_cutoff(
                folder,
                local,
                passphrase,
                s.settings.dirty,
                cutoffs,
            )?;
            if let Some(id) = kept {
                s.settings.notice = Some(format!(
                    "{} saved the shared vault after this computer's last changes, so those changes could not be merged. They are kept as backup {id} in Settings, Backups.",
                    if shared.saved_by.is_empty() {
                        "Someone"
                    } else {
                        &shared.saved_by
                    },
                ));
            }
            s.settings.base_generation = generation;
            s.settings.dirty = false;
            s.save()?;
            vault
        } else {
            local.open_with_trim_cutoff(passphrase, cutoffs)?
        };
        vault.backup("automatic")?;
        Ok(vault)
    }

    /// Opens a copy that can't be changed: the shared vault as last saved,
    /// or this computer's last copy when the shared folder can't be reached.
    pub(crate) fn unlock_read_only(
        &self,
        passphrase: &str,
        cutoffs: &[LegacyTrimCutoff],
    ) -> Result<SessionStatus, UnlockError> {
        let mut s = self.sharing()?;
        let copy = self.dir.join(READ_ONLY_DIR);
        s.look();
        let from = match s.folder().map(|folder| (folder, share::has_vault(folder))) {
            Some((folder, Ok(true))) => {
                share::pull(folder, &copy).map_err(|e| unreachable(folder, e))?;
                let info = s.seen.info.clone().unwrap_or_default();
                if info.saved.is_empty() {
                    "the shared folder".to_owned()
                } else {
                    format!(
                        "the shared folder, saved by {} at {}",
                        info.saved_by, info.saved
                    )
                }
            }
            _ if Vault::exists(&self.dir) => {
                share::copy_local(&self.dir, &copy).map_err(|e| e.to_string())?;
                "this computer's last copy".to_owned()
            }
            Some((folder, Err(e))) => return Err(unreachable(folder, e).into()),
            _ => return Err("There is no vault to open.".to_owned().into()),
        };
        let vault = LocalVault::lock(&copy)?.open_with_trim_cutoff(passphrase, cutoffs)?;
        vault.set_read_only()?;
        s.mode = Mode::ReadOnly(from);
        self.guard()?.open(vault);
        drop(s);
        Ok(self.status()?)
    }

    /// Runs every second while Aureum is open: keeps the lock fresh, saves to
    /// the shared folder every ten minutes, and locks if the vault was taken
    /// over. Returns a status only when it locked the vault.
    pub fn tick_sharing(&self) -> Option<SessionStatus> {
        let _transition = self.vault_transition.try_lock().ok()?;
        let mut checkin = self.checkin.try_lock().ok()?;
        let mut s = self.sharing.try_lock().ok()?;
        let Mode::CheckedOut(me) = s.mode.clone() else {
            return None;
        };
        let folder = s.folder()?.to_path_buf();
        if s.last_heartbeat.elapsed() >= HEARTBEAT_EVERY {
            s.last_heartbeat = Instant::now();
            if let Ok(false) = share::heartbeat(&folder, &me.session) {
                // Taken over (after a long network outage): stop without saving.
                // The local copy stays dirty, so the next unlock keeps it as a backup.
                s.mode = Mode::Local;
                s.settings.notice = Some(
                    "Someone else took over the shared vault while this computer couldn't reach it, so it was locked here. Unlock again to get their copy; anything changed here since the last save will be kept as a backup.".into(),
                );
                let _ = s.save();
                s.look();
                drop(s);
                let vault = {
                    let mut session = self.guard().ok()?;
                    session.reason = "taken-over";
                    session.take_vault()
                };
                if let Some(v) = vault {
                    let _ = v.close();
                }
                return self.status().ok();
            }
        }
        if s.last_checkin.elapsed() >= CHECKIN_EVERY && !s.saving {
            s.last_checkin = Instant::now();
            let snapshot = self.dir.join(CHECKIN_DIR);
            let changes = {
                let session = self.guard().ok()?;
                let vault = session.vault.as_ref()?;
                if vault.changes() == s.baseline && !s.force_push {
                    return None;
                }
                vault.snapshot_to(&snapshot).ok()?;
                vault.changes()
            };
            s.saving = true;
            let base = s.settings.base_generation;
            *checkin = Some(self.spawn_checkin(folder, snapshot, me, base, Some(changes), None));
        }
        None
    }

    /// Shared-vault settings belong to the owner's installation. The demo is a
    /// separate fictional vault, so it may not share itself or change them.
    fn refuse_in_demo(&self) -> CommandResult<()> {
        let demo = self
            .guard()?
            .vault
            .as_ref()
            .is_some_and(|v| v.dir() == self.demo_dir() || v.is_demo().unwrap_or(false));
        if demo {
            return Err(
                "Shared-vault settings can't be changed in the demo. Leave the demo first.".into(),
            );
        }
        Ok(())
    }

    pub(crate) fn sharing_status(&self) -> SharingStatus {
        self.sharing
            .lock()
            .map(|s| s.status())
            .unwrap_or_else(|_| Sharing::load(&self.dir).status())
    }

    /// Moves this computer's open vault into `folder` and keeps working on it
    /// checked out.
    pub fn start_sharing(&self, folder: PathBuf) -> CommandResult<SessionStatus> {
        let _transition = self.begin_transition()?;
        self.refuse_in_demo()?;
        let mut s = self.sharing()?;
        if s.is_shared() || !matches!(s.mode, Mode::Local) {
            return Err("This computer already uses a shared vault.".into());
        }
        if !folder.is_dir() {
            return Err(unreachable(&folder, "the folder is not there"));
        }
        if share::has_vault(&folder).map_err(|e| unreachable(&folder, e))? {
            return Err("That folder already holds an Aureum vault. To use it, lock Aureum and choose \u{201c}Use a vault in a shared folder\u{201d}.".into());
        }
        let me = Holder {
            name: s.name(),
            computer: computer(),
            session: session_id(),
            app_version: app_version(),
            since: aureum_vault::now_utc(),
            heartbeat: 0,
        };
        match share::claim(&folder, &me, false).map_err(|e| unreachable(&folder, e))? {
            Claim::Claimed => {}
            Claim::Held(h) => return Err(held_message(&h)),
        }
        let snapshot = self.dir.join(CHECKIN_DIR);
        let result = (|| {
            let changes = self.with(|v| {
                v.snapshot_to(&snapshot)?;
                Ok(v.changes())
            })?;
            match share::push_initial(&folder, &snapshot, &me, &aureum_vault::now_utc())
                .map_err(|e| unreachable(&folder, e))?
            {
                Push::Saved(g) => Ok((g, changes)),
                Push::Conflict => {
                    Err("Someone else started using that folder; try again.".to_owned())
                }
            }
        })();
        let (generation, changes) = match result {
            Ok(r) => r,
            Err(e) => {
                let _ = share::release(&folder, &me.session);
                return Err(e);
            }
        };
        s.settings.shared_folder = Some(folder);
        s.settings.base_generation = generation;
        s.settings.dirty = true;
        s.settings.notice = None;
        s.baseline = changes;
        s.mode = Mode::CheckedOut(me);
        s.last_heartbeat = Instant::now();
        s.last_checkin = Instant::now();
        s.save()?;
        s.look();
        drop(s);
        self.status()
    }

    /// Points this computer at a vault someone else already put in `folder`.
    /// Any vault already here is kept as a backup first.
    pub fn use_shared_vault(&self, folder: PathBuf) -> CommandResult<SessionStatus> {
        let _transition = self.begin_transition()?;
        let mut slot = self.checkin_slot()?;
        if self.guard()?.vault.is_some() {
            return Err("Lock Aureum first.".into());
        }
        self.join_checkin(&mut slot);
        let mut s = self.sharing()?;
        if !folder.is_dir() {
            return Err(unreachable(&folder, "the folder is not there"));
        }
        if !share::has_vault(&folder).map_err(|e| unreachable(&folder, e))? {
            return Err("There is no Aureum vault in that folder yet. On the computer that has the vault, open Settings, Shared vault, and choose \u{201c}Move my vault to this folder\u{201d}.".into());
        }
        let kept =
            aureum_vault::set_aside(&self.dir, "before-sharing").map_err(|e| e.to_string())?;
        let previous = s.settings.clone();
        s.settings.shared_folder = Some(folder);
        s.settings.base_generation = 0;
        s.settings.dirty = false;
        s.settings.notice = kept.as_ref().map(|b| {
            format!(
                "The vault that was on this computer is kept as backup {}.",
                b.id
            )
        });
        if let Err(error) = s.save() {
            s.settings = previous;
            if let Some(backup) = kept
                && let Err(recovery) = aureum_vault::restore_set_aside(&self.dir, &backup.id)
            {
                return Err(format!(
                    "Could not save sharing settings ({error}) or restore the local vault ({recovery}). The vault is kept as backup {}.",
                    backup.id
                ));
            }
            return Err(format!("Could not save sharing settings. {error}"));
        }
        s.mode = Mode::Local;
        s.look();
        drop(s);
        self.status()
    }

    /// Stops using the shared folder on this computer. The local copy (saved
    /// to the folder first, when it is checked out) carries on as a vault of
    /// its own; the shared folder is left as it is for the other computer.
    pub fn stop_sharing(&self) -> CommandResult<SessionStatus> {
        let _transition = self.begin_transition()?;
        self.refuse_in_demo()?;
        let _checkin = self.finish_checkin()?;
        let mut s = self.sharing()?;
        if let Mode::ReadOnly(_) = s.mode {
            return Err("Lock the read-only copy first.".into());
        }
        let mut session = self.guard()?;
        let _ownership = if session.vault.is_none() {
            std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
            let local = LocalVault::lock(&self.dir).map_err(|e| e.to_string())?;
            s.reload_settings()?;
            if !self.finish_stop_sharing(&mut s, StopSharingAttempt::Resume { take_over: false })?
                && s.settings.dirty
            {
                return Err(
                    "Unlock the local vault to recover its changes before you stop sharing.".into(),
                );
            }
            Some(local)
        } else {
            None
        };
        if let Mode::CheckedOut(me) = &s.mode {
            let snapshot = self.dir.join(CHECKIN_DIR);
            session
                .active_vault()?
                .snapshot_to(&snapshot)
                .map_err(|e| e.to_string())?;
            let save_id = getrandom::u64()
                .map_err(|e| format!("Couldn't prepare the final shared save ({e})."))?;
            // The fractional timestamp identifies this publication after a restart.
            let saved = format!(
                "{}.000{save_id:020}Z",
                aureum_vault::now_utc().trim_end_matches('Z')
            );
            let pending = Settings {
                stop_pending: Some(StopSharing {
                    holder: me.clone(),
                    saved,
                }),
                ..s.settings.clone()
            };
            s.write_settings(&pending)?;
            s.settings = pending;
            #[cfg(test)]
            (self.sharing_step)("stop sharing recorded");
            match self.finish_stop_sharing(&mut s, StopSharingAttempt::CheckedOut) {
                Ok(true) => {}
                Ok(false) => return Err("Someone else took over the shared vault; unlock again before you stop sharing.".into()),
                Err(error) => {
                    // The recorded snapshot must remain the last edit until it is published.
                    s.mode = Mode::Local;
                    session.reason = "stop-sharing";
                    drop(session.take_vault());
                    return Err(error);
                }
            }
        } else if s.is_shared() {
            let settings = Settings {
                name: s.settings.name.clone(),
                ..Settings::default()
            };
            s.write_settings(&settings)?;
            s.settings = settings;
            s.look();
        }
        drop(session);
        drop(s);
        self.status()
    }

    // Called with local ownership and the sharing transition held.
    pub(crate) fn finish_stop_sharing(
        &self,
        s: &mut Sharing,
        attempt: StopSharingAttempt,
    ) -> CommandResult<bool> {
        let Some(stop) = &s.settings.stop_pending else {
            return Ok(false);
        };
        let folder = s
            .folder()
            .ok_or("The final shared save is missing its folder.")?;
        if !share::has_vault(folder).map_err(|e| unreachable(folder, e))? {
            return Err(unreachable(folder, "the shared vault is unavailable"));
        }
        let base = s.settings.base_generation;
        let recognized = if let StopSharingAttempt::Resume { take_over } = attempt {
            let info = share::info(folder).map_err(|e| unreachable(folder, e))?;
            if info.generation != base {
                Some(
                    base.checked_add(1) == Some(info.generation)
                        && info.saved == stop.saved
                        && info.computer == stop.holder.computer,
                )
            } else {
                match share::claim(folder, &stop.holder, take_over)
                    .map_err(|e| unreachable(folder, e))?
                {
                    Claim::Claimed => None,
                    Claim::Held(holder) => return Err(held_message(&holder)),
                }
            }
        } else {
            None
        };
        let published = match recognized {
            Some(published) => published,
            None => matches!(
                share::push(
                    folder,
                    &self.dir.join(CHECKIN_DIR),
                    &stop.holder,
                    base,
                    &stop.saved
                )
                .map_err(|e| unreachable(folder, e))?,
                Push::Saved(_)
            ),
        };
        let settings = if published {
            #[cfg(test)]
            (self.sharing_step)("stop sharing published");
            Settings {
                name: s.settings.name.clone(),
                ..Settings::default()
            }
        } else {
            Settings {
                stop_pending: None,
                ..s.settings.clone()
            }
        };
        s.write_settings(&settings)?;
        if published {
            let _ = share::release(folder, &stop.holder.session);
            s.mode = Mode::Local;
        }
        s.settings = settings;
        s.look();
        Ok(published)
    }

    pub fn set_sharing_name(&self, name: String) -> CommandResult<SessionStatus> {
        let name = name.trim().to_owned();
        if name.is_empty() || name.chars().count() > 40 {
            return Err("Use a name of 1 to 40 characters.".into());
        }
        self.edit_sharing_settings(|settings| settings.name = Some(name))
    }

    /// Re-reads the shared folder for the status shown before unlocking.
    pub fn refresh_sharing(&self) {
        if let Ok(mut s) = self.sharing() {
            s.look();
        }
    }

    pub fn dismiss_sharing_notice(&self) -> CommandResult<SessionStatus> {
        self.edit_sharing_settings(|settings| settings.notice = None)
    }

    fn edit_sharing_settings(
        &self,
        edit: impl FnOnce(&mut Settings),
    ) -> CommandResult<SessionStatus> {
        let _transition = self.begin_transition()?;
        self.refuse_in_demo()?;
        let _checkin = self.finish_checkin()?;
        {
            let mut s = self.sharing()?;
            let mut session = self.guard()?;
            let owns_local_vault = session
                .vault
                .as_ref()
                .is_some_and(|v| v.dir() == self.dir.as_path());
            let _ownership = if owns_local_vault {
                None
            } else {
                std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
                Some(LocalVault::lock(&self.dir).map_err(|e| e.to_string())?)
            };
            s.reload_settings()?;
            let previous = s.settings.clone();
            edit(&mut s.settings);
            if let Err(error) = s.save() {
                s.settings = previous;
                return Err(error);
            }
            if owns_local_vault
                && s.settings.name != previous.name
                && let Ok(vault) = session.active_vault()
            {
                // Edits from now on carry the new name.
                let _ = vault.meta_set("session_user", &s.name());
            }
        }
        self.status()
    }
}

#[tauri::command]
pub async fn start_sharing(worker: State<'_>, folder: String) -> CommandResult<SessionStatus> {
    worker.start_sharing(PathBuf::from(folder.trim()))
}

#[tauri::command]
pub async fn use_shared_vault(worker: State<'_>, folder: String) -> CommandResult<SessionStatus> {
    worker.use_shared_vault(PathBuf::from(folder.trim()))
}

#[tauri::command]
pub async fn stop_sharing<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    worker: State<'_>,
) -> CommandResult<SessionStatus> {
    use tauri::Emitter;
    let result = worker.stop_sharing();
    if result.is_err()
        && let Ok(status) = worker.status()
        && status.reason == "stop-sharing"
        && !status.unlocked
    {
        let _ = app.emit("vault-locked", &status);
    }
    result
}

#[tauri::command]
pub async fn set_sharing_name(worker: State<'_>, name: String) -> CommandResult<SessionStatus> {
    worker.set_sharing_name(name)
}

#[tauri::command]
pub async fn dismiss_sharing_notice(worker: State<'_>) -> CommandResult<SessionStatus> {
    worker.dismiss_sharing_notice()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::SessionPolicy;
    use std::sync::{Arc, Mutex, mpsc};

    // Pause only this worker clone at a lifecycle boundary. A timeout makes a
    // missing handoff fail the test instead of hanging the test process.
    const TIMEOUT: Duration = Duration::from_secs(30);

    fn pause_at(w: &mut Worker, step: &'static str) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered, waiting) = mpsc::channel();
        let (resume, resumed) = mpsc::channel();
        let resumed = Mutex::new(resumed);
        w.sharing_step = Arc::new(move |at| {
            if at == step {
                entered.send(()).unwrap();
                resumed.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
            }
        });
        (waiting, resume)
    }

    fn worker(root: &Path, name: &str) -> Worker {
        let w = Worker::start(root.join(name), SessionPolicy::default()).unwrap();
        w.set_sharing_name(name.into()).unwrap();
        w
    }

    /// Two "computers" on one machine: the test gives each its own computer
    /// name by editing the lock between steps, since both read COMPUTERNAME.
    fn pretend_other_computer(folder: &Path) {
        if let Some(mut h) = share::holder(folder).unwrap() {
            h.computer = "OTHER-PC".into();
            std::fs::write(
                folder.join(share::LOCK_FILE),
                serde_json::to_vec(&h).unwrap(),
            )
            .unwrap();
        }
    }

    fn periodic_checkin(worker: &Worker) {
        worker.sharing().unwrap().last_checkin = Instant::now() - CHECKIN_EVERY;
        worker.tick_sharing();
        worker.wait_for_checkin();
    }

    fn vault_and_share(root: &Path) -> (Worker, PathBuf) {
        let folder = root.join("share");
        std::fs::create_dir(&folder).unwrap();
        let alex = worker(root, "alex");
        alex.create("correct horse").unwrap();
        (alex, folder)
    }

    struct UploadBlocker {
        #[cfg(windows)]
        _pin: std::fs::File,
        #[cfg(not(windows))]
        folder: PathBuf,
    }

    #[cfg(not(windows))]
    impl Drop for UploadBlocker {
        fn drop(&mut self) {
            BLOCKED_UPLOADS
                .lock()
                .unwrap()
                .retain(|p| p != &self.folder);
        }
    }

    fn block_upload(folder: &Path) -> UploadBlocker {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let _pin = std::fs::File::options()
                .read(true)
                .share_mode(1)
                .open(folder.join(share::INFO_FILE))
                .unwrap();
            UploadBlocker { _pin }
        }
        #[cfg(not(windows))]
        {
            let folder = folder.to_path_buf();
            BLOCKED_UPLOADS.lock().unwrap().push(folder.clone());
            UploadBlocker { folder }
        }
    }

    fn shared_note(folder: &Path) -> Option<String> {
        let copy = tempfile::tempdir().unwrap();
        share::pull(folder, copy.path()).unwrap();
        let vault = Vault::open(copy.path(), "correct horse").unwrap();
        vault.meta_get("note").unwrap()
    }

    #[test]
    fn failed_periodic_checkin_retries_without_another_edit() {
        let root = tempfile::tempdir().unwrap();
        let (alex, folder) = vault_and_share(root.path());
        alex.start_sharing(folder.clone()).unwrap();
        alex.with(|v| v.meta_set("note", "retry me")).unwrap();

        let blocked = block_upload(&folder);
        periodic_checkin(&alex);
        assert_eq!(share::info(&folder).unwrap().generation, 1);
        let notice = alex.status().unwrap().sharing.notice.unwrap();
        assert!(notice.contains("Couldn't save"), "{notice}");

        drop(blocked);
        periodic_checkin(&alex);
        assert_eq!(share::info(&folder).unwrap().generation, 2);
        assert_eq!(shared_note(&folder).as_deref(), Some("retry me"));

        alex.lock("manual").unwrap();
        alex.wait_for_checkin();
        assert_eq!(share::info(&folder).unwrap().generation, 2);
    }

    #[test]
    fn closing_during_periodic_checkin_saves_the_latest_edit() {
        let root = tempfile::tempdir().unwrap();
        let (alex, folder) = vault_and_share(root.path());
        alex.start_sharing(folder.clone()).unwrap();
        alex.with(|v| v.meta_set("note", "snapshot")).unwrap();
        alex.sharing().unwrap().last_checkin = Instant::now() - CHECKIN_EVERY;
        alex.tick_sharing();

        alex.with(|v| v.meta_set("note", "later edit")).unwrap();
        alex.lock("manual").unwrap();
        alex.wait_for_checkin();
        assert_eq!(share::info(&folder).unwrap().generation, 3);
        assert!(share::holder(&folder).unwrap().is_none());
        assert_eq!(shared_note(&folder).as_deref(), Some("later edit"));
    }

    #[test]
    fn unsent_restore_survives_failed_checkins_and_restart() {
        let root = tempfile::tempdir().unwrap();
        let (alex, folder) = vault_and_share(root.path());
        alex.with(|v| v.meta_set("note", "restored")).unwrap();
        let restored = alex.with(|v| v.backup("manual")).unwrap();
        alex.with(|v| v.meta_set("note", "original")).unwrap();
        let original = alex.with(|v| v.backup("manual")).unwrap();
        alex.restore(&original.id, "correct horse").unwrap();
        alex.start_sharing(folder.clone()).unwrap();

        // Restoring changes the file even when the new connection reports the same count.
        let original_count = alex.with(|v| Ok(v.changes())).unwrap();
        alex.restore(&restored.id, "correct horse").unwrap();
        assert_eq!(alex.with(|v| Ok(v.changes())).unwrap(), original_count);
        std::fs::remove_file(folder.join(share::LOCK_FILE)).unwrap();
        periodic_checkin(&alex);
        let notice = alex.status().unwrap().sharing.notice.unwrap();
        assert!(notice.contains("took over"), "{notice}");
        alex.lock("manual").unwrap();
        alex.wait_for_checkin();
        assert_eq!(share::info(&folder).unwrap().generation, 1);
        assert!(Sharing::load(&alex.dir).settings.dirty);
        drop(alex);

        let blocked = block_upload(&folder);
        let reopened = Worker::start(root.path().join("alex"), SessionPolicy::default()).unwrap();
        let error = reopened.unlock("correct horse").unwrap_err();
        assert!(error.contains("Couldn't save"), "{error}");
        drop(blocked);
        reopened.unlock("correct horse").unwrap();
        assert_eq!(share::info(&folder).unwrap().generation, 2);
        assert_eq!(shared_note(&folder).as_deref(), Some("restored"));
        reopened.lock("manual").unwrap();
        reopened.wait_for_checkin();
        assert_eq!(share::info(&folder).unwrap().generation, 2);
        assert!(!Sharing::load(&reopened.dir).settings.dirty);
    }

    #[test]
    fn failed_restore_leaves_the_session_locked_and_pending_recovery() {
        let root = tempfile::tempdir().unwrap();
        let (alex, folder) = vault_and_share(root.path());
        let backup = alex.with(|v| v.backup("manual")).unwrap();
        alex.start_sharing(folder.clone()).unwrap();
        // The backup passes preflight, but saving the current key during restore fails.
        std::fs::remove_file(alex.dir.join(aureum_vault::KEY_FILE)).unwrap();
        assert!(alex.restore(&backup.id, "correct horse").is_err());
        assert_eq!(alex.status().unwrap().sharing.mode, "locked");
        assert_eq!(
            alex.with(|v| v.accounts()).unwrap_err(),
            "The vault is locked."
        );
        assert!(Sharing::load(&alex.dir).settings.dirty);
        assert_eq!(share::info(&folder).unwrap().generation, 1);
    }

    #[test]
    fn session_lock_during_restore_waiting_for_periodic_upload_stays_locked() {
        let root = tempfile::tempdir().unwrap();
        let (alex, folder) = vault_and_share(root.path());
        let backup = alex.with(|v| v.backup("manual")).unwrap();
        alex.start_sharing(folder.clone()).unwrap();
        alex.with(|v| v.meta_set("note", "before restore")).unwrap();

        let mut periodic = alex.clone();
        let (upload, release_upload) = pause_at(&mut periodic, "periodic upload");
        periodic.sharing().unwrap().last_checkin = Instant::now() - CHECKIN_EVERY;
        periodic.tick_sharing();
        upload.recv_timeout(TIMEOUT).unwrap();

        let mut restoring = alex.clone();
        let (waiting, resume_restore) = pause_at(&mut restoring, "waiting for checkin");
        let restore = std::thread::spawn(move || restoring.restore(&backup.id, "correct horse"));
        waiting.recv_timeout(TIMEOUT).unwrap();
        resume_restore.send(()).unwrap();

        let mut locking = alex.clone();
        let (requested, resume_close) = pause_at(&mut locking, "lock requested");
        let close = std::thread::spawn(move || locking.lock("session-lock"));
        requested.recv_timeout(TIMEOUT).unwrap();
        assert!(!alex.status().unwrap().unlocked);
        assert_eq!(
            alex.with(|v| v.accounts()).unwrap_err(),
            "The vault is locked."
        );
        resume_close.send(()).unwrap();
        release_upload.send(()).unwrap();
        let restored = restore.join().unwrap();
        close.join().unwrap().unwrap();
        alex.wait_for_checkin();
        assert_eq!(
            alex.with(|v| v.accounts()).unwrap_err(),
            "The vault is locked."
        );
        assert_eq!(alex.status().unwrap().reason, "session-lock");
        assert_eq!(restored.unwrap_err(), "The vault is locked.");
        assert_eq!(shared_note(&folder).as_deref(), Some("before restore"));
        assert!(share::holder(&folder).unwrap().is_none());
    }

    #[test]
    fn unlock_after_vault_removal_owns_the_next_checkin() {
        let root = tempfile::tempdir().unwrap();
        let (alex, folder) = vault_and_share(root.path());
        alex.start_sharing(folder.clone()).unwrap();
        let old_holder = share::holder(&folder).unwrap().unwrap();
        alex.with(|v| v.meta_set("note", "old checkout")).unwrap();

        let mut locking = alex.clone();
        let (removed, resume) = pause_at(&mut locking, "vault removed");
        let close = std::thread::spawn(move || locking.lock("manual"));
        removed.recv_timeout(TIMEOUT).unwrap();
        assert_eq!(
            alex.with(|v| v.accounts()).unwrap_err(),
            "The vault is locked."
        );
        let reserved = alex.checkin.try_lock().is_err();
        let unlocking = alex.clone();
        let (started, starting) = mpsc::channel();
        let unlock = std::thread::spawn(move || {
            started.send(()).unwrap();
            unlocking.unlock("correct horse")
        });
        starting.recv_timeout(TIMEOUT).unwrap();
        resume.send(()).unwrap();
        close.join().unwrap().unwrap();
        assert!(unlock.join().unwrap().unwrap().unlocked);
        assert!(
            reserved,
            "close must reserve the checkout before removing the vault"
        );
        assert_ne!(
            share::holder(&folder).unwrap().unwrap().session,
            old_holder.session
        );
        assert_eq!(alex.status().unwrap().sharing.mode, "checked-out");
        assert_eq!(shared_note(&folder).as_deref(), Some("old checkout"));
        alex.with(|v| v.meta_set("note", "new checkout")).unwrap();
        alex.lock("manual").unwrap();
        alex.wait_for_checkin();
        assert!(share::holder(&folder).unwrap().is_none());
        assert_eq!(shared_note(&folder).as_deref(), Some("new checkout"));
    }

    #[test]
    fn close_during_equal_count_rekey_publishes_the_new_passphrase_to_the_next_worker() {
        let root = tempfile::tempdir().unwrap();
        let (alex, folder) = vault_and_share(root.path());
        alex.change_passphrase("correct horse", "first shared passphrase")
            .unwrap();
        alex.start_sharing(folder.clone()).unwrap();
        let original_count = alex.with(|v| Ok(v.changes())).unwrap();

        let mut changing = alex.clone();
        let (rekeyed, resume) = pause_at(&mut changing, "vault rekeyed");
        let rekey = std::thread::spawn(move || {
            changing.change_passphrase("first shared passphrase", "new shared passphrase")
        });
        rekeyed.recv_timeout(TIMEOUT).unwrap();
        let guarded = alex.session.try_lock().is_err();
        let locking = alex.clone();
        let (started, starting) = mpsc::channel();
        let close = std::thread::spawn(move || {
            started.send(()).unwrap();
            locking.lock("session-lock")
        });
        starting.recv_timeout(TIMEOUT).unwrap();
        resume.send(()).unwrap();
        rekey.join().unwrap().unwrap();
        close.join().unwrap().unwrap();
        alex.wait_for_checkin();
        assert!(
            guarded,
            "keep the vault guarded until the replacement is pending"
        );
        assert_eq!(alex.sharing().unwrap().baseline, original_count);
        drop(alex);

        let pat = worker(root.path(), "pat");
        pat.use_shared_vault(folder.clone()).unwrap();
        assert_eq!(
            pat.unlock("first shared passphrase").unwrap_err(),
            "That passphrase does not open this vault."
        );
        pat.unlock("new shared passphrase").unwrap();
        pat.lock("manual").unwrap();
        pat.wait_for_checkin();

        let reopened = Worker::start(root.path().join("alex"), SessionPolicy::default()).unwrap();
        reopened.unlock("new shared passphrase").unwrap();
        assert_eq!(share::info(&folder).unwrap().generation, 2);
        let copy = root.path().join("copy");
        share::pull(&folder, &copy).unwrap();
        Vault::open(&copy, "new shared passphrase").unwrap();
    }

    #[test]
    fn shared_build_notice_only_needs_version_metadata() {
        let root = tempfile::tempdir().unwrap();
        let mut sharing = Sharing::load(root.path());
        let folder = root.path().join("share");
        let installer = folder.join("installer");
        std::fs::create_dir_all(&installer).unwrap();
        sharing.settings.shared_folder = Some(folder);
        let manifest = installer.join("latest.json");
        let mut metadata = serde_json::json!({ "commit": "other-build", "commit_time": u64::MAX });

        std::fs::write(&manifest, metadata.to_string()).unwrap();
        sharing.look();
        assert!(sharing.status().update);

        // Older publishers include an executable filename. It is irrelevant to the notice.
        metadata["file"] = "unused/legacy-setup.exe".into();
        metadata["version"] = "0.1.0".into();
        std::fs::write(&manifest, metadata.to_string()).unwrap();
        sharing.look();
        assert!(sharing.status().update);

        metadata["commit"] = env!("AUREUM_COMMIT").into();
        std::fs::write(&manifest, metadata.to_string()).unwrap();
        sharing.look();
        assert!(!sharing.status().update);
    }

    #[test]
    fn rekey_keeps_the_current_passphrase_if_pending_changes_cannot_be_recorded() {
        let root = tempfile::tempdir().unwrap();
        let (alex, folder) = vault_and_share(root.path());
        alex.start_sharing(folder.clone()).unwrap();
        let blocked = alex.dir.join("sharing.json.tmp");
        std::fs::create_dir(&blocked).unwrap();
        assert!(
            alex.change_passphrase("correct horse", "new shared passphrase")
                .is_err()
        );
        std::fs::remove_dir(blocked).unwrap();
        alex.lock("manual").unwrap();
        alex.wait_for_checkin();
        assert_eq!(share::info(&folder).unwrap().generation, 1);
        Vault::open(&alex.dir, "correct horse").unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn failed_manifest_read_leaves_the_existing_share_and_local_vault_alone() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("share");
        std::fs::create_dir(&folder).unwrap();
        let first = worker(root.path(), "first");
        first.create("first passphrase").unwrap();
        first.with(|v| v.meta_set("note", "original")).unwrap();
        first.start_sharing(folder.clone()).unwrap();
        first.lock("manual").unwrap();
        first.wait_for_checkin();
        assert!(share::holder(&folder).unwrap().is_none());
        let manifest = folder.join(share::INFO_FILE);
        let saved = std::fs::read(&manifest).unwrap();
        let deny_read = std::fs::File::options()
            .read(true)
            .share_mode(0)
            .open(&manifest)
            .unwrap();

        let second = worker(root.path(), "second");
        let join_error = second.use_shared_vault(folder.clone()).unwrap_err();
        assert!(join_error.contains("Can't reach"), "{join_error}");
        second.create("second passphrase").unwrap();
        let move_error = second.start_sharing(folder.clone()).unwrap_err();
        assert!(move_error.contains("Can't reach"), "{move_error}");
        assert!(share::holder(&folder).unwrap().is_none());
        assert!(!second.dir.join(CHECKIN_DIR).exists());
        assert!(second.status().unwrap().sharing.folder.is_none());

        drop(deny_read);
        let retry_error = second.start_sharing(folder.clone()).unwrap_err();
        assert!(retry_error.contains("already holds"), "{retry_error}");
        assert_eq!(std::fs::read(&manifest).unwrap(), saved);
        assert!(share::holder(&folder).unwrap().is_none());
        let copy = root.path().join("copy");
        assert_eq!(share::pull(&folder, &copy).unwrap(), 1);
        let original = Vault::open(&copy, "first passphrase").unwrap();
        assert_eq!(
            original.meta_get("note").unwrap().as_deref(),
            Some("original")
        );
    }

    #[test]
    fn failing_to_save_join_settings_restores_the_local_vault() {
        let root = tempfile::tempdir().unwrap();
        let (owner, folder) = vault_and_share(root.path());
        owner.start_sharing(folder.clone()).unwrap();

        let joiner = worker(root.path(), "joiner");
        joiner.create("local passphrase").unwrap();
        joiner.with(|v| v.meta_set("note", "local edits")).unwrap();
        joiner.lock("manual").unwrap();
        std::fs::create_dir(joiner.dir.join("sharing.json.tmp")).unwrap();

        assert!(joiner.use_shared_vault(folder).is_err());
        assert!(joiner.status().unwrap().sharing.folder.is_none());
        assert!(Sharing::load(&joiner.dir).settings.shared_folder.is_none());
        joiner.unlock("local passphrase").unwrap();
        assert_eq!(
            joiner.with(|v| v.meta_get("note")).unwrap().as_deref(),
            Some("local edits")
        );
    }

    #[test]
    fn failing_to_save_stop_sharing_settings_keeps_the_checkout_for_retry() {
        let root = tempfile::tempdir().unwrap();
        let (owner, folder) = vault_and_share(root.path());
        owner.start_sharing(folder.clone()).unwrap();
        owner.with(|v| v.meta_set("note", "pending edit")).unwrap();
        let before = share::info(&folder).unwrap();
        let holder = share::holder(&folder).unwrap().unwrap();
        let blocked = owner.dir.join("sharing.json.tmp");
        std::fs::create_dir(&blocked).unwrap();

        assert!(owner.stop_sharing().is_err());
        let status = owner.status().unwrap();
        assert!(status.unlocked);
        assert_eq!(status.sharing.mode, "checked-out");
        assert_eq!(share::info(&folder).unwrap(), before);
        assert_eq!(
            share::holder(&folder).unwrap().unwrap().session,
            holder.session
        );
        let settings = Sharing::load(&owner.dir).settings;
        assert_eq!(settings.shared_folder.as_ref(), Some(&folder));
        assert!(settings.dirty);
        assert_eq!(settings.base_generation, before.generation);

        std::fs::remove_dir(blocked).unwrap();
        share::release(&folder, &holder.session).unwrap();
        assert!(owner.stop_sharing().unwrap_err().contains("took over"));
        assert_eq!(
            Sharing::load(&owner.dir).settings.shared_folder.as_ref(),
            Some(&folder)
        );
        assert!(matches!(
            share::claim(&folder, &holder, false).unwrap(),
            Claim::Claimed
        ));
        assert_eq!(owner.stop_sharing().unwrap().sharing.mode, "local");
        assert!(share::holder(&folder).unwrap().is_none());
        assert_eq!(shared_note(&folder).as_deref(), Some("pending edit"));
    }

    #[test]
    fn restarting_an_interrupted_stop_sharing_preserves_the_final_edits() {
        for (crash_at, generations_published) in
            [("stop sharing recorded", 0), ("stop sharing published", 1)]
        {
            let root = tempfile::tempdir().unwrap();
            let (mut owner, folder) = vault_and_share(root.path());
            owner.start_sharing(folder.clone()).unwrap();
            owner.with(|v| v.meta_set("note", "final edit")).unwrap();
            let before = share::info(&folder).unwrap().generation;
            let local_dir = owner.dir.clone();
            owner.sharing_step = Arc::new(move |step| {
                assert_ne!(step, crash_at, "simulate an interrupted stop");
            });
            assert!(
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| owner.stop_sharing()))
                    .is_err()
            );
            drop(owner);
            assert_eq!(
                share::info(&folder).unwrap().generation,
                before + generations_published
            );

            let restarted = Worker::start(local_dir.clone(), SessionPolicy::default()).unwrap();
            let pending = restarted.status().unwrap().sharing;
            assert!(pending.stop_pending);
            assert_eq!(pending.folder.as_deref(), folder.to_str());
            if generations_published == 0 {
                let disconnected = root.path().join("temporarily-unavailable");
                std::fs::rename(&folder, &disconnected).unwrap();
                assert!(restarted.unlock("correct horse").is_err());
                assert!(restarted.status().unwrap().sharing.stop_pending);
                std::fs::rename(&disconnected, &folder).unwrap();
            }
            let status = restarted.unlock("correct horse").unwrap();
            assert!(status.unlocked);
            assert_eq!(status.sharing.mode, "local");
            assert!(status.sharing.folder.is_none());
            assert!(!status.sharing.stop_pending);
            assert_eq!(share::info(&folder).unwrap().generation, before + 1);
            assert!(share::holder(&folder).unwrap().is_none());
            assert_eq!(shared_note(&folder).as_deref(), Some("final edit"));
            assert_eq!(
                restarted.with(|v| v.meta_get("note")).unwrap().as_deref(),
                Some("final edit")
            );
        }
    }

    #[test]
    fn restarting_stop_sharing_can_explicitly_take_over_a_stale_holder() {
        for newer_generation in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (mut owner, folder) = vault_and_share(root.path());
            owner.start_sharing(folder.clone()).unwrap();
            owner
                .with(|v| v.meta_set("note", "pending final edit"))
                .unwrap();
            let before = share::info(&folder).unwrap().generation;
            let local = owner.dir.clone();
            owner.sharing_step = Arc::new(|step| {
                assert_ne!(
                    step, "stop sharing recorded",
                    "simulate a disconnected computer"
                );
            });
            assert!(
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| owner.stop_sharing()))
                    .is_err()
            );
            drop(owner);

            let lock_file = folder.join(share::LOCK_FILE);
            let mut other = share::holder(&folder).unwrap().unwrap();
            other.computer = "SECOND-PC".into();
            other.session = "second-session".into();
            other.heartbeat = share::unix_now();
            std::fs::write(&lock_file, serde_json::to_vec(&other).unwrap()).unwrap();
            let restarted = Worker::start(local, SessionPolicy::default()).unwrap();
            assert!(
                restarted
                    .unlock_with("correct horse", Some("take-over"))
                    .is_err()
            );
            assert_eq!(share::info(&folder).unwrap().generation, before);
            other.heartbeat = 0;
            std::fs::write(&lock_file, serde_json::to_vec(&other).unwrap()).unwrap();
            restarted.refresh_sharing();
            assert!(restarted.status().unwrap().sharing.stop_pending);
            assert!(restarted.status().unwrap().sharing.holder_stale);
            assert!(restarted.unlock("correct horse").is_err());
            assert_eq!(share::info(&folder).unwrap().generation, before);

            if newer_generation {
                let newer = root.path().join("newer");
                let mut v = Vault::create(&newer, "correct horse").unwrap();
                v.meta_set("note", "other computer published").unwrap();
                v.close().unwrap();
                assert!(matches!(
                    share::push(&folder, &newer, &other, before, "2026-01-01T00:00:00Z").unwrap(),
                    Push::Saved(_)
                ));
            }
            let status = restarted
                .unlock_with("correct horse", Some("take-over"))
                .unwrap();
            assert!(status.unlocked);
            assert!(!status.sharing.stop_pending);
            assert_eq!(share::info(&folder).unwrap().generation, before + 1);
            let note = if newer_generation {
                "other computer published"
            } else {
                "pending final edit"
            };
            assert_eq!(shared_note(&folder).as_deref(), Some(note));
            assert_eq!(
                restarted.with(|v| v.meta_get("note")).unwrap().as_deref(),
                Some(note)
            );
            if !newer_generation {
                assert_eq!(status.sharing.mode, "local");
                assert!(share::holder(&folder).unwrap().is_none());
            }
        }
    }

    #[test]
    fn failing_to_save_unlock_settings_releases_the_new_claim() {
        let root = tempfile::tempdir().unwrap();
        let (owner, folder) = vault_and_share(root.path());
        owner.start_sharing(folder.clone()).unwrap();
        owner.lock("manual").unwrap();
        owner.wait_for_checkin();
        let blocked = owner.dir.join("sharing.json.tmp");
        std::fs::create_dir(&blocked).unwrap();

        assert!(owner.unlock("correct horse").is_err());
        let status = owner.status().unwrap();
        assert!(!status.unlocked);
        assert_eq!(status.sharing.mode, "locked");
        assert!(share::holder(&folder).unwrap().is_none());
        assert!(!Sharing::load(&owner.dir).settings.dirty);

        let other = worker(root.path(), "other");
        other.use_shared_vault(folder).unwrap();
        assert!(other.unlock("correct horse").unwrap().unlocked);
        other.lock("manual").unwrap();
        other.wait_for_checkin();
        std::fs::remove_dir(blocked).unwrap();
        assert!(owner.unlock("correct horse").unwrap().unlocked);
    }

    #[cfg(windows)]
    #[test]
    fn stop_sharing_after_a_blocked_key_swap_preserves_the_shared_vault() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("share");
        std::fs::create_dir(&folder).unwrap();
        let owner = worker(root.path(), "owner");
        owner.create("original passphrase").unwrap();
        owner.with(|v| v.meta_set("note", "published")).unwrap();
        owner.start_sharing(folder.clone()).unwrap();
        owner.with(|v| v.meta_set("note", "local edit")).unwrap();
        let held_key = std::fs::File::options()
            .read(true)
            .share_mode(1)
            .open(owner.dir.join(aureum_vault::KEY_FILE))
            .unwrap();
        assert!(
            owner
                .change_passphrase("original passphrase", "new passphrase")
                .is_err()
        );
        assert!(owner.dir.join("aureum.key.json.rekey").is_file());
        assert!(!owner.dir.join("aureum.db.rekey").exists());

        assert!(owner.stop_sharing().is_err());
        assert!(!owner.status().unwrap().unlocked);
        let restarted = Worker::start(owner.dir.clone(), SessionPolicy::default()).unwrap();
        assert!(restarted.stop_sharing().is_err());
        let copy = root.path().join("copy");
        assert_eq!(share::pull(&folder, &copy).unwrap(), 1);
        let published = Vault::open(&copy, "original passphrase").unwrap();
        assert_eq!(
            published.meta_get("note").unwrap().as_deref(),
            Some("published")
        );

        // The interrupted session must let another computer take over its stale lock.
        let mut holder = share::holder(&folder).unwrap().unwrap();
        holder.computer = "OTHER-PC".into();
        holder.heartbeat = 0;
        std::fs::write(
            folder.join(share::LOCK_FILE),
            serde_json::to_vec(&holder).unwrap(),
        )
        .unwrap();
        owner.sharing().unwrap().last_heartbeat = Instant::now() - HEARTBEAT_EVERY;
        owner.tick_sharing();
        assert_eq!(share::holder(&folder).unwrap().unwrap().heartbeat, 0);
        let other = worker(root.path(), "other");
        other.use_shared_vault(folder.clone()).unwrap();
        other
            .unlock_with("original passphrase", Some("take-over"))
            .unwrap();
        other.with(|v| v.meta_set("note", "other edit")).unwrap();
        other.lock("manual").unwrap();
        other.wait_for_checkin();

        drop(held_key);
        let status = restarted.unlock("original passphrase").unwrap();
        assert!(status.sharing.notice.unwrap().contains("set-aside"));
        assert_eq!(
            restarted.with(|v| v.meta_get("note")).unwrap().as_deref(),
            Some("other edit")
        );
        let backups = restarted.with(|v| v.backups()).unwrap();
        let kept = backups.iter().find(|b| b.kind == "set-aside").unwrap();
        let saved_local =
            Vault::open(&owner.dir.join("backups").join(&kept.id), "new passphrase").unwrap();
        assert_eq!(
            saved_local.meta_get("note").unwrap().as_deref(),
            Some("local edit")
        );
    }

    #[test]
    fn the_demo_cannot_share_itself_or_change_sharing_settings() {
        let root = tempfile::tempdir().unwrap();
        let (alex, folder) = vault_and_share(root.path());
        alex.lock("manual").unwrap();
        let settings_file = alex.dir.join(SETTINGS_FILE);
        let before = std::fs::read(&settings_file).unwrap();

        alex.open_demo().unwrap();
        assert!(alex.status().unwrap().demo);
        let refused = alex.start_sharing(folder.clone()).unwrap_err();
        assert!(refused.contains("demo"), "{refused}");
        assert!(alex.stop_sharing().is_err());
        assert!(alex.set_sharing_name("demo".into()).is_err());
        assert!(alex.dismiss_sharing_notice().is_err());
        assert_eq!(
            std::fs::read_dir(&folder).unwrap().count(),
            0,
            "nothing written to the folder"
        );
        assert!(share::holder(&folder).unwrap().is_none());
        assert_eq!(
            std::fs::read(&settings_file).unwrap(),
            before,
            "owner settings unchanged"
        );

        // After leaving the demo, the real vault shares as before.
        alex.lock("manual").unwrap();
        alex.unlock("correct horse").unwrap();
        assert!(!alex.status().unwrap().demo);
        alex.start_sharing(folder.clone()).unwrap();
        assert_eq!(alex.status().unwrap().sharing.mode, "checked-out");
    }

    #[test]
    fn the_demo_leaves_an_existing_share_alone() {
        let root = tempfile::tempdir().unwrap();
        let (alex, folder) = vault_and_share(root.path());
        alex.start_sharing(folder.clone()).unwrap();
        alex.with(|v| v.meta_set("note", "real")).unwrap();
        alex.lock("manual").unwrap();
        alex.wait_for_checkin();
        let settings_file = alex.dir.join(SETTINGS_FILE);
        let before = std::fs::read(&settings_file).unwrap();
        let generation = share::info(&folder).unwrap().generation;

        alex.open_demo().unwrap();
        assert!(alex.stop_sharing().is_err());
        assert!(alex.set_sharing_name("demo".into()).is_err());
        alex.lock("manual").unwrap();
        alex.wait_for_checkin();
        assert_eq!(std::fs::read(&settings_file).unwrap(), before);
        assert_eq!(share::info(&folder).unwrap().generation, generation);
        assert_eq!(shared_note(&folder).as_deref(), Some("real"));

        alex.unlock("correct horse").unwrap();
        assert_eq!(
            alex.with(|v| v.meta_get("note")).unwrap().as_deref(),
            Some("real")
        );
        assert!(alex.status().unwrap().sharing.folder.is_some());
    }

    #[test]
    fn two_computers_take_turns_and_see_each_others_changes() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("share");
        std::fs::create_dir_all(&folder).unwrap();
        let alex = worker(root.path(), "alex");
        alex.create("correct horse").unwrap();
        alex.start_sharing(folder.clone()).unwrap();
        alex.with(|v| v.meta_set("note", "one")).unwrap();
        alex.lock("manual").unwrap();
        alex.wait_for_checkin();
        assert!(share::holder(&folder).unwrap().is_none(), "lock released");
        assert_eq!(share::info(&folder).unwrap().generation, 2);

        let pat = worker(root.path(), "pat");
        pat.use_shared_vault(folder.clone()).unwrap();
        assert!(pat.status().unwrap().exists);
        pat.unlock("correct horse").unwrap();
        assert_eq!(
            pat.with(|v| v.meta_get("note")).unwrap().as_deref(),
            Some("one")
        );
        pat.with(|v| v.meta_set("note", "two")).unwrap();
        pretend_other_computer(&folder);

        // Alex is told who has it and can open a read-only copy.
        let held = alex.unlock("correct horse").unwrap_err();
        assert!(held.contains("pat has the vault open"), "{held}");
        alex.unlock_with("correct horse", Some("read-only"))
            .unwrap();
        assert_eq!(alex.status().unwrap().sharing.mode, "read-only");
        assert_eq!(
            alex.with(|v| v.meta_get("note")).unwrap().as_deref(),
            Some("one")
        );
        assert!(alex.with(|v| v.meta_set("note", "nope")).is_err());
        alex.lock("manual").unwrap();

        pat.lock("manual").unwrap();
        pat.wait_for_checkin();
        alex.unlock("correct horse").unwrap();
        assert_eq!(
            alex.with(|v| v.meta_get("note")).unwrap().as_deref(),
            Some("two")
        );
        alex.lock("manual").unwrap();
        alex.wait_for_checkin();
        // Nothing changed, so nothing was saved, and the lock is gone.
        assert_eq!(share::info(&folder).unwrap().generation, 3);
        assert!(share::holder(&folder).unwrap().is_none());
    }

    #[test]
    fn unverified_shared_checkout_keeps_the_working_vault_and_generation() {
        let root = tempfile::tempdir().unwrap();
        let (first, folder) = vault_and_share(root.path());
        first.with(|v| v.meta_set("note", "original")).unwrap();
        first.start_sharing(folder.clone()).unwrap();
        first.lock("manual").unwrap();
        first.wait_for_checkin();
        let original_generation = share::info(&folder).unwrap().generation;

        let second = worker(root.path(), "second");
        second.use_shared_vault(folder.clone()).unwrap();
        second.unlock("correct horse").unwrap();
        second.with(|v| v.meta_set("note", "updated")).unwrap();
        second
            .change_passphrase("correct horse", "updated passphrase")
            .unwrap();
        second.lock("manual").unwrap();
        second.wait_for_checkin();
        let updated_generation = share::info(&folder).unwrap().generation;
        assert!(updated_generation > original_generation);

        assert!(first.unlock("correct horse").is_err());
        let vault = Vault::open(&first.dir, "correct horse").unwrap();
        assert_eq!(vault.meta_get("note").unwrap().as_deref(), Some("original"));
        vault.close().unwrap();
        assert_eq!(
            first.sharing().unwrap().settings.base_generation,
            original_generation
        );
        assert_eq!(
            Sharing::load(&first.dir).settings.base_generation,
            original_generation
        );
        assert!(share::holder(&folder).unwrap().is_none());

        first.unlock("updated passphrase").unwrap();
        assert_eq!(
            first.with(|v| v.meta_get("note")).unwrap().as_deref(),
            Some("updated")
        );
        assert_eq!(
            Sharing::load(&first.dir).settings.base_generation,
            updated_generation
        );
    }

    #[test]
    fn a_taken_over_copy_is_kept_as_a_backup_not_saved() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("share");
        std::fs::create_dir_all(&folder).unwrap();
        let alex = worker(root.path(), "alex");
        alex.create("correct horse").unwrap();
        alex.start_sharing(folder.clone()).unwrap();
        alex.lock("manual").unwrap();
        alex.wait_for_checkin();

        // Alex checks out, changes something, and his PC "crashes" (no lock).
        alex.unlock("correct horse").unwrap();
        alex.with(|v| v.meta_set("note", "lost?")).unwrap();
        pretend_other_computer(&folder);
        let mut h = share::holder(&folder).unwrap().unwrap();
        h.heartbeat = 0;
        std::fs::write(
            folder.join(share::LOCK_FILE),
            serde_json::to_vec(&h).unwrap(),
        )
        .unwrap();
        let vault = alex.guard().unwrap().vault.take().unwrap();
        vault.close().unwrap();
        alex.sharing().unwrap().mode = Mode::Local;

        // Pat takes over the stale lock and saves a change.
        let pat = worker(root.path(), "pat");
        pat.use_shared_vault(folder.clone()).unwrap();
        pat.unlock_with("correct horse", Some("take-over")).unwrap();
        pat.with(|v| v.meta_set("note", "pat")).unwrap();
        pat.lock("manual").unwrap();
        pat.wait_for_checkin();

        // Alex's next unlock keeps his copy aside and opens Pat's.
        alex.unlock("correct horse").unwrap();
        assert_eq!(
            alex.with(|v| v.meta_get("note")).unwrap().as_deref(),
            Some("pat")
        );
        let status = alex.status().unwrap();
        assert!(status.sharing.notice.unwrap().contains("set-aside"));
        let backups = alex.with(|v| v.backups()).unwrap();
        assert!(backups.iter().any(|b| b.kind == "set-aside"));
    }

    #[test]
    fn waiting_worker_keeps_unsent_edits_after_another_computer_saves() {
        let root = tempfile::tempdir().unwrap();
        let (first, folder) = vault_and_share(root.path());
        let passphrase = "correct horse";
        first.start_sharing(folder.clone()).unwrap();
        first.lock("manual").unwrap();
        first.wait_for_checkin();

        let waiting = Worker::start(first.dir.clone(), SessionPolicy::default()).unwrap();
        assert!(!waiting.sharing().unwrap().settings.dirty);
        first.unlock(passphrase).unwrap();
        first.with(|v| v.meta_set("note", "unsent edit")).unwrap();
        let blocked = block_upload(&folder);
        first.lock("manual").unwrap();
        first.wait_for_checkin();
        drop(blocked);
        assert!(Sharing::load(&first.dir).settings.dirty);
        assert_eq!(share::info(&folder).unwrap().generation, 1);

        let mut abandoned = share::holder(&folder).unwrap().unwrap();
        abandoned.computer = "OTHER-PC".into();
        abandoned.heartbeat = 0;
        std::fs::write(
            folder.join(share::LOCK_FILE),
            serde_json::to_vec(&abandoned).unwrap(),
        )
        .unwrap();
        let remote = worker(root.path(), "remote");
        remote.use_shared_vault(folder.clone()).unwrap();
        remote.unlock_with(passphrase, Some("take-over")).unwrap();
        remote.with(|v| v.meta_set("note", "remote edit")).unwrap();
        remote.lock("manual").unwrap();
        remote.wait_for_checkin();
        assert_eq!(share::info(&folder).unwrap().generation, 2);

        let status = waiting.unlock(passphrase).unwrap();
        assert!(status.sharing.notice.unwrap().contains("set-aside"));
        assert_eq!(
            waiting.with(|v| v.meta_get("note")).unwrap().as_deref(),
            Some("remote edit")
        );
        let saved = waiting
            .with(|v| v.backups())
            .unwrap()
            .into_iter()
            .find(|b| b.kind == "set-aside")
            .unwrap();
        let backup = Vault::open(&waiting.dir.join("backups").join(saved.id), passphrase).unwrap();
        assert_eq!(
            backup.meta_get("note").unwrap().as_deref(),
            Some("unsent edit")
        );
    }

    #[test]
    fn a_read_only_name_change_and_a_stale_notice_dismissal_keep_unsent_edits() {
        let root = tempfile::tempdir().unwrap();
        let (writer, folder) = vault_and_share(root.path());
        let passphrase = "correct horse";
        writer.start_sharing(folder.clone()).unwrap();
        writer.lock("manual").unwrap();
        writer.wait_for_checkin();

        let reader = Worker::start(writer.dir.clone(), SessionPolicy::default()).unwrap();
        reader.unlock_with(passphrase, Some("read-only")).unwrap();
        let waiting = Worker::start(writer.dir.clone(), SessionPolicy::default()).unwrap();
        writer.unlock(passphrase).unwrap();
        writer.with(|v| v.meta_set("note", "unsent edit")).unwrap();
        let blocked = block_upload(&folder);
        writer.lock("manual").unwrap();
        writer.wait_for_checkin();
        drop(blocked);

        let renamed = reader.set_sharing_name("Updated name".into()).unwrap();
        assert_eq!(renamed.sharing.mode, "read-only");
        assert_eq!(renamed.sharing.name, "Updated name");
        assert!(renamed.sharing.notice.unwrap().contains("Couldn't save"));
        assert!(Sharing::load(&writer.dir).settings.dirty);
        assert!(
            waiting
                .dismiss_sharing_notice()
                .unwrap()
                .sharing
                .notice
                .is_none()
        );
        let settings = Sharing::load(&writer.dir).settings;
        assert!(settings.dirty);
        assert_eq!(settings.name.as_deref(), Some("Updated name"));

        let mut lock = share::holder(&folder).unwrap().unwrap();
        lock.computer = "OTHER-PC".into();
        lock.heartbeat = 0;
        std::fs::write(
            folder.join(share::LOCK_FILE),
            serde_json::to_vec(&lock).unwrap(),
        )
        .unwrap();
        let remote = worker(root.path(), "remote");
        remote.use_shared_vault(folder).unwrap();
        remote.unlock_with(passphrase, Some("take-over")).unwrap();
        remote.with(|v| v.meta_set("note", "remote edit")).unwrap();
        remote.lock("manual").unwrap();
        remote.wait_for_checkin();

        reader.lock("manual").unwrap();
        let status = reader.unlock(passphrase).unwrap();
        assert!(status.sharing.notice.unwrap().contains("set-aside"));
        assert_eq!(
            reader.with(|v| v.meta_get("note")).unwrap().as_deref(),
            Some("remote edit")
        );
        let kept = reader
            .with(|v| v.backups())
            .unwrap()
            .into_iter()
            .find(|b| b.kind == "set-aside")
            .unwrap();
        let backup = Vault::open(&reader.dir.join("backups").join(kept.id), passphrase).unwrap();
        assert_eq!(
            backup.meta_get("note").unwrap().as_deref(),
            Some("unsent edit")
        );
        reader.lock("manual").unwrap();
        reader.wait_for_checkin();
    }

    #[test]
    fn waiting_worker_retries_unsent_edits_against_the_persisted_generation() {
        let root = tempfile::tempdir().unwrap();
        let (first, folder) = vault_and_share(root.path());
        let passphrase = "correct horse";
        first.start_sharing(folder.clone()).unwrap();
        first.lock("manual").unwrap();
        first.wait_for_checkin();
        let waiting = Worker::start(first.dir.clone(), SessionPolicy::default()).unwrap();
        assert_eq!(waiting.sharing().unwrap().settings.base_generation, 1);

        first.unlock(passphrase).unwrap();
        first.with(|v| v.meta_set("note", "published")).unwrap();
        periodic_checkin(&first);
        assert_eq!(share::info(&folder).unwrap().generation, 2);
        first.with(|v| v.meta_set("note", "unsent edit")).unwrap();
        let blocked = block_upload(&folder);
        first.lock("manual").unwrap();
        first.wait_for_checkin();
        drop(blocked);
        assert!(Sharing::load(&first.dir).settings.dirty);
        assert_eq!(share::info(&folder).unwrap().generation, 2);

        waiting.unlock(passphrase).unwrap();
        assert_eq!(share::info(&folder).unwrap().generation, 3);
        assert_eq!(shared_note(&folder).as_deref(), Some("unsent edit"));
    }

    #[test]
    fn a_locked_instance_needs_current_local_ownership_and_clean_settings_to_stop_sharing() {
        let root = tempfile::tempdir().unwrap();
        let (writer, folder) = vault_and_share(root.path());
        let passphrase = "correct horse";
        writer.start_sharing(folder.clone()).unwrap();
        writer.lock("manual").unwrap();
        writer.wait_for_checkin();
        let second = Worker::start(writer.dir.clone(), SessionPolicy::default()).unwrap();
        assert!(!second.sharing().unwrap().settings.dirty);

        writer.unlock(passphrase).unwrap();
        assert!(second.stop_sharing().unwrap_err().contains("in use"));
        writer.with(|v| v.meta_set("note", "unsent edit")).unwrap();
        let blocked = block_upload(&folder);
        writer.lock("manual").unwrap();
        writer.wait_for_checkin();
        assert!(Sharing::load(&writer.dir).settings.dirty);
        assert!(
            second
                .stop_sharing()
                .unwrap_err()
                .contains("recover its changes")
        );
        let settings = Sharing::load(&writer.dir).settings;
        assert!(settings.dirty);
        assert_eq!(settings.shared_folder.as_ref(), Some(&folder));

        drop(blocked);
        writer.unlock(passphrase).unwrap();
        writer.lock("manual").unwrap();
        writer.wait_for_checkin();
        assert!(second.stop_sharing().unwrap().sharing.folder.is_none());
        let copy = root.path().join("copy");
        share::pull(&folder, &copy).unwrap();
        let saved = Vault::open(&copy, passphrase).unwrap();
        assert_eq!(
            saved.meta_get("note").unwrap().as_deref(),
            Some("unsent edit")
        );
    }

    #[test]
    fn a_failed_autosave_stays_dirty_when_locked_without_another_edit() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("share");
        std::fs::create_dir(&folder).unwrap();
        let alex = worker(root.path(), "alex");
        alex.create("correct horse").unwrap();
        alex.start_sharing(folder.clone()).unwrap();
        let published_baseline = alex.sharing().unwrap().baseline;
        alex.with(|v| v.meta_set("note", "edited")).unwrap();

        // Damage the synthetic manifest so both the autosave and closing save fail.
        let manifest = folder.join(share::INFO_FILE);
        let original = std::fs::read(&manifest).unwrap();
        std::fs::write(&manifest, b"unreadable manifest").unwrap();
        alex.sharing().unwrap().last_checkin -= CHECKIN_EVERY;
        alex.tick_sharing();
        assert!(alex.checkin.lock().unwrap().is_some(), "autosave started");
        alex.lock("manual").unwrap();
        alex.wait_for_checkin();
        assert_eq!(alex.sharing().unwrap().baseline, published_baseline);
        let settings = Sharing::load(&alex.dir).settings;
        assert!(settings.dirty);
        assert!(settings.notice.unwrap().starts_with("Couldn't save"));
        assert!(share::holder(&folder).unwrap().is_some());

        std::fs::write(&manifest, original).unwrap();
        alex.unlock("correct horse").unwrap();
        let copy = root.path().join("copy");
        assert_eq!(share::pull(&folder, &copy).unwrap(), 2);
        let saved = Vault::open(&copy, "correct horse").unwrap();
        assert_eq!(saved.meta_get("note").unwrap().as_deref(), Some("edited"));
    }

    #[cfg(windows)]
    #[test]
    fn closing_during_an_autosave_publishes_later_edits_at_the_next_generation() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("share");
        std::fs::create_dir(&folder).unwrap();
        let owner = worker(root.path(), "owner");
        owner.create("correct horse").unwrap();
        owner.start_sharing(folder.clone()).unwrap();
        owner.with(|v| v.meta_set("note", "autosaved")).unwrap();

        // Keep the autosave from publishing until close starts waiting for it.
        let pin = std::fs::File::options()
            .read(true)
            .share_mode(1)
            .open(folder.join(share::INFO_FILE))
            .unwrap();
        owner.sharing().unwrap().last_checkin -= CHECKIN_EVERY;
        owner.tick_sharing();
        owner.with(|v| v.meta_set("note", "later edit")).unwrap();
        let checkin = owner.checkin.clone();
        let unblock = std::thread::spawn(move || {
            let start = Instant::now();
            while checkin.try_lock().is_ok_and(|slot| slot.is_some()) {
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "close did not wait"
                );
                std::thread::yield_now();
            }
            drop(pin);
        });
        owner.lock("manual").unwrap();
        unblock.join().unwrap();
        owner.wait_for_checkin();

        assert!(share::holder(&folder).unwrap().is_none());
        let copy = root.path().join("copy");
        assert_eq!(share::pull(&folder, &copy).unwrap(), 3);
        let saved = Vault::open(&copy, "correct horse").unwrap();
        assert_eq!(
            saved.meta_get("note").unwrap().as_deref(),
            Some("later edit")
        );
    }

    #[test]
    fn unsaved_changes_from_a_crash_are_saved_at_the_next_unlock() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("share");
        std::fs::create_dir_all(&folder).unwrap();
        let alex = worker(root.path(), "alex");
        alex.create("correct horse").unwrap();
        alex.start_sharing(folder.clone()).unwrap();
        alex.with(|v| v.meta_set("note", "kept")).unwrap();
        // Crash: the vault is dropped without a check-in, lock left behind.
        drop(alex.guard().unwrap().vault.take());
        alex.sharing().unwrap().mode = Mode::Local;
        assert_eq!(share::info(&folder).unwrap().generation, 1);

        alex.unlock("correct horse").unwrap();
        assert_eq!(share::info(&folder).unwrap().generation, 2);
        let copy = root.path().join("copy");
        share::pull(&folder, &copy).unwrap();
        let v = Vault::open(&copy, "correct horse").unwrap();
        assert_eq!(v.meta_get("note").unwrap().as_deref(), Some("kept"));
    }
}
