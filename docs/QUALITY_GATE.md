# Quality Gate

Run the local quality gate before opening a pull request:

```bash
./scripts/verify-local.sh
```

Run the public release gate before making the repository public or tagging a public release:

```bash
./scripts/verify-public-release.sh
npm run build:mobile
npm audit
npm run tauri:build -- --config src-tauri/tauri.unsigned.conf.json
```

The same release package lane is available as the manual **Release Gate** GitHub Actions workflow.

Run `npm run check:release` to test tag/version agreement, platform asset names and signatures, checksum generation, and the draft upload verification gate with local fixtures.

## Signed update rehearsal

Select the candidate branch in **Actions > Release Gate > Run workflow** and pin the optional ref to its commit. Enable only **Rehearse signed NSIS and AppImage updates with disposable keys**. Each hosted x64 runner builds the candidate first, then builds a temporary updater client labeled 1.6.1 from the same source. The public v1.6.0 beta has no updater.

The client calls the desktop update functions using a local feed and a temporary public key. It must reject a modified download without changing the app or its workspace, then install the signed candidate and relaunch automatically. The runner compares the installed bytes, opens the app again and checks the workspace and attachments. This exercises the updater calls directly. Windows Authenticode, the Settings controls and the public feed require separate checks.

## Backup and recovery rehearsal

After both update checks pass, run the same ref with only **Test backup and interrupted recovery after building the normal previews** enabled. Each desktop job uploads its normal preview first. It then builds a separate test executable that calls the native app commands through an automated frontend. No test executable or workspace is uploaded.

The runner saves and reads JSON and encrypted backups on disk, checks that failed imports preserve existing data, and verifies both successful restores. It closes the encrypted workspace, reopens it, writes another note and stops that process abruptly. Recovery must require confirmation, preserve the interrupted edit in a separate folder and reopen the saved snapshot with both attachments intact. Pilot checks still need the real file dialogs and a visual review of the recovery prompt.

## Windows upgrade rehearsal

In **Actions → Release Gate → Run workflow**, select the branch containing the candidate and enable **Test in-place NSIS and MSI upgrades from the published v1.6.0 beta**. Leave the optional ref empty to test that branch. This mode skips the usual preview builds and uses separate disposable Windows x64 runners for the two installer formats.

Each runner checks the published installer against its pinned SHA-256, installs v1.6.0, and lets the app create its database. The test adds two synthetic notes and two attachments, reopens the old app, and upgrades in place to the candidate version in `package.json`. It checks the installed version, note hierarchy, metadata, file hashes, active workspace and SQLite integrity after installation and after each of two launches. The workflow publishes no release and uses no signing credentials.

## Checks

1. **Public release gate**: `./scripts/verify-public-release.sh`
2. **i18n coverage**: `npm run check:i18n`
3. **Frontend type check**: `npm run check` (svelte-check + tsc)
4. **Frontend build**: `npm run build` (vite production build)
5. **Rust format**: `cargo fmt --check` (no formatting changes)
6. **Rust lints**: `cargo clippy -- -D warnings` (no warnings)
7. **Rust tests**: `cargo test` (all tests pass)
8. **Rust build**: `cargo build` (compiles without errors)
9. **Cargo audit**: `cargo audit --file src-tauri/Cargo.lock --ignore RUSTSEC-2026-0194 --ignore RUSTSEC-2026-0195`
10. **Mobile frontend build**: `npm run build:mobile`
11. **Frontend dependency audit**: `npm audit`
12. **Desktop package build**: `npm run tauri:build` for release candidates

The temporary RustSec ignores cover `quick-xml 0.39.4`, which is pulled transitively through `plist -> tauri`. `plist 1.9.0` currently pins `quick-xml ^0.39.2`, so `quick-xml >=0.41.0` is not selectable yet. Current Tauri desktop dependencies may also produce allowed unmaintained-crate warnings from the GTK/WebKit stack. Remove the ignores when the upstream dependency chain moves.

## Pre-merge Requirements

- All checks pass
- No new compiler warnings
- Documentation updated if behavior changes
- Translation keys added to all 10 languages if UI text was added
- No generated build output, local-only artifacts, fake binary assets, or high-confidence secrets are tracked
