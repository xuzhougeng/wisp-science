//! Shared bounded Markdown parsing for native share formats. Positions refer
//! to the normalized source, so image/HTML exporters use the same math syntax.
use gpui_component::text::ExportNode;
use markdown::mdast::Node;
use std::borrow::Cow;

pub(super) const MAX_NODES: usize = 32_768;
const MAX_DEPTH: usize = 128;

pub(super) struct Parsed<'a> {
    pub source: Cow<'a, str>,
    pub root: Node,
}

pub(super) fn parse(source: &str) -> Result<Parsed<'_>, String> {
    let initial =
        markdown::to_mdast(source, &markdown::ParseOptions::gfm()).map_err(|e| e.to_string())?;
    validate(&initial)?;
    if !source.contains('$') && !source.contains(r"\(") && !source.contains(r"\[") {
        return Ok(Parsed {
            source: Cow::Borrowed(source),
            root: initial,
        });
    }
    let source = normalize(source, &initial);
    let mut options = markdown::ParseOptions::gfm();
    options.constructs.math_flow = true;
    options.constructs.math_text = true;
    let root = markdown::to_mdast(&source, &options).map_err(|e| e.to_string())?;
    validate(&root)?;
    Ok(Parsed { source, root })
}

/// Retain Markdown's AST everywhere except raw HTML. HTML is sanitized, then
/// projected by the native GPUI reader into the same neutral nodes used by the
/// CPU layout. Opaque tokens preserve Markdown/math nested inside inline tags.
#[cfg(test)]
pub(super) fn for_image(source: &str) -> Result<Node, String> {
    Ok(for_export(source)?.into_mdast())
}

pub(super) fn for_export(source: &str) -> Result<ExportNode, String> {
    let parsed = parse(source)?;
    let mut root = ExportNode::from_mdast(parsed.root);
    fn fragment(source: &str) -> Result<ExportNode, String> {
        let static_html =
            wisp_app::notebook::share_html_for_native(source).map_err(|e| e.to_string())?;
        let root = gpui_component::text::html_for_export(&static_html)?;
        validate_export(&root)?;
        Ok(root)
    }
    fn flattened(node: ExportNode, out: &mut Vec<ExportNode>) {
        match &node.node {
            Node::Root(_) => {
                for n in node.children {
                    flattened(n, out);
                }
            }
            Node::Paragraph(_) => out.extend(node.children),
            _ => out.push(node),
        }
    }
    fn restore(
        node: &mut ExportNode,
        prefix: &str,
        saved: &[ExportNode],
        source: &str,
    ) -> Result<(), String> {
        if let Node::InlineCode(code) = &mut node.node {
            for (i, saved) in saved.iter().enumerate() {
                let literal = saved
                    .node
                    .position()
                    .and_then(|p| source.get(p.start.offset..p.end.offset))
                    .map(str::to_owned)
                    .unwrap_or_else(|| saved.clone().into_mdast().to_string());
                code.value = code.value.replace(&format!("{prefix}{i}Z"), &literal);
            }
        }
        if let Node::Text(text) = &mut node.node {
            let mut children = Vec::new();
            let mut rest = text.value.as_str();
            while let Some(at) = rest.find(prefix) {
                if at > 0 {
                    children.push(ExportNode::from_mdast(Node::Text(markdown::mdast::Text {
                        value: rest[..at].into(),
                        position: None,
                    })));
                }
                let tail = &rest[at + prefix.len()..];
                let end = tail.find('Z').ok_or("Invalid native HTML token")?;
                let index = tail[..end]
                    .parse::<usize>()
                    .map_err(|_| "Invalid native HTML token")?;
                children.push(saved.get(index).ok_or("Invalid native HTML token")?.clone());
                rest = &tail[end + 1..];
            }
            if !children.is_empty() {
                if !rest.is_empty() {
                    children.push(ExportNode::from_mdast(Node::Text(markdown::mdast::Text {
                        value: rest.into(),
                        position: None,
                    })));
                }
                *node = ExportNode::from_mdast(Node::Root(markdown::mdast::Root {
                    children: Vec::new(),
                    position: None,
                }));
                node.children = children;
                return Ok(());
            }
        }
        if let Some(children) = node.children_mut() {
            for child in children {
                restore(child, prefix, saved, source)?;
            }
        }
        Ok(())
    }
    fn convert(node: &mut ExportNode, source: &str) -> Result<(), String> {
        if let Node::Html(html) = &node.node {
            *node = fragment(&html.value)?;
            return Ok(());
        }
        let inline = matches!(
            &node.node,
            Node::Paragraph(_)
                | Node::Heading(_)
                | Node::TableCell(_)
                | Node::Strong(_)
                | Node::Emphasis(_)
                | Node::Delete(_)
                | Node::Link(_)
                | Node::LinkReference(_)
        );
        if let Some(children) = node.children_mut() {
            if inline && children.iter().any(|n| matches!(&n.node, Node::Html(_))) {
                let prefix = loop {
                    let p = format!("WispHtml{}Q", uuid::Uuid::new_v4().simple());
                    if !source.contains(&p) {
                        break p;
                    }
                };
                let mut html = String::new();
                let mut saved = Vec::new();
                for child in children.iter() {
                    if let Node::Html(raw) = &child.node {
                        html.push_str(&raw.value);
                    } else {
                        html.push_str(&format!("{prefix}{}Z", saved.len()));
                        let mut child = child.clone();
                        convert(&mut child, source)?;
                        saved.push(child);
                    }
                }
                let mut projected = fragment(&html)?;
                restore(&mut projected, &prefix, &saved, source)?;
                let mut result = Vec::new();
                flattened(projected, &mut result);
                *children = result;
            } else {
                for child in children {
                    convert(child, source)?;
                }
            }
        }
        Ok(())
    }
    convert(&mut root, &parsed.source)?;
    validate_export(&root)?;
    Ok(root)
}

