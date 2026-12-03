use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::services::kdf;

type HmacSha256 = Hmac<Sha256>;

const ENCRYPTED_DB_SUFFIX: &str = ".enc";
const META_SUFFIX: &str = ".meta";
const INTEGRITY_SUFFIX: &str = ".integrity";
const LEGACY_STAGING_SUFFIXES: [&str; 4] =
    [".enc.previous", ".meta.previous", ".enc.tmp", ".meta.tmp"];
const SNAPSHOT_SUFFIX: &str = ".snapshot";
const SNAPSHOT_TEMP_SUFFIX: &str = ".snapshot.tmp";
const PROJECTION_TEMP_SUFFIXES: [&str; 2] = [".snapshot.enc.tmp", ".snapshot.meta.tmp"];
const SNAPSHOT_MAGIC: &[u8] = b"900notes-snapshot\x01";
const MAX_SNAPSHOT_METADATA: usize = 1024 * 1024;
const SQLITE_SIDECAR_SUFFIXES: [&str; 3] = ["-wal", "-shm", "-journal"];
const SALT_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;
const TAG_LEN: usize = 32;

/// Minimum passphrase length enforced for workspace encryption and changes.
pub const MIN_PASSPHRASE_LEN: usize = 12;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncryptedMeta {
    pub version: String,
    pub salt: String,
    pub nonce: String,
    pub created_at: String,
}

fn derive_key_for(version: &str, passphrase: &str, salt: &[u8]) -> [u8; KEY_LEN] {
    kdf::derive_key_for_version(version, passphrase, salt)
}

/// Validates that a passphrase meets the minimum strength policy. Returns an
/// error string suitable for surfacing to the user when it is too weak.
pub fn validate_passphrase(passphrase: &str) -> Result<(), String> {
    if passphrase.trim().len() < MIN_PASSPHRASE_LEN {
        return Err(format!(
            "Passphrase must be at least {MIN_PASSPHRASE_LEN} characters"
        ));
    }
    Ok(())
}

/// HMAC key binding the live plaintext recovery file to the encrypted
/// snapshot. Derived from the passphrase and the snapshot salt+nonce so that a
/// file swapped into the app data directory by a local attacker cannot pass the
/// integrity check without knowing the passphrase.
fn integrity_key(passphrase: &str, salt: &[u8], nonce: &[u8]) -> [u8; KEY_LEN] {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(passphrase.as_bytes())
        .expect("hmac accepts any key length");
    mac.update(b"900notes-db-integrity-v1");
    mac.update(salt);
    mac.update(nonce);
    let out = mac.finalize().into_bytes();
    let mut key = [0u8; KEY_LEN];
    key.copy_from_slice(&out);
    key
}

fn hmac_of(key: &[u8; KEY_LEN], data: &[u8]) -> [u8; TAG_LEN] {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key).expect("hmac accepts any key length");
    mac.update(data);
    let out = mac.finalize().into_bytes();
    let mut tag = [0u8; TAG_LEN];
    tag.copy_from_slice(&out);
    tag
}

fn random_bytes(len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; len];
    getrandom::getrandom(&mut buf).expect("CSPRNG failed");
    buf
}

pub enum PreparedUnlock {
    InvalidPassphrase,
    RecoveryRequired,
    Ready { recovery_path: Option<PathBuf> },
}

pub enum SnapshotCommit {
    Durable,
    SyncUncertain(String),
}

impl SnapshotCommit {
    pub fn confirm_durable(self, state: &str) -> Result<(), String> {
        match self {
            Self::Durable => Ok(()),
            Self::SyncUncertain(error) => Err(format!(
                "{state} The change could not be confirmed durable. {error}"
            )),
        }
    }
}

struct Snapshot {
    ciphertext: Vec<u8>,
    meta_json: Vec<u8>,
}

impl Snapshot {
    fn metadata(&self) -> Result<EncryptedMeta, String> {
        serde_json::from_slice(&self.meta_json).map_err(|e| format!("Parse meta: {e}"))
    }

    fn from_journal(mut file: File) -> Result<Self, String> {
        let mut header = [0; SNAPSHOT_MAGIC.len() + 4];
        file.read_exact(&mut header)
            .map_err(|e| format!("Read snapshot journal header: {e}"))?;
        if !header.starts_with(SNAPSHOT_MAGIC) {
            return Err("Invalid encrypted snapshot journal format".to_string());
        }
        let length_bytes = header[SNAPSHOT_MAGIC.len()..]
            .try_into()
            .expect("journal header ends in a four-byte length");
        let length = u32::from_le_bytes(length_bytes) as usize;
        if length == 0 || length > MAX_SNAPSHOT_METADATA {
            return Err("Invalid snapshot journal metadata length".to_string());
        }
        let mut meta_json = vec![0; length];
        file.read_exact(&mut meta_json)
            .map_err(|e| format!("Read snapshot journal metadata: {e}"))?;
        let mut ciphertext = Vec::new();
        file.read_to_end(&mut ciphertext)
            .map_err(|e| format!("Read snapshot journal ciphertext: {e}"))?;
        Ok(Self {
            ciphertext,
            meta_json,
        })
    }

    fn decrypt(&self, passphrase: &str, meta: &EncryptedMeta) -> Result<Option<Vec<u8>>, String> {
        let (salt, nonce_bytes) = EncryptionService::decoded_salt_and_nonce(meta)?;
        let key = derive_key_for(&meta.version, passphrase, &salt);
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| format!("AES init: {e}"))?;
        let nonce = Nonce::from_slice(&nonce_bytes);
        Ok(cipher.decrypt(nonce, self.ciphertext.as_ref()).ok())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SnapshotSource {
    Journal,
    ActivePair,
    InterruptedLegacy,
}

pub struct EncryptionService {
    db_path: PathBuf,
}

impl EncryptionService {
    pub fn new(db_path: &Path) -> Self {
        EncryptionService {
            db_path: db_path.to_path_buf(),
        }
    }

    pub fn encrypted_path(&self) -> PathBuf {
        self.companion(ENCRYPTED_DB_SUFFIX)
    }

    pub fn meta_path(&self) -> PathBuf {
        self.companion(META_SUFFIX)
    }

