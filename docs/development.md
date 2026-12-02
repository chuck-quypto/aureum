# Development

## Prerequisites

- Git, Node 24 LTS and npm.
- Rust 1.98.0 with rustfmt and Clippy (selected by `rust-toolchain.toml`).
- Perl and a native build tool for the vendored SQLCipher/OpenSSL build.
- **Windows:** MSVC C++ build tools, Windows SDK, WebView2, and native Strawberry Perl (Git for Windows' MSYS Perl does not work): `winget install --id StrawberryPerl.StrawberryPerl -e`. Do not put Git's `usr/bin` first on `PATH`; its `link.exe` shadows the MSVC linker.
- **macOS:** Xcode command-line tools (`xcode-select -p`). The system WKWebView is used.

See [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for platform details.

## Commands

Run from the repository root. On macOS use any terminal. On Windows a plain PowerShell window lacks MSVC's `link.exe` and `nmake.exe`, so open **x64 Native Tools Command Prompt for VS 2022** from the Start menu (or **Developer PowerShell for VS 2022** started with `-Arch amd64`; it defaults to x86) and point the build at Strawberry Perl first:

```powershell
$env:PERL = "C:\Strawberry\perl\bin\perl.exe"   # Command Prompt: set PERL=C:\Strawberry\perl\bin\perl.exe
```

Then:

```sh
npm ci
cargo fmt --all -- --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
npm test
npm run typecheck
npm run tauri -- build --debug --no-bundle -- --locked
```

The first build compiles OpenSSL and takes several minutes. Linker warnings about missing OpenSSL `.pdb` files (LNK4099) are harmless.

Run the development build with `.\target\debug\aureum-desktop.exe` (Windows) or `./target/debug/aureum-desktop` (macOS). For hot reload use `npm run tauri -- dev -- --locked`. `npm run dev` alone is a web preview without the Rust commands.

`cargo test -p aureum-core` checks the financial engines without Tauri or SQLCipher.

## Building an installer

`npm run tauri -- build -- --locked` builds the NSIS installer on Windows (under `target/release/bundle/nsis/`) and the `.app` and `.dmg` on macOS. Release builds for both come from `.github/workflows/release.yml`; see [RELEASING.md](../RELEASING.md).

## Previewing the UI in a browser

`cargo test -p aureum-desktop preview::serve -- --ignored --nocapture` starts a preview server that runs the app's real commands against a fresh demo vault on 127.0.0.1:1421. With `npm run dev` running, open http://127.0.0.1:1420/preview.html to see every page with made-up data in an ordinary browser. It never opens your own vault.

## Before merging a larger change

Run the commands above. CI runs them on Windows and macOS for every pull request.

## Data

Use a separate synthetic vault for experiments. Real vaults, exports and conversation captures stay outside the repository; `.gitignore` already excludes common database and export file types.
