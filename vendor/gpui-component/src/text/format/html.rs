extern crate markup5ever_rcdom as rcdom;

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use gpui::{DefiniteLength, SharedString, px, relative};
use html5ever::tendril::TendrilSink;
use html5ever::{LocalName, ParseOpts, local_name, parse_document};
use markup5ever_rcdom::{Node, NodeData, RcDom};

use crate::text::node::{
    self, ImageNode, InlineNode, LinkMark, NodeContext, Paragraph, Table, TableRow, TextMark,
};

const BLOCK_ELEMENTS: [&str; 35] = [
    "html",
    "body",
    "head",
    "address",
    "article",
    "aside",
    "blockquote",
    "details",
    "summary",
    "dialog",
    "div",
    "dl",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "ul",
    "style",
    "script",
];

/// Parse HTML into AST Node.
pub(crate) fn parse(source: &str, cx: &mut NodeContext) -> Result<node::Node, SharedString> {
    let opts = ParseOpts {
        ..Default::default()
    };

    let bytes = cleanup_html(&source);
    let mut cursor = std::io::Cursor::new(bytes);
    // Ref
    // https://github.com/servo/html5ever/blob/main/rcdom/examples/print-rcdom.rs
    let dom = parse_document(RcDom::default(), opts)
        .from_utf8()
        .read_from(&mut cursor)
        .map_err(|e| SharedString::from(format!("{:?}", e)))?;

    let mut paragraph = Paragraph::default();
    // NOTE: The outer paragraph is not used.
    let node: node::Node =
        parse_node(&dom.document, &mut paragraph, cx).unwrap_or(node::Node::Unknown);
    let node = node.compact();

    let mut pending = vec![&node];
    while let Some(current) = pending.pop() {
        match current {
            node::Node::Table(table) => {
                table.grid().map_err(SharedString::from)?;
            }
            node::Node::Root { children }
            | node::Node::List { children, .. }
            | node::Node::ListItem { children, .. }
            | node::Node::Blockquote { children } => pending.extend(children),
            _ => {}
        }
    }

    Ok(node)
}

fn cleanup_html(source: &str) -> Vec<u8> {
    let mut w = std::io::Cursor::new(vec![]);
    let mut r = std::io::Cursor::new(source);
    let mut minify = super::html5minify::Minifier::new(&mut w);
    minify.omit_doctype(true);
    if let Ok(()) = minify.minify(&mut r) {
        w.into_inner()
    } else {
        source.bytes().collect()
    }
}

fn attr_value(attrs: &RefCell<Vec<html5ever::Attribute>>, name: LocalName) -> Option<String> {
    attrs.borrow().iter().find_map(|attr| {
        if attr.name.local == name {
            Some(attr.value.to_string())
        } else {
            None
        }
    })
}

/// Get style properties to HashMap
/// TODO: Use cssparser to parse style attribute.
fn style_attrs(attrs: &RefCell<Vec<html5ever::Attribute>>) -> HashMap<String, String> {
    let mut styles = HashMap::new();
    let Some(css_text) = attr_value(attrs, local_name!("style")) else {
        return styles;
    };

    for decl in css_text.split(';') {
        let mut parts = decl.splitn(2, ':');
        if let (Some(key), Some(value)) = (parts.next(), parts.next()) {
            styles.insert(
                key.trim().to_lowercase().to_string(),
                value.trim().to_string(),
            );
        }
    }

    styles
}

/// Parse length value from style attribute.
///
/// When is percentage, it will be converted to relative length.
/// Else, it will be converted to pixels.
fn value_to_length(value: &str) -> Option<DefiniteLength> {
    if value.ends_with("%") {
        value
            .trim_end_matches("%")
            .parse::<f32>()
            .ok()
            .map(|v| relative(v / 100.))
    } else {
        value
            .trim_end_matches("px")
            .parse()
            .ok()
            .map(|v| px(v).into())
    }
}

