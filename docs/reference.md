# Aureum Reference

Precise technical and functional reference for Aureum. For step-by-step setup, see [Getting started](getting-started.md). For everyday workflows, see the [User guide](user-guide.md).

---

## 1. Storage and data locations

### Vault directory
Aureum stores all user data inside the operating system's standard application data directory for bundle identifier `net.chuckdudley.aureum`:

| Platform | Default vault directory |
|---|---|
| Windows | `%APPDATA%\net.chuckdudley.aureum\aureum\` |
| macOS | `~/Library/Application Support/net.chuckdudley.aureum/aureum/` |

### Files in the vault directory
| File / folder | Purpose |
|---|---|
| `aureum.db` | SQLCipher-encrypted SQLite database (WAL mode, foreign keys enabled). |
| `aureum.key.json` | Argon2id salt and key-derivation parameters (never contains the passphrase or derived key). |
| `aureum.session.lock` | OS file lock held while a session is open or replacing the local vault. |
| `aureum.restore-pending` | Temporary crash-recovery marker written during restore; cleared once the restored vault opens cleanly. |
| `backups/<timestamp>-<kind>/` | Encrypted backups created via `sqlcipher_export` alongside their matching key file. |
| `sharing.json` | Per-computer settings for the optional shared vault (shared folder path, display name, save counter). |

### Backup retention and kinds
- `automatic`: Created on every unlock. The 10 most recent automatic backups are retained.
- `manual`: Created on demand via **Settings > Backups > Back up now**.
- `before-restore`: Created automatically before replacing the live vault during a restore.
- `before-passphrase-change`: Created automatically before re-encrypting the vault under a new passphrase.
- `before-sharing` / `set-aside`: Created when switching to a shared vault or preserving local changes that could not be checked back in.

---

## 2. Security and environment variables

- **Encryption at rest:** SQLCipher with vendored OpenSSL (identical vault file format across Windows and macOS).
- **Key derivation:** Argon2id (64 MiB memory, 3 iterations) from a passphrase of at least 12 characters, derived once at unlock and held in Rust session state until lock.
- **Auto-lock:** Locks after 1,200 seconds (20 minutes) of inactivity by default, and on OS session lock, sleep/suspend, or application exit.
- **WebView isolation:** Strict Content Security Policy (`default-src 'self'`), non-persistent/incognito WebView, no remote content, no telemetry or update checks.
- **No OS keychain:** Passphrases are never stored in Windows Credential Manager or macOS Keychain.

### Environment variables
| Variable | Default | Scope | Description |
|---|---|---|---|
| `AUREUM_IDLE_SECONDS` | `1200` | Release & Debug | Idle auto-lock timeout in seconds (valid range: `1` to `86400`). |
| `AUREUM_LOCK_ON_FOCUS_LOSS` | `false` | Release & Debug | When `true`, locks the vault whenever the main window loses focus. |
| `AUREUM_DATA_DIR` | OS app-data dir | Debug builds only | Overrides the parent directory containing `aureum/`. |

---

## 3. Import formats and upsert semantics

### Limits and safety
- **Maximum input file size:** `50 MB` (`52,428,800` bytes), enforced in both frontend and Rust.
- **No row caps:** Queries are SQL-driven and paged; nothing loads the entire vault into memory.
- **Preview before commit:** File imports on **Import > Import a file** run inside a rolled-back SQLite transaction during **Preview**, showing row counts, date coverage and gaps over 14 days before **Import** commits.

### Upsert and deduplication rules
- **Accounts:** Matched through `account_sources(source, source_account_id)`. Merging two accounts moves source links onto the surviving account so future imports from either source land in one place.
- **Transactions:** Keyed by `(source, account_id, source_txn_id)`.
  - Re-importing updates date, amount and description **unless** the owner edited those fields.
  - Owner-set category, merchant, note and splits are always preserved.
- **Pending transactions:** For each account in an incoming batch, existing pending rows from the same source whose dates fall within `[earliest_incoming_date, latest_incoming_date]` (inclusive) are removed if their `source_txn_id` is no longer present, or updated to posted in place if matched.
- **Holdings:** When a batch includes at least one holding for an `(account_id, as_of_date)`, those positions replace the entire holdings snapshot for that account and date.

### Supported sources
| Source | Where in UI | Notes |
|---|---|---|
| **SimpleFIN Bridge** | Import > SimpleFIN | Commits immediately on **Sync now** and auto-syncs on unlock if >12 hours since last sync. First sync reads ~90 days; later syncs overlap by 7 days. |
| **OFX / QFX** | Import > Import a file | Bank, credit card and brokerage transactions, balances and holdings. |
| **Bank CSV** | Import > Import a file | One account per file; supports signed amount or separate debit/credit columns, `MDY`/`DMY`/`YMD` dates, header-skipping and saved column mappings. |
| **Empower CSV** | Import > Older history and cleanup | Multi-account transaction history with account-matching preview. |
| **Past balances** | Import > Older history and cleanup | Historical balance snapshots; imports immediately. |
| **Fidelity cost basis** | Investments | Previews matched positions before saving cost basis. |
| **Amazon orders** | Review *(feature `amazon`)* | Previews order-to-card-charge matches for item-level splitting. |
| **ChatGPT Finance** | Import > Import a file | Accepts `conversations.json` (trimmed client-side to Finance conversations) or single `list_transactions` JSON. |
| **Aureum JSON** | Import > Import a file | Normalized Aureum batch format. |

---

## 4. Categorization precedence and money invariants

### Exact money representation
- All financial arithmetic runs in Rust using integer cents (`Cents(i64)`).
- Values cross the IPC boundary as decimal strings (e.g., `"-12.34"`).
- **Sign convention:** Positive values represent money entering an account; negative values represent outflows, credit card balances and loan liabilities.

### Categorization chain
New transactions pass through the following chain in order. Each step only touches rows left uncategorized by earlier steps, and **never** overrides an owner-chosen category:
1. `transfer` — Automatic transfer matcher between household accounts.
2. `rule` — Owner's ordered rules from **Categories and rules**.
3. `merchants` — Bundled merchant list (`crates/aureum-core/data/merchants.txt`, outflows only).
4. `suggester` — Stored AI merchant suggestions (auto-applied at confidence >= 80; after 3 uncorrected placements, promoted to a rule with `origin = 'suggester'`).
5. `user` / `group` / `guide` — Manual edits, Review-queue group categorizations, or applied Setup guide proposals.

### Reporting invariants
- **Splits:** Split line items must sum exactly to the parent transaction amount. Reports query the `ledger` SQL view, which expands split transactions into their component parts.
- **Transfers:** Transactions in transfer categories are excluded from income and expense totals.

---

## 5. Financial and tax calculation scope

Aureum provides information and analysis only—not financial, tax or legal advice.

- **Net worth:** Bank and credit card accounts roll balances forward/backward through transactions; investment and property accounts step between recorded statement/holding balances.
- **Cash forecast:** Combines liquid account balances (checking, savings, cash), expected income deposits (scheduled payments take precedence over same-named retirement plan streams in covered months), and recurring bills inferred from settled expenses.
- **Retirement engine (`crates/aureum-core/src/retirement.rs`):** Deterministic year-by-year simulation plus seeded Monte Carlo modeling income streams, RMDs, withdrawal ordering, Roth conversions, Medicare IRMAA, survivor years, average-cost capital gains on taxable withdrawals, and federal + state tax.
- **State income tax (`crates/aureum-core/src/state_tax.rs`):**
  - Covers full-year single or married-filing-jointly residents in all 50 states and DC.
  - **Virginia:** Full statutory calculator and estimated-payment safe harbor rules.
  - **Other states & DC:** Fixed 2026 baseline rates, standard deductions, personal exemptions and state Social Security exemptions/relief.
  - **Effective rate override:** When set in **Settings > Household**, replaces the automatic state calculation with a flat percentage of nonnegative federal AGI.
  - **Omissions:** Local/city income taxes, special pension/IRA exclusions outside Virginia, itemized deductions, most credits and Washington's separate capital gains tax are not modeled.

---

## 6. Network and AI provider boundaries

Aureum makes zero background network calls, sends no telemetry, and loads no remote content. Network requests occur **only** when explicitly configured and triggered:

| Integration | Data sent | Never sent |
|---|---|---|
| **SimpleFIN Bridge** | Access URL credentials stored in your vault; date window parameters. | Passphrase, local categories, notes or unlinked accounts. |
| **AI Category Suggestions** (Anthropic, OpenAI, Google Gemini, OpenRouter) | Merchant text and your category names only. | Amounts, dates, balances, account numbers or passphrase. |
| **AI Setup Guide** *(experimental)* | Read-only masked summary viewable on the Setup guide page, plus your chat messages. | Raw account numbers, unmasked identifiers or passphrase. |

API keys are stored encrypted inside the vault's `meta` table (`<provider>_api_key`).

---

## 7. Troubleshooting and recovery

- **Windows SmartScreen warning:** The Windows NSIS installer is not code-signed yet. Verify the download against `SHA256SUMS` (see [RELEASING.md](../RELEASING.md#verify-a-download)), then choose **More info > Run anyway**.
- **Forgotten passphrase:** There is no recovery mechanism. If you remember an older passphrase used for a previous backup, you can restore that backup by copying it into place or using **Settings > Backups** while unlocked.
- **Duplicate accounts after SimpleFIN + file import:** Open the duplicate account on **Accounts** and choose **Merge into another account**.
- **Net worth chart looks too low in earlier months:** Accounts without a balance recorded for an earlier date are omitted until their first known balance. Add historical balances under **Import > Older history and cleanup > Past balances**.
- **Interrupted restore or passphrase change:** Reopen Aureum. Aureum automatically detects `aureum.restore-pending` or an interrupted passphrase swap and rolls back or completes cleanly on the next open.
- **Shared vault locked by another computer:** You can open a **read-only copy** immediately. If the other computer has not sent a heartbeat for more than 10 minutes, choose **Take over** on the unlock screen; any unsaved work on the other computer is preserved locally as a `set-aside` backup.
