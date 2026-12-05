//! Native rich-file previews from the converter's information-preserving model.
//! Embedded figures stay at their inline position; no package path is read from disk.
use anydoc::{
    model::{Asset, Block, CellSlot, Document, ImageSource, Inline, LinkTarget},
    Format,
};
use anyhow::{ensure, Context, Result};
use std::{
    collections::HashMap,
    io::{Cursor, Read},
    path::Path,
};
use wisp_dto::notebook_preview::{DocumentFormat, Part, MAX_SOURCE_BYTES};

const MAX_NODES: usize = 4_096;
const MAX_TEXT: usize = 512 * 1024;
const LIMIT: &str = "This document exceeds the native preview limits.";
const NOTE: &str = "Document text, tables and embedded pictures. Original page layout and interactive content are not shown.";

fn format(path: &str) -> Option<Format> {
    Format::from_path(Path::new(path)).filter(|format| {
        matches!(
            format,
            Format::Doc
                | Format::Docx
                | Format::Odt
                | Format::Ppt
                | Format::Pptx
                | Format::Odp
                | Format::Rtf
                | Format::Epub
        )
    })
}

pub fn is_supported(path: &str) -> bool {
    format(path).is_some()
}

/// On a worker. The archive and the model never cross into the native window.
pub fn read(path: &str, bytes: &[u8]) -> Result<Vec<Part>> {
    let format = format(path).context("Unsupported document format.")?;
    ensure!(
        bytes.len() as u64 <= MAX_SOURCE_BYTES,
        "Document exceeds the 32 MiB preview limit."
    );
    if matches!(
        format,
        Format::Docx | Format::Pptx | Format::Odt | Format::Odp | Format::Epub
    ) {
        preflight(bytes).context("Cannot preview this document")?;
    }
    let document = anydoc::to_document(bytes, format).context("Cannot preview this document")?;
    render(&document)
}

fn preflight(bytes: &[u8]) -> Result<()> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    ensure!(archive.len() <= 4_096, "{LIMIT}");
    let mut total = 0u64;
    let mut budget = XmlBudget::default();
    for index in 0..archive.len() {
        let file = archive.by_index(index)?;
        let size = file.size();
        total += size;
        ensure!(
            size <= MAX_SOURCE_BYTES && total <= 128 * 1024 * 1024,
            "{LIMIT}"
        );
        let is_xml = file.name().rsplit('.').next().is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "xml" | "rels" | "xhtml" | "opf"
            )
        });
        if is_xml {
            let mut xml = Vec::new();
            file.take(size + 1).read_to_end(&mut xml)?;
            ensure!(xml.len() as u64 == size, "Incomplete document archive.");
            preflight_xml(&xml, &mut budget)?;
        } else {
            ensure!(
                std::io::copy(&mut file.take(size + 1), &mut std::io::sink())? == size,
                "Incomplete document archive."
            );
        }
    }
    Ok(())
}

// The converter has its own limits. Lower preview limits prevent large XML
// trees, OpenDocument repeat/span expansion and explicit text-space expansion.
#[derive(Default)]
struct XmlBudget {
    events: usize,
    cells: u64,
    spaces: u64,
}

