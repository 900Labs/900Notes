use crate::db::Database;
use crate::models::{CreateAttachmentInput, CreatePageInput, Page, UpdatePageInput};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::path::{Component, PathBuf};

pub struct ImportResult {
    pub pages_created: usize,
    pub errors: Vec<String>,
}

fn create_page_from_content(
    db: &Database,
    title: String,
    content: String,
    parent_id: Option<String>,
) -> Result<Page, String> {
    let input = CreatePageInput {
        title,
        content: Some(content),
        parent_id,
        icon: None,
    };
    db.create_page(&input).map_err(|e| e.to_string())
}

fn paragraph(text: &str) -> Value {
    if text.is_empty() {
        json!({ "type": "paragraph" })
    } else {
        json!({ "type": "paragraph", "content": [{ "type": "text", "text": text }] })
    }
}

fn heading(level: u64, text: &str) -> Value {
    if text.is_empty() {
        json!({ "type": "heading", "attrs": { "level": level } })
    } else {
        json!({ "type": "heading", "attrs": { "level": level }, "content": [{ "type": "text", "text": text }] })
    }
}

fn bullet_list(items: &[String]) -> Value {
    let list_items: Vec<Value> = items
        .iter()
        .map(|item| {
            json!({
                "type": "list_item",
                "content": [paragraph(item)]
            })
        })
        .collect();
    json!({
        "type": "bullet_list",
        "content": list_items
    })
}

fn build_doc(nodes: Vec<Value>) -> String {
    json!({
        "type": "doc",
        "content": nodes
    })
    .to_string()
}

pub fn import_evernote_enex(db: &Database, enex_content: &str) -> ImportResult {
    let mut pages_created = 0;
    let mut errors = Vec::new();

    let parsed = match roxmltree::Document::parse(enex_content) {
        Ok(doc) => doc,
        Err(e) => {
            errors.push(format!("XML parse error: {}", e));
            return ImportResult {
                pages_created,
                errors,
            };
        }
    };

    for note in parsed.descendants().filter(|n| n.has_tag_name("note")) {
        let title = note
            .descendants()
            .find(|n| n.has_tag_name("title"))
            .and_then(|n| n.text())
            .unwrap_or("Untitled")
            .to_string();

        let content_html = note
            .descendants()
            .find(|n| n.has_tag_name("content"))
            .and_then(|n| n.text())
            .unwrap_or("")
            .to_string();

        let nodes = html_to_prosemirror(&content_html);
        let content = build_doc(nodes);

        match create_page_from_content(db, title, content, None) {
            Ok(_) => pages_created += 1,
            Err(e) => errors.push(format!("Failed to create page: {}", e)),
        }
    }

    ImportResult {
        pages_created,
        errors,
    }
}

pub fn import_notion_export(db: &Database, dir_path: &str) -> ImportResult {
    import_markdown_directory(db, dir_path)
}

pub fn import_obsidian_vault(db: &Database, dir_path: &str) -> ImportResult {
    import_markdown_directory(db, dir_path)
}