/// Get width, height from attributes or parse them from style attribute.
fn attr_width_height(
    attrs: &RefCell<Vec<html5ever::Attribute>>,
) -> (Option<DefiniteLength>, Option<DefiniteLength>) {
    let mut width = None;
    let mut height = None;

    if let Some(value) = attr_value(attrs, local_name!("width")) {
        width = value_to_length(&value);
    }

    if let Some(value) = attr_value(attrs, local_name!("height")) {
        height = value_to_length(&value);
    }

    if width.is_none() || height.is_none() {
        let styles = style_attrs(attrs);
        if width.is_none() {
            width = styles.get("width").and_then(|v| value_to_length(&v));
        }
        if height.is_none() {
            height = styles.get("height").and_then(|v| value_to_length(&v));
        }
    }

    (width, height)
}

fn table_align(attrs: &RefCell<Vec<html5ever::Attribute>>) -> Option<node::ColumnumnAlign> {
    match attr_value(attrs, local_name!("align"))?
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "left" => Some(node::ColumnumnAlign::Left),
        "center" => Some(node::ColumnumnAlign::Center),
        "right" => Some(node::ColumnumnAlign::Right),
        _ => None,
    }
}

fn parse_table_row(table: &mut Table, node: &Rc<Node>, inherited: Option<node::ColumnumnAlign>) {
    let NodeData::Element { name, attrs, .. } = &node.data else {
        return;
    };
    if name.local != local_name!("tr") {
        return;
    }
    let align = table_align(attrs).or(inherited);
    let mut row = TableRow::default();
    for child in node.children.borrow().iter() {
        match child.data {
            NodeData::Element {
                ref name,
                ref attrs,
                ..
            } if name.local == local_name!("td") || name.local == local_name!("th") => {
                parse_table_cell(
                    &mut row,
                    child,
                    attrs,
                    align,
                    name.local == local_name!("th"),
                );
            }
            _ => {}
        }
    }

    table.children.push(row);
}

fn parse_table_cell(
    row: &mut node::TableRow,
    node: &Rc<Node>,
    attrs: &RefCell<Vec<html5ever::Attribute>>,
    inherited: Option<node::ColumnumnAlign>,
    header: bool,
) {
    let mut paragraph = Paragraph::default();
    for child in node.children.borrow().iter() {
        parse_paragraph(&mut paragraph, child);
    }
    let width = attr_width_height(attrs).0;
    if header {
        for child in &mut paragraph.children {
            child
                .marks
                .push((0..child.text.len(), TextMark::default().bold()));
        }
    }
    let span_value = |name| {
        attr_value(attrs, name).map_or(1, |raw| {
            let raw = raw.trim();
            if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
                return 1;
            }
            // Keep numeric overflow distinguishable from malformed syntax so
            // the grid refuses it instead of silently unmerging the cell.
            raw.parse::<usize>().unwrap_or(usize::MAX)
        })
    };
    let span = super::super::CellSpan {
        columns: span_value(local_name!("colspan")).max(1),
        rows: span_value(local_name!("rowspan")),
    };
    let table_cell = node::TableCell {
        children: paragraph,
        width,
        span,
        header,
        align: table_align(attrs)
            .or(inherited)
            .or(header.then_some(node::ColumnumnAlign::Center)),
    };
    row.children.push(table_cell);
}

/// Trim text but leave at least one space.
///
/// - Before: " \r\n Hello world \t "
/// - After: " Hello world "
#[allow(dead_code)]
fn trim_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());

    for (i, c) in text.chars().enumerate() {
        if c.is_whitespace() {
            if i > 0 && out.ends_with(' ') {
                continue;
            }
        }
        out.push(c);
    }

    out
}

/// Keep embedded images in order through inline formatting and link wrappers.
/// The original flattened text path remains sufficient for text-only children.
fn append_child_paragraph(
    paragraph: &mut Paragraph,
    children: Paragraph,
    text: &str,
    marks: &[(Range<usize>, TextMark)],
    outer: Option<&TextMark>,
) {
    if !children.children.iter().any(|child| child.image.is_some()) {
        paragraph.push(InlineNode::new(text.to_owned()).marks(marks.to_vec()));
        return;
    }
    for mut child in children.children {
        if let Some(mark) = outer {
            if let Some(image) = &mut child.image {
                if let Some(link) = &mark.link {
                    image.link.get_or_insert_with(|| link.clone());
                }
            } else if !child.text.is_empty() {
                child.marks.push((0..child.text.len(), mark.clone()));
            }
        }
        paragraph.push(child);
    }
}

