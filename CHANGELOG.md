# Changelog

This project follows [Semantic Versioning](https://semver.org/).

## [1.7.1](https://github.com/900Labs/900Notes/releases/tag/v1.7.1) (2026-12-31)

The [upgrade from the 1.6.0 beta](README.md#upgrading-from-the-v160-beta) requires a manual install because the beta predates the in-app updater. Before upgrading, choose **Settings > Data Location > Export Workspace** in each workspace and keep a separate copy. After installation, check the notes and attachments in each workspace. Restoring a backup replaces the active workspace.

### Desktop updates

- Added signed in-app updates and separate Linux update packages for AppImage, DEB and RPM installations.
- Release checks now match the tag to the package version and verify each draft asset before publishing.

### Security

- Replaced the iterative SHA-256 key derivation with the memory-hard Argon2id KDF for workspace encryption, encrypted share bundles, and the LAN sync transport. Legacy data remains readable and is upgraded on the next passphrase change or re-export (ENC-2).
- Encrypted workspaces check the integrity of files left by an interrupted session. If recovery is required, the app asks before opening the last encrypted snapshot and preserves the interrupted files in a local recovery folder. This folder can contain unencrypted notes.
- Enforced a 12-character minimum for workspace passphrases on enable and change, matching the sync pairing policy (ENC-3).
- Share bundle imports no longer overwrite local pages. Imported page ids that collide with existing local pages are remapped to fresh UUIDs, with parent links, tags, and properties rewritten, so a crafted bundle cannot replace local content via timestamps (SHARE-1).
- Blocked `javascript:`, `data:`, and other dangerous schemes in editor link hrefs and HTML export via a scheme allowlist (XSS-1).
- Tightened the desktop Content-Security-Policy to drop `unsafe-eval` and `unsafe-inline` from `script-src`, matching mobile (CSP-1).
- Disabled the unfinished plugin runtime (it relied on `eval`) and surfaced an experimental notice in Settings; plugin management remains available (PLUGIN-1).

### Changed

- LAN sync now persists a stable device identity across restarts instead of regenerating it on every start, and `get_sync_status` reports the real device id/name/port (SYNC-2).
- `sync_with_peer` now detects real page conflicts (same id, different updated timestamps) instead of silently applying last-write-wins, and returns them for the UI without overwriting the local copy (SYNC-1).
- Externalized the Plugins and Data settings strings for all ten locales (I18N-1).
- Clarified the README install section with an explicit SHA-256 verification command (REL-1).

### Fixed

- Pending edits stay with their original page. Keyboard navigation works in the command palette and dialogs.
- Pasted images are stored with their notes, including on Linux. Images lost before this fix need to be pasted again.
- PDF export shapes multilingual text locally. Notion and Obsidian imports preserve linked local assets and report missing or ambiguous files.
- Updated desktop dependencies, including the Linux GTK stack. Building from source now requires Rust 1.94 or newer.
- Web clipper now returns the correct `423 Locked` reason phrase instead of falling through to `500` (CLIP-1).
- Resolved high-severity PostCSS and DOMPurify npm advisories via `npm audit fix` (DEP-1).

### Tests

- Added Rust coverage for Argon2id derivation, the encrypted-DB integrity tag, passphrase validation, share-import ID remapping, and the export href allowlist.
- Added a frontend test for the link href sanitizer.

## 1.6.0

### Added

- Exact, versioned workspace backup and transactional restore for user-created data
- Frontend unit tests and cross-platform CI smoke checks
- Public support, governance, conduct, and release documentation

### Changed

- Workspace startup and switching now respect the active workspace and clear workspace-scoped state
- Wiki links use the editor's structured node format while retaining legacy `[[text]]` compatibility
- Tag selection now shows matching pages
- External importers report partial failures
- Encryption and passphrase handling preserve the newest usable database across interrupted sessions

### Fixed

- Prevented a delayed save from writing one page's content into another page
- Fixed passphrase rotation cleanup and in-memory passphrase state
- Added confirmation before workspace deletion and exact backup restore
- Aligned version and feature descriptions across the app and documentation

## 1.5.0

- Previous public beta feature set.