// Both formats use flat pages today, even when their files are in folders.
// Do not follow symlinks: vaults can contain cycles or point outside the export.
fn import_markdown_directory(db: &Database, dir_path: &str) -> ImportResult {
    let mut result = ImportResult {
        pages_created: 0,
        errors: Vec::new(),
    };
    let dir = Path::new(dir_path);
    if !dir.is_dir() {
        result.errors.push(format!("Not a directory: {}", dir_path));
        return result;
    }

    let root_dir = match cap_std::fs::Dir::open_ambient_dir(dir, cap_std::ambient_authority()) {
        Ok(root) => root,
        Err(e) => {
            result
                .errors
                .push(format!("Failed to open directory: {}", e));
            return result;
        }
    };
    let index = match build_asset_index(&root_dir) {
        Ok(index) => index,
        Err(e) => {
            result.errors.push(format!("Failed to index vault: {}", e));
            HashMap::new()
        }
    };
    fn walk(
        root_cap: &cap_std::fs::Dir,
        index: &HashMap<String, Vec<PathBuf>>,
        root: &Path,
        dir: &Path,
        db: &Database,
        result: &mut ImportResult,
    ) {
        let relative = dir.strip_prefix(root).unwrap_or(Path::new(""));
        let directory = if relative.as_os_str().is_empty() {
            root_cap.try_clone()
        } else {
            root_cap.open_dir(relative)
        };
        let directory = match directory {
            Ok(d) => d,
            Err(e) => {
                result
                    .errors
                    .push(format!("Failed to open {:?}: {}", dir, e));
                return;
            }
        };
        let entries = match directory.entries() {
            Ok(entries) => entries,
            Err(e) => {
                result
                    .errors
                    .push(format!("Failed to read {:?}: {}", dir, e));
                return;
            }
        };
        let mut entries: Vec<_> = entries.collect();
        entries.sort_by_key(|e| e.as_ref().map(|e| e.file_name()).unwrap_or_default());
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    result
                        .errors
                        .push(format!("Failed to read entry in {:?}: {}", dir, e));
                    continue;
                }
            };
            let path = dir.join(entry.file_name());
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(e) => {
                    result
                        .errors
                        .push(format!("Failed to inspect {:?}: {}", path, e));
                    continue;
                }
            };
            if kind.is_dir() {
                walk(root_cap, index, root, &path, db, result);
            } else if kind.is_file() && path.extension().and_then(|e| e.to_str()) == Some("md") {
                let content = match root_cap.read_to_string(path.strip_prefix(root).unwrap()) {
                    Ok(content) => content,
                    Err(e) => {
                        result
                            .errors
                            .push(format!("Failed to read {:?}: {}", path, e));
                        continue;
                    }
                };
                let title = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Untitled")
                    .to_string();
                if let Err(e) = db.begin_transaction() {
                    result
                        .errors
                        .push(format!("Failed to start import for {:?}: {}", path, e));
                    continue;
                }
                let outcome = (|| -> Result<(), String> {
                    let page = create_page_from_content(
                        db,
                        title,
                        build_doc(markdown_text_to_prosemirror(&content)),
                        None,
                    )?;
                    let nodes = import_linked_assets(
                        db,
                        AssetSource {
                            root_cap,
                            index,
                            root,
                        },
                        &path,
                        &page.id,
                        &content,
                        &mut result.errors,
                    )?;
                    db.update_page(&UpdatePageInput {
                        id: page.id,
                        title: None,
                        content: Some(build_doc(nodes)),
                        icon: None,
                        cover_color: None,
                        pinned: None,
                    })
                    .map_err(|e| e.to_string())?;
                    Ok(())
                })();
                match outcome {
                    Ok(()) => match db.commit_transaction() {
                        Ok(()) => result.pages_created += 1,
                        Err(e) => {
                            let _ = db.rollback_transaction();
                            result
                                .errors
                                .push(format!("Failed to commit page for {:?}: {}", path, e));
                        }
                    },
                    Err(e) => {
                        let _ = db.rollback_transaction();
                        result
                            .errors
                            .push(format!("Failed to import page for {:?}: {}", path, e));
                    }
                }
            }
        }
    }
    walk(&root_dir, &index, dir, dir, db, &mut result);
    result
}

