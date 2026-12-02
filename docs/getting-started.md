# Getting started

How to create your vault and load your accounts. Plan on an evening; most of the time goes into steps 3 and 6. To look around first, choose **Explore the demo household** on the welcome screen. The demo is kept apart from your own vault and its changes are discarded.

## 1. Install and create a vault

1. Install Aureum from the [Releases page](https://github.com/chuck-quypto/aureum/releases), or build it with [Development](development.md).
2. Choose a passphrase of at least 12 characters and create the vault. **Store the passphrase in your password manager.** Nothing can recover the data without it.
3. Answer the welcome questions (whether you are retired or still saving, your state, an optional spending floor). They decide which pages start switched on. You can change them later under **Settings**.

Your data lives in `%APPDATA%\com.chuckquypto.aureum\aureum\` on Windows and `~/Library/Application Support/com.chuckquypto.aureum/aureum/` on macOS. The vault locks after 20 minutes idle, and when you lock the computer or it sleeps.

## 2. Connect SimpleFIN for automatic updates

[SimpleFIN Bridge](https://bridge.simplefin.org) is a paid service (about $15 a year) that reads your banks for you. It keeps Aureum current without downloading files by hand.

1. Sign up at SimpleFIN Bridge and link your banks there.
2. Create a setup token, open **Import** in Aureum, paste it under **SimpleFIN** and press **Connect**. The token works once; Aureum keeps the access it returns inside the encrypted vault.
3. Press **Sync now**. The first sync reads about the last 90 days. Later syncs read from a week before the previous one, so late-posting rows are caught and nothing is duplicated.

SimpleFIN allows about 24 syncs a day, so once a day is plenty. Messages from SimpleFIN, such as a bank that needs you to sign in again on its site, appear under the sync result.

SimpleFIN is optional. Everything below works with file downloads alone.

## 3. Bring in older history from bank downloads

For history older than SimpleFIN reaches, or for a bank it doesn't cover, download the history from the bank's website and open **Import**:

- **OFX or QFX** ("Quicken" or "Money" format) is best. It carries the account, transactions, balances and, for brokerages, holdings. Choose **OFX or QFX download**.
- **CSV** works for any bank. Choose **Bank CSV download**, pick the account it belongs to, and tell Aureum which columns hold the date, amount and description. Give the mapping a name such as "Chase card" and it will be filled in next time.
- **Empower** transaction downloads can fill several accounts at once under **Older history from Empower**.

Press **Preview** first; nothing is saved until you press **Import**. You can import the same file again at any time: rows already imported are updated, not duplicated, and anything you changed yourself is kept. If the same real account arrives twice (once from SimpleFIN and once from a download), merge the two afterwards (step 5) rather than deleting anything.

**Remove history before a date** on the same page trims old rows you don't want to keep.

## 4. Add accounts that have no download

For a 401(k), HSA, pension, home, car or loan:

1. Open **Accounts > Add account**. Choose the kind and the tax treatment (traditional, Roth, HSA or taxable).
2. Open the account and record its balance as of a statement date. Enter money you owe, such as a mortgage, as a negative number.
3. For investment accounts, open **Investments > Enter holdings** and type each fund's value from the latest statement. The total becomes the account's balance on that date.

One balance is enough for bank accounts. Aureum works out their history from the transactions.

## 5. Tidy up

- **Accounts:** check each account's kind and tax treatment. If one real account appears twice, open the duplicate and use **Merge into another account**.
- **Transfers:** card payments and moves between your own accounts belong under **Transfers**, so they don't count as spending or income.
- **Rules:** on **Categories and rules**, add rules such as "description contains PAYROLL > Income > Pay". Use **Preview on existing transactions**, then **Apply**. Rules never change a category you set yourself.
- **Uncategorized:** filter **Transactions** to uncategorized rows and work down the list. Fixing a few big merchants with rules usually covers most of it. **Quick start from your imported data** on the Import page also proposes recurring bills, income streams and starter budgets.

## 6. Check the result

- **Accounts:** each account's balance should match its latest statement, give or take pending transactions. **Overview** then shows net worth over time.
- **Spending and cash flow:** monthly income and spending should look like your year. A month that looks double-counted usually means a transfer still needs its category.

When it looks right, open **Settings > Backups > Back up now**. Then copy the data folder from step 1 to a USB drive or another disk for an off-machine copy. Backups stay encrypted with your passphrase.

## 7. Then use it

- **Budgets:** set monthly amounts per category, with rollover where you want it.
- **Retirement:** create a plan from your accounts, set birth months, income streams, savings and spending, then run the projection and the Monte Carlo check.
- **Taxes:** check the year's projection and add anything your transactions don't show.

## Optional: ChatGPT Finance conversations

If you have used ChatGPT's Finance connector, Aureum can read the account and transaction results out of a ChatGPT data export once. Export your data from ChatGPT (**Settings > Data controls > Export data**), unzip it, then choose **ChatGPT Finance conversations** on the Import page and pick `conversations.json`. Aureum keeps only the conversations that contain Finance results. Preview, check the coverage and warnings per account, then import.