fn preflight_xml(bytes: &[u8], budget: &mut XmlBudget) -> Result<()> {
    use quick_xml::{events::Event, name::ResolveResult, reader::NsReader};
    const TABLE: &[u8] = b"urn:oasis:names:tc:opendocument:xmlns:table:1.0";
    const TEXT: &[u8] = b"urn:oasis:names:tc:opendocument:xmlns:text:1.0";
    // The converter also accepts UTF-16 XML parts. Normalize their BOM-based
    // form before quick-xml's ASCII-compatible scanner, dropping the old prolog.
    let normalized;
    let bytes = if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        ensure!(bytes.len() % 2 == 0, "Invalid document XML.");
        let little = bytes[0] == 0xff;
        let units = bytes[2..]
            .chunks_exact(2)
            .map(|pair| {
                if little {
                    u16::from_le_bytes([pair[0], pair[1]])
                } else {
                    u16::from_be_bytes([pair[0], pair[1]])
                }
            })
            .collect::<Vec<_>>();
        normalized = String::from_utf16(&units)?;
        let text = if normalized.starts_with("<?xml") {
            normalized
                .find("?>")
                .map(|end| &normalized[end + 2..])
                .unwrap_or(&normalized)
        } else {
            &normalized
        };
        text.as_bytes()
    } else {
        bytes
    };
    let mut xml = NsReader::from_reader(bytes);
    let mut stack = vec![1u64];
    loop {
        let event = xml.read_event()?;
        budget.events += 1;
        ensure!(budget.events <= 100_000, "{LIMIT}");
        match event {
            Event::Start(ref tag) | Event::Empty(ref tag) => {
                let mut repeats = *stack.last().unwrap();
                let (mut span, mut count) = (1u64, 1u64);
                for attr in tag.attributes() {
                    let attr = attr?;
                    let (namespace, local) = xml.resolver().resolve_attribute(attr.key);
                    let namespace = match namespace {
                        ResolveResult::Bound(ns) => ns.as_ref().to_vec(),
                        _ => vec![],
                    };
                    let name = local.as_ref();
                    let repeat = namespace == TABLE
                        && matches!(name, b"number-rows-repeated" | b"number-columns-repeated");
                    let spanned = namespace == TABLE
                        && matches!(name, b"number-rows-spanned" | b"number-columns-spanned");
                    let spaced = namespace == TEXT && name == b"c";
                    if repeat || spanned || spaced {
                        let value = attr
                            .decoded_and_normalized_value(
                                quick_xml::XmlVersion::Implicit1_0,
                                xml.decoder(),
                            )?
                            .parse::<u64>()?;
                        ensure!(value > 0 && value <= MAX_TEXT as u64, "{LIMIT}");
                        if repeat {
                            repeats = repeats.checked_mul(value).context(LIMIT)?;
                        }
                        if spanned {
                            span = span.checked_mul(value).context(LIMIT)?;
                        }
                        if spaced {
                            count = value;
                        }
                    }
                }
                ensure!(repeats <= 20_000, "{LIMIT}");
                let (namespace, local) = xml.resolver().resolve_element(tag.name());
                if namespace == ResolveResult::Bound(quick_xml::name::Namespace(TABLE))
                    && matches!(local.as_ref(), b"table-cell" | b"covered-table-cell")
                {
                    budget.cells = budget
                        .cells
                        .checked_add(repeats.checked_mul(span).context(LIMIT)?)
                        .context(LIMIT)?;
                    ensure!(budget.cells <= 20_000, "{LIMIT}");
                }
                if namespace == ResolveResult::Bound(quick_xml::name::Namespace(TEXT))
                    && local.as_ref() == b"s"
                {
                    budget.spaces = budget
                        .spaces
                        .checked_add(repeats.checked_mul(count).context(LIMIT)?)
                        .context(LIMIT)?;
                    ensure!(budget.spaces <= MAX_TEXT as u64, "{LIMIT}");
                }
                if matches!(event, Event::Start(_)) {
                    stack.push(repeats);
                }
                ensure!(stack.len() <= 128, "{LIMIT}");
            }
            Event::End(_) => {
                ensure!(stack.len() > 1, "Invalid document XML.");
                stack.pop();
            }
            // External DTD declarations are inert in both scanners. Internal
            // entity subsets are refused; no resource is ever resolved.
            Event::DocType(declaration) if declaration.contains(&b'[') => {
                anyhow::bail!("Unsupported document XML declaration.")
            }
            Event::Eof => {
                ensure!(stack.len() == 1, "Invalid document XML.");
                break;
            }
            _ => (),
        }
    }
    Ok(())
}

struct Markup<'a> {
    html: String,
    assets: &'a [Asset],
    files: HashMap<String, usize>,
    nodes: usize,
    text: usize,
    truncated: bool,
    missing_images: bool,
}

