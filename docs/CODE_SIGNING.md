# Code Signing

The [Release workflow](../.github/workflows/release.yml) prepares Tauri-signed updater assets. macOS builds use ad-hoc signing, and Windows installers use Authenticode when a certificate is present. The [manual Release Gate](../.github/workflows/release-gate.yml) builds unsigned preview packages without production credentials. Its optional [signed update rehearsal](QUALITY_GATE.md#signed-update-rehearsal) uses a new disposable key on each runner.

Prerequisites to activate each path:

- macOS Developer ID signing and notarization require an Apple Developer Program membership and a future workflow change to enable the Apple credential path.
- Windows requires a code signing certificate (OV is sufficient for CI). Acquire one from a CA, then configure the two `WINDOWS_*` secrets below.

Neither path depends on the other. Activate them independently whenever each credential is available.

This covers macOS (Developer ID Application certificate + notarization) and Windows (code signing certificate). Linux package signing uses distribution-specific keys (GPG for DEB/RPM repositories) and is out of scope here.

## How the workflow branches

The Release workflow checks the package versions in an unprotected preflight and pins all platform jobs to that commit. For a tag push it also checks tag and package version agreement and verifies the tag still points to the built commit before publishing.

Tagged build and publish jobs use the protected `release` environment and require the Tauri updater signing key. Manual dispatch delegates to the unsigned preview workflow, including when a ref is supplied.

## Required environment secrets

Create a `release` environment (Settings > Environments > New environment, name it `release`) and configure these secrets there. Environment secrets are only visible to jobs that declare `environment: release`, which limits the blast radius of each key. Never commit certificate material to the repository. The public release gate scans tracked files for private keys and high-confidence secret strings.

### macOS Developer ID setup

These are the prerequisites for enabling notarization in a future change.

| Secret | Value |
|--------|-------|
| `APPLE_CERTIFICATE` | Base64-encoded export of the Developer ID Application certificate as a `.p12` |
| `APPLE_CERTIFICATE_PASSWORD` | Password protecting the `.p12` export |
| `APPLE_SIGNING_IDENTITY` | Identity name, e.g. `Developer ID Application: 900 Labs (TEAMID)` |
| `APPLE_ID` | Apple ID of the notarization account |
| `APPLE_PASSWORD` | App-specific password created at appleid.apple.com (not the account password) |
| `APPLE_TEAM_ID` | Developer Program team ID |

With Developer ID signing enabled, Tauri imports the `.p12` into a temporary keychain, signs the `.app` and `.dmg`, and submits them to Apple's notary service via `notarytool`.

### Windows

| Secret | Value |
|--------|-------|
| `WINDOWS_CERTIFICATE` | Base64-encoded `.pfx` code signing certificate |
| `WINDOWS_CERTIFICATE_PASSWORD` | Password protecting the `.pfx` |

The Windows job imports the certificate into the runner's CurrentUser store, writes a temporary Tauri config overlay that points at the certificate thumbprint, and builds with `--config`. Tauri signs the main executable and the NSIS/MSI installers with `signtool`, using the DigiCert timestamp server.

## Preparing credentials

### Export the Apple Developer ID certificate

Run on a Mac enrolled in the developer account with the private key installed:

```bash
# 1. In Keychain Access, export the "Developer ID Application: ..." identity as a .p12.
# 2. Base64-encode it for the repository secret:
base64 -i developer-id.p12 -o developer-id.b64
```

Create an app-specific password for notarization at https://appleid.apple.com under Sign-In and Security > App-Specific Passwords. The team ID is shown under Membership > Membership Details in the developer portal.

### Export the Windows certificate

```powershell
# 1. In certmgr.msc, export the code signing certificate with its private key as a .pfx.
# 2. Base64-encode it for the repository secret:
certutil -encode codesign.pfx codesign.b64
# The base64 payload is the content between the BEGIN/END markers.
```

OV certificates can be exported and reused across CI runners. EV certificates that require a hardware token cannot be used in this workflow without a remote signing service; use an OV certificate for CI.

## Rehearsing and publishing a release

1. Use Actions > Release Gate or a manual Release dispatch to build unsigned preview packages for macOS, Windows, and Linux. Both accept an optional `ref` and pin the preview to one commit with read-only permissions.
2. Verify installer and update behavior on the target platforms and coordinate approval with a `release` environment reviewer.
3. Use a fresh annotated tag matching the version of the reviewed commit and push it after approval.
4. The workflow uploads the assets to a draft and checks every uploaded name, size, and SHA-256 digest before publishing. A failed gate leaves the draft unpublished for inspection.

## Verification

After a signed build, confirm the signatures before publishing:

```bash
# macOS: ad-hoc or identity signature
codesign -dv --verbose=4 900Notes.app
spctl -a -vvv -t install 900Notes.app   # should report "notarized"

# Windows: use signtool from the Windows SDK
signtool verify /pa /v 900Notes-Setup.exe
```

## Out of scope

- Linux distribution signing (GPG keys for APT/YUM repositories) is handled separately at publish time.

## App auto-updater

The Tauri updater uses its own signing key, independent of Apple and Windows code signing. The published v1.6.0 beta predates the updater and needs an installer upgrade first.

Linux installations look for a package-specific entry in `latest.json` before using the generic platform entry. Each entry must pair the file with its own updater signature.

| Manifest entry | Signed file |
| --- | --- |
| `linux-x86_64` | `.AppImage` |
| `linux-x86_64-deb` | `.deb` |
| `linux-x86_64-rpm` | `.rpm` |

The [desktop upgrade rehearsal](SPRINT_REVIEW_LOG.md#desktop-upgrade-rehearsal) showed that a DEB installation rejects an AppImage even when its signature is valid. For DEB and RPM installations, the system package manager may prompt for administrator access.

**How it works**: The app checks the endpoint configured in `tauri.conf.json` (a `latest.json` manifest hosted on GitHub Releases). When a newer version exists, the user sees it in Settings > About, downloads it, and the app installs and relaunches. Each update bundle is signed with a minisign keypair that the updater verifies before installing, so only maintainers who hold the private key can publish updates.

**Keypair**: Already generated. The public key is embedded in `src-tauri/tauri.conf.json`. The private key lives at `~/.tauri/900notes_updater.key` on the maintainer machine (empty password). Store it as the `TAURI_SIGNING_PRIVATE_KEY` environment secret in the `release` environment so CI can sign release bundles. Do not lose the private key: without it, no future updates can be signed, and the updater will reject them.

**To activate**:

1. Create the `release` environment if it does not exist yet (Settings > Environments > New environment).

2. Store the private key content as a secret named `TAURI_SIGNING_PRIVATE_KEY` in the `release` environment. Read it from the key file:

   ```bash
   cat ~/.tauri/900notes_updater.key
   ```

3. If the key has a password, also set `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. The generated key uses an empty password, so this secret can be omitted.

4. The `Release` workflow reads the secret from the `release` environment. Tauri generates updater signatures for the macOS `.app.tar.gz`, Windows NSIS `-setup.exe` and Linux `.AppImage`. The workflow runs `cargo tauri signer sign` for the DEB and RPM as well. Each payload needs an adjacent `.sig` file.
5. Before upload, the workflow selects each package in its expected platform directory and checks versioned filenames against the tag. It verifies the staged checksums and generates URLs from the staged names. [GitHub release asset naming](https://docs.github.com/en/rest/releases/assets#upload-a-release-asset)

**To generate a new keypair** (only if the private key is lost or compromised):

```bash
cargo tauri signer generate -w ~/.tauri/900notes_updater.key -p "yourpassword" --ci
```

Replace the `pubkey` in `src-tauri/tauri.conf.json` with the new public key and update the `release` environment secret.
