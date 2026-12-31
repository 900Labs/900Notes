# Maintainer Handoff for 1.7.1

## Release intent

[v1.7.1](https://github.com/900Labs/900Notes/releases/tag/v1.7.1) was published on 2026-12-31. The public v1.6.0 beta requires a manual installer upgrade. Ask users to export a backup of each workspace first. Keep the existing v1.7.0 tag in place. Its source still declares 1.6.0.

## Review priorities

Review these paths with particular care:

- `src/components/editor/EditorView.svelte` and `src/lib/debounced-save.ts` for page-bound save ordering
- `src-tauri/src/services/encryption.rs` and `src-tauri/src/commands/encryption.rs` for recovery-copy and replacement behavior
- `src-tauri/src/commands/workspace.rs` and `src/stores/app.svelte.ts` for workspace switching and state reset
- `src-tauri/src/services/export_import.rs` and generic backup row handling in `src-tauri/src/db/mod.rs`
- Structured wiki-link insertion in `src/lib/editor/index.ts` and extraction in `src-tauri/src/db/mod.rs`
- Restore and deletion confirmations in `src/components/settings/SettingsModal.svelte`
- Public feature and privacy claims in `README.md`

## Required verification

```bash
npm ci
npm run check:version -- --tag v1.7.1
npm run check:release
npm audit --audit-level=moderate
npm run check:i18n
npm test
npm run check
npm run build
npm run build:mobile
cargo fmt --check --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
cargo build --manifest-path src-tauri/Cargo.toml
./scripts/verify-public-release.sh
```

The broader local gate also runs the Rust dependency audit:

```bash
./scripts/verify-local.sh
```

## Procedure for a future release

1. Complete the manual checks in `docs/AUDIT_REPORT.md` on a disposable workspace.
2. Pin [Release Gate](QUALITY_GATE.md) to the reviewed candidate commit. Run the signed NSIS and AppImage rehearsal first, then the backup and recovery preview and the v1.6.0 Windows installer rehearsal.
3. Record checksums and installation results for macOS, Windows and Linux. Repeat the rehearsals if the packaged source changes.
4. Review the [signing configuration](CODE_SIGNING.md) with the release reviewer. Disposable updater signatures give no assurance about Windows publisher identity or Apple notarization.
5. After release approval, create a new annotated version tag on the final reviewed commit. Pushing it starts the protected release workflow, which can publish automatically after the draft assets pass validation.
6. Confirm the published changelog, platform packages, updater manifest and checksums.

Do not reuse or move an older release tag.