fn parse_paragraph(
    paragraph: &mut Paragraph,
    node: &Rc<Node>,
) -> (String, Vec<(Range<usize>, TextMark)>) {
    let mut text = String::new();
    let mut marks = vec![];

    /// Append new_text and new_marks to text and marks.
    fn merge_child_text(
        text: &mut String,
        marks: &mut Vec<(Range<usize>, TextMark)>,
        new_text: &str,
        new_marks: &[(Range<usize>, TextMark)],
    ) {
        let offset = text.len();
        text.push_str(new_text);
        for (range, style) in new_marks {
            marks.push((range.start + offset..new_text.len() + offset, style.clone()));
        }
    }

    match &node.data {
        NodeData::Text { contents } => {
            let part = &contents.borrow();
            text.push_str(&part);
            paragraph.push_str(&text);
        }
        NodeData::Element { name, attrs, .. } => match name.local {
            local_name!("br") => {
                text.push('\n');
                paragraph.push_str(&text);
            }
            local_name!("em") | local_name!("i") => {
                let mut child_paragraph = Paragraph::default();
                for child in node.children.borrow().iter() {
                    let (child_text, child_marks) = parse_paragraph(&mut child_paragraph, &child);
                    merge_child_text(&mut text, &mut marks, &child_text, &child_marks);
                }
                marks.push((0..text.len(), TextMark::default().italic()));
                append_child_paragraph(
                    paragraph,
                    child_paragraph,
                    &text,
                    &marks,
                    marks.last().map(|(_, mark)| mark),
                );
            }
            local_name!("strong") | local_name!("b") => {
                let mut child_paragraph = Paragraph::default();
                for child in node.children.borrow().iter() {
                    let (child_text, child_marks) = parse_paragraph(&mut child_paragraph, &child);
                    merge_child_text(&mut text, &mut marks, &child_text, &child_marks);
                }
                marks.push((0..text.len(), TextMark::default().bold()));
                append_child_paragraph(
                    paragraph,
                    child_paragraph,
                    &text,
                    &marks,
                    marks.last().map(|(_, mark)| mark),
                );
            }
            local_name!("del") | local_name!("s") => {
                let mut child_paragraph = Paragraph::default();
                for child in node.children.borrow().iter() {
                    let (child_text, child_marks) = parse_paragraph(&mut child_paragraph, &child);
                    merge_child_text(&mut text, &mut marks, &child_text, &child_marks);
                }
                marks.push((0..text.len(), TextMark::default().strikethrough()));
                append_child_paragraph(
                    paragraph,
                    child_paragraph,
                    &text,
                    &marks,
                    marks.last().map(|(_, mark)| mark),
                );
            }
            local_name!("code") => {
                let mut child_paragraph = Paragraph::default();
                for child in node.children.borrow().iter() {
                    let (child_text, child_marks) = parse_paragraph(&mut child_paragraph, &child);
                    merge_child_text(&mut text, &mut marks, &child_text, &child_marks);
                }
                marks.push((0..text.len(), TextMark::default().code()));
                append_child_paragraph(
                    paragraph,
                    child_paragraph,
                    &text,
                    &marks,
                    marks.last().map(|(_, mark)| mark),
                );
            }
            local_name!("a") => {
                let mut child_paragraph = Paragraph::default();
                for child in node.children.borrow().iter() {
                    let (child_text, child_marks) = parse_paragraph(&mut child_paragraph, &child);
                    merge_child_text(&mut text, &mut marks, &child_text, &child_marks);
                }

                marks.push((
                    0..text.len(),
                    TextMark::default().link(LinkMark {
                        url: attr_value(&attrs, local_name!("href"))
                            .unwrap_or_default()
                            .into(),
                        title: attr_value(&attrs, local_name!("title")).map(Into::into),
                        ..Default::default()
                    }),
                ));
                append_child_paragraph(
                    paragraph,
                    child_paragraph,
                    &text,
                    &marks,
                    marks.last().map(|(_, mark)| mark),
                );
            }
            local_name!("img") => {
                let Some(src) = attr_value(attrs, local_name!("src")) else {
                    text = format!(
                        "[{}]",
                        attr_value(attrs, local_name!("alt")).unwrap_or_default()
                    );
                    paragraph.push_str(&text);
                    return (text, marks);
                };

                let alt = attr_value(attrs, local_name!("alt"));
                let title = attr_value(attrs, local_name!("title"));
                let (width, height) = attr_width_height(attrs);

                paragraph.push_image(ImageNode {
                    url: src.into(),
                    link: None,
                    alt: alt.map(Into::into),
                    width,
                    height,
                    title: title.map(Into::into),
                });
            }
            _ => {
                // All unknown tags to as text
                let mut child_paragraph = Paragraph::default();
                for child in node.children.borrow().iter() {
                    let (child_text, child_marks) = parse_paragraph(&mut child_paragraph, &child);
                    merge_child_text(&mut text, &mut marks, &child_text, &child_marks);
                }
                append_child_paragraph(paragraph, child_paragraph, &text, &marks, None);
            }
        },
        _ => {
            let mut child_paragraph = Paragraph::default();
            for child in node.children.borrow().iter() {
                let (child_text, child_marks) = parse_paragraph(&mut child_paragraph, &child);
                merge_child_text(&mut text, &mut marks, &child_text, &child_marks);
            }
            append_child_paragraph(paragraph, child_paragraph, &text, &marks, None);
        }
    }

    (text, marks)
}

