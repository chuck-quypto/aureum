//! Encrypted backups and passphrase changes. A backup is a folder holding an
//! encrypted copy of the database plus the key file that opens it, so a
//! backup taken before a passphrase change still opens with the old one.

use crate::{
    DB_FILE, Error, KEY_FILE, Result, Vault, check_key, invalid, key::KeyParams, key_pragma,
    open_connection,
};
use serde::Serialize;
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

const AUTOMATIC_KEPT: usize = 10;
const REKEY_SUFFIX: &str = "rekey";
const WAL_FILE: &str = "aureum.db-wal";
const SHM_FILE: &str = "aureum.db-shm";
const RESTORE_MARKER: &str = "aureum.restore-pending";

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BackupInfo {
    pub id: String,
    /// `automatic`, `manual`, `before-restore` or `before-passphrase-change`.
    pub kind: String,
    pub created: String,
    pub bytes: u64,
}

pub(crate) fn plain_metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return invalid("A backup path contains a reparse point.");
        }
    }
    if metadata.is_symlink() {
        return invalid("A backup path contains a symbolic link.");
    }
    Ok(Some(metadata))
}

fn backups_dir(dir: &Path) -> Result<PathBuf> {
    let root = dir.join("backups");
    if plain_metadata(&root)?.is_some_and(|m| !m.is_dir()) {
        return invalid("The backups folder is not a directory.");
    }
    Ok(root)
}

fn regular_file(path: &Path) -> Result<Option<fs::Metadata>> {
    let metadata = plain_metadata(path)?;
    if metadata.as_ref().is_some_and(|m| !m.is_file()) {
        return invalid("Expected a regular vault file.");
    }
    Ok(metadata)
}

