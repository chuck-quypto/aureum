# Aureum User Guide

Aureum is a local, encrypted desktop app for looking at one household's finances in one place: everyday spending and budgets, investments, retirement planning and taxes. Your banks and brokerages remain the system of record; Aureum keeps encrypted copies on your own computer so you can analyze everything privately.

This guide explains how to use Aureum day to day. If you have not created a vault yet, start with [Getting started](getting-started.md). For exact technical specifications, file locations, calculation scope and troubleshooting, see the [Reference](reference.md).

---

## Navigation and shortcuts

Aureum organizes its pages into four collapsible hubs in the left sidebar, plus **Setup & Tools** at the bottom:

- **Home:** Overview, What changed, Review
- **Cash & Budget:** Cash forecast, Budgets, Transactions, Spending and cash flow, January review *(when Everyday & Decum budgets is enabled)*
- **Retirement Plan:** Retirement, Household summary *(when Retirement planning is enabled)*
- **Portfolio & Taxes:** Investments, Accounts, Taxes, Import
- **Setup & Tools:** Categories and rules, Setup guide *(optional)*, Settings

**Quick Jump:** Press **Ctrl+K** (Windows/Linux) or **Cmd+K** (macOS), or click **Quick Jump** at the top of the sidebar, to search for any enabled page by name or keyword (for example, typing `cushion` jumps to Cash forecast, and `rmd` jumps to Retirement).

---

## Vault, security, backups and upgrades

### Passphrase and locking
- Your vault is encrypted with your passphrase (minimum 12 characters). There is no password reset or cloud recovery—store your passphrase in a password manager.
- Click **Lock** in the sidebar whenever you step away. Aureum also locks automatically after **20 minutes** of inactivity and whenever your computer locks or sleeps.
- To change your passphrase, open **Settings > Security > Change passphrase**. Older backups continue to open with the passphrase that was active when they were made.

### Demo household
- On the welcome/unlock screen (or during first-run setup), choose **Explore the demo household** to test every page with a made-up retired couple's data.
- Demo changes are discarded when you click **Leave demo** or **Reset demo**, and your own vault is never touched.

### Backups and restore
- Aureum automatically takes an encrypted backup every time you unlock the vault (keeping the 10 most recent automatic backups).
- Open **Settings > Backups** to take a manual backup (**Back up now**) or restore an older one. Restoring saves your current vault as a `before-restore` backup first, so you can always undo a restore.
- For off-machine protection, periodically copy your encrypted backups folder to an external drive or backup disk.

### Upgrading Aureum
- Download the new installer and install it right over the existing version. Do **not** uninstall first; installing over preserves both your vault and your shortcuts.

---

## Getting your data in