// Decode URL-escaped export paths without treating plus as a space.
fn decode_path(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if i + 2 >= b.len() {
                return None;
            }
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

// Collect link targets in source order. The original Markdown remains in the
// document, including labels and links that are not attachments.
fn local_links(line: &str) -> Vec<(String, String, bool, bool)> {
    let mut found = Vec::new();
    let mut offset = 0;
    while offset < line.len() {
        let Some(rel) = line[offset..].find('[') else {
            break;
        };
        let start = offset + rel;
        let embed = start > 0 && line.as_bytes()[start - 1] == b'!';
        if line[start..].starts_with("[[") {
            if let Some(end) = line[start + 2..].find("]]") {
                let inner = &line[start + 2..start + 2 + end];
                let (target, label) = inner.split_once('|').unwrap_or((inner, inner));
                found.push((target.to_string(), label.to_string(), embed, true));
                offset = start + 2 + end + 2;
                continue;
            }
        } else if let Some(close) = line[start + 1..].find("](") {
            let mid = start + 1 + close;
            let rest = &line[mid + 2..];
            let mut depth = 0usize;
            let mut closing = None;
            for (i, ch) in rest.char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' if depth == 0 => {
                        closing = Some(i);
                        break;
                    }
                    ')' => depth -= 1,
                    _ => (),
                }
            }
            if let Some(end) = closing {
                let label = &line[start + 1..mid];
                let raw = rest[..end].trim();
                let target = if let Some(quoted) = raw.strip_prefix('<') {
                    quoted.split_once('>').map(|(p, _)| p).unwrap_or(raw)
                } else {
                    raw.split_once(" \"")
                        .map(|(p, _)| p)
                        .or_else(|| raw.split_once(" '").map(|(p, _)| p))
                        .unwrap_or(raw)
                };
                found.push((target.to_string(), label.to_string(), embed, false));
                offset = mid + 2 + end + 1;
                continue;
            }
        }
        offset = start + 1;
    }
    found
}

fn asset_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

fn safe_asset(
    root_cap: &cap_std::fs::Dir,
    root: &Path,
    note: &Path,
    target: &str,
) -> Result<PathBuf, String> {
    let decoded = decode_path(target).ok_or("invalid URL encoding")?;
    let relative = Path::new(&decoded);
    if relative.is_absolute() {
        return Err("absolute path".into());
    }
    let base = note
        .parent()
        .ok_or("missing parent")?
        .strip_prefix(root)
        .map_err(|_| "outside root")?;
    let mut parts = PathBuf::from(base);
    for component in relative.components() {
        match component {
            Component::Normal(p) => parts.push(p),
            Component::CurDir => (),
            Component::ParentDir => {
                if !parts.pop() {
                    return Err("outside root".into());
                }
            }
            _ => return Err("invalid path".into()),
        }
    }
    let mut current = root.to_path_buf();
    for component in parts.components() {
        current.push(component);
        let relative = current.strip_prefix(root).map_err(|e| e.to_string())?;
        let meta = root_cap
            .symlink_metadata(relative)
            .map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() {
            return Err("symlink".into());
        }
    }
    if !root_cap
        .metadata(&parts)
        .map_err(|e| e.to_string())?
        .is_file()
    {
        return Err("not a file".into());
    }
    Ok(current)
}

// Obsidian resolves a bare attachment name anywhere in the vault, but an
// ambiguous basename must never select an arbitrary file.
fn build_asset_index(root: &cap_std::fs::Dir) -> Result<HashMap<String, Vec<PathBuf>>, String> {
    fn walk(
        dir: &cap_std::fs::Dir,
        prefix: &Path,
        index: &mut HashMap<String, Vec<PathBuf>>,
    ) -> Result<(), String> {
        let mut entries: Vec<_> = dir
            .entries()
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            let name = entry.file_name();
            let path = prefix.join(&name);
            if kind.is_dir() {
                let child = dir.open_dir(&name).map_err(|e| e.to_string())?;
                walk(&child, &path, index)?;
            } else if kind.is_file() {
                if let Some(name) = name.to_str() {
                    index.entry(name.to_string()).or_default().push(path);
                }
            }
        }
        Ok(())
    }
    let mut index = HashMap::new();
    walk(root, Path::new(""), &mut index)?;
    Ok(index)
}

fn find_unique_basename(
    index: &HashMap<String, Vec<PathBuf>>,
    target: &str,
) -> Result<Option<PathBuf>, String> {
    let decoded = decode_path(target).ok_or("invalid URL encoding")?;
    if Path::new(&decoded).components().count() != 1 {
        return Ok(None);
    }
    match index.get(&decoded).map(Vec::as_slice).unwrap_or(&[]) {
        [] => Ok(None),
        [path] => Ok(Some(path.clone())),
        _ => Err("ambiguous asset basename".into()),
    }
}

struct AssetSource<'a> {
    root_cap: &'a cap_std::fs::Dir,
    index: &'a HashMap<String, Vec<PathBuf>>,
    root: &'a Path,
}

