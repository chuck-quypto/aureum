# Aureum

A local, encrypted desktop app for one household's finances: spending and budgets, investments, retirement and taxes. Your banks stay the system of record. Aureum keeps copies on your own computer so you can look at all of it in one place.

![The Overview page, showing the made-up demo household](docs/images/overview.png)

## What it does

- **Spending and budgets.** Every account's transactions in one list, categories and rules, exact splits, transfers kept out of income and spending, monthly budgets, a cash forecast and a "what changed" digest.
- **Investments.** Holdings by account, allocation by asset class, cost basis where your brokerage gives it, and returns over time.
- **Retirement.** A year-by-year plan from your real accounts and income streams, a Monte Carlo check, required minimum distributions, Roth conversion comparisons and a survivor view.
- **Taxes.** A projection of this year's federal tax, with income taken from your categorized transactions. Virginia tax is calculated in full; other states use a 2026 baseline rate or an effective rate you enter.

Everything is for information and analysis. Aureum gives no financial, tax or legal advice.

## Install

Download the latest release from the [Releases page](https://github.com/chuck-quypto/aureum/releases).

- **Windows (x64):** run `Aureum_<version>_x64-setup.exe`. The installer isn't code-signed yet, so Windows SmartScreen may warn you: choose **More info**, then **Run anyway**. Check the download against `SHA256SUMS` first if you like (`certutil -hashfile <file> SHA256`).
- **macOS (Apple Silicon):** open `Aureum_<version>_aarch64.dmg` and drag Aureum to Applications. The app is signed and notarized.
- **Linux and Intel Macs:** build from source with [Development](docs/development.md).

To upgrade, install the new version over the old one. Do not uninstall first; your vault is kept either way, but installing over keeps your shortcuts too.

Then follow [Getting started](docs/getting-started.md). To look around before entering anything of your own, choose **Explore the demo household** on the welcome screen.

## Privacy and security

- Your data lives in one SQLCipher-encrypted vault on your computer. The key comes from your passphrase (Argon2id) when the vault opens; nothing can recover the data without it. The vault locks after 20 minutes idle and when the computer sleeps or locks.
- Aureum sends no telemetry and loads no remote content. It connects to the network only for:
  - **SimpleFIN Bridge**, if you connect it, to download your transactions with your own token.
  - **An AI provider**, if you turn on AI suggestions or the Setup guide and give your own key. It receives merchant names, category names and, for the guide, summaries of your data. Never account numbers or your passphrase.
- See [SECURITY.md](SECURITY.md) for the security boundaries and how to report a vulnerability.

## Experimental parts

These are switched off by default under **Settings > Features**, or need setting up first, and may change:

- **Setup guide (AI)**, which proposes categories, rules, expected payments and budgets for you to apply.
- **Copies for Claude**, buttons that save figures to Downloads for an AI assistant to read, and load the edits it saves back.
- **Shared vault**, so two computers in one household can take turns with the same vault through a folder on the home network.

## Documentation

- [Getting started](docs/getting-started.md): your first evening — creating a vault, loading accounts and making a backup
- [User guide](docs/user-guide.md): plain-English walkthrough of every page and workflow
- [Reference](docs/reference.md): exact details on storage, security, import formats, categorization, tax/retirement models and troubleshooting
- [Product brief](docs/product.md): what the app is for, and what it isn't
- [Architecture](docs/architecture.md) and [decisions](docs/adr/)
- [Development](docs/development.md): building and testing from source
- [Contributing](CONTRIBUTING.md) and the [changelog](CHANGELOG.md)

**Stack:** Rust financial engines (`crates/aureum-core`), SQLCipher storage (`crates/aureum-vault`), a Tauri 2 shell (`src-tauri`), and React, Vite, Tailwind and Recharts (`frontend`).

## License

Aureum's code is licensed under the [Apache License 2.0](LICENSE). The Aureum name, the Au tile, the CND monogram and the CND Hybrid display font are not covered by that license; see [TRADEMARKS.md](TRADEMARKS.md) and [BRAND-LICENSE.txt](BRAND-LICENSE.txt). Each release includes `THIRD-PARTY-NOTICES.txt` for the open-source components it contains.