fn parse_node(
    node: &Rc<Node>,
    paragraph: &mut Paragraph,
    cx: &mut NodeContext,
) -> Option<node::Node> {
    match node.data {
        NodeData::Text { ref contents } => {
            let text = contents.borrow().to_string();
            if text.len() > 0 {
                paragraph.push_str(&text);
            }

            None
        }
        NodeData::Element {
            ref name,
            ref attrs,
            ..
        } => match name.local {
            local_name!("br") => Some(node::Node::Break { html: true }),
            local_name!("h1")
            | local_name!("h2")
            | local_name!("h3")
            | local_name!("h4")
            | local_name!("h5")
            | local_name!("h6") => {
                let mut children = vec![];
                consume_paragraph(&mut children, paragraph);

                let level = name
                    .local
                    .chars()
                    .last()
                    .unwrap_or('6')
                    .to_digit(10)
                    .unwrap_or(6) as u8;

                let mut paragraph = Paragraph::default();
                for child in node.children.borrow().iter() {
                    parse_paragraph(&mut paragraph, child);
                }

                let heading = node::Node::Heading {
                    level,
                    children: paragraph,
                };
                if children.len() > 0 {
                    children.push(heading);

                    Some(node::Node::Root { children })
                } else {
                    Some(heading)
                }
            }
            local_name!("img") => {
                let mut children = vec![];
                consume_paragraph(&mut children, paragraph);

                let Some(src) = attr_value(attrs, local_name!("src")) else {
                    children.push(node::Node::Paragraph(Paragraph::new(format!(
                        "[{}]",
                        attr_value(attrs, local_name!("alt")).unwrap_or_default()
                    ))));
                    return Some(node::Node::Root { children });
                };

                let alt = attr_value(&attrs, local_name!("alt"));
                let title = attr_value(&attrs, local_name!("title"));
                let (width, height) = attr_width_height(&attrs);

                let mut paragraph = Paragraph::default();
                paragraph.push_image(ImageNode {
                    url: src.into(),
                    link: None,
                    title: title.map(Into::into),
                    alt: alt.map(Into::into),
                    width,
                    height,
                });

                if children.len() > 0 {
                    children.push(node::Node::Paragraph(paragraph));
                    Some(node::Node::Root { children })
                } else {
                    Some(node::Node::Paragraph(paragraph))
                }
            }
            local_name!("ul") | local_name!("ol") => {
                let ordered = name.local == local_name!("ol");
                let explicit_start = attr_value(attrs, local_name!("start"))
                    .and_then(|value| super::super::utils::html_list_integer(&value));
                let reversed = ordered && attr_value(attrs, local_name!("reversed")).is_some();
                let mut children = consume_children_nodes(node, paragraph, cx);
                let count = children.iter().filter(|child| child.is_list_item()).count();
                let mut next = explicit_start.map(i128::from).unwrap_or(if reversed {
                    count as i128
                } else {
                    1
                });
                let start = u32::try_from(next).unwrap_or(1);
                for child in &mut children {
                    if let node::Node::ListItem { ordinal, .. } = child {
                        if ordered {
                            next = ordinal.unwrap_or(next);
                            *ordinal = Some(next);
                            next += if reversed { -1 } else { 1 };
                        } else {
                            *ordinal = None;
                        }
                    }
                }
                Some(node::Node::List {
                    children,
                    ordered,
                    start,
                })
            }
            local_name!("li") => {
                let mut children = vec![];
                consume_paragraph(&mut children, paragraph);

                for child in node.children.borrow().iter() {
                    let mut child_paragraph = Paragraph::default();
                    if let Some(child_node) = parse_node(child, &mut child_paragraph, cx) {
                        children.push(child_node);
                    }
                    if child_paragraph.text_len() > 0 {
                        // If last child is paragraph, merge child
                        if let Some(last_child) = children.last_mut() {
                            if let node::Node::Paragraph(last_paragraph) = last_child {
                                last_paragraph.merge(child_paragraph);
                                continue;
                            }
                        }

                        children.push(node::Node::Paragraph(child_paragraph));
                    }
                }

                consume_paragraph(&mut children, paragraph);

                // Empty items and items starting with a nested list still own
                // a marker, independently of the nested list's numbering.
                if children.is_empty() || matches!(children.first(), Some(node::Node::List { .. }))
                {
                    children.insert(0, node::Node::Paragraph(Paragraph::default()));
                }
                Some(node::Node::ListItem {
                    children,
                    spread: false,
                    checked: None,
                    ordinal: attr_value(attrs, local_name!("value"))
                        .and_then(|value| super::super::utils::html_list_integer(&value))
                        .map(i128::from),
                })
            }
            local_name!("table") => {
                let mut children = vec![];
                consume_paragraph(&mut children, paragraph);

                let mut table = Table::default();
                for child in node.children.borrow().iter() {
                    match child.data {
                        NodeData::Element { ref name, .. }
                            if name.local == local_name!("caption") =>
                        {
                            let mut caption = Paragraph::default();
                            for part in child.children.borrow().iter() {
                                parse_paragraph(&mut caption, part);
                            }
                            children.push(node::Node::Paragraph(caption));
                        }
                        NodeData::Element {
                            ref name,
                            ref attrs,
                            ..
                        } if name.local == local_name!("tbody")
                            || name.local == local_name!("thead")
                            || name.local == local_name!("tfoot") =>
                        {
                            let start = table.children.len();
                            for sub_child in child.children.borrow().iter() {
                                parse_table_row(&mut table, &sub_child, table_align(attrs));
                            }
                            let end = table.children.len();
                            for row in &mut table.children[start..end] {
                                row.group_end = Some(end);
                            }
                        }
                        _ => {
                            parse_table_row(&mut table, &child, None);
                        }
                    }
                }
                consume_paragraph(&mut children, paragraph);

                let table = node::Node::Table(table);
                if children.len() > 0 {
                    children.push(table);
                    Some(node::Node::Root { children })
                } else {
                    Some(table)
                }
            }
            local_name!("blockquote") => {
                let children = consume_children_nodes(node, paragraph, cx);
                Some(node::Node::Blockquote { children })
            }
            local_name!("style") | local_name!("script") => None,
            _ => {
                if BLOCK_ELEMENTS.contains(&name.local.trim()) {
                    let mut children: Vec<node::Node> = vec![];

                    // Case:
                    //
                    // Hello <p>Inner text of block element</p> World

                    // Insert before text as a node -- The "Hello"
                    consume_paragraph(&mut children, paragraph);

                    // Inner of the block element -- The "Inner text of block element"
                    for child in node.children.borrow().iter() {
                        if let Some(child_node) = parse_node(child, paragraph, cx) {
                            children.push(child_node);
                        }
                    }
                    consume_paragraph(&mut children, paragraph);

                    if children.is_empty() {
                        None
                    } else {
                        Some(node::Node::Root { children })
                    }
                } else {
                    // Others to as Inline
                    parse_paragraph(paragraph, node);

                    if paragraph.is_image() {
                        Some(node::Node::Paragraph(paragraph.take()))
                    } else {
                        None
                    }
                }
            }
        },
        NodeData::Document => {
            let children = consume_children_nodes(node, paragraph, cx);
            Some(node::Node::Root { children })
        }
        NodeData::Doctype { .. }
        | NodeData::Comment { .. }
        | NodeData::ProcessingInstruction { .. } => None,
    }
}

