use gpui::SharedString;
use markdown::{
    ParseOptions,
    mdast::{self, Node},
};

use crate::{
    highlighter::HighlightTheme,
    text::{
        TextViewStyle,
        node::{
            self, CodeBlock, ImageNode, InlineNode, LinkMark, NodeContext, Paragraph, Span, Table,
            TableRow, TextMark,
        },
    },
};

/// Parse Markdown into a tree of nodes.
pub(crate) fn parse(
    raw: &str,
    style: &TextViewStyle,
    cx: &mut NodeContext,
    highlight_theme: &HighlightTheme,
) -> Result<node::Node, SharedString> {
    let source = super::super::math_delimiters::normalize(raw);
    markdown::to_mdast(&source, &options())
        .map(|n| ast_to_node(n, style, cx, highlight_theme, &source))
        .map_err(|e| e.to_string().into())
}

fn options() -> ParseOptions {
    let mut options = ParseOptions::gfm();
    options.constructs.math_flow = true;
    options.constructs.math_text = true;
    options
}

/// Text used by selection/search: formulae contribute their original LaTeX.
/// Uses the same delimiters and parser options as the rendered Markdown.
pub fn plain_text(raw: &str) -> Result<String, String> {
    let source = super::super::math_delimiters::normalize(raw);
    markdown::to_mdast(&source, &options())
        .map(|node| node.to_string())
        .map_err(|error| error.to_string())
}

#[cfg(test)]
fn notebook_only_block(root: node::Node) -> node::Node {
    let node::Node::Root { mut children } = root else {
        panic!("expected document");
    };
    assert_eq!(children.len(), 1);
    children.remove(0)
}

#[cfg(test)]
#[test]
fn notebook_inline_html_images_keep_native_order_dimensions_and_markdown_links() {
    let style = TextViewStyle::default();
    let root=parse("**Before** <img src='wisp-notebook-attachment:1' alt='one' width='25%'> [<img src='wisp-notebook-attachment:2' alt='two'>](https://example.invalid/figure) after",&style,&mut NodeContext::default(),&style.highlight_theme).unwrap();
    let node::Node::Paragraph(paragraph) = notebook_only_block(root) else {
        panic!("expected paragraph");
    };
    let images = paragraph
        .children
        .iter()
        .filter_map(|child| child.image.as_ref())
        .collect::<Vec<_>>();
    assert_eq!(images.len(), 2);
    assert_eq!(images[0].url.as_ref(), "wisp-notebook-attachment:1");
    assert_eq!(images[0].width, Some(gpui::relative(0.25)));
    assert_eq!(
        images[1].link.as_ref().unwrap().url.as_ref(),
        "https://example.invalid/figure"
    );
    let text = paragraph
        .children
        .iter()
        .map(|child| child.text.as_ref())
        .collect::<String>();
    assert_eq!(text, "Before   after");
    assert!(
        paragraph
            .children
            .iter()
            .flat_map(|child| &child.marks)
            .any(|(_, mark)| mark.bold)
    );
}

#[cfg(test)]
#[test]
fn notebook_inline_html_alternative_text_stays_literal_and_breaks_still_work() {
    let style = TextViewStyle::default();
    let root=parse("Before <img alt='**literal** [link](https://example.invalid) &amp; &lt;b&gt;'> after<br>last",&style,&mut NodeContext::default(),&style.highlight_theme).unwrap();
    let node::Node::Paragraph(paragraph) = notebook_only_block(root) else {
        panic!("expected paragraph");
    };
    assert!(!paragraph.children.iter().any(|child| child.image.is_some()));
    let text = paragraph
        .children
        .iter()
        .map(|child| child.text.as_ref())
        .collect::<String>();
    assert_eq!(
        text,
        "Before [**literal** [link](https://example.invalid) & <b>] after\nlast"
    );
    assert!(
        !paragraph
            .children
            .iter()
            .flat_map(|child| &child.marks)
            .any(|(_, mark)| mark.bold || mark.link.is_some())
    );
}

