//! A vault kept in a shared folder so two computers in one household can use
//! it, one at a time.
//!
//! SQLite must never be opened over a network share (WAL needs shared memory
//! on one machine), so the shared folder only ever holds closed files:
//!
//! - a snapshot folder containing a closed `aureum.db` and `aureum.key.json`;
//! - `aureum.share.json`, selecting that folder and its save counter ([`ShareInfo`]);
//! - `aureum.lock.json`, who has the vault checked out ([`Holder`]).
//!
//! A computer checks the vault out by writing the lock, copying the files to
//! its local vault folder and opening them there. It saves ("checks in") by
//! staging a closed or exported pair and atomically replacing the manifest. Each save checks
//! that the lock is still this session's and that nobody saved since this
//! copy was taken, so a computer that lost the lock can never overwrite newer
//! work.

use crate::{DB_FILE, Error, KEY_FILE, LocalVault, Result, Vault};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

pub const LOCK_FILE: &str = "aureum.lock.json";
pub const INFO_FILE: &str = "aureum.share.json";
/// A lock whose heartbeat is older than this can be taken over.
pub const STALE_SECONDS: u64 = 600;
const INCOMING: &str = "incoming";

/// Who has the shared vault checked out.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Holder {
    pub name: String,
    pub computer: String,
    /// Random per unlock, so a second window or a later session can be told apart.
    pub session: String,
    pub app_version: String,
    /// When this session checked the vault out, `YYYY-MM-DDTHH:MM:SSZ`.
    pub since: String,
    /// Seconds since 1970 at the last heartbeat.
    pub heartbeat: u64,
}

impl Holder {
    pub fn is_stale(&self, now: u64) -> bool {
        now.saturating_sub(self.heartbeat) >= STALE_SECONDS
    }
}

/// The shared vault's save counter and who saved it last.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ShareInfo {
    pub generation: u64,
    pub saved_by: String,
    pub computer: String,
    pub saved: String,
    pub app_version: String,
}

/// Older clients require a top-level generation. Nesting it makes them
/// refuse a new manifest instead of copying the legacy files under that counter.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Manifest {
    Published { snapshot: u64, info: ShareInfo },
    Legacy(ShareInfo),
}

impl Manifest {
    fn info(&self) -> &ShareInfo {
        match self {
            Self::Published { info, .. } | Self::Legacy(info) => info,
        }
    }