fn consume_children_nodes(
    node: &Node,
    paragraph: &mut Paragraph,
    cx: &mut NodeContext,
) -> Vec<node::Node> {
    let mut children = vec![];
    consume_paragraph(&mut children, paragraph);
    for child in node.children.borrow().iter() {
        if let Some(child_node) = parse_node(child, paragraph, cx) {
            children.push(child_node);
        }
        consume_paragraph(&mut children, paragraph);
    }

    children
}

fn consume_paragraph(children: &mut Vec<node::Node>, paragraph: &mut Paragraph) {
    if paragraph.is_empty() {
        return;
    }

    children.push(node::Node::Paragraph(paragraph.take()));
}

#[cfg(test)]
mod tests {
    use gpui::{px, relative};

    use crate::text::node::{ImageNode, InlineNode, Node, NodeContext, Paragraph};

    use super::trim_text;

    #[test]
    fn test_cleanup_html() {
        let html = r#"<p>
            and
            <code>code</code>
            text
        </p>"#;
        let cleaned = super::cleanup_html(html);
        assert_eq!(
            String::from_utf8(cleaned).unwrap(),
            "<p>and <code>code</code> text"
        );

        let html = r#"<p>
            and
            <em>   <code>code</code>   <i>italic</i>   </em>
            text
        </p>"#;
        let cleaned = super::cleanup_html(html);
        assert_eq!(
            String::from_utf8(cleaned).unwrap(),
            "<p>and <em><code>code</code> <i>italic</i></em> text"
        );
    }