// YYYYMMDD-HHMMSS-kind, with an optional -N on collisions. The ASCII
// alphabet also excludes Windows prefixes, alternate streams and separators.
fn valid_id(id: &str) -> bool {
    let Some((date, rest)) = id.split_once('-') else {
        return false;
    };
    let Some((time, kind)) = rest.split_once('-') else {
        return false;
    };
    date.len() == 8
        && time.len() == 6
        && date.bytes().chain(time.bytes()).all(|b| b.is_ascii_digit())
        && kind
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn timestamp_id() -> String {
    // 2026-10-29T00:34:12Z -> 20261029-003412
    let now = crate::now_utc();
    format!(
        "{}{}{}-{}{}{}",
        &now[0..4],
        &now[5..7],
        &now[8..10],
        &now[11..13],
        &now[14..16],
        &now[17..19]
    )
}

fn reserve_backup(root: &Path, stamp: &str, kind: &str) -> Result<String> {
    let base = format!("{stamp}-{kind}");
    if !valid_id(&base) {
        return invalid("That is not a backup name.");
    }
    fs::create_dir_all(root)?;
    // Start past the highest suffix, even if earlier backups have been pruned.
    let mut used = 0;
    for entry in fs::read_dir(root)? {
        let name = entry?.file_name();
        if let Some(id) = name
            .to_str()
            .filter(|id| id.starts_with(stamp) && valid_id(id))
        {
            used = used.max(order_key(id).1.max(1));
        }
    }
    loop {
        used = used
            .checked_add(1)
            .ok_or_else(|| Error::Invalid("Backup number exhausted.".into()))?;
        let id = if used == 1 {
            base.clone()
        } else {
            format!("{base}-{used}")
        };
        match fs::create_dir(root.join(&id)) {
            Ok(()) => return Ok(id),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
}

impl Vault {
    /// Writes an encrypted copy of the open vault to `target` (a new file).
    pub(crate) fn export_to(&self, target: &Path, key: &[u8; 32]) -> Result<()> {
        if target.exists() {
            std::fs::remove_file(target)?;
        }
        let path = target
            .to_str()
            .ok_or_else(|| Error::Invalid("backup path is not valid UTF-8".into()))?;
        // The raw-key literal must be inline: a bound parameter is treated as a passphrase.
        let sql = Zeroizing::new(format!(
            "ATTACH DATABASE ?1 AS export KEY \"{}\"",
            key_pragma(key).as_str()
        ));
        self.conn.execute(&sql, [path])?;
        let result = self
            .conn
            .query_row("SELECT sqlcipher_export('export')", [], |_| Ok(()));
        self.conn.execute("DETACH DATABASE export", [])?;
        result?;
        Ok(())
    }

    /// Takes a backup now. `kind` is recorded in the folder name.
    pub fn backup(&self, kind: &str) -> Result<BackupInfo> {
        let root = backups_dir(&self.dir)?;
        let id = reserve_backup(&root, &timestamp_id(), kind)?;
        let folder = root.join(&id);
        self.export_to(&folder.join(DB_FILE), &self.key)?;
        std::fs::copy(self.dir.join(KEY_FILE), folder.join(KEY_FILE))?;
        if kind == "automatic" {
            self.prune_automatic()?;
        }
        describe(&root, &id)
    }

    fn prune_automatic(&self) -> Result<()> {
        let mut automatic: Vec<_> = list_backups(&self.dir)?
            .into_iter()
            .filter(|b| b.kind == "automatic")
            .collect();
        automatic.sort_by_key(|b| std::cmp::Reverse(order_key(&b.id)));
        for old in automatic.into_iter().skip(AUTOMATIC_KEPT) {
            std::fs::remove_dir_all(backups_dir(&self.dir)?.join(old.id))?;
        }
        Ok(())
    }

    pub fn backups(&self) -> Result<Vec<BackupInfo>> {
        list_backups(&self.dir)
    }

    /// Re-encrypts the vault under a new passphrase. A backup under the old
    /// passphrase is taken first.
    pub fn change_passphrase(&mut self, new_passphrase: &str) -> Result<()> {
        crate::key::check_strength(new_passphrase)?;
        self.backup("before-passphrase-change")?;
        let params = KeyParams::generate()?;
        let new_key = params.derive(new_passphrase)?;
        let staged_db = self.dir.join(format!("{DB_FILE}.{REKEY_SUFFIX}"));
        let staged_key = pending_key(&self.dir);
        let placeholder = rusqlite::Connection::open_in_memory()?;
        placeholder.pragma_update(None, "query_only", true)?;
        self.export_to(&staged_db, &new_key)?;
        params.write(&staged_key)?;
        // Close the live connection so its WAL is checkpointed before the swap.
        let old = std::mem::replace(&mut self.conn, placeholder);
        let reopen = || -> Result<_> {
            old.close().map_err(|(_, e)| e)?;
            finish_rekey(&self.dir)?;
            open_connection(&self.dir.join(DB_FILE), &new_key)
        };
        self.conn = reopen().map_err(|e| Error::InterruptedPassphraseChange(e.to_string()))?;
        self.key = new_key;
        Ok(())
    }
}

pub(crate) fn pending_key(dir: &Path) -> PathBuf {
    dir.join(format!("{KEY_FILE}.{REKEY_SUFFIX}"))
}

pub(crate) fn copy_synced(mut input: File, dest: &Path) -> Result<()> {
    let mut output = File::create(dest)?;
    std::io::copy(&mut input, &mut output)?;
    output.sync_all()?;
    Ok(())
}

/// Installs a checkout in a closed local vault using the same recoverable
/// replacement as a passphrase change. The staged key marks a complete pair.
pub(crate) fn install_shared_copy(dir: &Path, db: File, key: File) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let _ownership = crate::lock_vault(dir)?;
    let staged_key = pending_key(dir);
    if staged_key.try_exists()? {
        finish_rekey(dir)?;
    }
    let staged_db = dir.join(format!("{DB_FILE}.{REKEY_SUFFIX}"));
    let incoming_key = dir.join(format!("{KEY_FILE}.incoming"));
    copy_synced(db, &staged_db)?;
    copy_synced(key, &incoming_key)?;
    std::fs::rename(incoming_key, staged_key)?;
    finish_rekey(dir)
}

/// Moves a staged database and key file into place.
fn finish_rekey(dir: &Path) -> Result<()> {
    let staged_db = dir.join(format!("{DB_FILE}.{REKEY_SUFFIX}"));
    let staged_key = pending_key(dir);
    for suffix in ["-wal", "-shm"] {
        let side = dir.join(format!("{DB_FILE}{suffix}"));
        if side.exists() {
            std::fs::remove_file(side)?;
        }
    }
    if staged_db.exists() {
        std::fs::rename(&staged_db, dir.join(DB_FILE))?;
    }
    std::fs::rename(&staged_key, dir.join(KEY_FILE))?;
    Ok(())
}

/// If a passphrase change was interrupted, finish or discard it so the vault
/// opens with whichever passphrase matches the database on disk.
pub(crate) fn recover_interrupted_rekey(dir: &Path, passphrase: &str) -> Result<()> {
    let staged_key = pending_key(dir);
    if regular_file(&staged_key)?.is_none() {
        return Ok(());
    }
    let staged_db = dir.join(format!("{DB_FILE}.{REKEY_SUFFIX}"));
    let new_params = KeyParams::read(&staged_key)?;
    let new_key = new_params.derive(passphrase)?;
    let live_db = dir.join(DB_FILE);
    if let Some(staged) = regular_file(&staged_db)? {
        if staged.len() > 0 {
            match check_key(&staged_db, &new_key) {
                Ok(()) => return finish_rekey(dir),
                Err(Error::WrongPassphrase) => {}
                Err(e) => return Err(e),
            }
        }
        // Only discard the export after the supplied passphrase opens the live pair.
        if regular_file(&live_db)?.is_none_or(|m| m.len() == 0) {
            return invalid("The live database could not be verified.");
        }
        let old_key = KeyParams::read(&dir.join(KEY_FILE))?.derive(passphrase)?;
        check_key(&live_db, &old_key)?;
        std::fs::remove_file(&staged_db)?;
        std::fs::remove_file(&staged_key)?;
        return Ok(());
    }
    // The database was already swapped; only the key file is left.
    if regular_file(&live_db)?.is_some_and(|m| m.len() > 0) && check_key(&live_db, &new_key).is_ok()
    {
        std::fs::rename(&staged_key, dir.join(KEY_FILE))?;
    }
    Ok(())
}

pub(crate) fn list_backups(dir: &Path) -> Result<Vec<BackupInfo>> {
    let root = backups_dir(dir)?;
    if !root.try_exists()? {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&root)? {
        let entry = entry?;
        let Ok(id) = entry.file_name().into_string() else {
            continue;
        };
        match describe(&root, &id) {
            Ok(backup) => out.push(backup),
            Err(Error::Missing(_) | Error::Invalid(_)) => continue,
            Err(e) => return Err(e),
        }
    }
    out.sort_by_key(|b| std::cmp::Reverse(order_key(&b.id)));
    Ok(out)
}

/// Sorts backup ids by time, then by the `-N` suffix added within the same second.
fn order_key(id: &str) -> (String, u32) {
    let stamp = id.chars().take(15).collect();
    let n = id
        .rsplit('-')
        .next()
        .and_then(|last| last.parse().ok())
        .unwrap_or(1);
    (stamp, n)
}

/// Lists only the regular files that can accompany a closed vault.
fn companions(dir: &Path) -> Result<Vec<String>> {
    let mut files = Vec::new();
    for name in [
        format!("{DB_FILE}-wal"),
        format!("{DB_FILE}-shm"),
        format!("{DB_FILE}-journal"),
        format!("{DB_FILE}.{REKEY_SUFFIX}"),
        format!("{KEY_FILE}.{REKEY_SUFFIX}"),
    ] {
        if regular_file(&dir.join(&name))?.is_some() {
            files.push(name);
        }
    }
    Ok(files)
}

fn validate_backup(root: &Path, id: &str) -> Result<(u64, Vec<String>)> {
    if !valid_id(id) {
        return invalid("That is not a backup name.");
    }
    let folder = root.join(id);
    if !plain_metadata(&folder)?.is_some_and(|m| m.is_dir()) {
        return Err(Error::Missing("That backup"));
    }
    let db = regular_file(&folder.join(DB_FILE))?.ok_or(Error::Missing("The backup database"))?;
    regular_file(&folder.join(KEY_FILE))?.ok_or(Error::Missing("The backup key file"))?;
    Ok((db.len(), companions(&folder)?))
}

fn describe(root: &Path, id: &str) -> Result<BackupInfo> {
    let (bytes, _) = validate_backup(root, id)?;
    let kind = id
        .splitn(3, '-')
        .nth(2)
        .map(|k| k.trim_end_matches(|c: char| c.is_ascii_digit() || c == '-'))
        .unwrap_or("manual")
        .to_owned();
    let created = format!(
        "{}-{}-{}T{}:{}:{}Z",
        &id[0..4],
        &id[4..6],
        &id[6..8],
        &id[9..11],
        &id[11..13],
        &id[13..15]
    );
    Ok(BackupInfo {
        id: id.to_owned(),
        kind,
        created,
        bytes,
    })
}

fn wal_checksum(
    (mut s1, mut s2): (u32, u32),
    words: &[[u8; 4]],
    read: fn([u8; 4]) -> u32,
) -> (u32, u32) {
    for &[a, b] in words.as_chunks::<2>().0 {
        s1 = s1.wrapping_add(read(a)).wrapping_add(s2);
        s2 = s2.wrapping_add(read(b)).wrapping_add(s1);
    }
    (s1, s2)
}

struct IndexedCommit {
    frame: u32,
    db_size: u32,
    checksum: (u32, u32),
}

const MISSING_WAL_COMMIT: &str =
    "The backup is missing a commit recorded in its write-ahead log index. Use a complete backup.";

// SQLite writes the header in the writer's native byte order, except for the
// salts copied verbatim from the WAL.
fn index_header(words: &[[u8; 4]; 12], wal: Option<&[[u8; 4]; 8]>) -> Option<IndexedCommit> {
    let little = words[0] == 3_007_000u32.to_le_bytes();
    let read = if little {
        u32::from_le_bytes
    } else {
        u32::from_be_bytes
    };
    let [init, big_cksum, p, q] = words[3];
    let size = if little {
        u16::from_le_bytes([p, q])
    } else {
        u16::from_be_bytes([p, q])
    };
    let page_size = if size == 1 { 65_536 } else { u32::from(size) };
    if read(words[0]) != 3_007_000
        || init != 1
        || wal_checksum((0, 0), &words[..10], read) != (read(words[10]), read(words[11]))
        || wal.is_some_and(|wal| {
            big_cksum != (wal[0][3] & 1)
                || page_size != u32::from_be_bytes(wal[2])
                || words[8..10] != wal[4..6]
        })
    {
        return None;
    }
    Some(IndexedCommit {
        frame: read(words[4]),
        db_size: read(words[5]),
        checksum: (read(words[6]), read(words[7])),
    })
}

fn indexed_commits(path: &Path, wal: Option<&[[u8; 4]; 8]>) -> Result<Vec<IndexedCommit>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut headers = [[[0; 4]; 12]; 2];
    let mut valid = 0;
    let mut commits = Vec::new();
    for header in &mut headers {
        match file.read_exact(header.as_flattened_mut()) {
            Ok(()) => {
                if let Some(commit) = index_header(header, wal) {
                    valid += 1;
                    if commit.frame != 0 {
                        commits.push(commit);
                    }
                }
            }
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e.into()),
        }
    }
    if wal.is_none() && commits.is_empty() && (valid != 2 || headers[0] != headers[1]) {
        return invalid(
            "The backup has a missing or empty write-ahead log and an incomplete log index. Use a complete backup.",
        );
    }
    Ok(commits)
}