impl Markup<'_> {
    fn visit(&mut self, depth: usize) -> bool {
        if self.nodes == MAX_NODES || depth > 64 || self.text == MAX_TEXT {
            self.truncated = true;
            false
        } else {
            self.nodes += 1;
            true
        }
    }
    fn escaped(&mut self, value: &str) {
        for ch in value.chars() {
            let mut utf8 = [0; 4];
            let text = match ch {
                '&' => "&amp;",
                '<' => "&lt;",
                '>' => "&gt;",
                '"' => "&quot;",
                '\'' => "&#39;",
                _ => ch.encode_utf8(&mut utf8),
            };
            if text.len() > MAX_TEXT - self.text {
                self.text = MAX_TEXT;
                self.truncated = true;
                break;
            }
            self.text += text.len();
            self.html.push_str(text);
        }
    }
    fn inlines(&mut self, inlines: &[Inline], depth: usize) {
        for inline in inlines {
            if !self.visit(depth) {
                break;
            }
            match inline {
                Inline::Text { text, style } => {
                    let tags = [
                        (style.bold, "strong"),
                        (style.italic, "em"),
                        (style.strike, "del"),
                        (style.code, "code"),
                    ];
                    for (_, tag) in tags.iter().filter(|(yes, _)| *yes) {
                        self.html.push_str(&format!("<{tag}>"));
                    }
                    self.escaped(text);
                    for (_, tag) in tags.iter().rev().filter(|(yes, _)| *yes) {
                        self.html.push_str(&format!("</{tag}>"));
                    }
                }
                Inline::Image { alt, source } => {
                    let asset = match source {
                        ImageSource::Asset(id) => self.assets.get(id.0),
                        _ => None,
                    };
                    let extension = asset.and_then(|asset| match asset.media_type.as_str() {
                        "image/png" => Some("png"),
                        "image/jpeg" => Some("jpg"),
                        "image/gif" => Some("gif"),
                        "image/svg+xml" => Some("svg"),
                        "image/webp" => Some("webp"),
                        "image/bmp" => Some("bmp"),
                        _ => None,
                    });
                    if let (Some(asset), Some(ext)) = (asset, extension) {
                        let key = format!("embedded/{}.{}", asset.id.0, ext);
                        if self.files.contains_key(&key) || self.files.len() < 64 {
                            self.files.insert(key.clone(), asset.id.0);
                            self.html.push_str(&format!("<img src=\"{key}\" alt=\""));
                            self.escaped(alt);
                            self.html.push_str("\">");
                        } else {
                            self.missing_images = true;
                            self.escaped(alt);
                        }
                    } else {
                        self.missing_images = true;
                        self.escaped(alt);
                    }
                }
                Inline::Link { content, target } => {
                    let target = match target {
                        LinkTarget::External(url) if url.len() <= 4096 => url::Url::parse(url)
                            .ok()
                            .filter(|url| matches!(url.scheme(), "http" | "https" | "mailto"))
                            .map(|url| url.to_string()),
                        _ => None,
                    };
                    // Never shorten a URL into a different clickable destination.
                    let target =
                        target.filter(|url| url.len().saturating_mul(6) <= MAX_TEXT - self.text);
                    if let Some(url) = &target {
                        self.html.push_str("<a href=\"");
                        self.escaped(url);
                        self.html.push_str("\">");
                    }
                    self.inlines(content, depth + 1);
                    if target.is_some() {
                        self.html.push_str("</a>");
                    }
                }
                Inline::NoteRef(id) => {
                    self.html.push('[');
                    self.escaped(id);
                    self.html.push(']');
                }
                Inline::LineBreak => self.html.push_str("<br>"),
                Inline::Anchor(_) => (),
            }
        }
    }
    fn blocks(&mut self, blocks: &[Block], depth: usize) {
        for block in blocks {
            if !self.visit(depth) {
                break;
            }
            match block {
                Block::Paragraph(content) => {
                    self.html.push_str("<p>");
                    self.inlines(content, depth + 1);
                    self.html.push_str("</p>");
                }
                Block::Heading { level, content, .. } => {
                    let level = level.clamp(&1, &6);
                    self.html.push_str(&format!("<h{level}>"));
                    self.inlines(content, depth + 1);
                    self.html.push_str(&format!("</h{level}>"));
                }
                Block::BlockQuote(blocks) => {
                    self.html.push_str("<blockquote>");
                    self.blocks(blocks, depth + 1);
                    self.html.push_str("</blockquote>");
                }
                Block::CodeBlock { text, .. } => {
                    self.html.push_str("<pre><code>");
                    self.escaped(text);
                    self.html.push_str("</code></pre>");
                }
                Block::Rule => self.html.push_str("<hr>"),
                Block::List(list) => {
                    // Native HTML lists do not retain arbitrary start numbers or
                    // marker families. Keep resolved markers as literal text.
                    let explicit =
                        list.ordered() || list.items.iter().any(|item| item.marker_label.is_some());
                    self.html.push_str(if explicit { "<div>" } else { "<ul>" });
                    for (index, item) in list.items.iter().enumerate() {
                        if !self.visit(depth + 1) {
                            break;
                        }
                        self.html.push_str(if explicit { "<div>" } else { "<li>" });
                        if let Some(checked) = item.checked {
                            self.escaped(if checked { "[x] " } else { "[ ] " });
                        }
                        if list.ordered() || item.marker_label.is_some() {
                            let label = item.marker_label.clone().unwrap_or_else(|| {
                                list.marker.label(list.start.saturating_add(index as u64))
                            });
                            self.escaped(&label);
                            self.html.push(' ');
                        }
                        self.blocks(&item.blocks, depth + 2);
                        self.html
                            .push_str(if explicit { "</div>" } else { "</li>" });
                    }
                    self.html
                        .push_str(if explicit { "</div>" } else { "</ul>" });
                }
                Block::Table(table) => {
                    self.html.push_str("<table>");
                    for (index, row) in table.grid.iter().enumerate() {
                        if !self.visit(depth + 1) {
                            break;
                        }
                        self.html.push_str("<tr>");
                        for cell in row {
                            if !self.visit(depth + 2) {
                                break;
                            }
                            let tag = if index < table.header_rows {
                                "th"
                            } else {
                                "td"
                            };
                            self.html.push_str(&format!("<{tag}>"));
                            if let CellSlot::Origin(cell) = cell {
                                self.blocks(&cell.blocks, depth + 3);
                            }
                            self.html.push_str(&format!("</{tag}>"));
                        }
                        self.html.push_str("</tr>");
                    }
                    self.html.push_str("</table>");
                }
            }
        }
    }
}