    #[test]
    fn test_trim_text() {
        assert_eq!(trim_text("  \n\tHello world \t\r "), " Hello world ",);
    }

    #[test]
    fn native_table_parser_keeps_groups_spans_alignment_headers_and_sparse_copy() {
        let source = "<table><thead><tr><th rowspan='2'>Sample</th><th colspan='2'>Results</th></tr><tr><th>A</th><th align='right'>B</th></tr></thead><tbody align='RIGHT'><tr><td rowspan='0' align='left'>X</td><td>1</td><td>2</td></tr><tr><td align='center'>3</td><td>4</td></tr></tbody><tfoot><tr><td colspan='3'>Total</td></tr></tfoot></table>";
        let Node::Table(table) = super::parse(source, &mut NodeContext::default()).unwrap() else {
            panic!("table");
        };
        let grid = table.grid().unwrap();
        assert_eq!((grid.rows, grid.columns), (5, 3));
        assert_eq!(
            table
                .children
                .iter()
                .map(|r| r.group_end)
                .collect::<Vec<_>>(),
            [Some(2), Some(2), Some(4), Some(4), Some(5)]
        );
        assert_eq!(
            table.children[0].children[0].align,
            Some(crate::text::node::ColumnumnAlign::Center)
        );
        assert!(table.children[0].children[0].header);
        assert_eq!(
            table.children[2].children[1].align,
            Some(crate::text::node::ColumnumnAlign::Right)
        );
        assert_eq!(
            table.children[3].children[0].align,
            Some(crate::text::node::ColumnumnAlign::Center)
        );
        assert_eq!(
            table.tab_separated_text(),
            "Sample\tResults\t\n\tA\tB\nX\t1\t2\n\t3\t4\nTotal\t\t"
        );
        assert_eq!(
            grid.cells
                .iter()
                .find(|c| c.row == 2 && c.cell == 0)
                .unwrap()
                .row_span,
            2
        );
    }

    #[test]
    fn native_table_parser_rejects_overlap_and_expansion_but_defaults_bad_span_syntax() {
        for source in [
            "<table><tr><td>A</td><td rowspan='2'>B</td></tr><tr><td colspan='2'>C</td></tr></table>",
            "<table><tr><td colspan='257'>A</td></tr></table>",
            "<table><tr><td colspan='18446744073709551616000'>A</td></tr></table>",
            "<table><tr><td rowspan='18446744073709551616000'>A</td></tr></table>",
        ] {
            assert!(super::parse(source, &mut NodeContext::default()).is_err());
        }
        let Node::Table(table) = super::parse("<table><tr><td colspan='bad' rowspan='-1'>A</td><td colspan='0'>B</td></tr><tr></tr></table>", &mut NodeContext::default()).unwrap() else { panic!("table"); };
        assert_eq!(table.grid().unwrap().rows, 2);
        assert!(
            table.children[0]
                .children
                .iter()
                .all(|c| c.span == crate::text::CellSpan::default())
        );
    }