// SQLite can ignore a damaged WAL and report a healthy, older database.
fn check_wal(path: &Path) -> Result<()> {
    let index = path.with_file_name(SHM_FILE);
    let check_index_without_wal = || {
        if !indexed_commits(&index, None)?.is_empty() {
            invalid(MISSING_WAL_COMMIT)
        } else {
            Ok(())
        }
    };
    let mut wal = match File::open(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return check_index_without_wal(),
        file => file?,
    };
    let damaged = "The backup has a damaged write-ahead log header.";
    let len = wal.metadata()?.len();
    match len {
        0 => return check_index_without_wal(),
        1..32 => return invalid(damaged),
        _ => {}
    }
    let mut words = [[0; 4]; 8];
    wal.read_exact(words.as_flattened_mut())?;
    let [
        magic,
        version,
        page_size,
        checkpoints,
        salt1,
        salt2,
        checksum1,
        checksum2,
    ] = words.map(u32::from_be_bytes);
    let read_word = match magic {
        0x377f_0682 => u32::from_le_bytes,
        0x377f_0683 => u32::from_be_bytes,
        _ => return invalid(damaged),
    };
    if version != 3_007_000 || !page_size.is_power_of_two() || !(512..=65_536).contains(&page_size)
    {
        return invalid(damaged);
    }

    let checksum = |sums, words: &[[u8; 4]]| wal_checksum(sums, words, read_word);
    let mut rolling = checksum((0, 0), &words[..6]);
    if rolling != (checksum1, checksum2) {
        return invalid(damaged);
    }

    let frame_size = 24 + u64::from(page_size);
    if !(len - 32).is_multiple_of(frame_size) {
        return invalid(
            "The backup ends partway through a write-ahead log frame. Restoring the preceding commits could lose the latest changes. Use a complete backup.",
        );
    }
    let damaged_frame = "The backup has a damaged write-ahead log frame. The latest commit may be missing. Use a complete backup.";
    let mut frame = [[0; 4]; 6];
    let mut page = vec![[0; 4]; page_size as usize / 4];
    let mut old_tail = false;
    let mut indexed = indexed_commits(&index, Some(&words))?;
    for i in 1..=(len - 32) / frame_size {
        wal.read_exact(frame.as_flattened_mut())?;
        wal.read_exact(page.as_flattened_mut())?;
        let [number, db_size, frame_salt1, frame_salt2, sum1, sum2] = frame.map(u32::from_be_bytes);
        if number == 0 || number == u32::MAX || db_size == u32::MAX {
            return invalid(damaged_frame);
        }
        let current = (frame_salt1, frame_salt2) == (salt1, salt2);
        // Each WAL restart increments both the checkpoint sequence and the first salt.
        let age = salt1.wrapping_sub(frame_salt1);
        if !current && (age == 0 || age > checkpoints) {
            return invalid(damaged_frame);
        }
        if old_tail && !current {
            continue;
        }
        let computed = checksum(checksum(rolling, &frame[..2]), &page);
        let valid_checksum = computed == (sum1, sum2);
        // Resetting a WAL can leave older frames after the current generation.
        if !current && !valid_checksum {
            old_tail = true;
            continue;
        }
        if !current || old_tail || !valid_checksum {
            return invalid(damaged_frame);
        }
        rolling = computed;
        for commit in indexed.iter().filter(|commit| u64::from(commit.frame) == i) {
            if db_size == 0 || db_size != commit.db_size || computed != commit.checksum {
                return invalid(damaged_frame);
            }
        }
        indexed.retain(|commit| u64::from(commit.frame) != i);
    }
    if !indexed.is_empty() {
        return invalid(MISSING_WAL_COMMIT);
    }
    Ok(())
}