#[cfg(test)]
#[test]
fn notebook_markdown_tables_keep_inline_html_images_and_code_stays_literal() {
    let style = TextViewStyle::default();
    let root = parse(
        "| Figure |\n|---|\n| <img src='wisp-notebook-attachment:1' alt='plot'> |",
        &style,
        &mut NodeContext::default(),
        &style.highlight_theme,
    )
    .unwrap();
    let node::Node::Table(table) = notebook_only_block(root) else {
        panic!("expected table");
    };
    let image = table.children[1].children[0]
        .children
        .children
        .iter()
        .find_map(|child| child.image.as_ref())
        .unwrap();
    assert_eq!(image.url.as_ref(), "wisp-notebook-attachment:1");
    let code = parse(
        "`<img src='wisp-notebook-attachment:1'>`",
        &style,
        &mut NodeContext::default(),
        &style.highlight_theme,
    )
    .unwrap();
    let node::Node::Paragraph(paragraph) = notebook_only_block(code) else {
        panic!("expected code paragraph");
    };
    assert!(!paragraph.children.iter().any(|child| child.image.is_some()));
}

#[cfg(test)]
#[test]
fn saved_excerpts_mark_the_rendered_heading_link_and_table_cells_and_can_be_removed() {
    let style = TextViewStyle::default();
    let root = parse(
        "## **根** [表皮](https://example.org)\n\n| Cells |\n|---|\n| β |",
        &style,
        &mut NodeContext::default(),
        &style.highlight_theme,
    )
    .unwrap();
    let marks = crate::text::ExcerptMarks::new(["根表皮 Cells β"]);
    root.mark_excerpts(&marks);
    let node::Node::Root { children } = &root else {
        panic!("expected blocks")
    };
    let node::Node::Heading {
        children: heading, ..
    } = &children[0]
    else {
        panic!("expected heading")
    };
    let node::Node::Table(table) = &children[1] else {
        panic!("expected table")
    };
    assert_eq!(
        heading.state.lock().unwrap().excerpt_ranges,
        vec![0.."根 表皮".len()]
    );
    assert_eq!(
        table.children[1].children[0]
            .children
            .state
            .lock()
            .unwrap()
            .excerpt_ranges,
        vec![0.."β".len()]
    );
    root.mark_excerpts(&Default::default());
    assert!(heading.state.lock().unwrap().excerpt_ranges.is_empty());
}

#[cfg(test)]
#[test]
fn table_copy_preserves_visible_cells_and_distinguishes_tables() {
    let source = "| Sample | Reads |\n|---|---|\n| **根** | [42](https://example.org) |\n| a   b | |\n\n| x |\n|---|\n| 1 |";
    let style = TextViewStyle::default().table_copy_label("Copy table");
    let root = parse(
        source,
        &style,
        &mut NodeContext::default(),
        &style.highlight_theme,
    )
    .unwrap();
    let node::Node::Root { children } = root else {
        panic!("expected document")
    };
    let tables: Vec<_> = children
        .into_iter()
        .filter_map(|child| match child {
            node::Node::Table(table) => table.clipboard,
            _ => None,
        })
        .collect();
    assert_eq!(tables.len(), 2);
    assert_ne!(tables[0].0, tables[1].0);
    assert_eq!(tables[0].1.as_ref(), "Sample\tReads\n根\t42\na b\t");
    assert_eq!(tables[1].1.as_ref(), "x\n1");
}

fn parse_table_row(table: &mut Table, node: &mdast::TableRow, cx: &mut NodeContext, source: &str) {
    let mut row = TableRow::default();
    node.children.iter().for_each(|c| {
        match c {
            Node::TableCell(cell) => {
                parse_table_cell(&mut row, cell, cx, source);
            }
            _ => {}
        };
    });
    table.children.push(row);
}

