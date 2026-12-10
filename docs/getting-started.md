# Getting started

This guide walks you through your first evening with Aureum: creating an encrypted vault, loading your accounts, tidying up categories, and saving your first backup.

Want to look around before entering your own data? Choose **Explore the demo household** on the welcome screen. The demo is a made-up retired couple with a year of history, kept completely separate from your own vault, and any changes you make there are discarded when you leave.

For day-to-day workflows after setup, see the [User guide](user-guide.md). For exact file locations, import rules, tax/retirement assumptions and troubleshooting, see the [Reference](reference.md).

## 1. Install and create your vault

1. Download the latest installer from the [Releases page](https://github.com/chuck-quypto/aureum/releases) (or build from source with [Development](development.md)).
   - **Windows (x64):** run `Aureum_<version>_x64-setup.exe`. Because the Windows installer is not code-signed yet, SmartScreen may warn you: choose **More info**, then **Run anyway**.
   - **macOS (Apple Silicon):** open `Aureum_<version>_aarch64.dmg` and drag Aureum to **Applications**.
2. Open Aureum and choose a passphrase of **at least 12 characters** (three or four unrelated words work well). **Save it in your password manager right away.** Nothing can recover your vault without it.
3. Answer the welcome questions (whether you are retired or still saving, and your state). These choose which pages start switched on. You can change them anytime under **Settings**.

Your encrypted vault lives in:
- **Windows:** `%APPDATA%\net.chuckdudley.aureum\aureum\`
- **macOS:** `~/Library/Application Support/net.chuckdudley.aureum/aureum/`

The vault locks automatically after 20 minutes of inactivity, and whenever you lock your computer or put it to sleep.

## 2. Connect SimpleFIN for automatic updates (optional)

[SimpleFIN Bridge](https://bridge.simplefin.org) is an independent paid service (about $15/year) that reads your banks and brokerages so Aureum can stay current without manual file downloads.

1. Sign up at SimpleFIN Bridge and link your financial institutions there.
2. Create a one-time setup token in SimpleFIN.
3. In Aureum, open **Import**, paste the token under **SimpleFIN (automatic updates)**, and click **Connect and sync**.
4. The first sync reads roughly the last 90 days. Later syncs overlap by a week to catch late-posting transactions without duplicating anything.

SimpleFIN allows about 24 syncs per day, so once a day is plenty. You do not need SimpleFIN—everything in Aureum also works with bank file downloads alone.

## 3. Import older history from bank downloads

For history older than 90 days, or for institutions SimpleFIN does not cover, download statements from your bank's website and open **Import > Import a file**:

- **OFX or QFX** (often labeled "Quicken" or "Microsoft Money" on bank websites) is the easiest format. It carries the account, transactions, balances and, for brokerages, holdings.
- **Bank CSV** works for any bank. Pick the account it belongs to, match the Date, Description and Amount columns, and save the mapping (for example, "Chase card") so it fills in automatically next time.
- **Empower** transaction downloads can fill several accounts at once under **Import > Older history and cleanup**.

Always click **Preview** first. Nothing is saved until you click **Import**. You can safely re-import overlapping files at any time: Aureum updates existing rows instead of duplicating them and never overwrites categories, notes or splits you edited yourself.

If the same real account arrives twice (for example, once from SimpleFIN and once from a file download), keep both for now and merge them in Step 5.

## 4. Add accounts that have no download

For a 401(k), HSA, pension, home, vehicle or loan without a feed:

1. Open **Accounts > Add account**, and pick its kind and tax treatment (taxable, traditional, Roth or HSA).
2. Open the account and record its balance as of a statement date. Enter money you owe (such as a mortgage or loan) as a negative number.
3. For investment accounts, open **Investments > Enter holdings** and enter each fund's value from your latest statement. The total becomes the account's balance on that date.

For checking, savings and credit card accounts, one accurate balance is enough—Aureum works out their balance history from the transactions.

## 5. Tidy up your accounts and categories

- **Merge duplicate accounts:** Open **Accounts**, check each account's kind and tax treatment, and if one real account appears twice, open the duplicate and choose **Merge into another account**.
- **Mark transfers:** Credit card payments and moves between your own accounts belong under **Transfers**, so they are never double-counted as income or spending.
- **Add a few rules:** Open **Categories and rules** and add rules such as `description contains PAYROLL -> Income > Pay`. Click **Preview on existing transactions**, then **Apply**. Rules never overwrite a category you set by hand.
- **Clear uncategorized rows:** Open **Review** (or filter **Transactions** to uncategorized rows) and work down the biggest merchants first. **Quick start from your imported data** on the **Import** page can also propose recurring bills, income streams and starter budgets.

## 6. Check your numbers and make a backup

- **Accounts:** Confirm each account's balance matches your latest statement (give or take pending charges). **Overview** then shows your net worth over time.
- **Spending and cash flow:** Check that monthly income and spending look realistic. A month that looks inflated usually means a transfer or credit card payment still needs a Transfer category.

When everything looks right, open **Settings > Backups > Back up now**, then copy the vault folder from Step 1 to a USB drive or external disk. Backups remain encrypted with your passphrase.

## Next steps

- Read the [User guide](user-guide.md) to set up budgets, cash forecasts, investments, retirement plans and tax projections.
- Check the [Reference](reference.md) for exact rules, file formats and troubleshooting.