fn render(document: &Document) -> Result<Vec<Part>> {
    let mut markup = Markup {
        html: String::new(),
        assets: &document.assets,
        files: HashMap::new(),
        nodes: 0,
        text: 0,
        truncated: false,
        missing_images: false,
    };
    markup.blocks(&document.blocks, 0);
    for note in &document.notes {
        if !markup.visit(0) {
            break;
        }
        markup.html.push_str("<p>[");
        markup.escaped(&note.id);
        markup.html.push_str("]</p>");
        markup.blocks(&note.blocks, 0);
    }
    let mut loader = |path: &str, cap: u64| -> Result<Vec<u8>> {
        let index = *markup.files.get(path).context("Unknown embedded image")?;
        let asset = document
            .assets
            .get(index)
            .context("Unknown embedded image")?;
        ensure!(
            asset.bytes.len() as u64 <= cap,
            "Embedded picture exceeds the preview limit"
        );
        Ok(asset.bytes.clone())
    };
    let mut parts = vec![Part::Notice { text: NOTE.into() }];
    parts.extend(crate::notebook::read_document(
        DocumentFormat::Html,
        &markup.html,
        false,
        &mut loader,
    )?);
    if markup.truncated {
        parts.push(Part::Notice {
            text: "Large document: only a bounded preview is shown.".into(),
        });
    }
    if markup.missing_images {
        parts.push(Part::Notice {text:"Some pictures are external, missing or unsupported; their alternative text is shown.".into()});
    }
    Ok(parts)
}

