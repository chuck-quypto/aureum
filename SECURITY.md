# Security policy

## Supported versions

Security fixes go into the latest published release.
The experimental parts (the Setup guide, the Claude hand-off tools and the shared vault,
all off unless turned on under Settings, Features) get fixes on the same terms, but
their behaviour may change between releases.

## Report a vulnerability privately

Use **Security → Report a vulnerability** on this repository to open a private
advisory. Do not put exploitable details, credentials or account data in public
issues, pull requests, discussions or screenshots.

If you can't use GitHub's private reporting, email
[aureum@chuckdudley.net](mailto:aureum@chuckdudley.net) instead. Don't send secrets or exploit details by
email until we've agreed how to exchange them.

Include the version or commit, platform, prerequisites, redacted steps and impact.
Use synthetic data. There is no bug bounty and no guaranteed response time; this is
a single-maintainer project.

## Security boundaries

Aureum is a single-user desktop app. It keeps everything in one SQLCipher vault in
the operating system's app data folder (`%APPDATA%\net.chuckdudley.aureum\aureum` on
Windows, `~/Library/Application Support/net.chuckdudley.aureum/aureum` on macOS). The
vault key is derived with Argon2id from a passphrase of at least 12 characters, asked
once when the vault opens. The vault locks after 20 idle minutes by default. Backups are
encrypted copies of the vault file.

The window loads only the bundled interface under a strict Content Security Policy,
with no remote content. Aureum makes network requests only when you ask for them:

- **SimpleFIN Bridge**, if you connect it: the access URL it returns is kept in the
  vault, and syncs fetch your accounts, balances and transactions from it.
- **An AI provider you choose** (Anthropic, OpenAI, Google Gemini or OpenRouter), only if you add your
  own API key: category suggestions send merchant text and category names, never
  amounts, dates or accounts. The Setup guide, if you use it, sends the summaries it
  shows you and your messages.

There is no telemetry, update check or analytics.

What it does not protect against: someone who can run code as you while the vault is
unlocked, a weak passphrase, or a stolen unencrypted disk holding exported files you
saved. Use full-disk encryption. The shared-vault option trusts everyone who can write
to the shared folder: it does not authenticate or detect a rolled-back copy, so use it
only within a household. The SimpleFIN setup token is trusted to name its own HTTPS
server, as the protocol intends.

If you expose a credential, revoke or rotate it. Removing a value from the latest
file is not enough if it remains in history, logs, caches or artifacts.