    #[test]
    fn native_table_parser_keeps_adjacent_body_groups_separate() {
        let source = "<table><tbody><tr><td rowspan='0'>First</td><td>A</td></tr><tr><td>B</td></tr></tbody><tbody><tr><td rowspan='0'>Second</td><td>C</td></tr><tr><td>D</td></tr></tbody></table>";
        let Node::Table(table) = super::parse(source, &mut NodeContext::default()).unwrap() else {
            panic!("table");
        };
        assert_eq!(
            table
                .children
                .iter()
                .map(|r| r.group_end)
                .collect::<Vec<_>>(),
            [Some(2), Some(2), Some(4), Some(4)]
        );
        assert_eq!(table.tab_separated_text(), "First\tA\n\tB\nSecond\tC\n\tD");
    }

    #[test]
    fn native_table_parser_keeps_explicit_breaks_inside_cells_and_inline_marks() {
        let Node::Table(table) = super::parse(
            "<table><tr><td>first<br>second<strong><br>third</strong></td></tr></table>",
            &mut NodeContext::default(),
        )
        .unwrap() else {
            panic!("table");
        };
        let content: String = table.children[0].children[0]
            .children
            .children
            .iter()
            .map(|n| n.text.as_ref())
            .collect();
        assert_eq!(content, "first\nsecond\nthird");
        assert_eq!(table.tab_separated_text(), "first second third");
    }