fn check_staged_wal(dir: &Path) -> Result<()> {
    check_wal(&dir.join(WAL_FILE))?;
    // SQLite should rebuild the index after we have checked the saved commit.
    let index = dir.join(SHM_FILE);
    if index.try_exists()? {
        fs::remove_file(index)?;
    }
    Ok(())
}

// fs::copy preserves permissions. SQLite and rollback need writable working copies.
fn make_owner_writable(path: &Path) -> std::io::Result<()> {
    let mut permissions = fs::metadata(path)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if permissions.mode() & 0o200 != 0 {
            return Ok(());
        }
        permissions.set_mode(permissions.mode() | 0o200);
    }
    #[cfg(not(unix))]
    {
        if !permissions.readonly() {
            return Ok(());
        }
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
    }
    fs::set_permissions(path, permissions)
}

/// Checks that backup `id` exists and opens with `passphrase`, without
/// touching the live vault.
pub fn check_backup(dir: &Path, id: &str, passphrase: &str) -> Result<()> {
    PreparedRestore::new(dir, id, passphrase).map(drop)
}

/// Moves the closed vault in `dir` (with any WAL beside it, so nothing is
/// lost) into a new backup folder of kind `kind`, leaving `dir` without a
/// vault. Returns `None` when there was no vault to move.
pub fn set_aside(dir: &Path, kind: &str) -> Result<Option<BackupInfo>> {
    if !dir.try_exists()? {
        return Ok(None);
    }
    let _ownership = crate::lock_vault(dir)?;
    if regular_file(&dir.join(DB_FILE))?.is_none() {
        return Ok(None);
    }
    let root = backups_dir(dir)?;
    let files = closed_files(dir)?;
    let id = keep_closed_files(dir, &root, kind, &files)?;
    describe(&root, &id).map(Some)
}