fn parse_table_cell(
    row: &mut node::TableRow,
    node: &mdast::TableCell,
    cx: &mut NodeContext,
    source: &str,
) {
    let mut paragraph = Paragraph::default();
    node.children.iter().for_each(|c| {
        parse_paragraph(&mut paragraph, c, cx, source);
    });
    let table_cell = node::TableCell {
        children: paragraph,
        ..Default::default()
    };
    row.children.push(table_cell);
}

fn parse_paragraph(
    paragraph: &mut Paragraph,
    node: &mdast::Node,
    cx: &mut NodeContext,
    source: &str,
) -> String {
    let span = node.position().map(|pos| Span {
        start: pos.start.offset,
        end: pos.end.offset,
    });
    if let Some(span) = span {
        paragraph.set_span(span);
    }

    let mut text = String::new();

    match node {
        Node::Paragraph(val) => {
            val.children.iter().for_each(|c| {
                text.push_str(&parse_paragraph(paragraph, c, cx, source));
            });
        }
        Node::Text(val) => {
            text = val.value.replace('\n', " ");
            paragraph.push_str(&text)
        }
        Node::Emphasis(val) => {
            let mut child_paragraph = Paragraph::default();
            for child in &val.children {
                text.push_str(&parse_paragraph(&mut child_paragraph, child, cx, source));
            }
            for child in &mut child_paragraph.children {
                child
                    .marks
                    .push((0..child.text.len(), TextMark::default().italic()));
            }
            paragraph.merge(child_paragraph);
        }
        Node::Strong(val) => {
            let mut child_paragraph = Paragraph::default();
            for child in &val.children {
                text.push_str(&parse_paragraph(&mut child_paragraph, child, cx, source));
            }
            for child in &mut child_paragraph.children {
                child
                    .marks
                    .push((0..child.text.len(), TextMark::default().bold()));
            }
            paragraph.merge(child_paragraph);
        }
        Node::Delete(val) => {
            let mut child_paragraph = Paragraph::default();
            for child in &val.children {
                text.push_str(&parse_paragraph(&mut child_paragraph, child, cx, source));
            }
            for child in &mut child_paragraph.children {
                child
                    .marks
                    .push((0..child.text.len(), TextMark::default().strikethrough()));
            }
            paragraph.merge(child_paragraph);
        }
        Node::Break(_) => {
            text = "\n".into();
            paragraph.push_str(&text);
        }
        Node::InlineCode(val) => {
            text = val.value.clone();
            paragraph.push(
                InlineNode::new(&text).marks(vec![(0..text.len(), TextMark::default().code())]),
            );
        }
        Node::Link(val) => {
            let link_mark = Some(LinkMark {
                url: val.url.clone().into(),
                title: val.title.clone().map(|s| s.into()),
                ..Default::default()
            });

            let mut child_paragraph = Paragraph::default();
            for child in val.children.iter() {
                text.push_str(&parse_paragraph(&mut child_paragraph, &child, cx, source));
            }

            // FIXME: GPUI InteractiveText does not support inline images yet.
            // So here we push images to the paragraph directly.
            for child in child_paragraph.children.iter_mut() {
                if let Some(image) = child.image.as_mut() {
                    image.link = link_mark.clone();
                }

                child.marks.push((
                    0..child.text.len(),
                    TextMark {
                        link: link_mark.clone(),
                        ..Default::default()
                    },
                ));
            }

            paragraph.merge(child_paragraph);
        }
        Node::Image(raw) => {
            paragraph.push_image(ImageNode {
                url: raw.url.clone().into(),
                title: raw.title.clone().map(|t| t.into()),
                alt: Some(raw.alt.clone().into()),
                ..Default::default()
            });
        }
        Node::InlineMath(raw) => {
            text = raw.value.clone();
            let display = raw.position.as_ref().is_some_and(|p| {
                source
                    .get(p.start.offset..)
                    .is_some_and(|s| s.starts_with("$$"))
            });
            paragraph.push(InlineNode::formula(&text, display));
        }
        Node::MdxTextExpression(raw) => {
            text = raw.value.clone();
            paragraph
                .push(InlineNode::new(&text).marks(vec![(0..text.len(), TextMark::default())]));
        }
        Node::Html(val) => match super::html::parse(&val.value, cx) {
            Ok(el) => {
                if el.is_break() {
                    text = "\n".to_owned();
                    paragraph.push(InlineNode::new(&text));
                } else if let node::Node::Paragraph(child) = el {
                    // Inline HTML images (and their inert alt-text fallback)
                    // participate in the same native paragraph as Markdown.
                    text = child
                        .children
                        .iter()
                        .map(|node| node.text.as_ref())
                        .collect();
                    paragraph.merge(child);
                } else {
                    if cfg!(debug_assertions) {
                        tracing::warn!("unsupported inline html tag: {:#?}", el);
                    }
                }
            }
            Err(err) => {
                if cfg!(debug_assertions) {
                    tracing::warn!("failed parsing html: {:#?}", err);
                }

                text.push_str(&val.value);
            }
        },
        Node::FootnoteReference(foot) => {
            let prefix = format!("[{}]", foot.identifier);
            paragraph.push(InlineNode::new(&prefix).marks(vec![(
                0..prefix.len(),
                TextMark {
                    italic: true,
                    ..Default::default()
                },
            )]));
        }
        Node::LinkReference(link) => {
            let mut child_paragraph = Paragraph::default();
            let mut child_text = String::new();
            for child in link.children.iter() {
                child_text.push_str(&parse_paragraph(&mut child_paragraph, child, cx, source));
            }

            let link_mark = LinkMark {
                url: "".into(),
                title: link.label.clone().map(Into::into),
                identifier: Some(link.identifier.clone().into()),
            };

            text = child_text;
            for child in &mut child_paragraph.children {
                child.marks.push((
                    0..child.text.len(),
                    TextMark::default().link(link_mark.clone()),
                ));
            }
            paragraph.merge(child_paragraph);
        }
        _ => {
            if cfg!(debug_assertions) {
                tracing::warn!("unsupported inline node: {:#?}", node);
            }
        }
    }

    text
}

