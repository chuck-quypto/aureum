# Aureum architecture

The shape after the October 2026 simplification ([ADR 0004](adr/0004-simplify-for-single-user-analysis.md)).

## Layers

```
frontend/      React + Vite + Tailwind + Recharts. Displays strings from Rust; no money math.
src-tauri/     Thin Tauri 2 shell: commands, session state, idle lock, OS lifecycle events.
crates/aureum-vault   Storage: SQLCipher connection, schema, queries, importers' upsert, backups.
crates/aureum-core    Pure financial engines and parsers. No I/O, no OS calls.
```

Core and storage never call OS APIs. App-data paths come from Tauri's path API. OS-specific lifecycle code lives in `src-tauri/src/lifecycle.rs` and `macos_lifecycle.rs`.

## Storage

- **One connection per session.** Unlock derives the Argon2id key once (64 MiB, 3 passes; salt and settings in `aureum.key.json` beside `aureum.db`), opens SQLCipher and keeps the `Vault` in shell state until lock, idle timeout or an OS lock/sleep event. No command takes a passphrase except create, unlock, restore and passphrase change.
- **Ordinary SQLite transactions** in WAL mode with foreign keys on.
- **Local ownership.** Each session holds an OS file lock on `aureum.session.lock` until the database closes. Operations that replace the local vault take the same lock. A process exit releases it.
- **Backups** go to `backups/<timestamp>-<kind>/`, each an encrypted copy made with `sqlcipher_export` plus its key file. One is taken on every unlock (the last 10 are kept), and on demand from Settings. Restore checks the WAL header, checkpoints and verifies a staged copy, then saves the outgoing database, key and any WAL in a `before-restore` backup. Before replacing live files it records that backup's name in `aureum.restore-pending`. If the process exits before the installed vault opens and the record is cleared, the next open restores the outgoing files first.
- **Passphrase change** backs up, exports to a new file under a fresh salt, and swaps it in. An interrupted change is finished or rolled back on the next open.
- **Shared vault** (`aureum-vault/src/share.rs`, `src-tauri/src/sharing.rs`). Two computers in one household can share a vault through a folder on the home network, one at a time. SQLite runs locally. Each save puts the closed database and its key file in a new snapshot folder. One rename of `aureum.share.json` publishes that pair and its save counter. The heartbeat lock stays in `aureum.lock.json`. Before changing ownership or publishing, both computers take a short filesystem lock on the same permanent file, `aureum.share.lock`. Update both computers for this coordination to apply. The first save to an existing flat share keeps the original pair and selects the new snapshot. Older clients cannot read the new manifest. Unlock takes the lock and copies the shared vault into the local vault folder when it changed; lock, idle, sleep and closing save it back on a background thread, and an open vault is also saved every 10 minutes. A save is refused if the lock is no longer this session's or someone saved since this copy was taken. The other computer can open a read-only copy (`PRAGMA query_only`), or take over a lock with no heartbeat for 10 minutes; a copy that lost the lock is kept as a `set-aside` backup, never saved over newer work. Per-computer settings (shared folder, "who's using" name, save counter) are in `sharing.json` beside the local vault. The name goes into the `session_user` meta key at unlock, and triggers copy it to `transactions.category_who` on every owner categorization. An install script may write the installed commit and its timestamp to `installer/latest.json` in the shared folder; when that file is there, the other computer uses it to show a version notice. Install updates on each computer from a trusted release.
- **Query-driven reads.** Commands answer specific questions in SQL: paged transactions, monthly cash flow, category totals, budgets, balances on a date. Nothing loads the whole vault. There are no row caps; an input file is limited to 50 MB.
- **Schema version 1**: `accounts`, `account_sources`, `categories`, `imports`, `transactions`, `balances`, `rules`, `splits`, `budgets`, `holdings`, `scenarios` and a `meta` key-value table (schema version, allocation policy, tax facts, saved CSV mappings). A `ledger` view expands split transactions into their parts for reporting. Later changes append to the migration list in `schema.rs`.

## Money

