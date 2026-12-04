# Contributing

Thanks for helping improve Aureum.
Aureum supports Windows 10/11 (x64) and macOS on Apple Silicon. Linux builds from
source but is untested. The Setup guide, Claude hand-off tools and shared vault are
experimental.

## Before you start

- **Bugs:** open an issue using the bug form.
- **Features and larger changes:** open an issue first so we can agree on scope
  before you write code.
- **Security problems:** do not open a public issue. Follow [SECURITY.md](SECURITY.md).

## Making a change

Keep changes focused and add a small regression test for a behavior fix. Before
opening a pull request, run the checks:

```sh
npm ci
npm run typecheck
npm test
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

State which platforms you tested by hand. [docs/development.md](docs/development.md)
lists the prerequisites for each OS. To look at every screen with made-up data in a
browser, run the preview described in
[docs/development.md](docs/development.md#previewing-the-ui-in-a-browser).

## Ground rules

- Use synthetic fixtures. Never commit credentials, databases, real account data
  or signing material.
- Tests must not contact real accounts or paid services.

## Sign your commits (DCO)

Contributions are accepted under the [project's license](LICENSE). Each commit
must include a `Signed-off-by` line certifying the
[Developer Certificate of Origin](https://developercertificate.org/): that you
wrote the change or otherwise have the right to submit it under this license.

```sh
git commit -s -m "Describe the change"
```

Forgot? `git commit --amend -s` fixes the last commit, and
`git rebase --signoff main` fixes every commit on your branch.

Third-party code must keep its license and attribution.

Everyone taking part follows the [code of conduct](CODE_OF_CONDUCT.md).