/// Puts a set-aside vault back after a failed join using the backup made before the join.
pub fn restore_set_aside(dir: &Path, id: &str) -> Result<()> {
    let _ownership = crate::lock_vault(dir)?;
    if !closed_files(dir)?.is_empty() {
        return Err(Error::AlreadyExists);
    }
    let root = backups_dir(dir)?;
    let (_, mut files) = validate_backup(&root, id)?;
    files.extend([KEY_FILE.to_owned(), DB_FILE.to_owned()]);
    let backup = root.join(id);
    let stage = PreparedRestore::stage_in(dir)?;
    for name in &files {
        let dest = stage.path().join(name);
        copy_synced(File::open(backup.join(name))?, &dest)?;
    }
    check_staged_wal(stage.path())?;
    files.retain(|name| name != SHM_FILE);
    // Publish the database last so a failed copy can't leave a partial working vault.
    for name in files {
        fs::rename(stage.path().join(&name), dir.join(&name))?;
    }
    Ok(())
}

fn closed_files(dir: &Path) -> Result<Vec<String>> {
    let mut files = companions(dir)?;
    let has_key = regular_file(&dir.join(KEY_FILE))?.is_some();
    if has_key {
        files.push(KEY_FILE.to_owned());
    }
    if regular_file(&dir.join(DB_FILE))?.is_some() {
        if !has_key {
            return Err(Error::Missing("The live vault key file"));
        }
        files.push(DB_FILE.to_owned());
    }
    Ok(files)
}