### SimpleFIN Bridge (automatic updates)
1. Open **Import** and paste a one-time setup token from [SimpleFIN Bridge](https://bridge.simplefin.org).
2. Click **Connect and sync**. The first sync fetches roughly 90 days of transactions and current balances.
3. Subsequent syncs run when you click **Sync now**, or automatically on unlock if more than 12 hours have passed since the last sync.

### Bank and brokerage file downloads
Open **Import > Import a file** and choose the format:
- **OFX or QFX download:** Best choice for banks, credit cards and brokerages. Carries transactions, balances and investment holdings.
- **Bank CSV download:** Choose the target account, map the Date, Description and Amount (or Debit/Credit) columns, and save the mapping under a name like "Chase checking" for one-click reuse.
- **Aureum JSON:** Imports a normalized Aureum batch.
- **ChatGPT Finance conversations / One Finance response:** Optional one-time import if you previously used ChatGPT's Finance connector.

Always click **Preview** first to inspect row counts, date coverage and any 14+ day gaps before clicking **Import**.

### Older history, past balances and cleanup
Under **Import > Older history and cleanup**:
- **Empower history:** Import multi-account Empower CSV exports with an account-matching plan before committing.
- **Past balances:** Import historical balance snapshots for investment or property accounts.
- **Remove history before a date:** Trim old transactions you no longer want to keep.
- **Quick start from your imported data:** Proposes recurring bills, expected income streams and starter budgets from your imported transactions.

### Manual accounts and merging duplicates
- Open **Accounts > Add account** for accounts without downloads (401(k), HSA, pension, home, car, loans). Enter liabilities as negative balances.
- If the same real account appears twice (for example, once from SimpleFIN and once from an older file download), open the duplicate account and choose **Merge into another account**.

---

## Everyday money and budgeting

### Overview and What changed
- **Overview** summarizes net worth, assets, liabilities, last month's spending, and visual cards for coverage, cash flow, net worth history, tax room, lumpy bills and your retirement plan.
- **What changed** highlights new transactions, balance shifts and recent activity since you last marked changes seen.

### Review queue
- **Review** groups uncategorized transactions by merchant so you can categorize an entire merchant at once.
- When you categorize a merchant repeatedly, Aureum can suggest turning it into a reusable rule.
- If you enable **Amazon order split** in **Settings > Features**, **Review** also lets you import Amazon order history to split card charges into individual items.

### Transactions, splits and transfers
- **Transactions** gives you a searchable, filterable ledger across all accounts.
- **Splits:** Divide a single purchase across multiple categories (for example, groceries and household supplies at a big-box store). The split parts must sum exactly to the transaction total.
- **Transfers:** Categorize credit card payments and transfers between your own accounts under **Transfers** so they never inflate income or spending.

### Categories and rules
- Open **Categories and rules** to create nested income, expense and transfer categories.
- **Ordered rules** match on description, merchant or account and assign a category and clean merchant name. Always **Preview on existing transactions** before clicking **Apply**. Rules never overwrite a category you chose yourself.
- **Category health** inspects the last 12 full months and suggests category splits, merges, rule cleanups and budget amounts. Nothing changes unless you accept a proposal.

### Cash forecast and recurring bills
- **Cash forecast** projects your end-of-day checking, savings and cash balances over 30, 60, 90 or 180 days, combining expected income deposits with detected recurring monthly and lumpy bills.
- Set a **Safety cushion ($)** to highlight days when projected cash dips below your comfort level.

### Budgets, Everyday & Decum, and January review
- **Budgets** tracks monthly targets by category, with optional rollover and a quick button to draft budgets from your recent average spending.
- For retired households (or anyone enabling **Everyday and Decum budgets** in **Settings > Features**), Aureum separates **Everyday** spending (covered by recurring income) from a yearly **Decum** budget (funded from savings for projects and big-ticket items), with a **January review** page for setting the annual plan.

---

## Investments

Open **Investments** to see:
- **Holdings:** Positions by account and asset class. For accounts without brokerage downloads, use **Enter holdings** to record values from your latest statement.
- **Allocation:** Compare your current asset mix against your target policy.
- **Cost basis:** View cost basis where provided by your brokerage, import Fidelity cost basis files with preview, or enter basis by hand.
- **Returns:** Track portfolio performance over time from recorded balances and holdings.

---

## Retirement planning

Enable **Retirement planning** in **Settings > Features** (switched on automatically if you select "Retired or getting close to retirement" during first-run setup).

1. **Household setup:** Under **Settings > Household**, enter birth months, filing status, state, optional effective state tax rate and optional monthly spending floor.
2. **Plans & projections:** Open **Retirement** to build a plan from your real accounts, Social Security and pension estimates, savings, and spending target. Run a deterministic year-by-year projection and a seeded **Monte Carlo** check.
3. **Retirement cockpit:** Explore interactive planners for paycheck/drawdown strategy, Roth conversion ladders, 10-year RMD and QCD schedules, Social Security claiming, Medicare IRMAA brackets, rebalancing/cash refills, charitable giving, tax-loss harvesting, survivor/widow's penalty stress-tests, and a 12-month cash-flow and tax-payment calendar.
4. **Household summary:** Open **Household summary** for a clean, printable overview of your household's accounts, contacts, notes and survivor plan. Use your browser/system Print dialog to save a PDF or paper copy.

---

## Taxes

Open **Taxes** to view:
- **This Year:** A federal tax projection built from your categorized income transactions and realized/estimated items, plus a state tax estimate.
- **State estimates:** Virginia is calculated in full using Virginia's statutory rules. All other states and DC use a 2026 baseline (including state-specific Social Security relief where applicable), or an effective state tax rate you enter in **Settings > Household**.
- **Tax packet:** A printable summary of income, withholding, estimated payments and key tax figures for tax preparation.

---

## Optional and experimental features

All experimental features start **off** and can be toggled in **Settings > Features** (turning a feature off only hides its pages and buttons; no data is deleted):

- **AI category suggestions** (**Settings > AI provider**): Add your own API key for Anthropic, OpenAI, Google Gemini or OpenRouter. Aureum sends only merchant names and your category names—never amounts, dates or account numbers.
- **Setup guide (AI):** A five-step guided assistant (history, categories, income, budgets, plan) that reads a masked summary you can inspect on screen and proposes rules, expected payments and budgets for you to preview and apply.
- **Copies for Claude:** Adds buttons to save read-only summaries or transaction rows to Downloads for an AI assistant, and to preview/apply JSON edits it returns.
- **Shared vault:** Lets two computers in the same household take turns editing one vault stored in a shared folder on your home network, with automatic checkout locking and a read-only mode when the other computer has it open.
