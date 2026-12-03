use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

use crate::db::Database;
use crate::models::*;
use crate::services::kdf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareBundle {
    pub version: String,
    pub exported_at: String,
    pub pages: Vec<Page>,
    pub tags: Vec<Tag>,
    pub page_tags: HashMap<String, Vec<String>>,
    pub page_properties: HashMap<String, Vec<PageProperty>>,
    pub attachments_meta: Vec<AttachmentMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentMeta {
    pub id: String,
    pub page_id: String,
    pub filename: String,
    pub mime_type: String,
    pub file_size: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncryptedBundle {
    pub version: String,
    pub salt: String,
    pub nonce: String,
    pub ciphertext: String,
}

pub fn export_share_bundle(
    db: &Database,
    page_ids: &[String],
) -> Result<ShareBundle, crate::db::DbError> {
    let mut pages = Vec::new();
    let mut page_tags: HashMap<String, Vec<String>> = HashMap::new();
    let mut page_properties: HashMap<String, Vec<PageProperty>> = HashMap::new();
    let attachments_meta = Vec::new();

    let mut selected = HashSet::new();
    for page_id in page_ids {
        if !selected.insert(page_id) {
            continue;
        }
        let page = db.get_page_by_id(page_id)?;
        pages.push(page);

        let tags = db.get_page_tags(page_id)?;
        page_tags.insert(
            page_id.to_string(),
            tags.iter().map(|t| t.id.clone()).collect(),
        );

        let props = db.get_page_properties(page_id)?;
        page_properties.insert(page_id.to_string(), props);
    }

    // Collect unique tag IDs
    let mut tag_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    for ids in page_tags.values() {
        for id in ids.iter() {
            tag_ids.insert(id.clone());
        }
    }

    let all_tags = db.get_all_tags()?;
    let tags: Vec<Tag> = all_tags
        .into_iter()
        .filter(|t| tag_ids.contains(&t.id))
        .collect();

    Ok(ShareBundle {
        version: "1.0.0".to_string(),
        exported_at: chrono::Utc::now().to_rfc3339(),
        pages,
        tags,
        page_tags,
        page_properties,
        attachments_meta,
    })
}

pub fn import_share_bundle(
    db: &Database,
    bundle: &ShareBundle,
) -> Result<usize, crate::db::DbError> {
    use crate::db::DbError;

    let mut page_ids = HashSet::new();
    for page in &bundle.pages {
        if page.id.is_empty() || !page_ids.insert(page.id.as_str()) {
            return Err(DbError::InvalidInput("Duplicate or empty page ID".into()));
        }
    }
    for (page_id, props) in &bundle.page_properties {
        if !page_ids.contains(page_id.as_str()) || props.iter().any(|p| p.page_id != *page_id) {
            return Err(DbError::InvalidInput(
                "Property does not belong to a bundled page".into(),
            ));
        }
    }
    if bundle
        .page_tags
        .keys()
        .any(|id| !page_ids.contains(id.as_str()))
        || bundle
            .attachments_meta
            .iter()
            .any(|a| !page_ids.contains(a.page_id.as_str()))
    {
        return Err(DbError::InvalidInput(
            "Metadata does not belong to a bundled page".into(),
        ));
    }
    let tag_ids: HashSet<&str> = bundle.tags.iter().map(|t| t.id.as_str()).collect();
    let tag_names: HashSet<&str> = bundle.tags.iter().map(|t| t.name.as_str()).collect();
    if tag_ids.len() != bundle.tags.len()
        || tag_names.len() != bundle.tags.len()
        || bundle
            .page_tags
            .values()
            .flatten()
            .any(|id| !tag_ids.contains(id.as_str()))
    {
        return Err(DbError::InvalidInput(
            "Invalid bundled tag references".into(),
        ));
    }
    // Parents outside a selected subtree are detached. Reject cycles inside it.
    let parents: HashMap<&str, Option<&str>> = bundle
        .pages
        .iter()
        .map(|p| (p.id.as_str(), p.parent_id.as_deref()))
        .collect();
    let mut checked = HashSet::new();
    for page in &bundle.pages {
        let mut seen = HashSet::new();
        let mut current = Some(page.id.as_str());
        while let Some(id) = current {
            if checked.contains(id) {
                break;
            }
            if !seen.insert(id) {
                return Err(DbError::InvalidInput("Cyclic page hierarchy".into()));
            }
            current = parents
                .get(id)
                .copied()
                .flatten()
                .filter(|parent| page_ids.contains(parent));
        }
        checked.extend(seen);
    }

    db.begin_transaction()?;
    let result = (|| {
        db.conn_execute("PRAGMA defer_foreign_keys = ON", &[])?;
        let mut id_remap = HashMap::new();
        let mut reserved: HashSet<String> = bundle.pages.iter().map(|p| p.id.clone()).collect();
        for page in &bundle.pages {
            let id = if db.page_exists(&page.id)? {
                loop {
                    let candidate = uuid::Uuid::new_v4().to_string();
                    if !reserved.contains(&candidate) && !db.page_exists(&candidate)? {
                        reserved.insert(candidate.clone());
                        break candidate;
                    }
                }
            } else {
                page.id.clone()
            };
            id_remap.insert(page.id.clone(), id);
        }
        for page in &bundle.pages {
            let imported_parent = page
                .parent_id
                .as_ref()
                .and_then(|p| id_remap.get(p))
                .cloned();
            db.upsert_page_from_sync(&PageSyncMeta {
                id: id_remap[&page.id].clone(),
                title: page.title.clone(),
                content: page.content.clone(),
                parent_id: imported_parent,
                icon: page.icon.clone(),
                cover_color: page.cover_color.clone(),
                created_at: page.created_at.clone(),
                updated_at: page.updated_at.clone(),
                deleted_at: page.deleted_at.clone(),
                pinned: page.pinned,
                sort_order: page.sort_order,
            })?;
        }
        let local_tags = db.get_all_tags()?;
        let mut used_tag_ids: HashSet<String> = local_tags.iter().map(|t| t.id.clone()).collect();
        let mut tag_remap = HashMap::new();
        for tag in &bundle.tags {
            let mapped = if let Some(existing) = local_tags.iter().find(|t| t.name == tag.name) {
                existing.id.clone()
            } else {
                let mut id = tag.id.clone();
                while used_tag_ids.contains(&id) {
                    id = uuid::Uuid::new_v4().to_string();
                }
                db.conn_execute(
                    "INSERT INTO tags (id, name, color, created_at) VALUES (?1, ?2, ?3, ?4)",
                    rusqlite::params![id, tag.name, tag.color, tag.created_at],
                )?;
                used_tag_ids.insert(id.clone());
                id
            };
            tag_remap.insert(tag.id.clone(), mapped);
        }
        for (page_id, tag_ids) in &bundle.page_tags {
            for tag_id in tag_ids {
                db.conn_execute(
                    "INSERT OR IGNORE INTO page_tags (page_id, tag_id) VALUES (?1, ?2)",
                    rusqlite::params![id_remap[page_id], tag_remap[tag_id]],
                )?;
            }
        }
        for (page_id, props) in &bundle.page_properties {
            for prop in props {
                db.set_page_property(&SetPropertyInput {
                    page_id: id_remap[page_id].clone(),
                    key: prop.key.clone(),
                    value: prop.value.clone(),
                })?;
            }
        }
        for page in &bundle.pages {
            db.rebuild_links_for_page(&id_remap[&page.id], &page.content)?;
        }
        let imported_ids: Vec<&str> = bundle
            .pages
            .iter()
            .map(|p| id_remap[&p.id].as_str())
            .collect();
        db.resolve_unresolved_links_to_pages(&imported_ids)?;
        Ok(bundle.pages.len())
    })();
    match result {
        Ok(count) => match db.commit_transaction() {
            Ok(()) => Ok(count),
            Err(error) => {
                let _ = db.rollback_transaction();
                Err(error)
            }
        },
        Err(error) => {
            let _ = db.rollback_transaction();
            Err(error)
        }
    }
}

fn derive_key_for(version: &str, passphrase: &str, salt: &[u8]) -> [u8; 32] {
    kdf::derive_key_for_version(version, passphrase, salt)
}

pub fn encrypt_bundle(bundle: &ShareBundle, passphrase: &str) -> Result<String, String> {
    let json = serde_json::to_vec(bundle).map_err(|e| format!("Serialize: {e}"))?;

    let mut salt = [0u8; 32];
    getrandom::getrandom(&mut salt).map_err(|e| format!("CSPRNG: {e}"))?;
    let key = derive_key_for(kdf::KDF_VERSION, passphrase, &salt);
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| format!("AES init: {e}"))?;

    let mut nonce_bytes = [0u8; 12];
    getrandom::getrandom(&mut nonce_bytes).map_err(|e| format!("CSPRNG: {e}"))?;
    let nonce = Nonce::from_slice(&nonce_bytes);

    let ciphertext = cipher
        .encrypt(nonce, json.as_ref())
        .map_err(|e| format!("AES encrypt: {e}"))?;

    let enc = EncryptedBundle {
        version: kdf::KDF_VERSION.to_string(),
        salt: BASE64.encode(salt),
        nonce: BASE64.encode(&nonce_bytes[..12]),
        ciphertext: BASE64.encode(&ciphertext),
    };

    serde_json::to_string_pretty(&enc).map_err(|e| format!("Serialize enc: {e}"))
}

pub fn decrypt_bundle(enc_str: &str, passphrase: &str) -> Result<ShareBundle, String> {
    let enc: EncryptedBundle =
        serde_json::from_str(enc_str).map_err(|e| format!("Parse encrypted bundle: {e}"))?;

    let salt = BASE64
        .decode(&enc.salt)
        .map_err(|e| format!("Decode salt: {e}"))?;
    let nonce_bytes = BASE64
        .decode(&enc.nonce)
        .map_err(|e| format!("Decode nonce: {e}"))?;
    let ciphertext = BASE64
        .decode(&enc.ciphertext)
        .map_err(|e| format!("Decode ciphertext: {e}"))?;

    if enc.version != kdf::LEGACY_KDF_VERSION && enc.version != kdf::KDF_VERSION {
        return Err("Unsupported encrypted bundle version".into());
    }
    if salt.len() != 32 || nonce_bytes.len() != 12 || ciphertext.len() < 16 {
        return Err("Invalid encrypted bundle parameters".into());
    }

    let key = derive_key_for(&enc.version, passphrase, &salt);
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| format!("AES init: {e}"))?;

    let nonce = Nonce::from_slice(&nonce_bytes);
    let plaintext = cipher
        .decrypt(nonce, ciphertext.as_ref())
        .map_err(|_| "Invalid passphrase or corrupted bundle".to_string())?;

    serde_json::from_slice(&plaintext).map_err(|e| format!("Deserialize bundle: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use std::path::Path;

    fn page(id: &str, title: &str, content: &str, updated_at: &str) -> Page {
        Page {
            id: id.to_string(),
            parent_id: None,
            title: title.to_string(),
            content: content.to_string(),
            icon: None,
            cover_color: None,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: updated_at.to_string(),
            deleted_at: None,
            pinned: false,
            sort_order: 0,
        }
    }

    fn bundle(pages: Vec<Page>) -> ShareBundle {
        ShareBundle {
            version: "1.0.0".to_string(),
            exported_at: "2026-01-01T00:00:00Z".to_string(),
            pages,
            tags: Vec::new(),
            page_tags: HashMap::new(),
            page_properties: HashMap::new(),
            attachments_meta: Vec::new(),
        }
    }

    #[test]
    fn import_remaps_colliding_page_ids_instead_of_overwriting() {
        let db = Database::open(Path::new(":memory:")).unwrap();
        // Local page already owns id "existing".
        db.upsert_page_from_sync(&crate::models::PageSyncMeta {
            id: "existing".to_string(),
            title: "Local title".to_string(),
            content: r#"{"type":"doc"}"#.to_string(),
            parent_id: None,
            icon: None,
            cover_color: None,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
            deleted_at: None,
            pinned: false,
            sort_order: 0,
        })
        .unwrap();

        // Crafted bundle reuses "existing" with a hostile future timestamp and
        // also brings a genuinely new page "fresh".
        let crafted = bundle(vec![
            page(
                "existing",
                "Hostile overwrite",
                r#"{"type":"doc","evil":true}"#,
                "9999-01-01T00:00:00Z",
            ),
            page(
                "fresh",
                "New page",
                r#"{"type":"doc"}"#,
                "2026-06-01T00:00:00Z",
            ),
        ]);

        let count = import_share_bundle(&db, &crafted).unwrap();
        assert_eq!(count, 2);

        // The local page must be untouched.
        let local = db.get_page_by_id("existing").unwrap();
        assert_eq!(local.title, "Local title");
        assert_eq!(local.content, r#"{"type":"doc"}"#);

        // The imported "existing" content landed under a new remapped id.
        let imported = db
            .get_all_pages()
            .unwrap()
            .into_iter()
            .find(|p| p.title == "Hostile overwrite")
            .expect("imported page was added with a fresh id");
        assert_ne!(imported.id, "existing");

        // The non-colliding page imported unchanged.
        assert!(db.get_page_by_id("fresh").is_ok());
    }
    #[test]
    fn invalid_envelopes_return_errors() {
        let empty = bundle(vec![]);
        let encrypted = encrypt_bundle(&empty, "password").unwrap();
        assert!(decrypt_bundle(&encrypted, "password").is_ok());
        for (field, value) in [
            ("salt", BASE64.encode([0u8; 1])),
            ("nonce", BASE64.encode([0u8; 1])),
            ("ciphertext", BASE64.encode([0u8; 1])),
            ("version", "9.0.0".into()),
        ] {
            let mut input: serde_json::Value = serde_json::from_str(&encrypted).unwrap();
            input[field] = value.into();
            assert!(decrypt_bundle(&input.to_string(), "password").is_err());
        }
        let salt = [7u8; 32];
        let nonce = [8u8; 12];
        let cipher =
            Aes256Gcm::new_from_slice(&derive_key_for(kdf::LEGACY_KDF_VERSION, "password", &salt))
                .unwrap();
        let ciphertext = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                serde_json::to_vec(&empty).unwrap().as_ref(),
            )
            .unwrap();
        let legacy = EncryptedBundle {
            version: kdf::LEGACY_KDF_VERSION.into(),
            salt: BASE64.encode(salt),
            nonce: BASE64.encode(nonce),
            ciphertext: BASE64.encode(ciphertext),
        };
        assert!(decrypt_bundle(&serde_json::to_string(&legacy).unwrap(), "password").is_ok());
    }

    #[test]
    fn validates_metadata_and_imports_selected_children_before_parents() {
        let db = Database::open(Path::new(":memory:")).unwrap();
        let local = page("local", "Local", "", "2026-01-01");
        import_share_bundle(&db, &bundle(vec![local])).unwrap();
        let mut bad = bundle(vec![page("fresh", "Fresh", "", "2026-01-01")]);
        bad.page_properties.insert(
            "local".into(),
            vec![PageProperty {
                id: "p".into(),
                page_id: "local".into(),
                key: "k".into(),
                value: "v".into(),
                sort_order: 0,
            }],
        );
        assert!(import_share_bundle(&db, &bad).is_err());
        assert!(db.get_page_by_id("fresh").is_err());
        assert!(db.get_page_properties("local").unwrap().is_empty());

        let mut child = page("child", "Child", "", "2026-01-01");
        child.parent_id = Some("parent".into());
        let mut parent = page("parent", "Parent", "", "2026-01-01");
        parent.parent_id = Some("local".into());
        assert_eq!(
            import_share_bundle(&db, &bundle(vec![child, parent])).unwrap(),
            2
        );
        assert_eq!(
            db.get_page_by_id("child").unwrap().parent_id.as_deref(),
            Some("parent")
        );
        assert_eq!(db.get_page_by_id("parent").unwrap().parent_id, None);
    }

    #[test]
    fn failed_commit_rolls_back_all_imported_data() {
        let db = Database::open(Path::new(":memory:")).unwrap();
        db.conn_execute(
            "INSERT INTO tags (id, name, created_at) VALUES (?1, ?2, ?3)",
            rusqlite::params!["local-tag", "same-name", "2026-01-01"],
        )
        .unwrap();
        db.conn_execute("CREATE TRIGGER reject_page_tag BEFORE INSERT ON page_tags BEGIN SELECT RAISE(ABORT, 'test failure'); END", &[]).unwrap();
        let mut data = bundle(vec![page("new", "New", "", "2026-01-01")]);
        data.tags.push(Tag {
            id: "other-tag".into(),
            name: "same-name".into(),
            color: None,
            created_at: "2026-01-01".into(),
        });
        data.page_tags
            .insert("new".into(), vec!["other-tag".into()]);
        assert!(import_share_bundle(&db, &data).is_err());
        assert!(db.get_page_by_id("new").is_err());
        assert_eq!(db.get_all_tags().unwrap().len(), 1);
    }
    #[test]
    fn resolves_new_targets_without_retargeting_existing_links_and_exports_unique_pages() {
        let db = Database::open(Path::new(":memory:")).unwrap();
        let source = page("source", "Source", "[[Missing]] [[Known]]", "2026-01-01");
        let known = page("known", "Known", "", "2026-01-01");
        import_share_bundle(&db, &bundle(vec![source, known])).unwrap();
        let existing = db.get_outgoing_links("source").unwrap();
        assert_eq!(existing.len(), 1);
        assert_eq!(existing[0].target_page_id, "known");
        let old_link_id = existing[0].id.clone();
        let imported = bundle(vec![
            page("missing", "Missing", "", "2026-01-01"),
            page("other", "Known", "", "2026-01-01"),
        ]);
        import_share_bundle(&db, &imported).unwrap();
        let links = db.get_outgoing_links("source").unwrap();
        assert_eq!(links.len(), 2);
        assert!(links.iter().any(|l| l.target_page_id == "missing"));
        assert!(links
            .iter()
            .any(|l| l.id == old_link_id && l.target_page_id == "known"));
        let export = export_share_bundle(&db, &["source".into(), "source".into()]).unwrap();
        assert_eq!(export.pages.len(), 1);
        assert_eq!(import_share_bundle(&db, &export).unwrap(), 1);
    }
}