// Stage the key and all sidecars first. Moving the database then completes
// the undo backup in one rename, even if the following cleanup is interrupted.
fn keep_closed_files(dir: &Path, root: &Path, kind: &str, files: &[String]) -> Result<String> {
    let id = reserve_backup(root, &timestamp_id(), kind)?;
    let keep = root.join(&id);
    let companions = || files.iter().filter(|name| name.as_str() != DB_FILE);
    let stage = || -> std::io::Result<()> {
        for name in companions() {
            fs::copy(dir.join(name), keep.join(name))?;
        }
        if files.iter().any(|n| n == DB_FILE) {
            fs::rename(dir.join(DB_FILE), keep.join(DB_FILE))?;
        }
        Ok(())
    };
    if let Err(e) = stage() {
        fs::remove_dir_all(&keep)?;
        return Err(e.into());
    }
    for name in companions() {
        if let Err(e) = fs::remove_file(dir.join(name)) {
            for original in files {
                if !dir.join(original).try_exists()? {
                    fs::copy(keep.join(original), dir.join(original))?;
                }
            }
            return Err(e.into());
        }
    }
    Ok(id)
}

fn rollback_restore(dir: &Path, keep: Option<&Path>, changed: &[String]) -> Result<()> {
    let put_back = |name: &str| -> std::io::Result<()> {
        let live = dir.join(name);
        if live.try_exists()? {
            make_owner_writable(&live)?;
        }
        if let Some(keep) = keep
            && name != SHM_FILE
        {
            let saved = keep.join(name);
            if saved.try_exists()? && !fs::symlink_metadata(&saved)?.file_type().is_symlink() {
                return fs::copy(saved, live).map(|_| ());
            }
        }
        match fs::remove_file(live) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            result => result,
        }
    };
    let mut failures = Vec::new();
    for name in changed.iter().rev() {
        if let Err(error) = put_back(name) {
            failures.push(format!("{name} ({error})"));
        }
    }
    if failures.is_empty() {
        if let Some(keep) = keep {
            clear_restore_marker(dir, keep)?;
        }
        return Ok(());
    }
    let mut message = format!(
        "Restore rollback is incomplete for {}.",
        failures.join(", ")
    );
    if let Some(keep) = keep {
        let folder = keep.strip_prefix(dir).unwrap_or(keep);
        message.push_str(&format!(
            " The outgoing vault is saved in {}.",
            folder.display()
        ));
    }
    invalid(message)
}

fn clear_restore_marker(dir: &Path, undo: &Path) -> Result<()> {
    fs::remove_file(dir.join(RESTORE_MARKER)).map_err(|e| {
        let folder = undo.strip_prefix(dir).unwrap_or(undo);
        Error::Invalid(format!(
            "Could not clear the interrupted restore record ({e}). The outgoing vault is saved in {}.",
            folder.display()
        ))
    })
}

