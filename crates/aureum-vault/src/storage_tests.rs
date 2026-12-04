use super::*;
use std::fs;
use tempfile::{TempDir, tempdir};

const KEY: [u8; 32] = [0xa5; 32];
const PAYLOAD: &[u8] = b"synthetic vault record\0\xff";

fn encrypted_database() -> TempDir {
    let dir = tempdir().unwrap();
    let conn = open_connection(&dir.path().join(DB_FILE), &KEY).unwrap();
    conn.execute("CREATE TABLE records (value BLOB)", [])
        .unwrap();
    conn.execute("INSERT INTO records VALUES (?1)", [PAYLOAD])
        .unwrap();
    dir
}

#[test]
fn encrypted_record_round_trips_after_wrong_key_rejection() {
    let dir = encrypted_database();
    let path = dir.path().join(DB_FILE);
    let ciphertext = fs::read(&path).unwrap();
    assert!(!ciphertext.windows(PAYLOAD.len()).any(|w| w == PAYLOAD));

    let mut wrong_key = KEY;
    wrong_key[31] ^= 1;
    assert!(matches!(
        open_connection(&path, &wrong_key),
        Err(Error::WrongPassphrase)
    ));
    assert_eq!(fs::read(&path).unwrap(), ciphertext);

    let conn = open_connection(&path, &KEY).unwrap();
    let value: Vec<u8> = conn
        .query_row("SELECT value FROM records", [], |r| r.get(0))
        .unwrap();
    assert_eq!(value, PAYLOAD);
}

#[test]
fn truncated_first_page_is_rejected() {
    let dir = encrypted_database();
    let path = dir.path().join(DB_FILE);
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(100)
        .unwrap();
    assert!(open_connection(&path, &KEY).is_err());
}

#[test]
fn corrupted_first_page_is_rejected() {
    let dir = encrypted_database();
    let path = dir.path().join(DB_FILE);
    let mut bytes = fs::read(&path).unwrap();
    bytes[100] ^= 1;
    fs::write(&path, bytes).unwrap();
    assert!(open_connection(&path, &KEY).is_err());
}

#[test]
fn plaintext_sqlite_header_is_rejected() {
    let dir = tempdir().unwrap();
    let path = dir.path().join(DB_FILE);
    let conn = Connection::open(&path).unwrap();
    conn.execute("CREATE TABLE records (value BLOB)", [])
        .unwrap();
    drop(conn);
    assert!(fs::read(&path).unwrap().starts_with(b"SQLite format 3\0"));
    assert!(open_connection(&path, &KEY).is_err());
}

#[test]
fn unlock_reports_the_newer_schema_version() {
    let dir = tempdir().unwrap();
    let passphrase = "synthetic test passphrase";
    let vault = Vault::create(dir.path(), passphrase).unwrap();
    let newer = schema::VERSION + 1;
    vault
        .conn
        .execute(
            "UPDATE meta SET value = ?1 WHERE key = 'schema_version'",
            [newer.to_string()],
        )
        .unwrap();
    drop(vault);
    assert!(
        matches!(Vault::open(dir.path(), passphrase), Err(Error::NewerSchema(v)) if v == newer)
    );
}

#[test]
fn key_file_survives_failed_staging_and_is_replaced_on_retry() {
    let dir = tempdir().unwrap();
    let path = dir.path().join(KEY_FILE);
    let staged = path.with_extension("json.tmp");
    let mut params = key::KeyParams {
        algorithm: "argon2id".into(),
        memory_kib: 64,
        iterations: 1,
        lanes: 1,
        salt: "ab".repeat(16),
    };
    params.write(&path).unwrap();
    let original = fs::read(&path).unwrap();
    params.salt = "cd".repeat(16);

    fs::create_dir(&staged).unwrap();
    assert!(matches!(params.write(&path), Err(Error::Io(_))));
    assert_eq!(fs::read(&path).unwrap(), original);

    fs::remove_dir(&staged).unwrap();
    params.write(&path).unwrap();
    assert_eq!(key::KeyParams::read(&path).unwrap().salt, params.salt);
    assert!(!staged.exists());
}
