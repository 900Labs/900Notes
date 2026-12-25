use std::collections::HashMap;
use std::sync::Arc;

use krilla::geom::{Point, Size};
use krilla::page::PageSettings;
use krilla::text::{Font, GlyphId, KrillaGlyph, Tag};
use krilla::Document;
use parley::fontique::Blob;
use parley::{
    Alignment, AlignmentOptions, FontContext, FontFamily, FontFamilyName, FontWeight,
    GenericFamily, Layout, LayoutContext, LineHeight, OverflowWrap, Run, StyleProperty,
};
use serde_json::Value;

use crate::models::Page;

const PAGE_WIDTH_PT: f32 = 595.28;
const PAGE_HEIGHT_PT: f32 = 841.89;
const MARGIN_PT: f32 = 56.0;

#[derive(Clone, Copy)]
enum PdfTextStyle {
    Title,
    Heading(u64),
    Body,
    Code,
    Quote,
}

struct PdfBlock {
    text: String,
    style: PdfTextStyle,
}

impl PdfBlock {
    fn new(text: impl Into<String>, style: PdfTextStyle) -> Self {
        Self {
            text: text.into(),
            style,
        }
    }
}

fn font_size(style: PdfTextStyle) -> f32 {
    match style {
        PdfTextStyle::Title => 22.0,
        PdfTextStyle::Heading(1) => 18.0,
        PdfTextStyle::Heading(2) => 15.0,
        PdfTextStyle::Heading(_) => 13.0,
        PdfTextStyle::Body | PdfTextStyle::Quote => 11.5,
        PdfTextStyle::Code => 10.0,
    }
}

fn x_pos(style: PdfTextStyle) -> f32 {
    match style {
        PdfTextStyle::Quote => MARGIN_PT + 14.0,
        PdfTextStyle::Code => MARGIN_PT + 10.0,
        _ => MARGIN_PT,
    }
}

fn push_text(blocks: &mut Vec<PdfBlock>, text: &str, style: PdfTextStyle) {
    for paragraph in text.split('\n') {
        blocks.push(PdfBlock::new(paragraph.trim_end_matches('\r'), style));
    }
}

fn extract_text(node: &Value) -> String {
    let node_type = node.get("type").and_then(|t| t.as_str()).unwrap_or("");
    match node_type {
        "text" => node
            .get("text")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string(),
        "wiki_link" => node
            .get("attrs")
            .and_then(|a| a.get("title"))
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string(),
        "hard_break" => "\n".to_string(),
        "math_inline" => node
            .get("attrs")
            .and_then(|a| a.get("latex"))
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string(),
        _ => {
            let mut text = String::new();
            if let Some(content) = node.get("content").and_then(|c| c.as_array()) {
                for child in content {
                    text.push_str(&extract_text(child));
                }
            }
            text
        }
    }
}

fn push_node_blocks(node: &Value, blocks: &mut Vec<PdfBlock>) {
    let node_type = node.get("type").and_then(|t| t.as_str()).unwrap_or("");
    match node_type {
        "heading" => {
            let level = node
                .get("attrs")
                .and_then(|a| a.get("level"))
                .and_then(|l| l.as_u64())
                .unwrap_or(1);
            push_text(blocks, &extract_text(node), PdfTextStyle::Heading(level));
        }
        "paragraph" => {
            let text = extract_text(node);
            push_text(blocks, &text, PdfTextStyle::Body);
        }
        "bullet_list" => {
            if let Some(items) = node.get("content").and_then(|c| c.as_array()) {
                for item in items {
                    push_text(
                        blocks,
                        &format!("- {}", extract_text(item)),
                        PdfTextStyle::Body,
                    );
                }
            }
        }
        "ordered_list" => {
            if let Some(items) = node.get("content").and_then(|c| c.as_array()) {
                for (index, item) in items.iter().enumerate() {
                    push_text(
                        blocks,
                        &format!("{}. {}", index + 1, extract_text(item)),
                        PdfTextStyle::Body,
                    );
                }
            }
        }
        "todo_item" => {
            let checked = node
                .get("attrs")
                .and_then(|a| a.get("checked"))
                .and_then(|c| c.as_bool())
                .unwrap_or(false);
            let marker = if checked { "[x]" } else { "[ ]" };
            push_text(
                blocks,
                &format!("{marker} {}", extract_text(node)),
                PdfTextStyle::Body,
            );
        }
        "code_block" => {
            for line in extract_text(node).lines() {
                push_text(blocks, line, PdfTextStyle::Code);
            }
        }
        "blockquote" => {
            push_text(blocks, &extract_text(node), PdfTextStyle::Quote);
        }
        "divider" => {
            blocks.push(PdfBlock::new(
                "----------------------------------------",
                PdfTextStyle::Body,
            ));
        }
        "math_block" => {
            let latex = node
                .get("attrs")
                .and_then(|a| a.get("latex"))
                .and_then(|t| t.as_str())
                .unwrap_or("");
            push_text(blocks, latex, PdfTextStyle::Code);
        }
        "mermaid_block" => {
            push_text(
                blocks,
                &format!("[Mermaid diagram]\n{}", extract_text(node)),
                PdfTextStyle::Code,
            );
        }
        "image" => {
            let alt = node
                .get("attrs")
                .and_then(|a| a.get("alt"))
                .and_then(|t| t.as_str())
                .unwrap_or("");
            push_text(blocks, &format!("[Image: {alt}]"), PdfTextStyle::Body);
        }
        _ => {
            let text = extract_text(node);
            if !text.is_empty() {
                push_text(blocks, &text, PdfTextStyle::Body);
            }
        }
    }
}

