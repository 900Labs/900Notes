use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use tauri::{AppHandle, Manager, State};

use crate::services::encryption::{EncryptionService, PreparedUnlock};
use crate::AppState;
use std::sync::atomic::Ordering;

fn get_encryption_service(app: &AppHandle) -> Result<EncryptionService, String> {
    let state = app.state::<AppState>();
    let db_path = state
        .active_db_path
        .lock()
        .map_err(|e| e.to_string())?
        .clone();
    Ok(EncryptionService::new(&db_path))
}

#[tauri::command]
pub fn is_encryption_enabled(app: AppHandle) -> Result<bool, String> {
    let service = get_encryption_service(&app)?;
    Ok(service.is_encrypted())
}

#[tauri::command]
pub fn enable_encryption(passphrase: String, state: State<'_, AppState>) -> Result<(), String> {
    crate::services::encryption::validate_passphrase(&passphrase)?;
    let db_path = state.active_db_path.lock().map_err(|e| e.to_string())?;
    let service = EncryptionService::new(&db_path);

    let db = state.db.lock().map_err(|e| e.to_string())?;
    let mut cached_passphrase = state.passphrase.lock().map_err(|e| e.to_string())?;
    db.checkpoint().map_err(|e| e.to_string())?;

    let commit = service.enable_encryption(&passphrase, &db_path)?;
    // The live plaintext now reflects a state we authored; bind it to the
    // snapshot so a later unlock can tell it apart from a swapped file.
    let _ = service.write_integrity_tag(&passphrase, &db_path);

    *cached_passphrase = Some(passphrase);
    state.workspace_locked.store(false, Ordering::Release);

    commit.confirm_durable("Encryption is enabled for this session.")
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnlockResult {
    unlocked: bool,
    recovery_path: Option<String>,
}

#[tauri::command]
pub fn unlock_database(
    passphrase: String,
    recover_snapshot: Option<bool>,
    state: State<'_, AppState>,
) -> Result<UnlockResult, String> {
    let db_path = state.active_db_path.lock().map_err(|e| e.to_string())?;
    let service = EncryptionService::new(&db_path);

    let recovery_path =
        match service.prepare_unlock(&passphrase, recover_snapshot.unwrap_or(false))? {
            PreparedUnlock::InvalidPassphrase => {
                return Ok(UnlockResult {
                    unlocked: false,
                    recovery_path: None,
                });
            }
            PreparedUnlock::RecoveryRequired => return Err("RECOVERY_REQUIRED".to_string()),
            PreparedUnlock::Ready { recovery_path } => {
                recovery_path.map(|path| path.display().to_string())
            }
        };

    let database = crate::db::Database::open(&db_path).map_err(|e| match &recovery_path {
        Some(path) => format!("Open decrypted DB: {e}. Preserved files: {path}"),
        None => format!("Open decrypted DB: {e}"),
    })?;

    *state.db.lock().map_err(|e| e.to_string())? = database;
    *state.passphrase.lock().map_err(|e| e.to_string())? = Some(passphrase.clone());
    state.workspace_locked.store(false, Ordering::Release);

    // Refresh the integrity sidecar so the file we just opened is trusted for
    // the remainder of this session.
    let _ = service.write_integrity_tag(&passphrase, &db_path);

    if let Err(error) = crate::start_web_clipper(&state) {
        eprintln!("Failed to start web clipper server after unlock: {error}");
    }

    Ok(UnlockResult {
        unlocked: true,
        recovery_path,
    })
}

#[tauri::command]
pub fn disable_encryption(passphrase: String, state: State<'_, AppState>) -> Result<(), String> {
    let db_path = state.active_db_path.lock().map_err(|e| e.to_string())?;
    let service = EncryptionService::new(&db_path);

    let mut db = state.db.lock().map_err(|e| e.to_string())?;
    let mut cached_passphrase = state.passphrase.lock().map_err(|e| e.to_string())?;
    db.checkpoint().map_err(|e| e.to_string())?;

    let commit = service.disable_encryption(&passphrase, &db_path)?;
    *cached_passphrase = None;

    let database =
        crate::db::Database::open(&db_path).map_err(|e| format!("Open plain DB: {e}"))?;
    *db = database;
    drop(db);
    state.workspace_locked.store(false, Ordering::Release);

    if let Err(error) = crate::start_web_clipper(&state) {
        eprintln!("Failed to start web clipper server after disabling encryption: {error}");
    }

    commit.confirm_durable("Encryption is disabled for this session.")
}

#[tauri::command]
pub fn change_passphrase(
    old_passphrase: String,
    new_passphrase: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let db_path = state.active_db_path.lock().map_err(|e| e.to_string())?;
    let service = EncryptionService::new(&db_path);

    crate::services::encryption::validate_passphrase(&new_passphrase)?;

    let db = state.db.lock().map_err(|e| e.to_string())?;
    let mut cached_passphrase = state.passphrase.lock().map_err(|e| e.to_string())?;
    db.checkpoint().map_err(|e| e.to_string())?;

    let commit = service.change_passphrase(&old_passphrase, &new_passphrase, &db_path)?;
    // Re-bind the integrity sidecar to the freshly written snapshot.
    let _ = service.write_integrity_tag(&new_passphrase, &db_path);
    *cached_passphrase = Some(new_passphrase);

    commit.confirm_durable("The new passphrase is active for this session.")
}

#[tauri::command]
pub fn verify_passphrase(passphrase: String, app: AppHandle) -> Result<bool, String> {
    let service = get_encryption_service(&app)?;
    service.verify_passphrase(&passphrase)
}

#[tauri::command]
pub fn export_encrypted_workspace(
    passphrase: String,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let db = state.db.lock().map_err(|e| e.to_string())?;
    let export =
        crate::services::export_import::export_workspace(&db).map_err(|e| e.to_string())?;
    let json = serde_json::to_vec(&export).map_err(|e| format!("Serialize: {e}"))?;
    let encrypted = crate::services::encryption::encrypt_data(&json, &passphrase)?;
    let encoded = BASE64.encode(&encrypted);
    Ok(encoded)
}

#[tauri::command]
pub fn import_encrypted_workspace(
    encrypted_data: String,
    passphrase: String,
    state: State<'_, AppState>,
) -> Result<usize, String> {
    let decoded = BASE64
        .decode(&encrypted_data)
        .map_err(|e| format!("Decode: {e}"))?;
    let plaintext = crate::services::encryption::decrypt_data(&decoded, &passphrase)?;
    let export: crate::services::export_import::WorkspaceExport =
        serde_json::from_slice(&plaintext).map_err(|e| format!("Deserialize: {e}"))?;
    crate::commands::export_import::restore_workspace_state(&export, &state)
}