`aureum_core::Cents(i64)` is used everywhere inside Rust. It crosses IPC as a decimal string such as `"-12.34"`. Amounts are positive for money coming into an account, so card and loan balances are negative.

## Ingestion

Each adapter is a parser in `aureum_core::ingest` that turns a source format into a `Batch` of accounts, transactions, balances and holdings. One importer in `aureum-vault` writes any batch:

- Accounts are matched through `account_sources` (source + the source's account id), so two sources can feed one account after a merge.
- Transactions are keyed by `(source, account, source_txn_id)` and store the raw source row when supplied. Re-importing updates date, amount and description unless the owner edited them. It preserves the owner's category, merchant, note and splits on matching rows.
- For each account, the importer checks pending transactions from the same source between that account's earliest and latest incoming transaction dates, inclusive. It removes a pending row if its source transaction ID is missing for that account. A matching ID can be marked posted in place.
- When a batch supplies at least one holding for an account and as-of date, its positions replace the entire snapshot for that account and date, including positions from other sources.
- New rows are categorized by a chain, each step seeing only what the steps before it left: the transfer matcher, the owner's rules, the bundled merchant list (`aureum-core/data/merchants.txt`, money out only), then stored suggestions. Nothing in the chain overrides a category the owner chose, and `transactions.category_by` records which step set it (`transfer`, `rule`, `merchants`, `suggester`, or `user`/`group` for the owner).
- The suggester (`aureum_core::suggest::Suggester`) is asked about merchants nothing placed. The owner picks a hosted provider in Settings, AI provider: Anthropic (`claude-opus-5-5`), OpenAI (`gpt-6-luna`, Responses API), Google (`gemini-3.8-flash`, `generateContent`) or OpenRouter (`deepseek/deepseek-v4.1-flash-1017`), all at low effort with a JSON-schema answer; the model can be overridden. It runs in the shell after a SimpleFIN sync or from the Review page, sends merchant text and category names only, and keeps each provider's API key in the vault's meta table (`<provider>_api_key`). Answers are stored per merchant group (`merchant_suggestions`, with the provider and model as `suggester`); confident ones (80+) categorize, the rest wait on the Review page, and one that has placed three transactions without a correction becomes a rule (`origin = 'suggester'`). A local model can implement the same trait later.
- The setup guide (Setup guide page, feature `guide`) uses the same provider and key. Each of its five steps (history, categories, income, budgets, plan) sends a read-only summary the vault builds (`Vault::guide_summary`, long numbers masked, viewable on the page) and the conversation so far, and gets back a short message and proposed changes in the edits format (`ClaudeEdits`, extended with rules, expected payments and budgets). The owner sees a preview and applies all of it or none; changes are recorded as the guide's (`category_by = 'guide'`, rule `origin = 'guide'`). The model computes nothing.
- The household profile (meta `profile`) holds the first-run answers and the Settings > Features switches. Switching a feature off only hides its pages; a vault with data and no profile shows everything.
- Edits from Claude (`claude_edits.rs`, Transactions > Edits from Claude) read `aureum-edits-from-claude.json` from Downloads: categories to add by path with an optional tier, transactions to recategorize by id (each with the date and amount Claude saw, so a stale edit is refused), and set-asides to start. The preview runs inside a savepoint that is rolled back; Apply makes every edit or none. Ids come from "Save these rows for Claude".
- The category health check (`health.rs`, Categories > Health) reads the last 12 full months and proposes splits, merges, rule changes and budget amounts. Nothing changes until the owner accepts one; a moved transaction keeps its old category in `category_history`.
- On **Import > Import a file**, **Preview** runs the batch writer in a transaction that rolls back. The screen shows row counts, date coverage and gaps per account before **Import** commits the batch. For a bank CSV targeting an existing account, the parser records the source-account link before that preview transaction.
- **Import > Older history and cleanup** shows an account plan before importing Empower history. Its **Past balances** panel imports the selected file immediately. **Investments** previews Fidelity cost basis and **Review** previews Amazon order matches before the owner applies them.
- **Sync now** on **Import > SimpleFIN** commits the fetched batch immediately. A connected vault also syncs on unlock if it has never synced or its last sync was more than 12 hours ago.

Alongside manual entry and SimpleFIN, file imports accept ChatGPT Finance conversation exports and direct `list_transactions` responses (the one-time base import), bank CSV with saved column mappings, OFX/QFX (bank, card and brokerage holdings), and normalized Aureum JSON. The frontend trims a full ChatGPT data export to the conversations holding Finance results before sending it, to stay under the 50 MB input limit.

## Reports and engines

Budgets (with rollover), cash flow, category totals and net worth are SQL in `aureum-vault`. Net worth rolls bank-like balances through transactions; investment and property accounts step between recorded balances.

Cash Forecast uses expected payments into liquid accounts. For a payment set to any account, it uses its latest matched deposit to identify the destination. A scheduled payment takes precedence over a same-named retirement plan stream in the months it covers. Recurring bills are inferred from settled expense transactions.

Retirement planning is one year-by-year engine, `aureum-core/src/retirement.rs`. It models income streams, RMDs, withdrawals, Roth conversions, Medicare IRMAA, survivor years, capital gains on taxable withdrawals using average cost, federal and state tax, and a seeded Monte Carlo. Plans are JSON in the `scenarios` table. The `household` meta key shared with Taxes stores people, filing status, state, an optional state tax rate in basis points, and an optional monthly spending floor for new plans. Holdings use the brokers' reported values. Lot-level gains, corporate actions, tax-loss harvesting and money-weighted returns need lot-level or investment-activity data from a source before their existing engines can be used in the app.

### State income tax

`aureum-core/src/state_tax.rs` serves This Year, typed tax projections and retirement plans. It estimates a full-year resident's state liability for single or joint filers in all 50 states and DC. Virginia uses its existing statutory calculator and payment rules. Other states use a fixed 2026 baseline for rates, standard deductions and personal exemptions, including in long-range projections. The baseline uses the [Tax Foundation's 2026 rates and brackets dataset](https://taxfoundation.org/data/all/state/state-income-tax-rates-2026/) with updates from [Arkansas](https://arkleg.state.ar.us/Home/FTPDocument?path=%2FACTS%2F2026S1%2FPublic%2FACT2.pdf), [Georgia](https://dor.georgia.gov/taxes/important-tax-updates), [Hawaii](https://tax.hawaii.gov/FAQ/), [Rhode Island](https://tax.ri.gov/sites/g/files/xkgbur541/files/2026-11/ADV_2026_24_Inflation_Adjustments.pdf), [South Carolina](https://dor.sc.gov/sites/dor/files/policies/IL26-20.pdf), [Utah](https://tax.utah.gov/forms-pubs/pub-14/) and [West Virginia](https://tax.wv.gov/Individuals/Pages/PersonalIncomeTaxReductionBill.aspx/).

The estimate subtracts federally taxable Social Security in jurisdictions with full exemptions. Colorado, Connecticut, Minnesota, New Mexico, Rhode Island, Utah and Vermont have income- or age-dependent relief. Montana includes federally taxable benefits. Colorado and Rhode Island use the younger filer's age for aggregate joint benefits, and Rhode Island uses 67 as an approximation of full retirement age. The retirement and This Year inputs leave tax-exempt interest out when estimating the Connecticut and Minnesota subtractions. [Connecticut General Assembly Social Security exemption survey](https://www.cga.ct.gov/2026/rpt/pdf/2026-R-0106.pdf), [Minnesota Department of Revenue](https://www.revenue.state.mn.us/social-security-benefit-subtraction)

State estimates omit local taxes, special pension and IRA exclusions, itemized deductions, most credits and Washington's separate capital gains tax. A household effective rate replaces the automatic state estimate with a percentage of nonnegative federal AGI, including any federally taxable Social Security. It applies when a state is selected, including in a plan or typed tax projection. The payment safe harbors remain federal and Virginia-specific.

## Security

SQLCipher with vendored OpenSSL (same vault file format on Windows and macOS), Argon2id unlock, idle lock, strict CSP, nonpersistent WebView, no network for the WebView. No OS keychain.
