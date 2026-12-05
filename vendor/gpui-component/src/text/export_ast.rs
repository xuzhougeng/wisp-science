//! Neutral projection of the native HTML reader for CPU exports. No app,
//! window, resource loading or Markdown serialization is involved.
use super::{
    format::html,
    node::{self, ColumnumnAlign, NodeContext, Paragraph},
};
use gpui::DefiniteLength;
use markdown::mdast::{self as m, Node as M};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ExportImageSize {
    pub width: Option<DefiniteLength>,
    pub height: Option<DefiniteLength>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExportCell {
    pub span: super::CellSpan,
    pub align: Option<m::AlignKind>,
    pub header: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExportTable {
    pub cells: Vec<Vec<ExportCell>>,
    pub group_ends: Vec<usize>,
}

/// Markdown semantics plus the native HTML metadata that mdast cannot express.
/// Container children live here; `node` keeps its kind and non-child fields.
#[derive(Clone, Debug)]
pub struct ExportNode {
    pub node: M,
    pub children: Vec<ExportNode>,
    pub image: Option<ExportImageSize>,
    pub table: Option<ExportTable>,
    /// Resolved HTML list-item number; mdast's unsigned list start cannot carry
    /// negative, descending or individually reset counters.
    pub ordinal: Option<i128>,
}
impl ExportNode {
    pub fn from_mdast(mut node: M) -> Self {
        let children = node
            .children_mut()
            .map(std::mem::take)
            .unwrap_or_default()
            .into_iter()
            .map(Self::from_mdast)
            .collect();
        Self {
            node,
            children,
            image: None,
            table: None,
            ordinal: None,
        }
    }
    pub fn into_mdast(mut self) -> M {
        if let Some(children) = self.node.children_mut() {
            *children = self.children.into_iter().map(Self::into_mdast).collect();
        }
        self.node
    }
    pub fn children(&self) -> Option<&Vec<Self>> {
        self.node.children().map(|_| &self.children)
    }
    pub fn children_mut(&mut self) -> Option<&mut Vec<Self>> {
        if self.node.children().is_some() {
            Some(&mut self.children)
        } else {
            None
        }
    }
}

/// Project bounded, sanitized static HTML supplied by the caller. This performs
/// no resource IO; image URLs only identify caller-prepared resources.
pub fn html_for_export(source: &str) -> Result<ExportNode, String> {
    if source.len() > 16 * 1024 * 1024 {
        return Err("HTML exceeds the export limit".into());
    }
    let native = html::parse(source, &mut NodeContext::default()).map_err(|e| e.to_string())?;
    let mut images = VecDeque::new();
    let root = project(&native, &mut |url, width, height| {
        images.push_back(ExportImageSize { width, height });
        url.to_owned()
    });
    let mut tables = VecDeque::new();
    let mut ordinals = VecDeque::new();
    fn collect(
        node: &node::Node,
        tables: &mut VecDeque<ExportTable>,
        ordinals: &mut VecDeque<Option<i128>>,
    ) {
        if let node::Node::ListItem { ordinal, .. } = node {
            ordinals.push_back(*ordinal);
        }
        match node {
            node::Node::Table(table) => tables.push_back(ExportTable {
                cells: table
                    .children
                    .iter()
                    .map(|row| {
                        row.children
                            .iter()
                            .map(|cell| ExportCell {
                                span: cell.span,
                                align: cell.align.map(|align| match align {
                                    ColumnumnAlign::Left => m::AlignKind::Left,
                                    ColumnumnAlign::Center => m::AlignKind::Center,
                                    ColumnumnAlign::Right => m::AlignKind::Right,
                                }),
                                header: cell.header,
                            })
                            .collect()
                    })
                    .collect(),
                group_ends: table
                    .children
                    .iter()
                    .map(|row| row.group_end.unwrap_or(table.children.len()))
                    .collect(),
            }),
            node::Node::Root { children }
            | node::Node::List { children, .. }
            | node::Node::ListItem { children, .. }
            | node::Node::Blockquote { children } => {
                for child in children {
                    collect(child, tables, ordinals);
                }
            }
            _ => {}
        }
    }
    collect(&native, &mut tables, &mut ordinals);
    fn annotate(
        node: &mut ExportNode,
        images: &mut VecDeque<ExportImageSize>,
        tables: &mut VecDeque<ExportTable>,
        ordinals: &mut VecDeque<Option<i128>>,
    ) {
        if matches!(node.node, M::Image(_)) {
            node.image = images.pop_front();
        }
        if matches!(node.node, M::Table(_)) {
            node.table = tables.pop_front();
        }
        if matches!(node.node, M::ListItem(_)) {
            node.ordinal = ordinals.pop_front().flatten();
        }
        for child in &mut node.children {
            annotate(child, images, tables, ordinals);
        }
    }
    let mut root = ExportNode::from_mdast(root);
    annotate(&mut root, &mut images, &mut tables, &mut ordinals);
    if !images.is_empty() || !tables.is_empty() || !ordinals.is_empty() {
        return Err("Native HTML metadata does not match its content.".into());
    }
    Ok(root)
}

type ImageMapper<'a> =
    dyn FnMut(&str, Option<DefiniteLength>, Option<DefiniteLength>) -> String + 'a;

/// Project a bounded static HTML fragment through the same reader as GPUI.
/// Callers sanitize and bound the HTML before this function; native export uses
/// wisp-app's HTML5 token/tree limits and strips executable/resource attributes.
pub fn html_to_mdast(source: &str) -> Result<M, String> {
    html_to_mdast_with_images(source, &mut |url, _, _| url.to_owned())
}

/// Preserve per-occurrence image dimensions in a caller-owned side table.
/// The callback returns the image key to place in the neutral AST; it performs
/// no resource resolution here. Repeated URLs may have different dimensions.
pub fn html_to_mdast_with_images(source: &str, images: &mut ImageMapper<'_>) -> Result<M, String> {
    if source.len() > 16 * 1024 * 1024 {
        return Err("HTML exceeds the export limit".into());
    }
    html::parse(source, &mut NodeContext::default())
        .map(|n| project(&n, images))
        .map_err(|e| e.to_string())
}

fn text(value: &str) -> M {
    if value.contains('\n') {
        let mut children = Vec::new();
        for (i, line) in value.split('\n').enumerate() {
            if i > 0 {
                children.push(M::Break(m::Break { position: None }));
            }
            children.push(M::Text(m::Text {
                value: line.into(),
                position: None,
            }));
        }
        M::Root(m::Root {
            children,
            position: None,
        })
    } else {
        M::Text(m::Text {
            value: value.into(),
            position: None,
        })
    }
}
fn paragraph(p: &Paragraph, images: &mut ImageMapper<'_>) -> Vec<M> {
    let mut out = Vec::new();
    for child in &p.children {
        // Split at every mark boundary. Overlapping/nested styles combine;
        // unmarked prefixes and suffixes survive, including Unicode offsets.
        let mut bounds = vec![0, child.text.len()];
        for (range, _) in &child.marks {
            bounds.extend([range.start, range.end]);
        }
        bounds.retain(|&i| i <= child.text.len() && child.text.is_char_boundary(i));
        bounds.sort_unstable();
        bounds.dedup();
        for range in bounds.windows(2) {
            let value = &child.text[range[0]..range[1]];
            let marks: Vec<_> = child
                .marks
                .iter()
                .filter(|(r, _)| r.start <= range[0] && r.end >= range[1])
                .map(|(_, m)| m)
                .collect();
            let mut n = if marks.iter().any(|m| m.code) {
                M::InlineCode(m::InlineCode {
                    value: value.into(),
                    position: None,
                })
            } else {
                text(value)
            };
            if marks.iter().any(|m| m.bold) {
                n = M::Strong(m::Strong {
                    children: vec![n],
                    position: None,
                });
            }
            if marks.iter().any(|m| m.italic) {
                n = M::Emphasis(m::Emphasis {
                    children: vec![n],
                    position: None,
                });
            }
            if marks.iter().any(|m| m.strikethrough) {
                n = M::Delete(m::Delete {
                    children: vec![n],
                    position: None,
                });
            }
            if let Some(link) = marks.iter().rev().find_map(|m| m.link.as_ref()) {
                n = M::Link(m::Link {
                    children: vec![n],
                    url: link.url.to_string(),
                    title: link.title.as_ref().map(ToString::to_string),
                    position: None,
                });
            }
            out.push(n);
        }
        if let Some(image) = &child.image {
            let mut n = M::Image(m::Image {
                alt: image
                    .alt
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default(),
                url: images(&image.url.to_string(), image.width, image.height),
                title: image.title.as_ref().map(ToString::to_string),
                position: None,
            });
            if let Some(link) = &image.link {
                n = M::Link(m::Link {
                    children: vec![n],
                    url: link.url.to_string(),
                    title: link.title.as_ref().map(ToString::to_string),
                    position: None,
                });
            }
            out.push(n);
        }
    }
    out
}

fn project(node: &node::Node, images: &mut ImageMapper<'_>) -> M {
    use node::Node as N;
    match node {
        N::Root { children } => M::Root(m::Root {
            children: children.iter().map(|n| project(n, images)).collect(),
            position: None,
        }),
        N::Paragraph(p) => M::Paragraph(m::Paragraph {
            children: paragraph(p, images),
            position: None,
        }),
        N::Heading { level, children } => M::Heading(m::Heading {
            depth: *level,
            children: paragraph(children, images),
            position: None,
        }),
        N::Blockquote { children } => M::Blockquote(m::Blockquote {
            children: children.iter().map(|n| project(n, images)).collect(),
            position: None,
        }),
        N::List {
            children,
            ordered,
            start,
        } => M::List(m::List {
            children: children.iter().map(|n| project(n, images)).collect(),
            ordered: *ordered,
            start: ordered.then_some(*start),
            spread: false,
            position: None,
        }),
        N::ListItem {
            children,
            spread,
            checked,
            ..
        } => M::ListItem(m::ListItem {
            children: children.iter().map(|n| project(n, images)).collect(),
            spread: *spread,
            checked: *checked,
            position: None,
        }),
        N::CodeBlock(code) => M::Code(m::Code {
            value: code.code().to_string(),
            lang: code.lang().as_ref().map(ToString::to_string),
            meta: None,
            position: None,
        }),
        N::Table(table) => M::Table(m::Table {
            align: table
                .column_aligns
                .iter()
                .map(|a| match a {
                    ColumnumnAlign::Left => m::AlignKind::Left,
                    ColumnumnAlign::Center => m::AlignKind::Center,
                    ColumnumnAlign::Right => m::AlignKind::Right,
                })
                .collect(),
            children: table
                .children
                .iter()
                .map(|r| {
                    M::TableRow(m::TableRow {
                        children: r
                            .children
                            .iter()
                            .map(|c| {
                                M::TableCell(m::TableCell {
                                    children: paragraph(&c.children, images),
                                    position: None,
                                })
                            })
                            .collect(),
                        position: None,
                    })
                })
                .collect(),
            position: None,
        }),
        N::Break { .. } => M::Break(m::Break { position: None }),
        N::Divider => M::ThematicBreak(m::ThematicBreak { position: None }),
        N::Definition {
            identifier,
            url,
            title,
        } => M::Definition(m::Definition {
            identifier: identifier.to_string(),
            label: None,
            url: url.to_string(),
            title: title.as_ref().map(ToString::to_string),
            position: None,
        }),
        N::Unknown => text(""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_table_export_keeps_cell_metadata_and_images_in_their_own_tree() {
        let source = "<table><tbody><tr align='right'><th rowspan='0'>Group</th><th colspan='2'>Values</th></tr><tr><td align='left'><img src='same' width='40'></td><td align='center'><img src='same' width='50%'></td></tr></tbody></table>";
        let root = html_for_export(source).unwrap();
        let table = root.table.as_ref().unwrap();
        assert_eq!(table.group_ends, [2, 2]);
        assert_eq!(
            table.cells[0][0].span,
            super::super::CellSpan {
                columns: 1,
                rows: 0
            }
        );
        assert_eq!(table.cells[0][1].span.columns, 2);
        assert_eq!(table.cells[0][1].align, Some(m::AlignKind::Right));
        assert_eq!(table.cells[1][0].align, Some(m::AlignKind::Left));
        assert_eq!(table.cells[1][1].align, Some(m::AlignKind::Center));
        assert_eq!(
            root.children[1].children[0].children[0]
                .image
                .unwrap()
                .width,
            Some(gpui::px(40.).into())
        );
        assert_eq!(
            root.children[1].children[1].children[0]
                .image
                .unwrap()
                .width,
            Some(gpui::relative(0.5))
        );
        assert_eq!(root.into_mdast(), html_to_mdast(source).unwrap());
    }

    #[test]
    fn native_table_export_mdast_roundtrip_keeps_positions_and_non_html_semantics() {
        let source = "# Heading\n\n7. **item**\n\n| A | B |\n|---:|:---:|\n| x | ![pic](image) |\n\n`<table>`";
        let original = markdown::to_mdast(source, &markdown::ParseOptions::gfm()).unwrap();
        let rich = ExportNode::from_mdast(original.clone());
        assert!(rich.table.is_none() && rich.image.is_none());
        assert_eq!(rich.into_mdast(), original);
    }

    #[test]
    fn native_table_export_preserves_caption_text_and_image_before_the_grid() {
        let root = html_for_export("<table><caption><b>Counts</b><img src='caption' width='12'></caption><tr><td><img src='cell' width='30'></td></tr></table>").unwrap();
        assert_eq!(root.children.len(), 2);
        assert!(
            root.children[0]
                .clone()
                .into_mdast()
                .to_string()
                .contains("Counts")
        );
        assert_eq!(
            root.children[0].children[1].image.unwrap().width,
            Some(gpui::px(12.).into())
        );
        let cell_image = &root.children[1].children[0].children[0].children[0];
        assert!(matches!(&cell_image.node, M::Image(i) if i.url == "cell"));
        assert_eq!(cell_image.image.unwrap().width, Some(gpui::px(30.).into()));
        assert!(root.children[1].table.is_some());
    }

    #[test]
    fn native_html_image_projection_keeps_per_occurrence_sizes_and_link_ownership() {
        let mut seen = Vec::new();
        let tree = html_to_mdast_with_images("<p><a href='https://example.invalid'><img src='same' alt='linked' width='25%'></a><img src='same' height='30'></p><table><tr><td><b><img src='same' width='40' height='50'></b></td></tr></table>", &mut |url, width, height| {
            seen.push((url.to_owned(), width, height));
            format!("image-{}", seen.len())
        }).unwrap();
        assert_eq!(
            seen,
            [
                ("same".into(), Some(gpui::relative(0.25)), None),
                ("same".into(), None, Some(gpui::px(30.).into())),
                (
                    "same".into(),
                    Some(gpui::px(40.).into()),
                    Some(gpui::px(50.).into())
                ),
            ]
        );
        let mut pending = vec![&tree];
        let mut urls = Vec::new();
        let mut links = 0;
        while let Some(node) = pending.pop() {
            if let M::Image(image) = node {
                urls.push(image.url.as_str());
            }
            if let M::Link(link) = node {
                links += 1;
                assert_eq!(link.url, "https://example.invalid");
                assert!(
                    matches!(&link.children[0], M::Image(i) if i.url == "image-1" && i.alt == "linked")
                );
            }
            if let Some(children) = node.children() {
                pending.extend(children.iter().rev());
            }
        }
        assert_eq!(urls, ["image-1", "image-2", "image-3"]);
        assert_eq!(links, 1);
    }

    fn lists(root: &M) -> Vec<(bool, Option<u32>)> {
        let mut out = Vec::new();
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            if let M::List(list) = node {
                out.push((list.ordered, list.start));
            }
            if let Some(children) = node.children() {
                pending.extend(children.iter().rev());
            }
        }
        out
    }

    #[test]
    fn native_list_html_keeps_each_nested_start_and_ignores_unordered_start() {
        let source = "<ol start='7'><li>First<ol start='0'><li>Nested</li><li>Next</li></ol></li><li>Last</li></ol><ul start='9'><li>Bullet</li></ul>";
        assert_eq!(
            lists(&html_to_mdast(source).unwrap()),
            [(true, Some(7)), (true, Some(0)), (false, None)]
        );
        for (value, expected) in [
            ("", 1),
            ("bad", 1),
            ("4294967296", 1),
            ("4294967295", u32::MAX),
            (" 7 ", 7),
        ] {
            let source = format!("<ol start='{value}'><li>A</li><li>B</li></ol>");
            assert_eq!(
                lists(&html_to_mdast(&source).unwrap()),
                [(true, Some(expected))]
            );
        }
    }

    #[test]
    fn native_list_signed_reversed_and_reset_ordinals_survive_typed_export() {
        let source = "<ol reversed><li>Outer A<ol start='-2'><li>Inner A</li><li value='+4suffix'>Inner B</li><li>Inner C</li></ol></li><li></li><li value='-3'>Outer C</li><li>Outer D</li></ol><ul start='99' reversed><li value='20'>Bullet<ol reversed='false'><li>Two</li><li>One</li></ol></li></ul>";
        let tree = html_for_export(source).unwrap();
        let mut pending = vec![&tree];
        let mut ordinals = vec![];
        while let Some(node) = pending.pop() {
            if matches!(node.node, M::ListItem(_)) {
                ordinals.push(node.ordinal);
            }
            pending.extend(node.children.iter().rev());
        }
        assert_eq!(
            ordinals,
            [
                Some(4),
                Some(-2),
                Some(4),
                Some(5),
                Some(3),
                Some(-3),
                Some(-4),
                None,
                Some(2),
                Some(1)
            ]
        );
        let native = html::parse(source, &mut NodeContext::default()).unwrap();
        let text = native.to_markdown();
        for marker in [
            "4. Outer A",
            "-2. Inner A",
            "4. Inner B",
            "5. Inner C",
            "3. ",
            "-3. Outer C",
            "-4. Outer D",
            "- Bullet",
            "2. Two",
            "1. One",
        ] {
            assert!(text.contains(marker), "missing {marker}: {text}");
        }
    }

    #[test]
    fn native_list_html_integer_rules_and_wide_advancement_do_not_wrap() {
        for (attributes, expected) in [
            ("start=' -2tail'", vec![-2, -1]),
            ("start='+0' reversed='false'", vec![0, -1]),
            ("start='bad' reversed", vec![2, 1]),
            (
                "start='9223372036854775807'",
                vec![9223372036854775807, 9223372036854775808],
            ),
            (
                "start='-9223372036854775808' reversed",
                vec![-9223372036854775808, -9223372036854775809],
            ),
            ("start='9223372036854775808'", vec![1, 2]),
            ("start='--3'", vec![1, 2]),
        ] {
            let tree =
                html_for_export(&format!("<ol {attributes}><li>A</li><li>B</li></ol>")).unwrap();
            let mut pending = vec![&tree];
            let mut actual = vec![];
            while let Some(node) = pending.pop() {
                if let Some(ordinal) = node.ordinal {
                    actual.push(ordinal);
                }
                pending.extend(node.children.iter().rev());
            }
            assert_eq!(actual, expected, "{attributes}");
        }
    }

    #[test]
    fn native_list_markdown_reader_retains_nested_zero_and_large_ordinals() {
        let source = "7. First\n\n   0. Nested\n   1. Next\n8. Last\n\nSeparate.\n\n999999999. Large\n999999999. Next\n\n- Bullet\n\n`3. literal`";
        let style = crate::text::TextViewStyle::default();
        let root = crate::text::format::markdown::parse(
            source,
            &style,
            &mut NodeContext::default(),
            &style.highlight_theme,
        )
        .unwrap();
        assert_eq!(
            lists(&project(&root, &mut |url, _, _| url.to_owned())),
            [
                (true, Some(7)),
                (true, Some(0)),
                (true, Some(999999999)),
                (false, None)
            ]
        );
        let copy = root.to_markdown();
        for text in [
            "7. First",
            "0. Nested",
            "1. Next",
            "8. Last",
            "999999999. Large",
            "1000000000. Next",
            "`3. literal`",
        ] {
            assert!(copy.contains(text), "missing {text}: {copy}");
        }
    }
}
