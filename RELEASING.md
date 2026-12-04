# Releases and verification

## How releases are built

- Every release is built from a reviewed commit on `main` that is tagged
  `v<version>`.
- Builds use locked dependencies and run the full test suite before packaging.
- Release files are built on GitHub-hosted runners by the manually dispatched
  Release workflow, with `SHA256SUMS` and
  [GitHub artifact attestations](https://docs.github.com/en/actions/how-tos/secure-your-work/use-artifact-attestations/use-artifact-attestations)
  that link each file to the workflow run and commit that built it.
- **macOS** (Apple Silicon): the app and DMG are signed with a Developer ID
  certificate and notarized by Apple, so Gatekeeper opens them without a warning.
- **Windows** (x64): the NSIS installer is not code-signed. SmartScreen may say
  "Windows protected your PC"; choose **More info**, then **Run anyway**, after
  checking the file against `SHA256SUMS`.
- **Upgrading on Windows:** the installer replaces the app and keeps your vault. If an
  older version's uninstaller asks, choose **Do not uninstall** for the application
  data.

## Verify a download

**Checksums.** Compare the file's hash with the matching line in `SHA256SUMS`:

```sh
shasum -a 256 ./FILE
```

```powershell
Get-FileHash -Algorithm SHA256 .\FILE
```

**Attestation.** With the [GitHub CLI](https://cli.github.com/):

```sh
gh attestation verify FILE --repo chuck-quypto/aureum
```

Check that the reported workflow and commit match the release tag.

## Release checklist for maintainers

1. Date the version's section in [CHANGELOG.md](CHANGELOG.md) and synchronize the
   version everywhere. Merge to `main` once CI is green.
2. Run the Release workflow on `main` with that commit's full SHA, and approve the
   `release` environment.
3. The workflow opens a draft release with the files, `SHA256SUMS` and attestations.
4. Install each file on a clean machine and run through first launch.
5. Publish the draft, which tags the commit `v<version>`. Leave the target as the
   pinned commit. Never reuse a version or a published filename for different bytes.
