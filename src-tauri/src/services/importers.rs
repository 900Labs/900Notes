use crate::db::Database;
use crate::models::{CreatePageInput, Page};
use serde_json::{json, Value};
use std::path::Path;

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

    fn walk(dir: &Path, db: &Database, result: &mut ImportResult) {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) => {
                result
                    .errors
                    .push(format!("Failed to read {:?}: {}", dir, e));
                return;
            }
        };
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
            let path = entry.path();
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
                walk(&path, db, result);
            } else if kind.is_file() && path.extension().and_then(|e| e.to_str()) == Some("md") {
                let content = match std::fs::read_to_string(&path) {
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
                match create_page_from_content(
                    db,
                    title,
                    build_doc(markdown_text_to_prosemirror(&content)),
                    None,
                ) {
                    Ok(_) => result.pages_created += 1,
                    Err(e) => result
                        .errors
                        .push(format!("Failed to create page for {:?}: {}", path, e)),
                }
            }
        }
    }
    walk(dir, db, &mut result);
    result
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
    let mut nodes = Vec::new();
    let mut items = Vec::new();
    let mut fence: Option<(char, usize)> = None;

    for line in md.lines() {
        let trimmed = line.trim();
        // Retain fence markers and the original lines as text. This also keeps
        // language tags, blank lines, and list-like code from being interpreted.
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
            }
            fence = Some((candidate.unwrap(), count));
            nodes.push(paragraph(line));
            continue;
        }
        // Only top-level bullet markers are converted. Indented Markdown stays
        // literal, so nested content and continuation lines are never lost.
        if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            items.push(item.to_string());
            continue;
        }
        if !items.is_empty() {
            nodes.push(bullet_list(&items));
            items.clear();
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
    }
    if !items.is_empty() {
        nodes.push(bullet_list(&items));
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
    fn notion_nested_export_keeps_all_content_in_order() {
        exercise_import(import_notion_export);
    }
    #[test]
    fn obsidian_vault_keeps_all_content_in_order_without_following_symlinks() {
        exercise_import(import_obsidian_vault);
    }
}