fn validate_export(root: &ExportNode) -> Result<(), String> {
    let mut pending = vec![(root, 0)];
    let mut count = 0;
    while let Some((node, depth)) = pending.pop() {
        count += 1;
        if count > MAX_NODES || depth > MAX_DEPTH {
            return Err(crate::i18n::tr("This content exceeds the native Markdown limits.").into());
        }
        pending.extend(node.children.iter().map(|child| (child, depth + 1)));
    }
    Ok(())
}

fn validate(root: &Node) -> Result<(), String> {
    let mut pending = vec![(root, 0)];
    let mut count = 0;
    while let Some((node, depth)) = pending.pop() {
        count += 1;
        if count > MAX_NODES || depth > MAX_DEPTH {
            return Err(crate::i18n::tr("This content exceeds the native Markdown limits.").into());
        }
        if let Some(children) = node.children() {
            pending.extend(children.iter().map(|child| (child, depth + 1)));
        }
    }
    Ok(())
}

// Code and raw HTML remain literal in both exports. Preserve their exact
// source, including TeX-looking strings inside a raw HTML block.
fn normalize<'a>(source: &'a str, root: &Node) -> Cow<'a, str> {
    if !source.contains(r"\(") && !source.contains(r"\[") {
        return Cow::Borrowed(source);
    }
    let mut pending = vec![root];
    let mut protected = Vec::new();
    while let Some(node) = pending.pop() {
        if matches!(node, Node::Code(_) | Node::InlineCode(_) | Node::Html(_)) {
            if let Some(pos) = node.position() {
                protected.push(pos.start.offset..pos.end.offset);
            }
        } else if let Some(children) = node.children() {
            pending.extend(children.iter().rev());
        }
    }
    protected.sort_by_key(|range| range.start);
    let mut out = String::with_capacity(source.len());
    let mut cursor = 0;
    for range in protected {
        if range.start < cursor {
            continue;
        }
        out.push_str(&gpui_component::text::normalize_math_delimiters(
            &source[cursor..range.start],
        ));
        out.push_str(&source[range.clone()]);
        cursor = range.end;
    }
    out.push_str(&gpui_component::text::normalize_math_delimiters(
        &source[cursor..],
    ));
    if out == source {
        Cow::Borrowed(source)
    } else {
        Cow::Owned(out)
    }
}