fn ast_to_node(
    value: mdast::Node,
    style: &TextViewStyle,
    cx: &mut NodeContext,
    highlight_theme: &HighlightTheme,
    source: &str,
) -> node::Node {
    match value {
        Node::Root(val) => {
            let children = val
                .children
                .into_iter()
                .map(|c| ast_to_node(c, style, cx, highlight_theme, source))
                .collect();
            node::Node::Root { children }
        }
        Node::Paragraph(val) => {
            let mut paragraph = Paragraph::default();
            val.children.iter().for_each(|c| {
                parse_paragraph(&mut paragraph, c, cx, source);
            });

            node::Node::Paragraph(paragraph)
        }
        Node::Blockquote(val) => {
            let children = val
                .children
                .into_iter()
                .map(|c| ast_to_node(c, style, cx, highlight_theme, source))
                .collect();
            node::Node::Blockquote { children }
        }
        Node::List(list) => {
            let children = list
                .children
                .into_iter()
                .map(|c| ast_to_node(c, style, cx, highlight_theme, source))
                .collect();
            node::Node::List {
                ordered: list.ordered,
                start: list.start.unwrap_or(1),
                children,
            }
        }
        Node::ListItem(val) => {
            let children = val
                .children
                .into_iter()
                .map(|c| ast_to_node(c, style, cx, highlight_theme, source))
                .collect();
            node::Node::ListItem {
                children,
                spread: val.spread,
                checked: val.checked,
                ordinal: None,
            }
        }
        Node::Break(_) => node::Node::Break { html: false },
        Node::Code(raw) => node::Node::CodeBlock(CodeBlock::new(
            raw.value.into(),
            raw.lang.map(|s| s.into()),
            style,
            highlight_theme,
        )),
        Node::Heading(val) => {
            let mut paragraph = Paragraph::default();
            val.children.iter().for_each(|c| {
                parse_paragraph(&mut paragraph, c, cx, source);
            });

            node::Node::Heading {
                level: val.depth,
                children: paragraph,
            }
        }
        Node::Math(val) => {
            let mut paragraph = Paragraph::default();
            if let Some(position) = &val.position {
                paragraph.set_span(Span {
                    start: position.start.offset,
                    end: position.end.offset,
                });
            }
            paragraph.push(InlineNode::formula(&val.value, true));
            node::Node::Paragraph(paragraph)
        }
        Node::Html(val) => match super::html::parse(&val.value, cx) {
            Ok(el) => el,
            Err(err) => {
                if cfg!(debug_assertions) {
                    tracing::warn!("error parsing html: {:#?}", err);
                }

                node::Node::Paragraph(Paragraph::new(val.value))
            }
        },
        Node::MdxFlowExpression(val) => node::Node::CodeBlock(CodeBlock::new(
            val.value.into(),
            Some("mdx".into()),
            style,
            highlight_theme,
        )),
        Node::Yaml(val) => node::Node::CodeBlock(CodeBlock::new(
            val.value.into(),
            Some("yml".into()),
            style,
            highlight_theme,
        )),
        Node::Toml(val) => node::Node::CodeBlock(CodeBlock::new(
            val.value.into(),
            Some("toml".into()),
            style,
            highlight_theme,
        )),
        Node::MdxJsxTextElement(val) => {
            let mut paragraph = Paragraph::default();
            val.children.iter().for_each(|c| {
                parse_paragraph(&mut paragraph, c, cx, source);
            });
            node::Node::Paragraph(paragraph)
        }
        Node::MdxJsxFlowElement(val) => {
            let mut paragraph = Paragraph::default();
            val.children.iter().for_each(|c| {
                parse_paragraph(&mut paragraph, c, cx, source);
            });
            node::Node::Paragraph(paragraph)
        }
        Node::ThematicBreak(_) => node::Node::Divider,
        Node::Table(val) => {
            let mut table = Table::default();
            table.column_aligns = val
                .align
                .clone()
                .into_iter()
                .map(|align| align.into())
                .collect();
            val.children.iter().for_each(|c| {
                if let Node::TableRow(row) = c {
                    parse_table_row(&mut table, row, cx, source);
                }
            });

            if style.table_copy_label.is_some() {
                let offset = val.position.as_ref().map_or(0, |pos| pos.start.offset);
                table.clipboard = Some((offset, table.tab_separated_text().into()));
            }
            node::Node::Table(table)
        }
        Node::FootnoteDefinition(def) => {
            let mut paragraph = Paragraph::default();
            let prefix = format!("[{}]: ", def.identifier);
            paragraph.push(InlineNode::new(&prefix).marks(vec![(
                0..prefix.len(),
                TextMark {
                    italic: true,
                    ..Default::default()
                },
            )]));

            def.children.iter().for_each(|c| {
                parse_paragraph(&mut paragraph, c, cx, source);
            });
            node::Node::Paragraph(paragraph)
        }
        Node::Definition(def) => {
            cx.add_ref(
                def.identifier.clone().into(),
                LinkMark {
                    url: def.url.clone().into(),
                    identifier: Some(def.identifier.clone().into()),
                    title: def.title.clone().map(Into::into),
                },
            );

            node::Node::Definition {
                identifier: def.identifier.clone().into(),
                url: def.url.clone().into(),
                title: def.title.clone().map(|s| s.into()),
            }
        }
        _ => {
            if cfg!(debug_assertions) {
                tracing::warn!("unsupported node: {:#?}", value);
            }
            node::Node::Unknown
        }
    }
}
