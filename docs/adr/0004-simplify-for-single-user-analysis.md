# Simplify for single-user analysis

Accepted 29 October 2026. Supersedes the provenance, qualification and platform-evidence parts of ADRs 0001 to 0003.

Aureum is a personal analysis tool, not a system of record. Banks keep the originals. So:

- Storage keeps one SQLCipher connection open per unlocked session and uses ordinary transactions. The copy-on-write generation scheme, per-save passphrase and all table row caps are removed.
- The import model is "adapters produce normalized rows; one importer upserts them" keyed on `(source, account, source_txn_id)`. Revision chains, authority approval, overlap review, receipts with evidence, and two-sweep collection are removed.
- The schema resets to one baseline version. There are no real users whose data needs migrating; the one real month imported so far is re-imported.
- Acceptance is "works on the owner's machine with real data, builds on the other OS." Native evidence files and per-OS qualification tickets are retired. Windows first, macOS soon after; Android is out of scope.

The source-neutral boundary from ADR 0001, the Rust core and SQLCipher choice from ADR 0002, and the Tauri single-codebase choice from ADR 0003 stand.