    pub fn integrity_path(&self) -> PathBuf {
        self.companion(INTEGRITY_SUFFIX)
    }

    pub fn is_encrypted(&self) -> bool {
        self.encrypted_artifacts()
            .any(|path| Self::is_present(&path))
    }

    #[allow(dead_code)]
    pub fn has_plain_db(&self) -> bool {
        self.db_path.exists()
    }

    fn companion(&self, suffix: &str) -> PathBuf {
        let mut path = self.db_path.as_os_str().to_os_string();
        path.push(suffix);
        PathBuf::from(path)
    }

    fn encrypted_artifacts(&self) -> impl Iterator<Item = PathBuf> + '_ {
        [SNAPSHOT_SUFFIX, ENCRYPTED_DB_SUFFIX, META_SUFFIX]
            .into_iter()
            .chain(LEGACY_STAGING_SUFFIXES)
            .map(|suffix| self.companion(suffix))
    }

    fn is_present(path: &Path) -> bool {
        !matches!(fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound)
    }

    fn lock_snapshot(&self) -> Result<File, String> {
        // Keep this filename stable across publications so all writers lock the same file.
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.companion(".snapshot.lock"))
            .map_err(|e| format!("Open snapshot lock: {e}"))?;
        lock.lock().map_err(|e| format!("Lock snapshot: {e}"))?;
        Ok(lock)
    }

    fn decoded_salt_and_nonce(meta: &EncryptedMeta) -> Result<(Vec<u8>, Vec<u8>), String> {
        let salt = BASE64
            .decode(&meta.salt)
            .map_err(|e| format!("Decode salt: {e}"))?;
        let nonce_bytes = BASE64
            .decode(&meta.nonce)
            .map_err(|e| format!("Decode nonce: {e}"))?;
        if salt.len() != SALT_LEN {
            return Err("Invalid encryption salt length".to_string());
        }
        if nonce_bytes.len() != NONCE_LEN {
            return Err("Invalid encryption nonce length".to_string());
        }
        Ok((salt, nonce_bytes))
    }

    pub fn enable_encryption(
        &self,
        passphrase: &str,
        plain_db_path: &Path,
    ) -> Result<SnapshotCommit, String> {
        let _lock = self.lock_snapshot()?;
        if self.is_encrypted() {
            return Err("Encryption is already enabled".to_string());
        }
        let plaintext = fs::read(plain_db_path).map_err(|e| format!("Read database: {e}"))?;
        let snapshot = Self::encrypt_snapshot(passphrase, &plaintext)?;
        self.commit_snapshot(&snapshot)
    }

    fn encrypt_snapshot(passphrase: &str, plaintext: &[u8]) -> Result<Snapshot, String> {
        let salt = random_bytes(SALT_LEN);
        let key = derive_key_for(kdf::KDF_VERSION, passphrase, &salt);
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| format!("AES init: {e}"))?;

        let nonce_bytes = random_bytes(NONCE_LEN);
        let nonce = Nonce::from_slice(&nonce_bytes);

        let ciphertext = cipher
            .encrypt(nonce, plaintext)
            .map_err(|e| format!("AES encrypt: {e}"))?;

        let meta = EncryptedMeta {
            version: kdf::KDF_VERSION.to_string(),
            salt: BASE64.encode(&salt),
            nonce: BASE64.encode(&nonce_bytes),
            created_at: chrono::Utc::now().to_rfc3339(),
        };

        let meta_json =
            serde_json::to_vec_pretty(&meta).map_err(|e| format!("Serialize meta: {e}"))?;

        Ok(Snapshot {
            ciphertext,
            meta_json,
        })
    }

    fn read_snapshot(&self) -> Result<(Snapshot, SnapshotSource), String> {
        let journal = self.companion(SNAPSHOT_SUFFIX);
        match File::open(&journal) {
            Ok(file) => return Ok((Snapshot::from_journal(file)?, SnapshotSource::Journal)),
            Err(e) if e.kind() == io::ErrorKind::NotFound && !Self::is_present(&journal) => (),
            Err(e) => return Err(format!("Open encrypted snapshot journal: {e}")),
        }

        let encrypted = self.encrypted_path();
        let meta = self.meta_path();
        let [encrypted_previous, meta_previous, encrypted_temp, meta_temp] =
            LEGACY_STAGING_SUFFIXES.map(|suffix| self.companion(suffix));
        let paths = [
            &encrypted,
            &meta,
            &encrypted_previous,
            &meta_previous,
            &encrypted_temp,
            &meta_temp,
        ];
        let [has_encrypted, has_meta, has_previous, has_previous_meta, has_temp, has_temp_meta] =
            paths.map(|path| Self::is_present(path));

        // The old writer moved ciphertext first when staging backups and promoting
        // new files. A complete active pair is committed, even with backups present.
        // Before both files are installed, use the prior generation if it exists.
        let (ciphertext_path, meta_path) = match (
            has_encrypted,
            has_meta,
            has_previous,
            has_previous_meta,
            has_temp,
            has_temp_meta,
        ) {
            (true, true, ..) => (&encrypted, &meta),
            (_, _, true, true, ..) => (&encrypted_previous, &meta_previous),
            (false, true, true, false, ..) => (&encrypted_previous, &meta),
            (true, false, false, true, ..) => (&encrypted, &meta_previous),
            (true, false, false, false, _, true) => (&encrypted, &meta_temp),
            (false, false, false, false, true, true) => (&encrypted_temp, &meta_temp),
            _ => return Err("Encrypted snapshot files are incomplete".to_string()),
        };

        let ciphertext =
            fs::read(ciphertext_path).map_err(|e| format!("Read encrypted DB: {e}"))?;
        let meta_json = fs::read(meta_path).map_err(|e| format!("Read meta: {e}"))?;
        let source = if has_previous || has_previous_meta || has_temp || has_temp_meta {
            SnapshotSource::InterruptedLegacy
        } else {
            SnapshotSource::ActivePair
        };
        Ok((
            Snapshot {
                ciphertext,
                meta_json,
            },
            source,
        ))
    }

    fn write_synced(path: &Path, parts: &[&[u8]]) -> io::Result<()> {
        Self::remove_if_present(path)?;
        let mut file = File::create_new(path)?;
        for part in parts {
            file.write_all(part)?;
        }
        file.sync_all()
    }

    fn remove_if_present(path: &Path) -> io::Result<()> {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn sync_parent(path: &Path) -> io::Result<()> {
        #[cfg(unix)]
        {
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty());
            File::open(parent.unwrap_or(Path::new(".")))?.sync_all()?;
        }
        #[cfg(not(unix))]
        let _ = path;
        Ok(())
    }

    /// The atomic journal rename selects the authoritative generation.
    fn publish_snapshot(&self, snapshot: &Snapshot) -> Result<(), String> {
        let metadata_len = snapshot.meta_json.len();
        if metadata_len == 0 || metadata_len > MAX_SNAPSHOT_METADATA {
            return Err("Invalid encrypted snapshot metadata length".to_string());
        }
        let length = (metadata_len as u32).to_le_bytes();
        let temp = self.companion(SNAPSHOT_TEMP_SUFFIX);
        Self::write_synced(
            &temp,
            &[
                SNAPSHOT_MAGIC,
                &length,
                &snapshot.meta_json,
                &snapshot.ciphertext,
            ],
        )
        .map_err(|e| format!("Write snapshot journal: {e}"))?;
        fs::rename(&temp, self.companion(SNAPSHOT_SUFFIX))
            .map_err(|e| format!("Publish snapshot journal: {e}"))
    }

    fn finish_snapshot(&self, snapshot: &Snapshot) -> Result<(), String> {
        // The journal is durable before projection begins.
        let [encrypted_temp, meta_temp] =
            PROJECTION_TEMP_SUFFIXES.map(|suffix| self.companion(suffix));
        Self::write_synced(&encrypted_temp, &[&snapshot.ciphertext])
            .map_err(|e| format!("Write encrypted DB: {e}"))?;
        Self::write_synced(&meta_temp, &[&snapshot.meta_json])
            .map_err(|e| format!("Write encryption metadata: {e}"))?;
        fs::rename(&encrypted_temp, self.encrypted_path())
            .map_err(|e| format!("Replace encrypted DB: {e}"))?;
        fs::rename(&meta_temp, self.meta_path())
            .map_err(|e| format!("Replace encryption metadata: {e}"))?;
        for suffix in LEGACY_STAGING_SUFFIXES {
            Self::remove_if_present(&self.companion(suffix))
                .map_err(|e| format!("Remove legacy snapshot staging file: {e}"))?;
        }
        Self::sync_parent(&self.db_path)
            .map_err(|e| format!("Sync encrypted snapshot pair: {e}"))?;
        self.remove_journal()
    }

    fn finish_if_possible(&self, snapshot: &Snapshot) {
        // The caller must adopt the published passphrase even if projection fails.
        if let Err(error) = self.finish_snapshot(snapshot) {
            eprintln!("Could not finish encrypted snapshot projection: {error}");
        }
    }

    fn sync_journal(&self) -> Result<(), String> {
        Self::sync_parent(&self.db_path).map_err(|e| format!("Sync snapshot journal: {e}"))
    }

    fn commit_snapshot(&self, snapshot: &Snapshot) -> Result<SnapshotCommit, String> {
        self.publish_snapshot(snapshot)?;
        if let Err(error) = self.sync_journal() {
            return Ok(SnapshotCommit::SyncUncertain(error));
        }
        self.finish_if_possible(snapshot);
        Ok(SnapshotCommit::Durable)
    }

    fn remove_journal(&self) -> Result<(), String> {
        Self::remove_if_present(&self.companion(SNAPSHOT_SUFFIX))
            .map_err(|e| format!("Remove snapshot journal: {e}"))?;
        Self::sync_parent(&self.db_path).map_err(|e| format!("Sync snapshot journal removal: {e}"))
    }

    pub fn decrypt_to_path(&self, passphrase: &str, output_path: &Path) -> Result<(), String> {
        let _lock = self.lock_snapshot()?;
        if !self.is_encrypted() {
            return Err("Encryption is not enabled".to_string());
        }
        let (snapshot, _) = self.read_snapshot()?;
        let plaintext = snapshot
            .decrypt(passphrase, &snapshot.metadata()?)?
            .ok_or("Invalid passphrase or corrupted database")?;
        Self::write_decrypted_database(output_path, &plaintext)
    }

    fn write_decrypted_database(output_path: &Path, plaintext: &[u8]) -> Result<(), String> {
        let temp = output_path.with_extension("db.decrypting");
        Self::write_synced(&temp, &[plaintext]).map_err(|e| format!("Write decrypted DB: {e}"))?;
        fs::rename(&temp, output_path).map_err(|e| format!("Replace decrypted DB: {e}"))?;
        Self::sync_parent(output_path).map_err(|e| format!("Sync decrypted DB: {e}"))
    }

    fn recovery_sidecars(&self) -> impl Iterator<Item = PathBuf> + '_ {
        SQLITE_SIDECAR_SUFFIXES
            .into_iter()
            .map(|suffix| self.companion(suffix))
    }

    pub fn prepare_unlock(
        &self,
        passphrase: &str,
        recover_snapshot: bool,
    ) -> Result<PreparedUnlock, String> {
        let _lock = self.lock_snapshot()?;
        if !self.is_encrypted() {
            return Ok(PreparedUnlock::InvalidPassphrase);
        }
        let (snapshot, source) = self.read_snapshot()?;
        let metadata = snapshot.metadata()?;
        let Some(plaintext) = snapshot.decrypt(passphrase, &metadata)? else {
            return Ok(PreparedUnlock::InvalidPassphrase);
        };

        // A journal can contain changes outside the authenticated database file.
        let has_plain_db = self.db_path.exists();
        let needs_recovery = self.recovery_sidecars().any(|path| path.exists())
            || (has_plain_db
                && !self.verify_integrity_tag(passphrase, &self.db_path, &metadata)?);
        if needs_recovery && !recover_snapshot {
            return Ok(PreparedUnlock::RecoveryRequired);
        }

        let recovery_path = (needs_recovery || source == SnapshotSource::InterruptedLegacy)
            .then(|| self.preserve_recovery_files(needs_recovery))
            .transpose()?;
        let recover = || {
            if source == SnapshotSource::InterruptedLegacy {
                self.publish_snapshot(&snapshot)?;
            }
            if source != SnapshotSource::ActivePair {
                self.sync_journal()?;
                self.finish_if_possible(&snapshot);
            }
            if needs_recovery {
                // Never apply an interrupted session's journal to the older snapshot.
                self.remove_recovery_sidecars()?;
            }
            if needs_recovery || !has_plain_db {
                Self::write_decrypted_database(&self.db_path, &plaintext)?;
            }
            Ok::<(), String>(())
        };
        recover().map_err(|error| match &recovery_path {
            Some(backup) => format!("{error}. Preserved files: {}", backup.display()),
            None => error,
        })?;
        Ok(PreparedUnlock::Ready { recovery_path })
    }

    /// Preserve all recovery inputs before replacing a stale, unauthenticated DB.
    fn preserve_recovery_files(&self, include_plaintext: bool) -> Result<PathBuf, String> {
        let parent = self
            .db_path
            .parent()
            .ok_or("Database has no parent directory")?;
        let backup = parent.join(format!("900notes-recovery-{}", uuid::Uuid::new_v4()));
        #[cfg(unix)]
        let create = {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().mode(0o700).create(&backup)
        };
        #[cfg(not(unix))]
        let create = std::fs::create_dir(&backup);
        create.map_err(|e| format!("Create recovery folder: {e}"))?;

        let plaintext_sources = [self.db_path.clone(), self.integrity_path()]
            .into_iter()
            .chain(self.recovery_sidecars())
            .filter(|_| include_plaintext);
        for source in self.encrypted_artifacts().chain(plaintext_sources) {
            match std::fs::symlink_metadata(&source) {
                Ok(metadata) if metadata.file_type().is_file() => {
                    let name = source.file_name().ok_or("Invalid recovery filename")?;
                    let preserve = || -> std::io::Result<()> {
                        let mut input = std::fs::File::open(&source)?;
                        let mut output = std::fs::File::create_new(backup.join(name))?;
                        std::io::copy(&mut input, &mut output)?;
                        output.sync_all()
                    };
                    preserve().map_err(|e| format!("Preserve recovery file: {e}"))?;
                }
                Ok(_) => {
                    return Err(format!(
                        "Recovery input is not a regular file: {}",
                        source.display()
                    ))
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(format!("Inspect recovery file: {e}")),
            }
        }
        #[cfg(unix)]
        for path in [&backup, parent] {
            std::fs::File::open(path)
                .and_then(|directory| directory.sync_all())
                .map_err(|e| format!("Save recovery folder: {e}"))?;
        }
        Ok(backup)
    }

    fn remove_recovery_sidecars(&self) -> Result<(), String> {
        for path in self.recovery_sidecars() {
            match std::fs::remove_file(path) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(format!("Remove preserved recovery sidecar: {e}")),
            }
        }
        Ok(())
    }

    pub fn disable_encryption(
        &self,
        passphrase: &str,
        output_db_path: &Path,
    ) -> Result<SnapshotCommit, String> {
        let _lock = self.lock_snapshot()?;
        let (snapshot, source) = self.read_snapshot()?;
        let plaintext = snapshot
            .decrypt(passphrase, &snapshot.metadata()?)?
            .ok_or("Invalid passphrase")?;
        if output_db_path.exists() {
            OpenOptions::new()
                .write(true)
                .open(output_db_path)
                .and_then(|file| file.sync_all())
                .map_err(|e| format!("Sync plaintext DB: {e}"))?;
            Self::sync_parent(output_db_path).map_err(|e| format!("Sync plaintext DB: {e}"))?;
        } else {
            Self::write_decrypted_database(output_db_path, &plaintext)?;
        }

        // Hold a complete encrypted generation until plaintext and the removal
        // of every legacy companion have been committed to disk.
        if source != SnapshotSource::Journal {
            self.publish_snapshot(&snapshot)?;
        }
        self.sync_journal()?;
        self.remove_snapshot_companions()?;
        Self::remove_if_present(&self.companion(SNAPSHOT_SUFFIX))
            .map_err(|e| format!("Disable encryption: {e}"))?;
        match Self::sync_parent(&self.db_path) {
            Ok(()) => Ok(SnapshotCommit::Durable),
            Err(error) => Ok(SnapshotCommit::SyncUncertain(format!(
                "Sync encryption disablement: {error}"
            ))),
        }
    }

    fn remove_snapshot_companions(&self) -> Result<(), String> {
        let suffixes = [
            ENCRYPTED_DB_SUFFIX,
            META_SUFFIX,
            INTEGRITY_SUFFIX,
            ".integrity.tmp",
            SNAPSHOT_TEMP_SUFFIX,
        ]
        .into_iter()
        .chain(LEGACY_STAGING_SUFFIXES)
        .chain(PROJECTION_TEMP_SUFFIXES);
        for suffix in suffixes {
            Self::remove_if_present(&self.companion(suffix))
                .map_err(|e| format!("Remove workspace companion {suffix}: {e}"))?;
        }
        Self::sync_parent(&self.db_path).map_err(|e| format!("Sync workspace companions: {e}"))
    }

    pub(crate) fn delete_workspace_artifacts(&self) -> Result<(), String> {
        let _lock = self.lock_snapshot()?;
        self.remove_snapshot_companions()?;
        self.remove_journal()
    }

    pub fn change_passphrase(
        &self,
        old_passphrase: &str,
        new_passphrase: &str,
        plain_db_path: &Path,
    ) -> Result<SnapshotCommit, String> {
        let _lock = self.lock_snapshot()?;
        let (snapshot, source) = self.read_snapshot()?;
        let existing = snapshot
            .decrypt(old_passphrase, &snapshot.metadata()?)?
            .ok_or("Invalid current passphrase")?;
        drop(snapshot);
        let plaintext = if plain_db_path.exists() {
            fs::read(plain_db_path).map_err(|e| format!("Read database: {e}"))?
        } else {
            existing
        };
        let replacement = Self::encrypt_snapshot(new_passphrase, &plaintext)?;
        if source == SnapshotSource::InterruptedLegacy {
            self.preserve_recovery_files(false)?;
        }
        self.commit_snapshot(&replacement)
    }

    pub fn re_encrypt_on_shutdown(
        &self,
        passphrase: &str,
        plain_db_path: &Path,
    ) -> Result<(), String> {
        let _lock = self.lock_snapshot()?;
        if !self.is_encrypted() {
            return Ok(());
        }
        let (snapshot, source) = self.read_snapshot()?;
        if snapshot
            .decrypt(passphrase, &snapshot.metadata()?)?
            .is_none()
        {
            return Err("Invalid passphrase or corrupted database".to_string());
        }
        drop(snapshot);
        if source == SnapshotSource::InterruptedLegacy {
            self.preserve_recovery_files(false)?;
        }
        let plaintext = fs::read(plain_db_path).map_err(|e| format!("Read database: {e}"))?;
        let snapshot = Self::encrypt_snapshot(passphrase, &plaintext)?;
        self.publish_snapshot(&snapshot)?;
        self.sync_journal()?;
        self.finish_snapshot(&snapshot)?;
        fs::remove_file(plain_db_path).map_err(|e| format!("Remove plaintext DB: {e}"))?;

        // The live plaintext is gone; its integrity sidecar is now stale.
        let _ = Self::remove_if_present(&self.integrity_path());
        if let Err(error) = Self::sync_parent(plain_db_path) {
            eprintln!("Could not sync plaintext database removal: {error}");
        }
        Ok(())
    }

    /// Writes (or refreshes) the HMAC sidecar that authenticates the live
    /// plaintext recovery file. Should be called whenever we know the plaintext
    /// on disk reflects a state we authored — after unlock, enable, or a
    /// checkpoint of the running session.
    pub fn write_integrity_tag(
        &self,
        passphrase: &str,
        plain_db_path: &Path,
    ) -> Result<(), String> {
        let _lock = self.lock_snapshot()?;
        if !self.is_encrypted() {
            return Ok(());
        }
        let (snapshot, _) = self.read_snapshot()?;
        let meta = snapshot.metadata()?;
        drop(snapshot);
        let (salt, nonce) = Self::decoded_salt_and_nonce(&meta)?;
        let key = integrity_key(passphrase, &salt, &nonce);

        let plaintext = std::fs::read(plain_db_path)
            .map_err(|e| format!("Read plaintext for integrity tag: {e}"))?;
        let tag = hmac_of(&key, &plaintext);

        let temp = self.companion(".integrity.tmp");
        Self::write_synced(&temp, &[&tag]).map_err(|e| format!("Write integrity tag: {e}"))?;
        fs::rename(&temp, self.integrity_path())
            .map_err(|e| format!("Replace integrity tag: {e}"))?;
        Self::sync_parent(&self.db_path).map_err(|e| format!("Sync integrity tag: {e}"))?;
        Ok(())
    }

    /// Returns `Ok(true)` only when the plaintext recovery file matches the
    /// HMAC sidecar bound to the encrypted snapshot. A missing plaintext, a
    /// missing sidecar, or a mismatch all return `Ok(false)`.
    fn verify_integrity_tag(
        &self,
        passphrase: &str,
        plain_db_path: &Path,
        meta: &EncryptedMeta,
    ) -> Result<bool, String> {
        if !plain_db_path.exists() || !self.integrity_path().exists() {
            return Ok(false);
        }
        let (salt, nonce) = Self::decoded_salt_and_nonce(meta)?;
        let key = integrity_key(passphrase, &salt, &nonce);

        let plaintext = std::fs::read(plain_db_path)
            .map_err(|e| format!("Read plaintext for integrity check: {e}"))?;
        let stored =
            std::fs::read(self.integrity_path()).map_err(|e| format!("Read integrity tag: {e}"))?;
        if stored.len() != TAG_LEN {
            return Ok(false);
        }
        let mut expected = [0u8; TAG_LEN];
        expected.copy_from_slice(&stored);
        Ok(hmac_of(&key, &plaintext) == expected)
    }

    pub fn verify_passphrase(&self, passphrase: &str) -> Result<bool, String> {
        let _lock = self.lock_snapshot()?;
        if !self.is_encrypted() {
            return Ok(false);
        }

        let (snapshot, _) = self.read_snapshot()?;
        Ok(snapshot
            .decrypt(passphrase, &snapshot.metadata()?)?
            .is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (PathBuf, EncryptionService) {
        let root =
            std::env::temp_dir().join(format!("900notes-encryption-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("workspace.db");
        (path.clone(), EncryptionService::new(&path))
    }

    #[test]
    fn enable_keeps_live_plaintext_and_writes_recoverable_snapshot() {
        let (path, service) = fixture();
        std::fs::write(&path, b"first").unwrap();
        service.enable_encryption("old", &path).unwrap();
        assert!(path.exists());
        std::fs::write(&path, b"newer unsaved session").unwrap();
        assert!(service.verify_passphrase("old").unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), b"newer unsaved session");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn clean_shutdown_refreshes_snapshot_and_removes_plaintext() {
        let (path, service) = fixture();
        std::fs::write(&path, b"first").unwrap();
        service.enable_encryption("secret", &path).unwrap();
        std::fs::write(&path, b"latest").unwrap();
        service.re_encrypt_on_shutdown("secret", &path).unwrap();
        assert!(!path.exists());
        assert!(!service.companion(SNAPSHOT_SUFFIX).exists());
        service.decrypt_to_path("secret", &path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"latest");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn restart_replays_published_snapshot_with_real_notes() {
        use crate::db::Database;
        use crate::models::CreatePageInput;

        let (path, service) = fixture();
        let db = Database::open(&path).unwrap();
        let earlier = db
            .create_page(&CreatePageInput {
                parent_id: None,
                title: "Earlier note".to_string(),
                content: None,
                icon: None,
            })
            .unwrap();
        db.checkpoint().unwrap();
        drop(db);
        service.enable_encryption("prior password", &path).unwrap();
        let old_meta = fs::read(service.meta_path()).unwrap();

        let db = Database::open(&path).unwrap();
        let latest = db
            .create_page(&CreatePageInput {
                parent_id: None,
                title: "Latest note".to_string(),
                content: None,
                icon: None,
            })
            .unwrap();
        db.checkpoint().unwrap();
        drop(db);
        let replacement =
            EncryptionService::encrypt_snapshot("next password", &fs::read(&path).unwrap())
                .unwrap();
        service.publish_snapshot(&replacement).unwrap();
        let transaction = service.companion(SNAPSHOT_SUFFIX);

        let restarted = EncryptionService::new(&path);
        assert!(restarted.is_encrypted());
        assert!(matches!(
            restarted.prepare_unlock("prior password", true).unwrap(),
            PreparedUnlock::InvalidPassphrase
        ));
        assert!(transaction.exists());
        // The process stops after projecting ciphertext and before projecting metadata.
        fs::write(service.encrypted_path(), &replacement.ciphertext).unwrap();
        assert_eq!(fs::read(service.meta_path()).unwrap(), old_meta);
        assert!(matches!(
            restarted.prepare_unlock("next password", false).unwrap(),
            PreparedUnlock::RecoveryRequired
        ));

        let PreparedUnlock::Ready {
            recovery_path: Some(backup),
        } = restarted.prepare_unlock("next password", true).unwrap()
        else {
            panic!("expected preserved interrupted files");
        };
        assert!(backup.join("workspace.db.snapshot").is_file());
        assert_eq!(
            fs::read(restarted.meta_path()).unwrap(),
            replacement.meta_json
        );
        assert!(!transaction.exists());
        let db = Database::open(&path).unwrap();
        assert_eq!(
            db.get_page_by_id(&earlier.id).unwrap().title,
            "Earlier note"
        );
        assert_eq!(db.get_page_by_id(&latest.id).unwrap().title, "Latest note");
        drop(db);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn prepublication_failure_leaves_the_committed_pair_and_live_database() {
        let (path, service) = fixture();
        fs::write(&path, b"saved note").unwrap();
        service.enable_encryption("secret", &path).unwrap();
        fs::write(&path, b"new note").unwrap();
        let blocker = service.companion(SNAPSHOT_TEMP_SUFFIX);
        fs::create_dir(&blocker).unwrap();

        assert!(service.re_encrypt_on_shutdown("secret", &path).is_err());
        assert!(!service.companion(SNAPSHOT_SUFFIX).exists());
        let restored = path.with_extension("restored.db");
        service.decrypt_to_path("secret", &restored).unwrap();
        assert_eq!(fs::read(&restored).unwrap(), b"saved note");
        assert_eq!(fs::read(&path).unwrap(), b"new note");

        fs::remove_dir(blocker).unwrap();
        service.re_encrypt_on_shutdown("secret", &path).unwrap();
        service.decrypt_to_path("secret", &restored).unwrap();
        assert_eq!(fs::read(restored).unwrap(), b"new note");
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn published_enable_survives_projection_failure_and_authenticates_the_live_file() {
        let (path, service) = fixture();
        fs::write(&path, b"note").unwrap();
        let blocker = service.companion(PROJECTION_TEMP_SUFFIXES[0]);
        fs::create_dir(&blocker).unwrap();
        service.enable_encryption("secret", &path).unwrap();
        assert!(service.is_encrypted());
        assert!(service.companion(SNAPSHOT_SUFFIX).exists());
        assert!(!service.encrypted_path().exists());
        service.write_integrity_tag("secret", &path).unwrap();

        fs::remove_dir(blocker).unwrap();
        let restarted = EncryptionService::new(&path);
        assert!(matches!(
            restarted.prepare_unlock("secret", false).unwrap(),
            PreparedUnlock::Ready {
                recovery_path: None
            }
        ));
        assert!(!restarted.companion(SNAPSHOT_SUFFIX).exists());
        assert_eq!(fs::read(&path).unwrap(), b"note");
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn published_rotation_adopts_new_passphrase_even_when_projection_fails() {
        let (path, service) = fixture();
        fs::write(&path, b"note").unwrap();
        service.enable_encryption("prior password", &path).unwrap();
        let old_meta = fs::read(service.meta_path()).unwrap();
        let blocker = service.companion(PROJECTION_TEMP_SUFFIXES[1]);
        fs::create_dir(&blocker).unwrap();

        service
            .change_passphrase("prior password", "next password", &path)
            .unwrap();
        assert_eq!(fs::read(service.meta_path()).unwrap(), old_meta);
        assert!(service.companion(SNAPSHOT_SUFFIX).exists());
        assert!(!service.verify_passphrase("prior password").unwrap());
        assert!(service
            .re_encrypt_on_shutdown("prior password", &path)
            .is_err());
        assert_eq!(fs::read(&path).unwrap(), b"note");
        service.write_integrity_tag("next password", &path).unwrap();

        fs::remove_dir(blocker).unwrap();
        assert!(matches!(
            service.prepare_unlock("next password", false).unwrap(),
            PreparedUnlock::Ready {
                recovery_path: None
            }
        ));
        assert!(!service.companion(SNAPSHOT_SUFFIX).exists());
        assert!(!service.verify_passphrase("prior password").unwrap());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn legacy_restart_uses_the_committed_pair_at_each_rename_boundary() {
        let old = EncryptionService::encrypt_snapshot("old", b"earlier note").unwrap();
        let new = EncryptionService::encrypt_snapshot("new", b"latest note").unwrap();
        type LegacyStage<'a> = (&'a [(&'a str, &'a [u8])], bool);
        let stages: [LegacyStage<'_>; 7] = [
            (
                &[
                    (".enc", &old.ciphertext),
                    (".meta", &old.meta_json),
                    (".enc.tmp", &new.ciphertext),
                    (".meta.tmp", &new.meta_json),
                ],
                false,
            ),
            (
                &[
                    (".enc.previous", &old.ciphertext),
                    (".meta", &old.meta_json),
                    (".enc.tmp", &new.ciphertext),
                    (".meta.tmp", &new.meta_json),
                ],
                false,
            ),
            (
                &[
                    (".enc.previous", &old.ciphertext),
                    (".meta.previous", &old.meta_json),
                    (".enc.tmp", &new.ciphertext),
                    (".meta.tmp", &new.meta_json),
                ],
                false,
            ),
            (
                &[
                    (".enc.previous", &old.ciphertext),
                    (".meta.previous", &old.meta_json),
                    (".enc", &new.ciphertext),
                    (".meta.tmp", &new.meta_json),
                ],
                false,
            ),
            (
                &[
                    (".enc.previous", &old.ciphertext),
                    (".meta.previous", &old.meta_json),
                    (".enc", &new.ciphertext),
                    (".meta", &new.meta_json),
                ],
                true,
            ),
            (
                &[(".enc.tmp", &new.ciphertext), (".meta.tmp", &new.meta_json)],
                true,
            ),
            (
                &[(".enc", &new.ciphertext), (".meta.tmp", &new.meta_json)],
                true,
            ),
        ];
        for (files, newer) in stages {
            let (path, service) = fixture();
            for (suffix, bytes) in files {
                fs::write(service.companion(suffix), bytes).unwrap();
            }
            assert!(service.is_encrypted());
            let (current, rejected, plaintext, meta) = if newer {
                ("new", "old", b"latest note" as &[u8], &new.meta_json)
            } else {
                ("old", "new", b"earlier note" as &[u8], &old.meta_json)
            };
            assert!(matches!(
                service.prepare_unlock(rejected, true).unwrap(),
                PreparedUnlock::InvalidPassphrase
            ));

            let PreparedUnlock::Ready {
                recovery_path: Some(backup),
            } = service.prepare_unlock(current, false).unwrap()
            else {
                panic!("expected preserved legacy companions");
            };
            assert_eq!(fs::read(&path).unwrap(), plaintext);
            assert_eq!(&fs::read(service.meta_path()).unwrap(), meta);
            for (suffix, bytes) in files {
                assert_eq!(
                    fs::read(backup.join(format!("workspace.db{suffix}"))).unwrap(),
                    *bytes
                );
            }
            assert!(!service.companion(SNAPSHOT_SUFFIX).exists());
            assert!(LEGACY_STAGING_SUFFIXES
                .iter()
                .all(|suffix| !service.companion(suffix).exists()));
            fs::remove_dir_all(path.parent().unwrap()).unwrap();
        }
    }

    #[test]
    fn incomplete_legacy_companion_keeps_workspace_locked() {
        let (path, service) = fixture();
        fs::write(&path, b"existing live database").unwrap();
        fs::write(service.companion(".enc.tmp"), b"incomplete snapshot").unwrap();
        assert!(service.is_encrypted());
        assert!(service.prepare_unlock("secret", true).is_err());
        assert!(service.enable_encryption("secret", &path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"existing live database");
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn interrupted_disablement_retries_with_the_published_journal() {
        let (path, service) = fixture();
        fs::write(&path, b"note").unwrap();
        service.enable_encryption("secret", &path).unwrap();
        let blocker = service.companion(PROJECTION_TEMP_SUFFIXES[1]);
        fs::create_dir(&blocker).unwrap();

        assert!(service.disable_encryption("secret", &path).is_err());
        assert!(service.is_encrypted());
        assert!(service.companion(SNAPSHOT_SUFFIX).exists());
        assert!(!service.encrypted_path().exists());
        assert!(service.verify_passphrase("secret").unwrap());

        fs::remove_dir(blocker).unwrap();
        service.disable_encryption("secret", &path).unwrap();
        assert!(!service.is_encrypted());
        assert!(!service.companion(SNAPSHOT_SUFFIX).exists());
        assert_eq!(fs::read(&path).unwrap(), b"note");
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn simultaneous_rotations_serialize_passphrase_verification_and_publication() {
        let (path, service) = fixture();
        fs::write(&path, b"note").unwrap();
        service.enable_encryption("prior password", &path).unwrap();
        let barrier = std::sync::Barrier::new(2);
        let phrases = ["first new password", "second new password"];
        let succeeded = std::thread::scope(|scope| {
            let attempts = phrases.map(|phrase| {
                let path = &path;
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    EncryptionService::new(path)
                        .change_passphrase("prior password", phrase, path)
                        .and_then(|commit| commit.confirm_durable("Test rotation published."))
                        .is_ok()
                })
            });
            attempts.map(|attempt| attempt.join().unwrap())
        });
        assert_ne!(succeeded[0], succeeded[1]);
        for (phrase, expected) in phrases.into_iter().zip(succeeded) {
            assert_eq!(service.verify_passphrase(phrase).unwrap(), expected);
        }
        assert!(!service.companion(SNAPSHOT_SUFFIX).exists());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn change_passphrase_preserves_the_live_database() {
        let (path, service) = fixture();
        std::fs::write(&path, b"notes").unwrap();
        service.enable_encryption("old passphrase", &path).unwrap();
        service
            .change_passphrase("old passphrase", "new passphrase", &path)
            .unwrap();
        assert!(path.exists());
        assert!(!service.verify_passphrase("old passphrase").unwrap());
        assert!(service.verify_passphrase("new passphrase").unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), b"notes");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn integrity_tag_detects_swapped_recovery_file() {
        let (path, service) = fixture();
        std::fs::write(&path, b"legitimate plaintext").unwrap();
        service
            .enable_encryption("strong passphrase", &path)
            .unwrap();
        service
            .write_integrity_tag("strong passphrase", &path)
            .unwrap();
        let (snapshot, _) = service.read_snapshot().unwrap();
        let metadata = snapshot.metadata().unwrap();

        // A file we authored passes the integrity check.
        assert!(service
            .verify_integrity_tag("strong passphrase", &path, &metadata)
            .unwrap());

        // An attacker swaps the recovery file. The bound HMAC no longer matches.
        std::fs::write(&path, b"attacker controlled bytes").unwrap();
        assert!(!service
            .verify_integrity_tag("strong passphrase", &path, &metadata)
            .unwrap());

        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn recovery_preserves_database_sidecars_and_snapshot() {
        let (path, service) = fixture();
        std::fs::write(&path, b"snapshot").unwrap();
        service.enable_encryption("passphrase", &path).unwrap();
        std::fs::write(&path, b"interrupted edits").unwrap();
        let wal = PathBuf::from(format!("{}-wal", path.display()));
        std::fs::write(&wal, b"journal edits").unwrap();
        let encrypted = std::fs::read(service.encrypted_path()).unwrap();
        let meta = std::fs::read(service.meta_path()).unwrap();
        assert!(matches!(
            service.prepare_unlock("wrong passphrase", true).unwrap(),
            PreparedUnlock::InvalidPassphrase
        ));
        assert!(matches!(
            service.prepare_unlock("passphrase", false).unwrap(),
            PreparedUnlock::RecoveryRequired
        ));
        assert_eq!(std::fs::read(&path).unwrap(), b"interrupted edits");
        assert_eq!(std::fs::read(&wal).unwrap(), b"journal edits");

        let PreparedUnlock::Ready {
            recovery_path: Some(backup),
        } = service.prepare_unlock("passphrase", true).unwrap()
        else {
            panic!("expected preserved recovery files");
        };
        assert!(!wal.exists());
        assert_eq!(std::fs::read(&path).unwrap(), b"snapshot");
        assert_eq!(
            std::fs::read(backup.join("workspace.db")).unwrap(),
            b"interrupted edits"
        );
        assert_eq!(
            std::fs::read(backup.join("workspace.db-wal")).unwrap(),
            b"journal edits"
        );
        assert_eq!(
            std::fs::read(backup.join("workspace.db.enc")).unwrap(),
            encrypted
        );
        assert_eq!(
            std::fs::read(backup.join("workspace.db.meta")).unwrap(),
            meta
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn recovery_copy_failure_leaves_interrupted_files_in_place() {
        let (path, service) = fixture();
        std::fs::write(&path, b"snapshot").unwrap();
        service.enable_encryption("passphrase", &path).unwrap();
        std::fs::write(&path, b"interrupted edits").unwrap();
        let wal = service.recovery_sidecars().next().unwrap();
        std::fs::create_dir(&wal).unwrap();

        assert!(service.prepare_unlock("passphrase", true).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"interrupted edits");
        assert!(wal.is_dir());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn malformed_workspace_metadata_returns_errors() {
        let (path, service) = fixture();
        std::fs::write(&path, b"snapshot").unwrap();
        service.enable_encryption("passphrase", &path).unwrap();
        let mut meta = service.read_snapshot().unwrap().0.metadata().unwrap();
        meta.nonce = BASE64.encode([0u8; 11]);
        std::fs::write(service.meta_path(), serde_json::to_string(&meta).unwrap()).unwrap();
        assert!(service.verify_passphrase("passphrase").is_err());
        assert!(service.decrypt_to_path("passphrase", &path).is_err());
        meta.nonce = BASE64.encode([0u8; NONCE_LEN]);
        meta.salt = BASE64.encode([0u8; 2]);
        std::fs::write(service.meta_path(), serde_json::to_string(&meta).unwrap()).unwrap();
        assert!(service.verify_passphrase("passphrase").is_err());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn validate_passphrase_rejects_short_input() {
        assert!(validate_passphrase("short").is_err());
        assert!(validate_passphrase("elevenchars").is_err()); // 11 chars
        assert!(validate_passphrase("strongpass12").is_ok()); // exactly 12
        assert!(validate_passphrase("a very strong passphrase").is_ok());
    }
}

/// Version byte prefix used by [`encrypt_data`] to record the KDF scheme. The
/// legacy format had no prefix (`salt || nonce || ciphertext`), so a leading
/// 0x02 unambiguously marks the new format while remaining readable for old
/// blobs (whose salt's first byte is uniformly random and matches 0x02 with
/// only ~0.4% probability — decrypt still falls back gracefully on failure).
const ENCRYPTED_DATA_VERSION: u8 = 0x02;

pub fn encrypt_data(plaintext: &[u8], passphrase: &str) -> Result<Vec<u8>, String> {
    let salt = random_bytes(SALT_LEN);
    let key = kdf::derive_key(passphrase, &salt);
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| format!("AES init: {e}"))?;

    let nonce_bytes = random_bytes(NONCE_LEN);
    let nonce = Nonce::from_slice(&nonce_bytes);

    let ciphertext = cipher
        .encrypt(nonce, plaintext)
        .map_err(|e| format!("AES encrypt: {e}"))?;

    let mut result = Vec::with_capacity(1 + salt.len() + nonce_bytes.len() + ciphertext.len());
    result.push(ENCRYPTED_DATA_VERSION);
    result.extend_from_slice(&salt);
    result.extend_from_slice(&nonce_bytes);
    result.extend_from_slice(&ciphertext);

    Ok(result)
}

pub fn decrypt_data(data: &[u8], passphrase: &str) -> Result<Vec<u8>, String> {
    // New format: [0x02][salt][nonce][ciphertext].
    if data.len() > 1 + SALT_LEN + NONCE_LEN && data[0] == ENCRYPTED_DATA_VERSION {
        let salt = &data[1..1 + SALT_LEN];
        let nonce_bytes = &data[1 + SALT_LEN..1 + SALT_LEN + NONCE_LEN];
        let ciphertext = &data[1 + SALT_LEN + NONCE_LEN..];

        let key = kdf::derive_key(passphrase, salt);
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| format!("AES init: {e}"))?;
        let nonce = Nonce::from_slice(nonce_bytes);
        return cipher
            .decrypt(nonce, ciphertext)
            .map_err(|_| "Invalid passphrase or corrupted data".to_string());
    }

    // Legacy format (no version prefix): [salt][nonce][ciphertext].
    if data.len() < SALT_LEN + NONCE_LEN {
        return Err("Data too short".to_string());
    }

    let salt = &data[..SALT_LEN];
    let nonce_bytes = &data[SALT_LEN..SALT_LEN + NONCE_LEN];
    let ciphertext = &data[SALT_LEN + NONCE_LEN..];

    let key = kdf::derive_key_legacy(passphrase, salt);
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| format!("AES init: {e}"))?;

    let nonce = Nonce::from_slice(nonce_bytes);
    cipher
        .decrypt(nonce, ciphertext)
        .map_err(|_| "Invalid passphrase or corrupted data".to_string())
}
