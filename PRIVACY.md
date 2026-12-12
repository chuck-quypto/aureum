# Privacy Policy

**Effective date:** December 11, 2026

Aureum is a local-first, single-household personal finance application. It is designed so that your financial data stays on your own device under your control.

## Data We Collect

**None.** Aureum does not collect, store, sell, or transmit analytics, telemetry, crash diagnostics, advertising identifiers, or personal information to the developer or any third-party analytics service. There are no Aureum user accounts and no Aureum cloud servers.

## On-Device Storage and Encryption

- All accounts, transactions, balances, holdings, budgets, and planning scenarios are stored locally on your device in an encrypted **SQLCipher** database.
- Your vault key is derived on-device from your passphrase using **Argon2id**. The developer cannot access or recover your passphrase or vault.
- On iOS, the vault directory is excluded from iCloud and iTunes backups (`isExcludedFromBackup = true`) and protected with iOS Data Protection (`NSFileProtectionComplete`).
- If you opt in to **Face ID / Touch ID** unlock on iOS, your passphrase is stored locally in the iOS Keychain protected by `.biometryCurrentSet` and `kSecAttrAccessibleWhenUnlockedThisDeviceOnly`. Biometric data never leaves Apple's Secure Enclave.

## Optional User-Configured Network Connections

Aureum operates fully offline by default. It makes network requests only when you explicitly configure and trigger one of the following optional integrations:

- **SimpleFIN Bridge:** If you enter your own SimpleFIN Bridge setup token, Aureum connects directly from your device to your SimpleFIN Bridge server over HTTPS to fetch your accounts, balances, and transactions.
- **AI Provider (Anthropic, OpenAI, Google Gemini, or OpenRouter):** If you configure your own API key and enable AI categorization or the Setup Guide, Aureum sends merchant names, category names, and (for the Setup Guide) redacted summaries directly from your device to your chosen provider under your own API account. Account numbers and vault passphrases are never sent.

Any data sent to SimpleFIN or an AI provider is governed by that provider's privacy policy and your agreement with them.

## Open Source and Contact

Aureum's source code is publicly available at [github.com/chuck-quypto/aureum](https://github.com/chuck-quypto/aureum). For privacy questions or security reports, contact [aureum@chuckdudley.net](mailto:aureum@chuckdudley.net) or see [SECURITY.md](SECURITY.md).