    fn folder(&self, share: &Path) -> PathBuf {
        match self {
            Self::Published { snapshot, .. } => {
                share.join(format!("aureum.snapshot-{snapshot:016x}"))
            }
            Self::Legacy(_) => share.to_owned(),
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Claim {
    Claimed,
    /// Someone else has it, and their lock is fresh (or take-over wasn't asked for).
    Held(Holder),
}

#[derive(Debug, PartialEq)]
pub enum Push {
    /// Saved; the shared vault is now at this generation.
    Saved(u64),
    /// The lock is no longer ours, or someone saved since our copy was taken.
    Conflict,
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn has_vault(share: &Path) -> Result<bool> {
    let manifest = read_manifest(share)?;
    if matches!(manifest, Some(Manifest::Published { .. })) {
        return Ok(true);
    }
    let file_exists = |name: &str| match fs::metadata(share.join(name)) {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => crate::invalid("The shared vault database and key must be files."),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    };
    match (file_exists(DB_FILE)?, file_exists(KEY_FILE)?) {
        (true, true) => Ok(true),
        (false, false) if manifest.is_none() => Ok(false),
        _ => crate::invalid("The shared folder is missing the vault database or its key file."),
    }
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let tmp = path.with_extension(format!("json.{INCOMING}"));
    let text = serde_json::to_vec_pretty(value).map_err(|e| Error::Invalid(e.to_string()))?;
    // A leftover (or planted) file or link at the temporary name is removed,
    // never written through: `create_new` refuses to follow a link.
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    io::Write::write_all(&mut file, &text)?;
    drop(file);
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// The current lock, if any. A damaged lock file counts as no lock.
pub fn holder(share: &Path) -> Result<Option<Holder>> {
    match std::fs::read(share.join(LOCK_FILE)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn info(share: &Path) -> Result<ShareInfo> {
    Ok(manifest(share)?.info().clone())
}

fn manifest(share: &Path) -> Result<Manifest> {
    Ok(read_manifest(share)?.unwrap_or_else(|| Manifest::Legacy(ShareInfo::default())))
}

fn read_manifest(share: &Path) -> Result<Option<Manifest>> {
    match std::fs::read(share.join(INFO_FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| {
            Error::Invalid(format!("The shared folder's {INFO_FILE} is damaged: {e}"))
        }),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Keep this file in place: every client must lock the same file, even after a takeover.
fn lock_share(share: &Path) -> Result<File> {
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(share.join("aureum.share.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => {
            crate::invalid("The shared vault is being updated. Try again in a moment.")
        }
        Err(fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// Takes the lock for `me`. The lock is ours already if it names our session
/// or our computer (a session that ended without releasing it, such as after
/// a crash). Someone else's lock is taken only when it is stale and
/// `take_over` is set.
pub fn claim(share: &Path, me: &Holder, take_over: bool) -> Result<Claim> {
    let _guard = lock_share(share)?;
    if let Some(current) = holder(share)? {
        let ours = current.session == me.session || current.computer == me.computer;
        if !ours && !(take_over && current.is_stale(unix_now())) {
            return Ok(Claim::Held(current));
        }
    }
    let mut mine = me.clone();
    mine.heartbeat = unix_now();
    write_json(&share.join(LOCK_FILE), &mine)?;
    Ok(Claim::Claimed)
}

/// Refreshes our lock's heartbeat. False when the lock is no longer ours.
pub fn heartbeat(share: &Path, session: &str) -> Result<bool> {
    let _guard = lock_share(share)?;
    match holder(share)? {
        Some(mut h) if h.session == session => {
            h.heartbeat = unix_now();
            write_json(&share.join(LOCK_FILE), &h)?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// Removes the lock if it is still ours.
pub fn release(share: &Path, session: &str) -> Result<()> {
    let _guard = lock_share(share)?;
    if matches!(holder(share)?, Some(h) if h.session == session) {
        std::fs::remove_file(share.join(LOCK_FILE))?;
    }
    Ok(())
}

/// A rename over a file another computer is reading can fail for a moment on
/// Windows shares; try a few times before giving up.
fn rename_replacing(from: &Path, to: &Path) -> Result<()> {
    let mut last = None;
    for attempt in 0..5 {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) => last = Some(e),
        }
        std::thread::sleep(std::time::Duration::from_millis(200 * (attempt + 1)));
    }
    Err(last.map(Error::from).unwrap_or(Error::Missing("The file")))
}

/// Copies the shared vault into `local` (a closed vault folder) and returns
/// the generation copied.
pub fn pull(share: &Path, local: &Path) -> Result<u64> {
    loop {
        let current = manifest(share)?;
        let folder = current.folder(share);
        // Pin both handles before copying. A publisher can now retire the
        // directory even while a slow reader is still transferring the database.
        let files = File::open(folder.join(DB_FILE))
            .and_then(|db| File::open(folder.join(KEY_FILE)).map(|key| (db, key)));
        match files {
            Ok((db, key)) => {
                crate::backup::install_shared_copy(local, db, key)?;
                return Ok(current.info().generation);
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if current.info().generation == info(share)?.generation {
                    return crate::invalid(
                        "The shared folder is missing the vault database or its key file.",
                    );
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// Verifies the incoming copy before installing it in the working directory.
pub fn checkout(
    share: &Path,
    local: LocalVault,
    passphrase: &str,
    keep_local_changes: bool,
) -> Result<(u64, Vault, Option<String>)> {
    checkout_with_trim_cutoff(share, local, passphrase, keep_local_changes, &[])
}

pub fn checkout_with_trim_cutoff(
    share: &Path,
    local: LocalVault,
    passphrase: &str,
    keep_local_changes: bool,
    cutoffs: &[crate::LegacyTrimCutoff],
) -> Result<(u64, Vault, Option<String>)> {
    let stage = crate::PreparedRestore::stage_in(&local.dir)?;
    let generation = pull(share, stage.path())?;
    let prepared = crate::PreparedRestore::verify(&local.dir, stage, passphrase, cutoffs)?;
    let (vault, kept) =
        prepared.install_with_undo(local.ownership, keep_local_changes.then_some("set-aside"))?;
    Ok((generation, vault, kept))
}

/// Refreshes the offline read-only copy, including any locally committed WAL pages.
pub fn copy_local(from: &Path, to: &Path) -> Result<()> {
    let _source = crate::lock_vault(from)?;
    std::fs::create_dir_all(to)?;
    let _destination = crate::lock_vault(to)?;
    for name in [DB_FILE, KEY_FILE] {
        fs::copy(from.join(name), to.join(name))?;
    }
    let wal = "aureum.db-wal";
    if from.join(wal).try_exists()? {
        std::fs::copy(from.join(wal), to.join(wal))?;
    }
    Ok(())
}

/// Saves the closed vault in `source` to the shared folder. `base` is the
/// generation our copy started from.
pub fn push(share: &Path, source: &Path, me: &Holder, base: u64, saved: &str) -> Result<Push> {
    publish(
        share,
        ClosedSource::Path(source),
        me,
        Some(base),
        saved,
        rename_replacing,
    )
}

/// Saves a closed vault whose files are already reserved by this check-in.
pub fn push_locked(
    share: &Path,
    source: &LocalVault,
    me: &Holder,
    base: u64,
    saved: &str,
) -> Result<Push> {
    publish(
        share,
        ClosedSource::Locked(source),
        me,
        Some(base),
        saved,
        rename_replacing,
    )
}

/// Initializes sharing only if no vault occupies the folder at publication time.
pub fn push_initial(share: &Path, source: &Path, me: &Holder, saved: &str) -> Result<Push> {
    publish(
        share,
        ClosedSource::Path(source),
        me,
        None,
        saved,
        rename_replacing,
    )
}

enum ClosedSource<'a> {
    Path(&'a Path),
    Locked(&'a LocalVault),
}

fn publish(
    share: &Path,
    source: ClosedSource<'_>,
    me: &Holder,
    expected_generation: Option<u64>,
    saved: &str,
    replace_manifest: impl FnOnce(&Path, &Path) -> Result<()>,
) -> Result<Push> {
    let base = expected_generation.unwrap_or(0);
    if !matches!(holder(share)?, Some(h) if h.session == me.session) {
        return Ok(Push::Conflict);
    }
    let current = manifest(share)?;
    if current.info().generation != base {
        return Ok(Push::Conflict);
    }
    let (source, _ownership) = match source {
        ClosedSource::Path(dir) => (dir, Some(crate::lock_vault(dir)?)),
        ClosedSource::Locked(vault) => (vault.dir.as_path(), None),
    };
    require_installed_key(source)?;
    match fs::metadata(source.join(format!("{DB_FILE}-wal"))) {
        Ok(wal) if wal.len() != 0 => {
            return crate::invalid("The vault still has a WAL to checkpoint before sharing.");
        }
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let generation = base
        .checked_add(1)
        .ok_or_else(|| Error::Invalid("The shared save counter is full.".into()))?;
    let next = Manifest::Published {
        snapshot: getrandom::u64().map_err(io::Error::other)?,
        info: ShareInfo {
            generation,
            saved_by: me.name.clone(),
            computer: me.computer.clone(),
            saved: saved.to_owned(),
            app_version: me.app_version.clone(),
        },
    };
    let folder = next.folder(share);
    fs::create_dir(&folder)?;
    let publish = || -> Result<Push> {
        for name in [DB_FILE, KEY_FILE] {
            crate::backup::copy_synced(File::open(source.join(name))?, &folder.join(name))?;
        }
        let staged = folder.join(INFO_FILE);
        let file = File::create(&staged)?;
        serde_json::to_writer(&file, &next).map_err(io::Error::from)?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        File::open(&folder)?.sync_all()?;
        let _guard = lock_share(share)?;
        let expected = match expected_generation {
            Some(base) => info(share)?.generation == base,
            None => !has_vault(share)?,
        };
        if !expected || !matches!(holder(share)?, Some(h) if h.session == me.session) {
            return Ok(Push::Conflict);
        }
        replace_manifest(&staged, &share.join(INFO_FILE))?;
        Ok(Push::Saved(generation))
    };
    let mut result = publish();
    if result.is_err() {
        // A network error can arrive after the server performed the rename.
        match manifest(share) {
            Err(_) => return result,
            Ok(m) if m.folder(share) == folder => result = Ok(Push::Saved(generation)),
            Ok(_) => {}
        }
    }
    if matches!(result, Ok(Push::Saved(_))) {
        #[cfg(unix)]
        if File::open(share).and_then(|dir| dir.sync_all()).is_err() {
            // Already published. Keep the previous files if the rename could not be flushed.
            return result;
        }
        if matches!(current, Manifest::Published { .. }) {
            remove_snapshot(&current.folder(share));
        }
    } else {
        remove_snapshot(&folder);
    }
    result
}

fn remove_snapshot(folder: &Path) {
    // Only a real folder is emptied; a link put in its place is left alone,
    // so cleanup never reaches outside the share.
    if !crate::backup::plain_metadata(folder).is_ok_and(|m| m.is_some_and(|m| m.is_dir())) {
        return;
    }
    for name in [DB_FILE, KEY_FILE, INFO_FILE] {
        let _ = fs::remove_file(folder.join(name));
    }
    let _ = fs::remove_dir(folder);
}

fn require_installed_key(dir: &Path) -> Result<()> {
    if crate::backup::pending_key(dir).try_exists()? {
        return crate::invalid(
            "Reopen the local vault to finish replacing its key before sharing.",
        );
    }
    Ok(())
}

impl Vault {
    /// Number of rows changed through this connection since it opened.
    pub fn changes(&self) -> u64 {
        self.conn.total_changes()
    }

    /// Writes a consistent encrypted copy (database and key file) into `dir`
    /// while the vault stays open.
    pub fn snapshot_to(&self, dir: &Path) -> Result<()> {
        require_installed_key(&self.dir)?;
        std::fs::create_dir_all(dir)?;
        let _ownership = crate::lock_vault(dir)?;
        self.export_to(&dir.join(DB_FILE), &self.key)?;
        std::fs::copy(self.dir.join(KEY_FILE), dir.join(KEY_FILE))?;
        Ok(())
    }

    /// Refuses every later write on this connection.
    pub fn set_read_only(&self) -> Result<()> {
        self.conn.pragma_update(None, "query_only", "ON")?;
        Ok(())
    }

    pub(crate) fn checkpoint(&self) -> Result<()> {
        let busy: bool = self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
        if busy {
            return crate::invalid("The vault is busy and could not finish checkpointing its WAL.");
        }
        Ok(())
    }

    /// Closes the connection after folding the WAL into the main file, so
    /// `aureum.db` alone holds everything.
    pub fn close(self) -> Result<()> {
        self.close_with_ownership().map(drop)
    }

    /// Closes the connection while reserving the files for a shared-vault operation.
    pub fn close_with_ownership(self) -> Result<LocalVault> {
        let checkpoint: (i64, i64, i64) =
            self.conn
                .query_row("PRAGMA main.wal_checkpoint(TRUNCATE)", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?;
        // Successful TRUNCATE reports zero busy, zero log frames and zero checkpointed frames.
        if checkpoint != (0, 0, 0) {
            return crate::invalid(
                "The vault WAL checkpoint did not finish. Close other vault readers and retry.",
            );
        }
        self.conn.close().map_err(|(_, e)| e)?;
        Ok(LocalVault {
            dir: self.dir,
            ownership: self._ownership,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn me(session: &str, computer: &str) -> Holder {
        Holder {
            name: computer.to_lowercase(),
            computer: computer.into(),
            session: session.into(),
            app_version: "0.1.0".into(),
            since: "2026-11-08T10:00:00Z".into(),
            heartbeat: 0,
        }
    }

    fn make_vault(dir: &Path) {
        let v = Vault::create(dir, "correct horse").unwrap();
        v.close().unwrap();
    }

    #[test]
    fn takeover_cannot_split_final_validation_from_manifest_replacement() {
        let share = tempfile::tempdir().unwrap();
        let share = share.path();
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let checkout = tempfile::tempdir().unwrap();
        let old = me("first", "PC-1");
        let new = me("second", "PC-2");
        for (source, data) in [(first.path(), "first"), (second.path(), "second")] {
            fs::write(source.join(DB_FILE), data).unwrap();
            fs::write(source.join(KEY_FILE), format!("{data} key")).unwrap();
        }
        assert_eq!(claim(share, &old, false).unwrap(), Claim::Claimed);
        write_json(&share.join(LOCK_FILE), &old).unwrap(); // stale heartbeat

        // Pause the first writer at the rename and let PC-2 attempt a takeover.
        let source = ClosedSource::Path(first.path());
        let saved = publish(share, source, &old, Some(0), "first", |from, to| {
            std::thread::scope(|scope| {
                let takeover = scope.spawn(|| claim(share, &new, true)).join().unwrap();
                assert!(
                    takeover.is_err(),
                    "takeover during publication: {takeover:?}"
                );
            });
            rename_replacing(from, to)
        });
        assert_eq!(saved.unwrap(), Push::Saved(1));

        assert_eq!(claim(share, &new, true).unwrap(), Claim::Claimed);
        assert_eq!(
            push(share, second.path(), &new, 1, "second").unwrap(),
            Push::Saved(2)
        );
        assert_eq!(
            push(share, first.path(), &old, 2, "stale").unwrap(),
            Push::Conflict
        );
        assert_eq!(pull(share, checkout.path()).unwrap(), 2);
        assert_eq!(fs::read(checkout.path().join(DB_FILE)).unwrap(), b"second");
        assert_eq!(
            fs::read(checkout.path().join(KEY_FILE)).unwrap(),
            b"second key"
        );
    }

    #[test]
    fn initial_save_refuses_a_flat_vault_that_appeared_after_the_empty_check() {
        let share = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let owner = me("session", "PC");
        assert!(!has_vault(share.path()).unwrap());
        claim(share.path(), &owner, false).unwrap();
        for (name, mine, theirs) in [
            (DB_FILE, "my database", "their database"),
            (KEY_FILE, "my key", "their key"),
        ] {
            fs::write(source.path().join(name), mine).unwrap();
            fs::write(share.path().join(name), theirs).unwrap();
        }

        assert_eq!(
            push_initial(share.path(), source.path(), &owner, "move").unwrap(),
            Push::Conflict
        );
        assert!(!share.path().join(INFO_FILE).exists());
        assert_eq!(
            fs::read(share.path().join(DB_FILE)).unwrap(),
            b"their database"
        );
        assert_eq!(fs::read(share.path().join(KEY_FILE)).unwrap(), b"their key");
    }

    #[test]
    fn only_a_missing_manifest_and_missing_vault_files_indicate_an_empty_share() {
        let share = tempfile::tempdir().unwrap();
        let manifest = share.path().join(INFO_FILE);
        fs::create_dir(&manifest).unwrap();
        assert!(has_vault(share.path()).is_err());
        fs::remove_dir(&manifest).unwrap();
        write_json(&manifest, &ShareInfo::default()).unwrap();
        assert!(has_vault(share.path()).is_err());
        fs::remove_file(manifest).unwrap();
        fs::write(share.path().join(DB_FILE), "database").unwrap();
        assert!(has_vault(share.path()).is_err());
        fs::create_dir(share.path().join(KEY_FILE)).unwrap();
        assert!(has_vault(share.path()).is_err());
    }

    #[test]
    fn busy_checkpoint_refuses_checkin_until_the_local_wal_can_be_replayed() {
        let root = tempfile::tempdir().unwrap();
        let local = root.path().join("local");
        let share = root.path().join("share");
        std::fs::create_dir(&share).unwrap();
        let owner = me("session", "PC");
        claim(&share, &owner, false).unwrap();
        let mut writer = Vault::create(&local, "correct horse").unwrap();
        writer.conn.busy_timeout(std::time::Duration::ZERO).unwrap();
        let reader = crate::open_connection(&local.join(DB_FILE), &writer.key).unwrap();
        reader
            .execute_batch("BEGIN; SELECT * FROM meta LIMIT 1")
            .unwrap();
        writer.meta_set("note", "pending").unwrap();

        assert!(writer.close().is_err());
        assert!(push(&share, &local, &owner, 0, "t1").is_err());
        assert_eq!(info(&share).unwrap().generation, 0);
        assert!(!has_vault(&share).unwrap());

        drop(reader);
        Vault::open(&local, "correct horse")
            .unwrap()
            .close()
            .unwrap();
        assert_eq!(
            push(&share, &local, &owner, 0, "t1").unwrap(),
            Push::Saved(1)
        );
        let copy = root.path().join("copy");
        assert_eq!(pull(&share, &copy).unwrap(), 1);
        let copy = Vault::open(&copy, "correct horse").unwrap();
        assert_eq!(copy.meta_get("note").unwrap().as_deref(), Some("pending"));
    }

    #[test]
    fn unfinished_key_replacement_refuses_a_snapshot_before_writing_it() {
        let root = tempfile::tempdir().unwrap();
        let local = root.path().join("local");
        let snapshot = root.path().join("checkin");
        let vault = Vault::create(&local, "correct horse").unwrap();
        fs::copy(local.join(KEY_FILE), crate::backup::pending_key(&local)).unwrap();

        assert!(vault.snapshot_to(&snapshot).is_err());
        assert!(!snapshot.exists());
    }

    #[test]
    fn upgrading_a_flat_share_publishes_both_rekeyed_files_together() {
        let root = tempfile::tempdir().unwrap();
        let share = root.path().join("share");
        make_vault(&share);
        let legacy = ShareInfo {
            generation: 7,
            ..ShareInfo::default()
        };
        write_json(&share.join(INFO_FILE), &legacy).unwrap();
        let owner = me("session", "PC");
        claim(&share, &owner, false).unwrap();
        let source = root.path().join("source");
        assert_eq!(pull(&share, &source).unwrap(), 7);
        let mut v = Vault::open(&source, "correct horse").unwrap();
        v.change_passphrase("new passphrase").unwrap();
        v.meta_set("note", "new generation").unwrap();
        v.close().unwrap();

        // A failed second-file copy leaves the previous checkout usable.
        let key = source.join(KEY_FILE);
        let held_key = source.join("held-key");
        std::fs::rename(&key, &held_key).unwrap();
        assert!(push(&share, &source, &owner, 7, "t8").is_err());
        let copy = root.path().join("copy");
        assert_eq!(pull(&share, &copy).unwrap(), 7);
        Vault::open(&copy, "correct horse")
            .unwrap()
            .close()
            .unwrap();
        std::fs::rename(&held_key, &key).unwrap();

        assert_eq!(
            push(&share, &source, &owner, 7, "t8").unwrap(),
            Push::Saved(8)
        );
        // An older client must refuse the new manifest before it can pair
        // the old flat files with the new generation number.
        assert!(
            serde_json::from_slice::<ShareInfo>(&std::fs::read(share.join(INFO_FILE)).unwrap())
                .is_err()
        );
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let held = File::options()
                .read(true)
                .share_mode(1)
                .open(copy.join(KEY_FILE))
                .unwrap();
            assert!(pull(&share, &copy).is_err());
            assert!(push(&share, &copy, &owner, 8, "interrupted checkout").is_err());
            drop(held);
            Vault::open(&copy, "new passphrase")
                .unwrap()
                .close()
                .unwrap();
        }
        assert_eq!(pull(&share, &copy).unwrap(), 8);
        let v = Vault::open(&copy, "new passphrase").unwrap();
        assert_eq!(
            v.meta_get("note").unwrap().as_deref(),
            Some("new generation")
        );
    }

    #[cfg(windows)]
    #[test]
    fn blocked_manifest_replacement_preserves_the_published_pair_and_counter() {
        use std::os::windows::fs::OpenOptionsExt;

        let share = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let copy = tempfile::tempdir().unwrap();
        let owner = me("session", "PC");
        claim(share.path(), &owner, false).unwrap();
        let write_pair = |db, key| {
            fs::write(source.path().join(DB_FILE), db).unwrap();
            fs::write(source.path().join(KEY_FILE), key).unwrap();
        };
        write_pair("old database", "old key");
        assert_eq!(
            push(share.path(), source.path(), &owner, 0, "old").unwrap(),
            Push::Saved(1)
        );

        // Keep the manifest readable but prevent its final rename on Windows.
        let pin = File::options()
            .read(true)
            .share_mode(1)
            .open(share.path().join(INFO_FILE))
            .unwrap();
        write_pair("new database", "new key");
        assert!(push(share.path(), source.path(), &owner, 1, "new").is_err());
        assert_eq!(pull(share.path(), copy.path()).unwrap(), 1);
        assert_eq!(
            fs::read(copy.path().join(DB_FILE)).unwrap(),
            b"old database"
        );
        assert_eq!(fs::read(copy.path().join(KEY_FILE)).unwrap(), b"old key");
        drop(pin);

        assert_eq!(
            push(share.path(), source.path(), &owner, 1, "new").unwrap(),
            Push::Saved(2)
        );
        assert_eq!(pull(share.path(), copy.path()).unwrap(), 2);
        assert_eq!(
            fs::read(copy.path().join(DB_FILE)).unwrap(),
            b"new database"
        );
        assert_eq!(fs::read(copy.path().join(KEY_FILE)).unwrap(), b"new key");
    }

    #[test]
    fn claim_is_exclusive_until_released_or_stale() {
        let share = tempfile::tempdir().unwrap();
        let a = me("s1", "FAMILY-PC");
        let b = me("s2", "HER-PC");
        assert_eq!(claim(share.path(), &a, false).unwrap(), Claim::Claimed);
        let Claim::Held(h) = claim(share.path(), &b, true).unwrap() else {
            panic!("fresh lock was taken over")
        };
        assert_eq!(h.computer, "FAMILY-PC");
        // The same computer gets its lock back after a crash.
        assert_eq!(
            claim(share.path(), &me("s3", "FAMILY-PC"), false).unwrap(),
            Claim::Claimed
        );
        assert!(!heartbeat(share.path(), "s1").unwrap());
        release(share.path(), "s1").unwrap();
        assert!(
            holder(share.path()).unwrap().is_some(),
            "release by a stale session removed s3's lock"
        );
        release(share.path(), "s3").unwrap();
        assert_eq!(claim(share.path(), &b, false).unwrap(), Claim::Claimed);

        // Age b's lock past the limit: a can take over only when asking to.
        let mut old = holder(share.path()).unwrap().unwrap();
        old.heartbeat = unix_now() - STALE_SECONDS - 1;
        write_json(&share.path().join(LOCK_FILE), &old).unwrap();
        assert!(matches!(
            claim(share.path(), &a, false).unwrap(),
            Claim::Held(_)
        ));
        assert_eq!(claim(share.path(), &a, true).unwrap(), Claim::Claimed);
        assert!(!heartbeat(share.path(), "s2").unwrap());
        assert!(heartbeat(share.path(), "s1").unwrap());
    }

    #[test]
    fn push_and_pull_round_trip_and_refuse_stale_copies() {
        let share = tempfile::tempdir().unwrap();
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        make_vault(first.path());
        let a = me("s1", "FAMILY-PC");
        let b = me("s2", "HER-PC");

        assert_eq!(claim(share.path(), &a, false).unwrap(), Claim::Claimed);
        assert_eq!(
            push(share.path(), first.path(), &a, 0, "t1").unwrap(),
            Push::Saved(1)
        );
        assert!(has_vault(share.path()).unwrap());
        assert_eq!(info(share.path()).unwrap().saved_by, "family-pc");
        release(share.path(), "s1").unwrap();

        // b checks out, edits and saves.
        assert_eq!(claim(share.path(), &b, false).unwrap(), Claim::Claimed);
        assert_eq!(pull(share.path(), second.path()).unwrap(), 1);
        let mut v = Vault::open(second.path(), "correct horse").unwrap();
        let before = v.changes();
        v.meta_set("note", "from b").unwrap();
        assert!(v.changes() > before);
        v.close().unwrap();
        // a can't save over b's lock, even with the right base.
        assert_eq!(
            push(share.path(), first.path(), &a, 1, "t2").unwrap(),
            Push::Conflict
        );
        assert_eq!(
            push(share.path(), second.path(), &b, 1, "t2").unwrap(),
            Push::Saved(2)
        );
        release(share.path(), "s2").unwrap();

        // a's copy is from generation 1, so a may not save it now.
        assert_eq!(claim(share.path(), &a, false).unwrap(), Claim::Claimed);
        assert_eq!(
            push(share.path(), first.path(), &a, 1, "t3").unwrap(),
            Push::Conflict
        );
        assert_eq!(pull(share.path(), first.path()).unwrap(), 2);
        let v = Vault::open(first.path(), "correct horse").unwrap();
        assert_eq!(v.meta_get("note").unwrap().as_deref(), Some("from b"));
    }

    #[test]
    fn snapshot_holds_uncheckpointed_writes_and_read_only_refuses_writes() {
        let dir = tempfile::tempdir().unwrap();
        let snap = tempfile::tempdir().unwrap();
        let mut v = Vault::create(dir.path(), "correct horse").unwrap();
        v.meta_set("note", "kept").unwrap();
        v.snapshot_to(snap.path()).unwrap();
        let copy = Vault::open(snap.path(), "correct horse").unwrap();
        assert_eq!(copy.meta_get("note").unwrap().as_deref(), Some("kept"));
        let mut copy = copy;
        copy.set_read_only().unwrap();
        assert!(copy.meta_set("note", "changed").is_err());
    }

    #[test]
    fn owner_categories_record_the_session_user() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::create(dir.path(), "correct horse").unwrap();
        v.meta_set("session_user", "Pat").unwrap();
        let c = &v.conn;
        c.execute(
            "INSERT INTO accounts (name, kind) VALUES ('Checking', 'checking')",
            [],
        )
        .unwrap();
        let cat: i64 = c
            .query_row("SELECT id FROM categories LIMIT 1", [], |r| r.get(0))
            .unwrap();
        c.execute(
            "INSERT INTO transactions (account_id, date, amount_cents, description, category_id,
                 category_by, source, source_txn_id, imported_at)
             VALUES (1, '2026-11-01', -100, 'Coffee', ?1, 'user', 'manual', 'a', 'now'),
                    (1, '2026-11-02', -200, 'Shop', NULL, NULL, 'manual', 'b', 'now')",
            [cat],
        )
        .unwrap();
        let who = |id: i64| -> Option<String> {
            v.conn
                .query_row(
                    "SELECT category_who FROM transactions WHERE id = ?1",
                    [id],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(who(1).as_deref(), Some("Pat"));
        assert_eq!(who(2), None);
        v.conn
            .execute(
                "UPDATE transactions SET category_by = 'rule' WHERE id = 1",
                [],
            )
            .unwrap();
        v.conn
            .execute(
                "UPDATE transactions SET category_id = ?1, category_by = 'group' WHERE id = 2",
                [cat],
            )
            .unwrap();
        assert_eq!(who(1), None);
        assert_eq!(who(2).as_deref(), Some("Pat"));
    }
}