fn render_page_blocks(page: &Page) -> Vec<PdfBlock> {
    let mut blocks = Vec::new();
    push_text(&mut blocks, &page.title, PdfTextStyle::Title);
    blocks.push(PdfBlock::new(String::new(), PdfTextStyle::Body));

    let doc: Value = match serde_json::from_str(&page.content) {
        Ok(value) => value,
        Err(_) => {
            push_text(&mut blocks, &page.content, PdfTextStyle::Body);
            return blocks;
        }
    };

    if let Some(nodes) = doc.get("content").and_then(|c| c.as_array()) {
        for node in nodes {
            push_node_blocks(node, &mut blocks);
        }
    }

    blocks
}

const VARIABLE_FONTS: &[&[u8]] = &[
    include_bytes!("../../assets/pdf-fonts/NotoSans.ttf"),
    include_bytes!("../../assets/pdf-fonts/NotoSansDevanagari.ttf"),
    include_bytes!("../../assets/pdf-fonts/NotoSansBengali.ttf"),
    include_bytes!("../../assets/pdf-fonts/NotoSansEthiopic.ttf"),
];
// Amiri keeps Arabic letter bodies and their dots in one glyph, which helps
// readers recover the original text from contextual letter forms.
const AMIRI_FONTS: &[&[u8]] = &[
    include_bytes!("../../assets/pdf-fonts/Amiri-Regular.ttf"),
    include_bytes!("../../assets/pdf-fonts/Amiri-Bold.ttf"),
];

struct PdfFonts {
    context: FontContext,
    faces: HashMap<(u64, bool), Font>,
}

impl PdfFonts {
    fn new() -> Result<Self, String> {
        let mut context = FontContext::new();
        let mut faces = HashMap::new();
        let mut families = Vec::new();
        for &bytes in VARIABLE_FONTS.iter().chain(AMIRI_FONTS) {
            let blob = Blob::new(Arc::new(bytes));
            let id = blob.id();
            for (family, _) in context.collection.register_fonts(blob, None) {
                if !families.contains(&family) {
                    families.push(family);
                }
            }
            for bold in [false, true] {
                let weight = if bold { 700.0 } else { 400.0 };
                let font = Font::new_variable(bytes.into(), 0, &[(Tag::new(b"wght"), weight)])
                    .ok_or("Could not load a bundled PDF font")?;
                faces.insert((id, bold), font);
            }
        }
        context
            .collection
            .set_generic_families(GenericFamily::SansSerif, families.into_iter());
        Ok(Self { context, faces })
    }
}

struct PdfRun {
    x: f32,
    y: f32,
    size: f32,
    glyphs: Vec<KrillaGlyph>,
    font: Font,
    text: String,
}

fn pdf_glyphs(run: &Run<'_, ()>) -> Vec<KrillaGlyph> {
    // Parley splits ligatures into logical caret clusters. Associate the visible
    // glyph with the full source range so PDF extraction retains every character.
    let mut clusters: Vec<_> = run
        .clusters()
        .map(|cluster| {
            let mut range = cluster.text_range();
            if cluster.is_ligature_start() {
                let mut next = cluster.next_logical();
                while let Some(component) = next.filter(|item| item.is_ligature_continuation()) {
                    range.end = component.text_range().end;
                    next = component.next_logical();
                }
            }
            (cluster, range)
        })
        .collect();
    if run.is_rtl() {
        clusters.reverse();
    }
    let start = run.text_range().start;
    let size = run.font_size();
    clusters
        .into_iter()
        .flat_map(|(cluster, range)| {
            cluster.glyphs().map(move |glyph| {
                KrillaGlyph::new(
                    GlyphId::new(glyph.id),
                    glyph.advance / size,
                    glyph.x / size,
                    -glyph.y / size,
                    0.0,
                    (range.start - start)..(range.end - start),
                    None,
                )
            })
        })
        .collect()
}

fn draw_page(document: &mut Document, runs: &[PdfRun]) {
    let size = Size::from_wh(PAGE_WIDTH_PT, PAGE_HEIGHT_PT).expect("valid A4 size");
    let mut page = document.start_page_with(PageSettings::new(size));
    let mut surface = page.surface();
    for run in runs {
        surface.draw_glyphs(
            Point::from_xy(run.x, run.y),
            &run.glyphs,
            run.font.clone(),
            &run.text,
            run.size,
            false,
        );
    }
    surface.finish();
    page.finish();
}

