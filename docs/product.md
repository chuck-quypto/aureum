# Aureum product brief

## What it is

A local, encrypted desktop app that gives one household a single picture of its money: daily spending and budgets, investments, retirement and taxes. It is for analysis, not record keeping. Banks and brokerages keep the originals; Aureum keeps copies and the owner's own annotations (categories, notes, splits, budgets, scenarios).

## Who it is for

One household, on its own computer. There are no accounts, no sync service and no cloud service holding the data. An experimental shared vault lets two computers in one home take turns with the same vault through a folder on the home network.

## The four areas

1. **Spending and budgets.** Transactions across all accounts, searchable and filterable. Categories with a hierarchy, ordered rules with preview, exact splits, transfers and card payments kept out of income and expense, refunds netted, monthly budgets with rollover, cash flow by month and category, net worth over time.
2. **Investments.** Holdings per account per date (symbol, quantity, price, value, cost basis where known), allocation against a target, account and household value over time. Lot-level gains, corporate actions and tax-loss harvesting are hidden until lot-level data exists.
3. **Retirement.** One input form: household birth dates, filing status, each account's tax treatment, Social Security and pension estimates, spending target, horizon and assumptions. A deterministic year-by-year projection, a seeded Monte Carlo, RMDs and a Roth conversion comparison.
4. **Taxes.** A federal projection for the current year, with income taken from categorized transactions and gains from holdings, and a state estimate (Virginia in full; other states from a baseline or an effective rate).

## Data in

- **SimpleFIN Bridge** (a paid service, about $15 a year, set up by the owner) for ongoing daily sync of about the last 90 days.
- **Bank CSV, OFX and QFX downloads** for older history and gaps, with a saved column mapping per institution, and **Empower** transaction downloads for several accounts at once.
- **Brokerage CSV and OFX** for holdings and cost basis where the brokerage gives it.
- **Manual accounts** for anything without a feed (a 401(k), HSA, pension, property).
- **ChatGPT Finance conversations**, once, as an optional base import from a ChatGPT data export.

Imports upsert on `(source, account, source transaction id)`, never overwrite the owner's category, note or splits, and replace pending rows inside the imported date range.

## Security

SQLCipher at rest, Argon2id key derived once from a passphrase when the vault opens, an idle lock (20 minutes by default), a strict CSP and no remote content in the WebView. Backups are encrypted copies of the vault file. Full-disk encryption covers device theft.

## Platforms

Windows first, macOS soon after, from one Tauri 2 codebase. Linux is possible later. Anything OS-specific stays in the shell.

## Not planned

Multiple users or households, a hosted service, bill pay or moving money, investment advice, and anything that makes Aureum the system of record instead of the banks.

## Glossary

- **Account**: one bank, card, brokerage or manual account, with a kind (checking, savings, credit card, brokerage, retirement, loan, property, other) and a tax treatment.
- **Transaction**: one dated, signed amount in cents on an account, with description, merchant, category, note and a pending flag.
- **Source**: where a row came from (`simplefin`, `csv`, `ofx`, `finance`, `manual`), plus the source's own id for the row.
- **Balance**: an account's balance on a date.
- **Holding**: a position in an account on a date.
- **Import**: one run of an importer, with counts of rows added, updated and skipped.
- **Category**: an income, expense or transfer bucket, optionally nested.
- **Rule**: an ordered match on a transaction field that sets a category and clean merchant name.
- **Split**: a transaction divided across categories; the parts always sum to the whole.
- **Scenario**: a saved set of retirement inputs and overrides.
