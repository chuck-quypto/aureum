# Changelog

Notable changes to Aureum. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.5.0-rc.1] - 2026-12-10

First public release candidate.

### Added
- An encrypted local vault (SQLCipher, Argon2id passphrase of 12 or more characters, idle lock) and encrypted backups.
- Imports from SimpleFIN Bridge, bank CSV, OFX and QFX downloads, Empower transaction downloads, brokerage holdings, ChatGPT Finance conversations and manual accounts.
- Transactions, categories and ordered rules, exact splits, transfers, recurring bills, a cash forecast, a "what changed" digest and monthly budgets.
- Everyday and Decum budgets for households living on recurring income and savings.
- Investments by account and asset class, cost basis and returns.
- Retirement plans with a year-by-year projection, a Monte Carlo check, RMDs, Roth conversion comparisons and a survivor view.
- A current-year federal tax projection and a Virginia estimate, with a baseline for other states.
- A made-up demo household to explore from the welcome screen.
- Experimental, off by default: the AI Setup guide, AI category suggestions with your own provider key (Anthropic, OpenAI, Google Gemini or OpenRouter), copies for an AI assistant, and a shared vault for two computers in one home.
- Complete [User guide](docs/user-guide.md) and [Reference](docs/reference.md) documentation.

### Changed
- Changed the application bundle identifier to `net.chuckdudley.aureum`.
- Improved first-run and empty-vault onboarding, passphrase creation feedback with a show/hide toggle, and everyday file-import defaults.
- Aligned headings and ambient styling with the CND Prism brand tokens.