fn import_linked_assets(
    db: &Database,
    source: AssetSource<'_>,
    note: &Path,
    page_id: &str,
    content: &str,
    errors: &mut Vec<String>,
) -> Result<Vec<Value>, String> {
    let AssetSource {
        root_cap,
        index,
        root,
    } = source;
    let mut nodes = markdown_text_to_prosemirror(content);
    let mut stored: HashMap<PathBuf, String> = HashMap::new();
    let mut images: Vec<(usize, Value)> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for (line_number, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        let marker = trimmed.chars().next().filter(|c| *c == '`' || *c == '~');
        let count = marker
            .map(|c| trimmed.chars().take_while(|x| *x == c).count())
            .unwrap_or(0);
        if let Some((c, n)) = fence {
            if marker == Some(c) && count >= n && trimmed[count..].trim().is_empty() {
                fence = None;
            }
            continue;
        }
        if count >= 3 {
            fence = Some((marker.unwrap(), count));
            continue;
        }
        for (target, label, embedded, wikilink) in local_links(line) {
            let target = target
                .split('#')
                .next()
                .unwrap_or("")
                .split('?')
                .next()
                .unwrap_or("");
            if target.is_empty()
                || target.contains("://")
                || target.starts_with("data:")
                || target.starts_with("mailto:")
            {
                continue;
            }
            // Markdown page links are preserved, not treated as attachments.
            if Path::new(target)
                .extension()
                .and_then(|x| x.to_str())
                .map(|x| x.eq_ignore_ascii_case("md"))
                .unwrap_or(true)
            {
                continue;
            }
            let decoded = match decode_path(target) {
                Some(path) => path,
                None => {
                    errors.push(format!(
                        "Unresolved asset {:?} in {:?}: invalid URL encoding",
                        target, note
                    ));
                    continue;
                }
            };
            let root_note = root.join("__root_note__.md");
            // Obsidian full-path wikilinks are relative to the vault root.
            // Explicit ./ and ../ wikilinks and all Markdown paths remain
            // relative to the source note.
            let full_wiki_path = wikilink
                && decoded.contains('/')
                && !decoded.starts_with("./")
                && !decoded.starts_with("../")
                && !decoded.starts_with('/')
                && !decoded.contains('\\');
            let resolved = if full_wiki_path {
                safe_asset(root_cap, root, &root_note, target)
            } else {
                safe_asset(root_cap, root, note, target).or_else(|first| {
                    if !wikilink
                        || decoded.contains('/')
                        || decoded.contains('\\')
                        || decoded == "."
                        || decoded == ".."
                    {
                        return Err(first);
                    }
                    safe_asset(root_cap, root, &root_note, target).or_else(|_| {
                        match find_unique_basename(index, target)? {
                            Some(relative) => {
                                safe_asset(root_cap, root, &root_note, &relative.to_string_lossy())
                            }
                            None => Err(first),
                        }
                    })
                })
            };
            let path = match resolved {
                Ok(path) => path,
                Err(e) => {
                    errors.push(format!(
                        "Unresolved asset {:?} in {:?}: {}",
                        target, note, e
                    ));
                    continue;
                }
            };
            let id = if let Some(id) = stored.get(&path) {
                id.clone()
            } else {
                let data = (|| -> Result<Vec<u8>, String> {
                    let file = root_cap
                        .open(path.strip_prefix(root).map_err(|e| e.to_string())?)
                        .map_err(|e| e.to_string())?;
                    let mut data = Vec::new();
                    file.take((crate::db::MAX_ATTACHMENT_BYTES + 1) as u64)
                        .read_to_end(&mut data)
                        .map_err(|e| e.to_string())?;
                    if data.len() > crate::db::MAX_ATTACHMENT_BYTES {
                        return Err("attachment exceeds size limit".into());
                    }
                    Ok(data)
                })();
                let data = match data {
                    Ok(data) => data,
                    Err(e) => {
                        errors.push(format!(
                            "Unresolved asset {:?} in {:?}: {}",
                            target, note, e
                        ));
                        continue;
                    }
                };
                let input = CreateAttachmentInput {
                    page_id: page_id.into(),
                    file_name: path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into(),
                    mime_type: asset_mime(&path).into(),
                    data,
                };
                match db.create_attachment(&input) {
                    Ok(a) => {
                        stored.insert(path.clone(), a.id.clone());
                        a.id
                    }
                    Err(e) => {
                        return Err(format!("Failed to store asset {:?}: {}", target, e));
                    }
                }
            };
            if embedded && asset_mime(&path).starts_with("image/") {
                images.push((line_number, json!({"type":"image","attrs":{"src":"","alt":label,"title":"","attachmentId":id}})));
            }
        }
    }
    if !images.is_empty() {
        let mut by_line: HashMap<usize, Vec<Value>> = HashMap::new();
        for (line, image) in images {
            by_line.entry(line).or_default().push(image);
        }
        nodes = markdown_with_images(content, by_line);
    }
    Ok(nodes)
}