#[cfg(test)]
#[path = "../../../contracts/rich-document/v1/fixture.rs"]
mod fixture;

#[cfg(test)]
mod tests {
    use super::*;
    use anydoc::model::{AssetId, Style};

    fn html(parts: &[Part]) -> &str {
        parts
            .iter()
            .find_map(|part| {
                if let Part::Html { text, .. } = part {
                    Some(text.as_str())
                } else {
                    None
                }
            })
            .unwrap()
    }
    fn images(parts: &[Part]) -> usize {
        parts
            .iter()
            .map(|part| {
                if let Part::Html {
                    images, animations, ..
                } = part
                {
                    images.len() + animations.len()
                } else {
                    0
                }
            })
            .sum()
    }
    fn image_document(mime: &str, bytes: Vec<u8>) -> Document {
        Document {
            blocks: vec![Block::Paragraph(vec![
                Inline::plain("Before"),
                Inline::Image {
                    alt: "Figure".into(),
                    source: ImageSource::Asset(AssetId(0)),
                },
                Inline::plain("After"),
            ])],
            assets: vec![Asset {
                id: AssetId(0),
                media_type: mime.into(),
                origin_part: "untrusted/path".into(),
                bytes,
            }],
            notes: vec![],
        }
    }

    #[test]
    fn office_images_docx_keeps_inline_and_table_positions_and_deduplicates_figures() {
        let parts = read("test.DOCX", &fixture::docx()).unwrap();
        let text = html(&parts);
        assert!(text.find("Before").unwrap() < text.find("wisp-notebook-attachment:").unwrap());
        assert!(text.find("wisp-notebook-attachment:").unwrap() < text.find("After").unwrap());
        assert!(text.contains("<table>") && text.contains("Cell") && text.contains("中文"));
        assert_eq!(text.matches("wisp-notebook-attachment:").count(), 2);
        assert_eq!(images(&parts), 1);
        assert!(text.contains("External figure"));
        assert!(!text.contains("example.invalid") && !text.contains("word/media"));
        assert!(parts
            .iter()
            .any(|part| matches!(part,Part::Notice {text} if text.starts_with("Some pictures"))));
    }

    #[test]
    fn office_images_presentation_uses_slide_order_instead_of_archive_order() {
        for path in ["talk.pptx", "talk.PPTM", "talk.ppsx", "talk.ppsm"] {
            let parts = read(path, &fixture::pptx()).unwrap();
            let text = html(&parts);
            assert!(text.find("First slide").unwrap() < text.find("Second slide").unwrap());
            assert_eq!(text.matches("wisp-notebook-attachment:").count(), 2);
            assert_eq!(images(&parts), 1);
        }
    }

    #[test]
    fn office_images_opendocument_epub_and_rtf_keep_their_embedded_picture() {
        for (path, bytes) in [
            ("text.odt", fixture::odf(false)),
            ("slides.odp", fixture::odf(true)),
            ("book.epub", fixture::epub()),
            ("text.rtf", fixture::rtf()),
        ] {
            let parts = read(path, &bytes).unwrap();
            assert_eq!(images(&parts), 1, "{path}: {parts:?}");
            let text = html(&parts);
            assert!(
                text.contains("Before") && text.contains("After"),
                "{path}: {text}"
            );
        }
    }