// Called under the local session lock, before any connection can discard the outgoing WAL.
pub(crate) fn recover_interrupted_restore(dir: &Path) -> Result<()> {
    let marker = dir.join(RESTORE_MARKER);
    let id = match fs::read_to_string(&marker) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    // Accept only a generated undo name before resolving it against the backups folder.
    let valid = id
        .split_once("-before-restore")
        .or_else(|| id.split_once("-set-aside"))
        .is_some_and(|(stamp, suffix)| {
            stamp.len() == 15
                && stamp.bytes().all(|b| b.is_ascii_digit() || b == b'-')
                && (suffix.is_empty()
                    || suffix
                        .strip_prefix('-')
                        .is_some_and(|n| n.parse::<u32>().is_ok()))
        });
    if !valid {
        return invalid("The interrupted restore record contains an invalid backup name.");
    }
    let undo = backups_dir(dir)?.join(&id);
    if regular_file(&undo.join(DB_FILE))?.is_none() || regular_file(&undo.join(KEY_FILE))?.is_none()
    {
        return invalid(format!(
            "The interrupted restore needs the saved vault in backups/{id}."
        ));
    }
    let saved_companions = companions(&undo)?;
    check_wal(&undo.join(WAL_FILE))?;
    let mut files = vec![
        SHM_FILE.to_owned(),
        WAL_FILE.to_owned(),
        KEY_FILE.to_owned(),
        DB_FILE.to_owned(),
    ];
    for name in saved_companions {
        if !files.contains(&name) {
            files.push(name);
        }
    }
    rollback_restore(dir, Some(&undo), &files)
}

/// A recovered, passphrase-verified copy, ready to replace the vault in `dir`.
pub struct PreparedRestore<'a> {
    dir: &'a Path,
    stage: tempfile::TempDir,
    key: Zeroizing<[u8; 32]>,
}

impl<'a> PreparedRestore<'a> {
    pub(crate) fn stage_in(dir: &Path) -> Result<tempfile::TempDir> {
        let mut builder = tempfile::Builder::new();
        builder.prefix(".restore-");
        #[cfg(unix)]
        builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
        Ok(builder.tempdir_in(dir)?)
    }

    /// Prepares the backup without modifying the source or closing a live session.
    pub fn new(dir: &'a Path, id: &str, passphrase: &str) -> Result<Self> {
        Self::with_trim_cutoffs(dir, id, passphrase, &[])
    }

    pub fn with_trim_cutoffs(
        dir: &'a Path,
        id: &str,
        passphrase: &str,
        cutoffs: &[crate::LegacyTrimCutoff],
    ) -> Result<Self> {
        let root = backups_dir(dir)?;
        let (_, mut files) = validate_backup(&root, id)?;
        files.extend([DB_FILE.to_owned(), KEY_FILE.to_owned()]);
        let folder = root.join(id);
        let stage = Self::stage_in(dir)?;
        for name in files {
            let source = folder.join(&name);
            regular_file(&source)?.ok_or(Error::Missing("A backup file"))?;
            let dest = stage.path().join(&name);
            fs::copy(source, &dest)?;
            make_owner_writable(&dest)?;
        }
        Self::verify(dir, stage, passphrase, cutoffs)
    }

    pub(crate) fn verify(
        dir: &'a Path,
        stage: tempfile::TempDir,
        passphrase: &str,
        cutoffs: &[crate::LegacyTrimCutoff],
    ) -> Result<Self> {
        check_staged_wal(stage.path())?;
        let staged =
            crate::LocalVault::lock(stage.path())?.open_with_trim_cutoff(passphrase, cutoffs)?;
        staged.checkpoint()?;
        let integrity: String = staged
            .conn
            .query_row("PRAGMA integrity_check(1)", [], |row| row.get(0))?;
        if integrity != "ok" {
            return invalid("The staged database failed its integrity check.");
        }
        let key = staged.key.clone();
        staged.close()?;
        Ok(Self { dir, stage, key })
    }

    /// Installs this verified copy. The caller must keep the live vault closed until it returns.
    pub fn install(self) -> Result<Vault> {
        let ownership = crate::lock_vault(self.dir)?;
        self.install_with_undo(ownership, Some("before-restore"))
            .map(|(vault, _)| vault)
    }