pub fn import_roam_json(db: &Database, json_content: &str) -> ImportResult {
    let mut pages_created = 0;
    let mut errors = Vec::new();

    let roam_data: Vec<Value> = match serde_json::from_str(json_content) {
        Ok(v) => v,
        Err(e) => {
            errors.push(format!("JSON parse error: {}", e));
            return ImportResult {
                pages_created,
                errors,
            };
        }
    };

    for page in roam_data {
        let title = page
            .get("title")
            .and_then(|t| t.as_str())
            .unwrap_or("Untitled")
            .to_string();

        let children = page.get("children").and_then(|c| c.as_array());

        let mut nodes = vec![heading(1, &title)];

        if let Some(children) = children {
            for child in children {
                if let Some(text) = child.get("string").and_then(|s| s.as_str()) {
                    nodes.push(paragraph(text));
                }
            }
        }

        let content = build_doc(nodes);

        match create_page_from_content(db, title, content, None) {
            Ok(_) => pages_created += 1,
            Err(e) => errors.push(format!("Failed to create page: {}", e)),
        }
    }

    ImportResult {
        pages_created,
        errors,
    }
}

fn html_to_prosemirror(html: &str) -> Vec<Value> {
    let mut nodes = Vec::new();
    let mut current_text = String::new();

    let stripped = html
        .replace("<en-note>", "")
        .replace("</en-note>", "")
        .replace("<div>", "\n")
        .replace("</div>", "\n")
        .replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("<br>", "\n");

    let without_tags = strip_html_tags(&stripped);

    for line in without_tags.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !current_text.is_empty() {
                nodes.push(paragraph(current_text.trim()));
                current_text.clear();
            }
        } else {
            if !current_text.is_empty() {
                current_text.push(' ');
            }
            current_text.push_str(trimmed);
        }
    }

    if !current_text.is_empty() {
        nodes.push(paragraph(current_text.trim()));
    }

    if nodes.is_empty() {
        nodes.push(paragraph(""));
    }

    nodes
}

fn strip_html_tags(input: &str) -> String {
    let mut output = String::new();
    let mut in_tag = false;
    for ch in input.chars() {
        if ch == '<' {
            in_tag = true;
        } else if ch == '>' {
            in_tag = false;
        } else if !in_tag {
            output.push(ch);
        }
    }
    output
}

fn markdown_text_to_prosemirror(md: &str) -> Vec<Value> {
    markdown_with_images(md, HashMap::new())
}