    #[test]
    fn office_images_shared_decoder_accepts_raster_svg_and_animation_assets() {
        use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
        for (mime, format) in [
            ("image/png", ImageFormat::Png),
            ("image/jpeg", ImageFormat::Jpeg),
            ("image/gif", ImageFormat::Gif),
            ("image/webp", ImageFormat::WebP),
            ("image/bmp", ImageFormat::Bmp),
        ] {
            let picture = DynamicImage::ImageRgb8(RgbImage::from_pixel(2, 1, Rgb([255, 0, 0])));
            let mut bytes = Cursor::new(Vec::new());
            picture.write_to(&mut bytes, format).unwrap();
            let parts = render(&image_document(mime, bytes.into_inner())).unwrap();
            assert_eq!(images(&parts), 1, "{mime}");
        }
        let parts=read("figure.docm",&fixture::docx_image("figure.svg",br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="1"><rect width="2" height="1" fill="red"/></svg>"#)).unwrap();
        assert_eq!(images(&parts), 1);
    }

    #[test]
    fn office_images_bad_external_missing_and_oversized_figures_keep_text() {
        for (mime, bytes) in [
            ("image/png", b"broken png".to_vec()),
            (
                "image/svg+xml",
                br#"<svg xmlns="http://www.w3.org/2000/svg" width="999999" height="999999"/>"#
                    .to_vec(),
            ),
            ("image/emf", vec![0; 8]),
        ] {
            let parts = render(&image_document(mime, bytes)).unwrap();
            assert_eq!(images(&parts), 0);
            assert!(html(&parts).contains("Before") && html(&parts).contains("After"));
            assert!(
                parts
                    .iter()
                    .filter(|part| matches!(part, Part::Notice { .. }))
                    .count()
                    > 1
            );
        }
        let mut doc = image_document("image/png", fixture::png());
        doc.assets.clear();
        assert_eq!(images(&render(&doc).unwrap()), 0);
    }

    #[test]
    fn office_images_model_bounds_text_nodes_links_and_figure_count() {
        let mut doc = image_document("image/png", fixture::png());
        let style = Style {
            bold: true,
            italic: true,
            strike: true,
            code: true,
        };
        doc.blocks = vec![Block::Paragraph(vec![
            Inline::Text {
                text: "&".repeat(MAX_TEXT),
                style,
            },
            Inline::Link {
                content: vec![Inline::plain("link")],
                target: LinkTarget::External("https://example.org/path".into()),
            },
        ])];
        let parts = render(&doc).unwrap();
        assert!(html(&parts).len() < 1024 * 1024 && !html(&parts).contains("href"));
        assert!(parts
            .iter()
            .any(|part| matches!(part,Part::Notice{text} if text.starts_with("Large document"))));
        doc.blocks = vec![Block::Paragraph(vec![
            Inline::Text {
                text: "x".into(),
                style
            };
            MAX_NODES + 1
        ])];
        assert!(render(&doc).is_ok());
        doc.blocks.clear();
        doc.assets.clear();
        for index in 0..65 {
            doc.assets.push(Asset {
                id: AssetId(index),
                media_type: "image/png".into(),
                origin_part: format!("{index}.png"),
                bytes: fixture::png(),
            });
            doc.blocks.push(Block::Paragraph(vec![Inline::Image {
                alt: format!("Figure {index}"),
                source: ImageSource::Asset(AssetId(index)),
            }]));
        }
        let parts = render(&doc).unwrap();
        assert_eq!(images(&parts), 64);
        assert!(html(&parts).contains("Figure 64"));
    }

    #[test]
    fn office_images_archive_and_xml_limits_fail_before_conversion() {
        assert!(read("bad.docx", b"not zip").is_err());
        assert!(read("large.rtf", &vec![0; MAX_SOURCE_BYTES as usize + 1]).is_err());
        let large = fixture::archive(&[(
            "word/document.xml",
            &vec![b' '; MAX_SOURCE_BYTES as usize + 1],
        )]);
        assert!(preflight(&large).is_err());
        for xml in ["<a><b></a>","<!DOCTYPE a [<!ENTITY x SYSTEM 'file:///secret'>]><a>&x;</a>",
            "<t:table xmlns:t='urn:oasis:names:tc:opendocument:xmlns:table:1.0'><t:table-row t:number-rows-repeated='1000'><t:table-cell t:number-columns-repeated='1000'/></t:table-row></t:table>",
            "<t:p xmlns:t='urn:oasis:names:tc:opendocument:xmlns:text:1.0'><t:s t:c='18446744073709551615'/></t:p>"] {
            assert!(preflight_xml(xml.as_bytes(),&mut XmlBudget::default()).is_err(),"{xml}");
        }
        let deep = format!("{}{}", "<a>".repeat(129), "</a>".repeat(129));
        assert!(preflight_xml(deep.as_bytes(), &mut XmlBudget::default()).is_err());
        let mut budget = XmlBudget::default();
        let repeated=b"<t:table xmlns:t='urn:oasis:names:tc:opendocument:xmlns:table:1.0'><t:table-row><t:table-cell t:number-columns-repeated='15000'/></t:table-row></t:table>";
        preflight_xml(repeated, &mut budget).unwrap();
        assert!(preflight_xml(repeated, &mut budget).is_err());
    }

    #[test]
    fn office_images_utf16_and_namespace_aliases_share_preflight_limits() {
        for little in [true, false] {
            let xml="<?xml version='1.0' encoding='UTF-16'?><x:table xmlns:x='urn:oasis:names:tc:opendocument:xmlns:table:1.0'><x:table-row><x:table-cell x:number-columns-spanned='3'/></x:table-row></x:table>";
            let mut bytes = if little {
                vec![0xff, 0xfe]
            } else {
                vec![0xfe, 0xff]
            };
            for value in xml.encode_utf16() {
                bytes.extend(if little {
                    value.to_le_bytes()
                } else {
                    value.to_be_bytes()
                });
            }
            let mut budget = XmlBudget::default();
            preflight_xml(&bytes, &mut budget).unwrap();
            assert_eq!(budget.cells, 3);
        }
        preflight_xml(
            b"<!DOCTYPE html SYSTEM 'https://example.invalid/ignored.dtd'><html/>",
            &mut XmlBudget::default(),
        )
        .unwrap();
        for path in ["book.xlsx", "notebook.ipynb", "file.pdf", "data.csv"] {
            assert!(!is_supported(path));
        }
        for path in ["text.doc", "text.docm", "talk.ppt", "text.odt", "book.EPUB"] {
            assert!(is_supported(path));
        }
    }

    #[test]
    fn office_images_preserves_lists_headers_notes_and_literal_markup() {
        use anydoc::model::{Cell, List, ListItem, MarkerKind, Note, NoteKind, Table, TableKind};
        let mut doc = image_document("image/png", fixture::png());
        doc.blocks.insert(
            0,
            Block::heading(2, vec![Inline::plain("<script>literal</script>")]),
        );
        doc.blocks.push(Block::List(List {
            marker: MarkerKind::LowerRoman,
            start: 7,
            items: vec![ListItem {
                blocks: vec![Block::Paragraph(vec![
                    Inline::plain("List item"),
                    Inline::NoteRef("note-1".into()),
                ])],
                checked: Some(true),
                marker_label: None,
            }],
        }));
        doc.blocks.push(Block::Table(Table::from_rows(
            vec![vec![Cell::from_inlines(vec![Inline::plain("Header")])]],
            1,
            TableKind::Data,
        )));
        doc.blocks.push(Block::Paragraph(vec![
            Inline::Link {
                content: vec![Inline::plain("safe link")],
                target: LinkTarget::External("https://example.org/paper?a=1&b=2".into()),
            },
            Inline::Link {
                content: vec![Inline::plain("unsafe link text")],
                target: LinkTarget::External("javascript:alert(1)".into()),
            },
        ]));
        doc.notes.push(Note {
            id: "note-1".into(),
            kind: NoteKind::Footnote,
            blocks: vec![Block::Paragraph(vec![Inline::plain("Footnote body")])],
        });
        let parts = render(&doc).unwrap();
        let text = html(&parts);
        assert!(
            text.contains("&lt;script&gt;literal&lt;/script&gt;") && !text.contains("<script>")
        );
        assert!(text.contains("vii.") && text.contains("[x]") && !text.contains("<ul>"));
        assert!(
            text.contains("<th>") && text.contains("Footnote body") && text.contains("[note-1]")
        );
        assert!(text.contains("https://example.org/paper?a=1&amp;b=2"));
        assert!(!text.contains("javascript:") && text.contains("unsafe link text"));
        assert_eq!(images(&parts), 1);
    }
}
