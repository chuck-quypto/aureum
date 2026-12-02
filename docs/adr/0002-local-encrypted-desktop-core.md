# Rust financial core and local encrypted persistence

Partly superseded by [ADR 0004](0004-simplify-for-single-user-analysis.md) (29 October 2026).

Accepted 24 October 2026. Use a Rust modular monolith with SQLCipher persistence through rusqlite, a dedicated database worker, and a Tauri 2 shell with a React frontend. Rusqlite exposes bundled SQLCipher support directly; one connection owner makes key lifecycle and atomic imports easier to reason about than an unnecessary connection pool.

The passphrase-derived Argon2id key remains in Rust; nonsecret bounded KDF metadata accompanies the vault and its encrypted backups. Keying precedes database access, and a successful read plus cipher/runtime checks must establish that encryption is active. Native packaging, crypto linkage, lock behavior, and recovery must be qualified on every supported platform; API choices cannot establish those facts on their own.
