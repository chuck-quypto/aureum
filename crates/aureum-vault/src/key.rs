use crate::{Error, Result};
use argon2::{Algorithm, Argon2, Params, Version};
use serde::{Deserialize, Serialize};
use std::path::Path;
use zeroize::Zeroizing;

const MEMORY_KIB: u32 = 64 * 1024;
const ITERATIONS: u32 = 3;
const LANES: u32 = 1;

/// Non-secret settings needed to turn the passphrase into the database key.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct KeyParams {
    pub algorithm: String,
    pub memory_kib: u32,
    pub iterations: u32,
    pub lanes: u32,
    pub salt: String,
}

/// New vaults and passphrase changes need this many characters. Unlocking an
/// existing vault does not check it, so older, shorter passphrases still open.
pub const MIN_PASSPHRASE_CHARS: usize = 12;

pub(crate) fn check_strength(passphrase: &str) -> Result<()> {
    if passphrase.chars().count() < MIN_PASSPHRASE_CHARS {
        return Err(Error::WeakPassphrase);
    }
    Ok(())
}

impl KeyParams {
    pub fn generate() -> Result<KeyParams> {
        let mut salt = [0u8; 16];
        getrandom::fill(&mut salt).map_err(|e| Error::Io(std::io::Error::other(e.to_string())))?;
        Ok(KeyParams {
            algorithm: "argon2id".into(),
            memory_kib: MEMORY_KIB,
            iterations: ITERATIONS,
            lanes: LANES,
            salt: salt.iter().map(|b| format!("{b:02x}")).collect(),
        })
    }

    pub fn read(path: &Path) -> Result<KeyParams> {
        let text = std::fs::read_to_string(path)?;
        let params: KeyParams =
            serde_json::from_str(&text).map_err(|e| Error::KeyFile(e.to_string()))?;
        if params.algorithm != "argon2id" {
            return Err(Error::KeyFile(format!(
                "unsupported algorithm {:?}",
                params.algorithm
            )));
        }
        Ok(params)
    }

    /// Writes the file atomically (temp file, then rename).
    pub fn write(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(self).map_err(|e| Error::KeyFile(e.to_string()))?,
        )?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn derive(&self, passphrase: &str) -> Result<Zeroizing<[u8; 32]>> {
        if !(64 * 1024..=256 * 1024).contains(&self.memory_kib)
            || !(3..=10).contains(&self.iterations)
            || !(1..=4).contains(&self.lanes)
        {
            return Err(Error::KeyFile(
                "Argon2 settings must use 64–256 MiB, 3–10 passes and 1–4 lanes".into(),
            ));
        }
        if self.salt.len() != 32 || !self.salt.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::KeyFile(
                "salt must contain 32 ASCII hex digits".into(),
            ));
        }
        let salt = u128::from_str_radix(&self.salt, 16)
            .map_err(|e| Error::KeyFile(e.to_string()))?
            .to_be_bytes();
        let params = Params::new(self.memory_kib, self.iterations, self.lanes, Some(32))
            .map_err(|e| Error::KeyFile(e.to_string()))?;
        let mut key = Zeroizing::new([0u8; 32]);
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(passphrase.as_bytes(), &salt, key.as_mut())
            .map_err(|e| Error::KeyFile(e.to_string()))?;
        Ok(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_argon2_costs_outside_the_vault_profile() {
        let mut params = KeyParams::generate().unwrap();
        for (memory_kib, iterations, lanes) in [
            (64 * 1024 - 1, 3, 1),
            (256 * 1024 + 1, 3, 1),
            (64 * 1024, 2, 1),
            (64 * 1024, 11, 1),
            (64 * 1024, 3, 0),
            (64 * 1024, 3, 5),
        ] {
            (params.memory_kib, params.iterations, params.lanes) = (memory_kib, iterations, lanes);
            assert!(
                matches!(params.derive("test passphrase"), Err(Error::KeyFile(_))),
                "accepted {memory_kib} KiB, {iterations} passes, {lanes} lanes"
            );
        }
    }

    #[test]
    fn salt_must_be_32_ascii_hex_digits() {
        let mut params = KeyParams::generate().unwrap();
        for salt in [
            "a".repeat(30),
            "a".repeat(33),
            "a".repeat(34),
            "+1".repeat(16),
            "gg".repeat(16),
            format!("0é{}", "a".repeat(29)),
        ] {
            params.salt = salt;
            assert!(matches!(
                params.derive("test passphrase"),
                Err(Error::KeyFile(_))
            ));
        }
    }

    #[test]
    fn mixed_case_salt_derives_the_existing_sqlcipher_key_format() {
        let mut params = KeyParams::generate().unwrap();
        params.salt = "00112233445566778899aAbBcCdDeEfF".into();
        let key = params.derive("test passphrase").unwrap();
        assert_eq!(
            crate::key_pragma(&key).as_str(),
            "x'8d92b6da632447af384bca226af254d03fcbbdc19fdbe50485c5d31922b9d9ea'"
        );
    }
}