fn build_pdf(sections: impl IntoIterator<Item = Vec<PdfBlock>>) -> Result<Vec<u8>, String> {
    let mut document = Document::new();
    let mut fonts = PdfFonts::new()?;
    let mut layout_context = LayoutContext::new();
    let mut empty = true;
    for section in sections {
        empty = false;
        let mut y = MARGIN_PT;
        let mut page_runs = Vec::new();
        for block in section {
            let x = x_pos(block.style);
            let width = Some(PAGE_WIDTH_PT - x - MARGIN_PT);
            let bold = matches!(block.style, PdfTextStyle::Title | PdfTextStyle::Heading(_));
            let size = font_size(block.style);
            let mut builder =
                layout_context.ranged_builder(&mut fonts.context, &block.text, 1.0, false);
            builder.push_default(StyleProperty::FontSize(size));
            builder.push_default(StyleProperty::FontFamily(FontFamily::Single(
                FontFamilyName::Generic(GenericFamily::SansSerif),
            )));
            builder.push_default(StyleProperty::FontWeight(if bold {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            }));
            builder.push_default(StyleProperty::LineHeight(LineHeight::FontSizeRelative(
                1.45,
            )));
            builder.push_default(StyleProperty::OverflowWrap(OverflowWrap::Anywhere));
            let mut layout: Layout<()> = builder.build(&block.text);
            layout.break_all_lines(width);
            layout.align(width, Alignment::Start, AlignmentOptions::default());
            for line in layout.lines() {
                let metrics = line.metrics();
                if y + metrics.line_height > PAGE_HEIGHT_PT - MARGIN_PT {
                    draw_page(&mut document, &page_runs);
                    page_runs.clear();
                    y = MARGIN_PT;
                }
                let baseline = y + metrics.baseline - metrics.min_coord;
                let mut run_x = x + metrics.offset;
                for run in line.runs() {
                    let glyphs = pdf_glyphs(&run);
                    if !glyphs.is_empty() {
                        let font = fonts
                            .faces
                            .get(&(run.font().data.id(), bold))
                            .ok_or("Could not match the font used to lay out PDF text")?;
                        page_runs.push(PdfRun {
                            x: run_x,
                            y: baseline,
                            size,
                            glyphs,
                            font: font.clone(),
                            text: block.text[run.text_range()].to_owned(),
                        });
                    }
                    run_x += run.advance();
                }
                y += metrics.line_height;
            }
        }
        draw_page(&mut document, &page_runs);
    }
    if empty {
        draw_page(&mut document, &[]);
    }
    document
        .finish()
        .map_err(|error| format!("Could not create PDF: {error:?}"))
}

pub fn export_page_pdf(page: &Page) -> Result<Vec<u8>, String> {
    build_pdf([render_page_blocks(page)])
}

pub fn export_pages_pdf(pages: &[Page]) -> Result<Vec<u8>, String> {
    let sections = pages
        .iter()
        .filter(|page| page.deleted_at.is_none())
        .map(render_page_blocks);
    build_pdf(sections)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_page(title: &str, content: &str) -> Page {
        Page {
            id: "page-1".to_string(),
            parent_id: None,
            title: title.to_string(),
            content: content.to_string(),
            icon: None,
            cover_color: None,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
            deleted_at: None,
            pinned: false,
            sort_order: 0,
        }
    }

    #[test]
    fn exports_multilingual_text_with_embedded_fonts_and_unicode_maps() {
        let page = test_page(
            "Multilingual PDF Probe",
            r#"{"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"Café Ångström नमस्ते العربية"}]},{"type":"paragraph","content":[{"type":"text","text":"اردو বাংলা አማርኛ 中文 🙂"}]}]}"#,
        );

        let pdf = export_page_pdf(&page).unwrap();

        assert!(pdf.starts_with(b"%PDF-"));
        let objects = String::from_utf8_lossy(&pdf);
        assert!(objects.contains("/Type /Catalog"));
        for font in ["NotoSans", "Amiri", "NotoSansBengali", "NotoSansEthiopic"] {
            assert!(objects.contains(font), "missing embedded font {font}");
        }
        assert!(objects.matches("/FontFile2").count() >= 4);
        assert!(objects.matches("/ToUnicode").count() >= 4);
    }

    #[test]
    fn paginates_workspace_sections_and_skips_deleted_pages() {
        let first = test_page("First", &"नमस्ते العربية\n".repeat(90));
        let second = test_page("Second", "One short paragraph");
        let mut deleted = test_page("Deleted", "বাংলা");
        deleted.deleted_at = Some("2026-01-02T00:00:00Z".to_string());

        let pdf = export_pages_pdf(&[first, deleted, second]).unwrap();
        let objects = String::from_utf8_lossy(&pdf);
        assert_eq!(objects.matches("/Type /Page\n").count(), 4);
        assert!(objects.contains("/Count 4"));
    }

    #[test]
    fn empty_workspace_has_one_valid_blank_page() {
        let pdf = export_pages_pdf(&[]).unwrap();
        assert!(String::from_utf8_lossy(&pdf).contains("/Count 1"));
    }
}