    #[test]
    fn test_keep_spaces() {
        let html = r#"<p>and <code>code</code> text</p>"#;
        let mut cx = NodeContext::default();
        let node = super::parse(html, &mut cx).unwrap();
        assert_eq!(node.to_markdown(), "and `code` text");

        let html = r#"
            <div>
            <p>
                and
                <em>   <code>code</code>   <i>italic</i>   </em>
                text
            </p>
            <p>
                <img src="https://example.com/image.png" alt="Example" width="100" height="200" title="Example Image" />
            </p>
            <ul>
                <li>Item 1</li>
                <li>Item 2
                </li>
            </ul>
            </div>
        "#;
        let node = super::parse(html, &mut cx).unwrap();
        assert_eq!(
            node.to_markdown(),
            indoc::indoc! {r#"
            and *code italic* text

            ![Example](https://example.com/image.png "Example Image")

            - Item 1
            - Item 2
            "#}
            .trim()
        );
    }

    #[test]
    fn test_value_to_length() {
        assert_eq!(super::value_to_length("100px"), Some(px(100.).into()));
        assert_eq!(super::value_to_length("100%"), Some(relative(1.)));
        assert_eq!(super::value_to_length("56%"), Some(relative(0.56)));
        assert_eq!(super::value_to_length("240"), Some(px(240.).into()));
    }

    #[test]
    fn notebook_html_source_less_images_render_literal_alternative_text() {
        let mut cx = NodeContext::default();
        for source in [
            r#"<img alt="![literal](https://invalid/image) &amp; &lt;b&gt;">"#,
            r#"<p><span><img alt="![literal](https://invalid/image) &amp; &lt;b&gt;"></span></p>"#,
        ] {
            let Node::Paragraph(paragraph) = super::parse(source, &mut cx).unwrap() else {
                panic!("expected paragraph");
            };
            assert!(!paragraph.children.iter().any(|child| child.image.is_some()));
            let text = paragraph
                .children
                .iter()
                .map(|child| child.text.as_ref())
                .collect::<String>();
            assert_eq!(text, "[![literal](https://invalid/image) & <b>]");
            assert!(
                !paragraph
                    .children
                    .iter()
                    .flat_map(|child| &child.marks)
                    .any(|(_, mark)| mark.link.is_some())
            );
        }
    }

    #[test]
    fn notebook_html_images_survive_nested_inline_wrappers_in_order() {
        let mut cx = NodeContext::default();
        let Node::Paragraph(paragraph) = super::parse(
            r#"<p>before<span><strong>bold<img src="wisp-notebook-attachment:1" alt="plot"><em>after</em></strong></span>end</p>"#,
            &mut cx,
        ).unwrap() else { panic!("expected a paragraph"); };
        let order = paragraph
            .children
            .iter()
            .map(|child| {
                child
                    .image
                    .as_ref()
                    .map(|i| i.url.to_string())
                    .unwrap_or_else(|| child.text.to_string())
            })
            .collect::<Vec<_>>();
        assert_eq!(
            order,
            [
                "before",
                "bold",
                "wisp-notebook-attachment:1",
                "after",
                "end"
            ]
        );
        let bold = &paragraph.children[1];
        assert!(
            bold.marks
                .iter()
                .any(|(range, mark)| range == &(0..4) && mark.bold)
        );
        let after = &paragraph.children[3];
        assert!(after.marks.iter().any(|(_, mark)| mark.bold));
        assert!(after.marks.iter().any(|(_, mark)| mark.italic));
    }

    #[test]
    fn notebook_html_image_links_apply_only_to_their_own_wrapped_images() {
        let mut cx = NodeContext::default();
        let Node::Paragraph(paragraph) = super::parse(
            r#"<p><a href="https://example.invalid/figure" title="Figure"><span><img src="wisp-notebook-attachment:1"></span>caption</a><span><a href="https://example.invalid/text">text</a><img src="wisp-notebook-attachment:2"></span></p>"#,
            &mut cx,
        ).unwrap() else { panic!("expected a paragraph"); };
        let images = paragraph
            .children
            .iter()
            .filter_map(|child| child.image.as_ref())
            .collect::<Vec<_>>();
        assert_eq!(images.len(), 2);
        let link = images[0].link.as_ref().unwrap();
        assert_eq!(link.url.as_ref(), "https://example.invalid/figure");
        assert_eq!(link.title.as_ref().unwrap().to_string(), "Figure");
        assert!(images[1].link.is_none());
        let caption = paragraph
            .children
            .iter()
            .find(|child| child.text.as_ref() == "caption")
            .unwrap();
        assert!(caption.marks.iter().any(|(_, mark)| {
            mark.link
                .as_ref()
                .is_some_and(|link| link.url.as_ref() == "https://example.invalid/figure")
        }));
    }

    #[test]
    fn notebook_html_table_cells_keep_nested_images_and_surrounding_text() {
        let mut cx = NodeContext::default();
        let node = super::parse(r#"<table><tr><td>before<span><em><img src="wisp-notebook-attachment:1" alt="plot"></em></span>after</td></tr></table>"#, &mut cx).unwrap();
        let text = node.to_markdown();
        assert!(text.contains("![plot](wisp-notebook-attachment:1)"));
        assert!(text.find("before").unwrap() < text.find("![plot]").unwrap());
        assert!(text.find("![plot]").unwrap() < text.find("after").unwrap());
    }

    #[test]
    fn test_image() {
        let html = r#"<img src="https://example.com/image.png" alt="Example" width="100" height="200" title="Example Image" />"#;
        let mut cx = NodeContext::default();
        let node = super::parse(html, &mut cx).unwrap();
        assert_eq!(
            node,
            Node::Paragraph(Paragraph {
                span: None,
                children: vec![InlineNode::image(ImageNode {
                    url: "https://example.com/image.png".to_string().into(),
                    alt: Some("Example".to_string().into()),
                    width: Some(px(100.).into()),
                    height: Some(px(200.).into()),
                    title: Some("Example Image".to_string().into()),
                    ..Default::default()
                })],
                ..Default::default()
            })
        );

        let html = r#"<img src="https://example.com/image.png" alt="Example" style="width: 80%" title="Example Image" />"#;
        let node = super::parse(html, &mut cx).unwrap();
        assert_eq!(
            node,
            Node::Paragraph(Paragraph {
                span: None,
                children: vec![InlineNode::image(ImageNode {
                    url: "https://example.com/image.png".to_string().into(),
                    alt: Some("Example".to_string().into()),
                    width: Some(relative(0.8)),
                    height: None,
                    title: Some("Example Image".to_string().into()),
                    ..Default::default()
                })],
                ..Default::default()
            })
        );
    }
}