fn markdown_with_images(md: &str, mut images: HashMap<usize, Vec<Value>>) -> Vec<Value> {
    let mut nodes = Vec::new();
    let mut items = Vec::new();
    let mut list_images = Vec::new();
    let mut fence: Option<(char, usize)> = None;

    for (line_number, line) in md.lines().enumerate() {
        let trimmed = line.trim();
        let candidate = trimmed.chars().next().filter(|c| *c == '`' || *c == '~');
        let count = candidate
            .map(|c| trimmed.chars().take_while(|ch| *ch == c).count())
            .unwrap_or(0);
        if let Some((marker, length)) = fence {
            nodes.push(paragraph(line));
            if candidate == Some(marker) && count >= length && trimmed[count..].trim().is_empty() {
                fence = None;
            }
            continue;
        }
        if count >= 3 {
            if !items.is_empty() {
                nodes.push(bullet_list(&items));
                items.clear();
                nodes.append(&mut list_images);
            }
            fence = Some((candidate.unwrap(), count));
            nodes.push(paragraph(line));
            continue;
        }
        if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            items.push(item.to_string());
            if let Some(mut found) = images.remove(&line_number) {
                list_images.append(&mut found);
            }
            continue;
        }
        if !items.is_empty() {
            nodes.push(bullet_list(&items));
            items.clear();
            nodes.append(&mut list_images);
        }
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("### ") {
            nodes.push(heading(3, rest));
        } else if let Some(rest) = line.strip_prefix("## ") {
            nodes.push(heading(2, rest));
        } else if let Some(rest) = line.strip_prefix("# ") {
            nodes.push(heading(1, rest));
        } else {
            nodes.push(paragraph(line));
        }
        if let Some(mut found) = images.remove(&line_number) {
            nodes.append(&mut found);
        }
    }
    if !items.is_empty() {
        nodes.push(bullet_list(&items));
        nodes.append(&mut list_images);
    }
    if nodes.is_empty() {
        nodes.push(paragraph(""));
    }
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn text_values(value: &Value, out: &mut Vec<String>) {
        if let Some(text) = value.get("text").and_then(Value::as_str) {
            out.push(text.to_string());
        }
        if let Some(children) = value.get("content").and_then(Value::as_array) {
            for child in children {
                text_values(child, out);
            }
        }
    }

    fn exercise_import(import: fn(&Database, &str) -> ImportResult) {
        let root = std::env::temp_dir().join(format!("900notes-import-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("Export/Project 123")).unwrap();
        fs::write(root.join("Export/Project 123/Meeting abc.md"),
            "# Meeting\nBefore\n- first\n- second\nBetween\n## Next\n* third\nAfter\n```md\n- code bullet\n\n# code heading\n```\nFinal\n  - nested\n  continuation\n").unwrap();
        fs::write(root.join("Top.md"), "Top note").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&root, root.join("Export/loop")).unwrap();
            std::os::unix::fs::symlink(root.join("Top.md"), root.join("Linked.md")).unwrap();
        }
        let db = Database::open(Path::new(":memory:")).unwrap();
        let result = import(&db, root.to_str().unwrap());
        assert_eq!(result.errors, Vec::<String>::new());
        assert_eq!(result.pages_created, 2);
        let titles = db.get_page_titles().unwrap();
        let id = &titles
            .iter()
            .find(|(_, title)| title == "Meeting abc")
            .unwrap()
            .0;
        let page = db.get_page_by_id(id).unwrap();
        assert!(page.parent_id.is_none());
        let doc: Value = serde_json::from_str(&page.content).unwrap();
        let mut texts = Vec::new();
        text_values(&doc, &mut texts);
        assert_eq!(
            texts,
            [
                "Meeting",
                "Before",
                "first",
                "second",
                "Between",
                "Next",
                "third",
                "After",
                "```md",
                "- code bullet",
                "# code heading",
                "```",
                "Final",
                "  - nested",
                "  continuation"
            ]
        );
        let kinds: Vec<_> = doc["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["type"].as_str())
            .collect();
        assert_eq!(
            kinds.iter().filter(|kind| **kind == "bullet_list").count(),
            2
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn linked_assets_are_stored_once_and_missing_assets_are_reported() {
        let root = std::env::temp_dir().join(format!("900notes-assets-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("nested/assets")).unwrap();
        fs::write(root.join("nested/assets/my image.png"), b"image bytes").unwrap();
        fs::write(root.join("nested/assets/report.pdf"), b"report bytes").unwrap();
        fs::write(root.join("nested/Note.md"), "Text ![label](assets/my%20image.png) and [report](assets/report.pdf)\n![[./assets/my image.png|second]]\n![missing](assets/missing.png)\n[page](Other.md)\n![remote](https://example.com/x.png)").unwrap();
        let db = Database::open(Path::new(":memory:")).unwrap();
        let result = import_obsidian_vault(&db, root.to_str().unwrap());
        assert_eq!(result.pages_created, 1);
        assert_eq!(result.errors.len(), 1);
        assert!(result.errors[0].contains("missing.png"));
        let id = &db.get_page_titles().unwrap()[0].0;
        let attachments = db.get_attachments_for_page(id).unwrap();
        assert_eq!(attachments.len(), 2);
        let image = attachments
            .iter()
            .find(|a| a.file_name == "my image.png")
            .unwrap();
        assert_eq!(db.get_attachment(&image.id).unwrap().1, b"image bytes");
        let page = db.get_page_by_id(id).unwrap();
        let doc: Value = serde_json::from_str(&page.content).unwrap();
        let images: Vec<_> = doc["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["type"] == "image")
            .collect();
        assert_eq!(images.len(), 2);
        assert_eq!(images[0]["attrs"]["attachmentId"], image.id);
        assert_eq!(images[1]["attrs"]["attachmentId"], image.id);
        assert!(page.content.contains("Other.md"));
        let backup = crate::services::export_import::export_workspace(&db).unwrap();
        let restored = Database::open(Path::new(":memory:")).unwrap();
        crate::services::export_import::import_workspace(&restored, &backup).unwrap();
        assert_eq!(
            restored.get_attachment(&image.id).unwrap().1,
            b"image bytes"
        );
        assert!(restored
            .get_page_by_id(id)
            .unwrap()
            .content
            .contains(&image.id));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn obsidian_full_wikilinks_use_vault_root_and_markdown_stays_note_relative() {
        let root =
            std::env::temp_dir().join(format!("900notes-wiki-root-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("notes/Media")).unwrap();
        fs::create_dir_all(root.join("Media")).unwrap();
        fs::write(root.join("Media/asset.png"), b"root").unwrap();
        fs::write(root.join("notes/Media/asset.png"), b"note").unwrap();
        fs::write(root.join("notes/Media/only-local.png"), b"local").unwrap();
        fs::write(root.join("root-only.pdf"), b"wrong").unwrap();
        fs::write(root.join("notes/Note.md"), "![[Media/asset.png]]\n![relative](Media/asset.png)\n![[./Media/only-local.png]]\n![[Media/only-local.png]]\n[missing](root-only.pdf)").unwrap();
        let db = Database::open(Path::new(":memory:")).unwrap();
        let result = import_obsidian_vault(&db, root.to_str().unwrap());
        assert_eq!(result.errors.len(), 2, "{:?}", result.errors);
        let id = &db.get_page_titles().unwrap()[0].0;
        let attachments = db.get_attachments_for_page(id).unwrap();
        assert_eq!(attachments.len(), 3);
        let bytes: Vec<_> = attachments
            .iter()
            .map(|a| db.get_attachment(&a.id).unwrap().1)
            .collect();
        assert!(bytes.contains(&b"root".to_vec()));
        assert!(bytes.contains(&b"note".to_vec()));
        assert!(bytes.contains(&b"local".to_vec()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn explicit_paths_never_fall_back_and_images_follow_source_blocks() {
        let root = std::env::temp_dir().join(format!("900notes-position-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("notes")).unwrap();
        fs::create_dir_all(root.join("folder")).unwrap();
        fs::write(root.join("foo.png"), b"wrong").unwrap();
        fs::write(root.join("folder/other.png"), b"wrong").unwrap();
        fs::write(root.join("notes/pic.png"), b"correct").unwrap();
        fs::write(root.join("notes/Note.md"), "Before and ![a](pic.png) after\nNext\n- first ![b](pic.png) and text\n- second\nEnd\n![wrong](./foo.png)\n![wrong2](folder/other.png)").unwrap();
        let db = Database::open(Path::new(":memory:")).unwrap();
        let result = import_obsidian_vault(&db, root.to_str().unwrap());
        assert_eq!(result.errors.len(), 2, "{:?}", result.errors);
        let id = &db.get_page_titles().unwrap()[0].0;
        let attachments = db.get_attachments_for_page(id).unwrap();
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].file_name, "pic.png");
        let page = db.get_page_by_id(id).unwrap();
        let doc: Value = serde_json::from_str(&page.content).unwrap();
        let nodes = doc["content"].as_array().unwrap();
        let kinds: Vec<_> = nodes.iter().map(|n| n["type"].as_str().unwrap()).collect();
        assert_eq!(
            kinds,
            [
                "paragraph",
                "image",
                "paragraph",
                "bullet_list",
                "image",
                "paragraph",
                "paragraph",
                "paragraph"
            ]
        );
        let mut texts = Vec::new();
        text_values(&doc, &mut texts);
        assert_eq!(
            texts,
            [
                "Before and ![a](pic.png) after",
                "Next",
                "first ![b](pic.png) and text",
                "second",
                "End",
                "![wrong](./foo.png)",
                "![wrong2](folder/other.png)"
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn attachment_database_failure_rolls_back_the_page() {
        let root = std::env::temp_dir().join(format!("900notes-rollback-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("image.png"), b"image").unwrap();
        fs::write(root.join("Note.md"), "![image](image.png)").unwrap();
        let db = Database::open(Path::new(":memory:")).unwrap();
        db.conn_execute("CREATE TRIGGER reject_attachment BEFORE INSERT ON attachments BEGIN SELECT RAISE(ABORT, 'test failure'); END", &[]).unwrap();
        let result = import_notion_export(&db, root.to_str().unwrap());
        assert_eq!(result.pages_created, 0);
        assert_eq!(result.errors.len(), 1);
        assert!(db.get_page_titles().unwrap().is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn obsidian_short_names_and_wikilink_files_are_resolved_without_guessing() {
        let root = std::env::temp_dir().join(format!("900notes-short-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("notes")).unwrap();
        fs::create_dir_all(root.join("assets/one")).unwrap();
        fs::create_dir_all(root.join("assets/two")).unwrap();
        fs::write(root.join("assets/one/unique.pdf"), b"unique").unwrap();
        fs::write(root.join("assets/one/duplicate.png"), b"a").unwrap();
        fs::write(root.join("assets/two/duplicate.png"), b"b").unwrap();
        fs::write(root.join("assets/one/a (b).png"), b"image").unwrap();
        fs::write(root.join("notes/Note.md"), "[[unique.pdf|report]]\n![[duplicate.png]]\n![picture](../assets/one/a%20(b).png \"title\")\n[[Other note]]").unwrap();
        let db = Database::open(Path::new(":memory:")).unwrap();
        let result = import_obsidian_vault(&db, root.to_str().unwrap());
        assert_eq!(result.errors.len(), 1, "{:?}", result.errors);
        assert!(result.errors[0].contains("ambiguous"));
        let attachments = db
            .get_attachments_for_page(&db.get_page_titles().unwrap()[0].0)
            .unwrap();
        assert_eq!(attachments.len(), 2);
        assert!(attachments.iter().any(|a| a.file_name == "unique.pdf"));
        assert!(attachments.iter().any(|a| a.file_name == "a (b).png"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn rejects_symlink_and_parent_escape_assets() {
        let root = std::env::temp_dir().join(format!("900notes-boundary-{}", uuid::Uuid::new_v4()));
        let outside =
            std::env::temp_dir().join(format!("900notes-outside-{}.png", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        fs::write(&outside, b"private").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link.png")).unwrap();
        fs::write(
            root.join("Note.md"),
            format!(
                "![linked](link.png)\n![outside](../{})",
                outside.file_name().unwrap().to_string_lossy()
            ),
        )
        .unwrap();
        let db = Database::open(Path::new(":memory:")).unwrap();
        let result = import_notion_export(&db, root.to_str().unwrap());
        assert_eq!(result.errors.len(), 2);
        assert!(db
            .get_attachments_for_page(&db.get_page_titles().unwrap()[0].0)
            .unwrap()
            .is_empty());
        fs::remove_dir_all(root).unwrap();
        fs::remove_file(outside).unwrap();
    }

    #[test]
    fn notion_nested_export_keeps_all_content_in_order() {
        exercise_import(import_notion_export);
    }
    #[test]
    fn obsidian_vault_keeps_all_content_in_order_without_following_symlinks() {
        exercise_import(import_obsidian_vault);
    }
}
