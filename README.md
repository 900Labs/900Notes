# 900Notes

900Notes is a free, open source notes editor that works offline. It stores your notes on your computer, opens without an account, and does not require a subscription.

## Why we built it

Useful software should not become unavailable because someone cannot justify another monthly bill. Many students, researchers, independent workers, and small teams use older laptops or unreliable internet connections. Most popular notes apps are designed around permanent connectivity and recurring payments.

900 Labs builds practical open source tools for people who get priced out of the software they need. 900Notes is part of that mission: a capable knowledge workspace that runs locally, works without the internet, and leaves the user in control of the data.

Free. Forever.

## What it does

- Rich text notes with headings, lists, tasks, code blocks, quotes, math, Mermaid diagrams, images, files, and audio
- Nested pages, trash and restore, favorites, page history, templates, and daily notes
- `[[page links]]`, backlinks, related pages, and knowledge graphs
- Tags, tag groups, tag filters, full text search, saved searches, and smart folders
- Exact JSON workspace backup and restore, Markdown and PDF export, and encrypted sharing bundles
- Imports from Markdown, Notion exports, Obsidian vaults, Evernote ENEX, and Roam JSON
- Translation dictionaries for ten languages, with right-to-left layout support for Arabic and Urdu
- Optional per-workspace encryption and optional local network sync
- No telemetry and no hosted 900Notes service

## Install

Download [900Notes v1.7.1](https://github.com/900Labs/900Notes/releases/tag/v1.7.1), the current stable desktop release.
If you use the v1.6.0 beta, [back up each workspace before upgrading](#upgrading-from-the-v160-beta).

| Platform | Download |
| --- | --- |
| macOS, Apple Silicon | [DMG](https://github.com/900Labs/900Notes/releases/download/v1.7.1/900Notes_1.7.1_aarch64.dmg) |
| Windows x64 | [Setup EXE](https://github.com/900Labs/900Notes/releases/download/v1.7.1/900Notes_1.7.1_x64-setup.exe) or [MSI](https://github.com/900Labs/900Notes/releases/download/v1.7.1/900Notes_1.7.1_x64_en-US.msi) |
| Linux x64 | [AppImage](https://github.com/900Labs/900Notes/releases/download/v1.7.1/900Notes_1.7.1_amd64.AppImage), [DEB](https://github.com/900Labs/900Notes/releases/download/v1.7.1/900Notes_1.7.1_amd64.deb) or [RPM](https://github.com/900Labs/900Notes/releases/download/v1.7.1/900Notes-1.7.1-1.x86_64.rpm) |

### Upgrading from the v1.6.0 beta

The beta predates the in-app updater, so install v1.7.1 manually.

1. In each workspace, choose **Settings > Data Location > Export Workspace**. Keep the unencrypted JSON backup somewhere private, then close 900Notes.
2. Download and [verify the package](#verify-your-download) for your computer. On Windows and Linux, use the same package format you installed before.
3. Install v1.7.1 and reopen each workspace to check your notes and attachments. A normal upgrade keeps your data in place. Restoring a backup replaces the active workspace.

For future updates, choose **Settings > About > Check for Updates**. 900Notes verifies the signature of each in-app update before installing it.

### Verify your download

Windows installers lack an Authenticode signature. The macOS app uses ad hoc signing without Apple notarization. Your operating system may show a publisher warning.

Open a terminal in your downloads folder and run the command for your package. Compare the result with the entry for that exact filename in [SHA256SUMS](https://github.com/900Labs/900Notes/releases/download/v1.7.1/SHA256SUMS). If the values differ, do not install the file.

```bash
# macOS
shasum -a 256 900Notes_1.7.1_aarch64.dmg

# Linux (choose the file you downloaded)
sha256sum 900Notes_1.7.1_amd64.AppImage
sha256sum 900Notes_1.7.1_amd64.deb
sha256sum 900Notes-1.7.1-1.x86_64.rpm
```

```powershell
# Windows (choose the file you downloaded)
Get-FileHash 900Notes_1.7.1_x64-setup.exe -Algorithm SHA256
Get-FileHash 900Notes_1.7.1_x64_en-US.msi -Algorithm SHA256
```

### Run from source

Requirements:

- Node.js 22.12 or newer
- Rust 1.94 or newer
- The [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/) for your operating system
- Tauri CLI 2, installed with `cargo install tauri-cli --version 2.11.4 --locked`

```bash
git clone https://github.com/900Labs/900Notes.git
cd 900Notes
npm ci
npm run tauri:dev
```

To build a local desktop package without signing updater files, run the following command.

```bash
npm run tauri:build -- --config src-tauri/tauri.unsigned.conf.json
```

## First steps

1. Select **New Page** and start writing. Changes save automatically.
2. Type `/` to insert a block or use Markdown-style shortcuts such as `# `, `- `, and `> `.
3. Type `[[` and choose another page to create a link. Open Backlinks or Graph View to explore connections.
4. Add tags below the editor. Select a tag in the sidebar to see matching pages.
5. Choose **Settings > Data Location > Export Workspace** to make a backup. Restoring a backup replaces the active workspace after confirmation.
6. Open **Settings > Security** if you want to encrypt the active workspace. Keep the passphrase safe because it cannot be recovered.

## Data and privacy

Each workspace uses a local SQLite database in the operating system's application data directory. Attachments are stored in the same database and are limited to 25 MB per file. A workspace backup includes notes, trash, tags, properties, attachments, audio metadata, custom templates, searches, smart folders, favorites, tag groups, revisions, and settings. It does not include passphrases, clipper tokens, sync state, or plugin code.

900Notes does not send telemetry. Checking for updates contacts GitHub. Local sync, capture and sharing can also use the network. See [SECURITY.md](SECURITY.md), [docs/PRIVACY_MODEL.md](docs/PRIVACY_MODEL.md), and [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md) for the boundaries.

Encryption protects a workspace at rest after a clean shutdown. While the app is unlocked it uses a temporary plaintext database. After an interruption, if 900Notes cannot verify the database, it asks before opening an older encrypted snapshot. That choice saves the interrupted files in a local recovery folder. The folder can contain unencrypted notes and stays on disk until you remove it.

## Import and export

Use **Settings > Data Location** to select an unzipped Notion Markdown export or an Obsidian vault. Linked local files are copied into the workspace. Imported images appear beside their source text, and other files can be saved using the attachment buttons on the page.

Use Export as PDF for a page or Export Workspace as PDF for the full workspace. Both work offline with embedded fonts for Latin, Arabic, Devanagari, Bengali, and Ethiopic text.

## Backups

Importing a valid workspace backup replaces all user-created data in the active workspace in one database transaction. 900Notes rejects older partial exports. Keep a second copy of important backups on storage you control.

## Development

```bash
npm ci
npm test
npm run check
npm run build
cargo test --manifest-path src-tauri/Cargo.toml
./scripts/verify-public-release.sh
```

The complete local gate is `./scripts/verify-local.sh`. Architecture and contributor details are in [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) and [CONTRIBUTING.md](CONTRIBUTING.md).

## Community

Bug reports and focused feature proposals are welcome. Please read [SUPPORT.md](SUPPORT.md), [CONTRIBUTING.md](CONTRIBUTING.md), [GOVERNANCE.md](GOVERNANCE.md), and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) before opening an issue or pull request.

Security problems should be reported privately using the process in [SECURITY.md](SECURITY.md), not in a public issue.

## License

Apache License 2.0. See [LICENSE](LICENSE).