    pub(crate) fn install_with_undo(
        self,
        ownership: File,
        keep_as: Option<&str>,
    ) -> Result<(Vault, Option<String>)> {
        let Self { dir, stage, key } = self;
        let root = backups_dir(dir)?;
        let files = closed_files(dir)?;
        let keep = if files.is_empty() {
            None
        } else {
            let undo_id =
                reserve_backup(&root, &timestamp_id(), keep_as.unwrap_or("before-restore"))?;
            let keep = root.join(&undo_id);
            let copy_undo = || -> Result<()> {
                for name in &files {
                    fs::copy(dir.join(name), keep.join(name))?;
                }
                check_wal(&keep.join(WAL_FILE))
            };
            if let Err(e) = copy_undo() {
                let _ = fs::remove_dir_all(&keep);
                return Err(e);
            }
            let staged_marker = stage.path().join(RESTORE_MARKER);
            fs::write(&staged_marker, &undo_id)?;
            fs::rename(staged_marker, dir.join(RESTORE_MARKER))?;
            Some((undo_id, keep))
        };
        let mut sidecars = vec![SHM_FILE.to_owned(), WAL_FILE.to_owned()];
        for name in &files {
            if name != KEY_FILE && name != DB_FILE && !sidecars.contains(name) {
                sidecars.push(name.clone());
            }
        }
        let mut changed = Vec::new();
        let mut install = || -> Result<rusqlite::Connection> {
            for name in &sidecars {
                let sidecar = dir.join(name);
                if sidecar.try_exists()? {
                    make_owner_writable(&sidecar)?;
                    fs::remove_file(&sidecar)?;
                    changed.push(name.clone());
                }
            }
            for name in [KEY_FILE, DB_FILE] {
                let live = dir.join(name);
                if live.try_exists()? {
                    make_owner_writable(&live)?;
                }
                fs::rename(stage.path().join(name), &live)?;
                changed.push(name.to_owned());
            }
            let conn = open_connection(&dir.join(DB_FILE), &key)?;
            if let Some((_, undo)) = &keep {
                clear_restore_marker(dir, undo)?;
            }
            Ok(conn)
        };
        match install() {
            Err(error) => {
                rollback_restore(dir, keep.as_ref().map(|(_, undo)| undo.as_path()), &changed)?;
                Err(error)
            }
            Ok(conn) => {
                let kept = keep.and_then(|(id, undo)| {
                    if keep_as.is_some() {
                        Some(id)
                    } else {
                        let _ = fs::remove_dir_all(undo);
                        None
                    }
                });
                Ok((
                    Vault {
                        conn,
                        key,
                        merge_review: Default::default(),
                        dir: dir.to_owned(),
                        _ownership: ownership,
                    },
                    kept,
                ))
            }
        }
    }
}

/// Restores a backup to a closed vault.
pub fn restore(dir: &Path, id: &str, passphrase: &str) -> Result<Vault> {
    PreparedRestore::new(dir, id, passphrase)?.install()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_wal_requires_an_idle_or_absent_index() {
        let dir = tempfile::tempdir().unwrap();
        let writer = rusqlite::Connection::open(dir.path().join(DB_FILE)).unwrap();
        writer
            .execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE example (id INTEGER);")
            .unwrap();
        let index = dir.path().join(SHM_FILE);
        let active = fs::read(&index).unwrap();
        let stage = tempfile::tempdir().unwrap();
        let staged_index = stage.path().join(SHM_FILE);
        fs::write(stage.path().join(WAL_FILE), []).unwrap();
        check_staged_wal(stage.path()).unwrap();

        fs::write(&staged_index, &active).unwrap();
        assert!(
            check_staged_wal(stage.path())
                .unwrap_err()
                .to_string()
                .contains("commit")
        );
        fs::write(&staged_index, &active[..60]).unwrap();
        assert!(check_staged_wal(stage.path()).is_err());

        writer
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
        assert_eq!(fs::metadata(dir.path().join(WAL_FILE)).unwrap().len(), 0);
        fs::copy(index, staged_index).unwrap();
        check_staged_wal(stage.path()).unwrap();
    }

    #[test]
    fn same_second_undo_folders_are_exclusive() {
        let root = tempfile::tempdir().unwrap();
        let stamp = "20260101-101010";
        let first = reserve_backup(root.path(), stamp, "before-restore").unwrap();
        fs::write(root.path().join(&first).join(DB_FILE), b"first vault").unwrap();
        let ids = std::thread::scope(|scope| {
            let reserve = || reserve_backup(root.path(), stamp, "before-restore").unwrap();
            let other = scope.spawn(reserve);
            [reserve(), other.join().unwrap()]
        });
        assert_ne!(ids[0], ids[1]);
        for id in ids {
            assert_ne!(id, first);
            assert!(root.path().join(id).is_dir());
        }
        assert_eq!(
            fs::read(root.path().join(first).join(DB_FILE)).unwrap(),
            b"first vault"
        );
    }
}
