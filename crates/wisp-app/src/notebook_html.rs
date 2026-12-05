//! Prepare embedded HTML figures for the native reader, without a browser or IO.
use super::{image_bytes, Budget, EmbeddedImages, MAX_EDGE, RICH_OUTPUT_BYTES};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use html5ever::tokenizer::{
    states::RawKind, BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer,
};
use html5ever::{parse_document, serialize, tendril::TendrilSink};
use markup5ever_rcdom::{Handle, Node, NodeData, RcDom, SerializableHandle};
use std::cell::RefCell;
use wisp_dto::notebook_preview::{AnimatedAttachment, Attachment, Part};

const MAX_DEPTH: usize = 128;
const MAX_NODES: usize = 32_768;

/// Markdown splits inline HTML into separate tags. Carry the HTML tokenizer's
/// raw-text state across those tags, including intervening source, so a string
/// inside a script/textarea/template cannot become a notebook figure.
#[derive(Default)]
struct HiddenTags(Vec<html5ever::LocalName>);
impl TokenSink for HiddenTags {
    type Handle = ();
    fn process_token(&mut self, token: Token, _: u64) -> TokenSinkResult<()> {
        let Token::TagToken(tag) = token else {
            return TokenSinkResult::Continue;
        };
        if tag.kind == TagKind::EndTag {
            if let Some(index) = self.0.iter().rposition(|name| name == &tag.name) {
                self.0.truncate(index);
            }
            return TokenSinkResult::Continue;
        }
        let state = match tag.name.as_ref() {
            "script" => TokenSinkResult::RawData(RawKind::ScriptData),
            "style" | "xmp" | "iframe" | "noembed" | "noframes" => {
                TokenSinkResult::RawData(RawKind::Rawtext)
            }
            "textarea" | "title" => TokenSinkResult::RawData(RawKind::Rcdata),
            "plaintext" => TokenSinkResult::Plaintext,
            "template" | "object" | "audio" | "video" | "noscript" => TokenSinkResult::Continue,
            _ => return TokenSinkResult::Continue,
        };
        self.0.push(tag.name);
        state
    }
}

pub(super) struct MarkdownHtmlContext {
    tokenizer: Tokenizer<HiddenTags>,
    input: BufferQueue,
}
impl Default for MarkdownHtmlContext {
    fn default() -> Self {
        Self {
            tokenizer: Tokenizer::new(HiddenTags::default(), Default::default()),
            input: BufferQueue::default(),
        }
    }
}
impl MarkdownHtmlContext {
    pub fn hidden(&self) -> bool {
        !self.tokenizer.sink.0.is_empty()
    }
    pub fn feed(&mut self, source: &str) {
        self.input.push_back(source.into());
        let _ = self.tokenizer.feed(&mut self.input);
    }
}

pub(super) struct Prepared {
    pub text: String,
    pub images: Vec<Attachment>,
    pub animations: Vec<AnimatedAttachment>,
    pub missing_images: bool,
}

fn check_tree(root: &Handle) -> Result<()> {
    let mut stack = vec![(root.clone(), 0)];
    let mut count = 0;
    while let Some((node, depth)) = stack.pop() {
        count += 1;
        ensure!(
            count <= MAX_NODES && depth <= MAX_DEPTH,
            "Notebook HTML exceeds the preview limits"
        );
        stack.extend(
            node.children
                .borrow()
                .iter()
                .rev()
                .map(|child| (child.clone(), depth + 1)),
        );
        if let NodeData::Element {
            template_contents, ..
        } = &node.data
        {
            if let Some(content) = template_contents.borrow().as_ref() {
                stack.push((content.clone(), depth + 1));
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct TagBudget {
    count: usize,
    exceeded: bool,
}
impl TokenSink for TagBudget {
    type Handle = ();
    fn process_token(&mut self, token: Token, _: u64) -> TokenSinkResult<()> {
        if matches!(&token,Token::TagToken(tag) if tag.kind==TagKind::StartTag)
            || matches!(&token, Token::CommentToken(_))
        {
            self.count += 1;
            if self.count > MAX_NODES {
                self.exceeded = true;
            }
        }
        if let Token::TagToken(tag) = token {
            if tag.kind == TagKind::StartTag {
                return match tag.name.as_ref() {
                    "script" => TokenSinkResult::RawData(RawKind::ScriptData),
                    "style" | "xmp" | "iframe" | "noembed" | "noframes" => {
                        TokenSinkResult::RawData(RawKind::Rawtext)
                    }
                    "textarea" | "title" => TokenSinkResult::RawData(RawKind::Rcdata),
                    "plaintext" => TokenSinkResult::Plaintext,
                    _ => TokenSinkResult::Continue,
                };
            }
        }
        TokenSinkResult::Continue
    }
}

fn check_tokens(source: &str) -> Result<()> {
    let mut tokenizer = Tokenizer::new(TagBudget::default(), Default::default());
    let mut input = BufferQueue::default();
    let mut start = 0;
    while start < source.len() {
        let mut end = (start + 8192).min(source.len());
        while !source.is_char_boundary(end) {
            end -= 1;
        }
        input.push_back(source[start..end].into());
        let _ = tokenizer.feed(&mut input);
        ensure!(
            !tokenizer.sink.exceeded,
            "HTML has too many elements for native preview"
        );
        start = end;
    }
    tokenizer.end();
    ensure!(
        !tokenizer.sink.exceeded,
        "HTML has too many elements for native preview"
    );
    Ok(())
}

pub(super) fn data_image(source: &str, budget: &mut Budget) -> Result<Part> {
    let (metadata, payload) = source
        .trim()
        .split_once(',')
        .context("Image is not embedded")?;
    let mut parameters = metadata.split(';');
    let media = parameters.next().unwrap_or_default();
    ensure!(
        media
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:")),
        "Image is not embedded"
    );
    let mime = media[5..].to_ascii_lowercase();
    ensure!(
        matches!(
            mime.as_str(),
            "image/png" | "image/jpeg" | "image/gif" | "image/svg+xml"
        ),
        "Unsupported embedded image type"
    );
    let mut base64 = false;
    for parameter in parameters {
        if parameter.eq_ignore_ascii_case("base64") && !base64 {
            base64 = true;
        } else if !base64 && parameter.eq_ignore_ascii_case("charset=utf-8") {
            // UTF-8 is the only text encoding used by the inert SVG renderer.
        } else {
            bail!("Unsupported embedded image encoding");
        }
    }
    let decoded = percent_encoding::percent_decode_str(payload).collect::<Vec<_>>();
    let bytes = if base64 {
        image_bytes(std::str::from_utf8(&decoded)?)?
    } else {
        decoded
    };
    if mime == "image/svg+xml" {
        budget.image(&mime, std::str::from_utf8(&bytes)?)
    } else {
        budget.image(&mime, &STANDARD.encode(bytes))
    }
}

/// HTML integer-prefix parsing with a bounded signed attribute domain. The
/// native reader uses the same rules; export serializes canonical integers.
fn html_list_integer(raw: &str) -> Option<i64> {
    let raw = raw.trim_start_matches([' ', '\t', '\r', '\n', '\u{c}']);
    let sign = usize::from(raw.starts_with(['+', '-']));
    let digits = raw[sign..].bytes().take_while(u8::is_ascii_digit).count();
    (digits > 0)
        .then(|| raw[..sign + digits].parse().ok())
        .flatten()
}

fn dimension(value: &str) -> bool {
    if let Some(percent) = value.strip_suffix('%') {
        percent.parse::<u32>().is_ok_and(|n| (1..=100).contains(&n))
    } else {
        value
            .parse::<u32>()
            .is_ok_and(|n| (1..=MAX_EDGE).contains(&n))
    }
}

pub(super) struct Fragment {
    pub text: String,
    pub missing_images: bool,
    pub changed: bool,
}

pub(super) fn prepare(source: &str, budget: &mut Budget) -> Result<Prepared> {
    prepare_bounded(source, budget, RICH_OUTPUT_BYTES)
}

pub(super) fn prepare_document(source: &str, budget: &mut Budget) -> Result<Prepared> {
    prepare_bounded(
        source,
        budget,
        wisp_dto::native_files::HTML_PREVIEW_MAX_BYTES as usize,
    )
}

fn prepare_bounded(source: &str, budget: &mut Budget, limit: usize) -> Result<Prepared> {
    let mut embedded = EmbeddedImages::new(None, budget);
    embedded.source_limit = limit;
    let result = rewrite(source, &mut embedded, false)?;
    Ok(Prepared {
        text: result.text,
        images: embedded.images,
        animations: embedded.animations,
        missing_images: result.missing_images,
    })
}

pub(super) fn prepare_fragment(
    source: &str,
    embedded: &mut EmbeddedImages<'_, '_>,
) -> Result<Fragment> {
    rewrite(source, embedded, true)
}

fn rewrite(
    source: &str,
    embedded: &mut EmbeddedImages<'_, '_>,
    fragment: bool,
) -> Result<Fragment> {
    ensure!(
        source.len() <= embedded.source_limit,
        "Notebook HTML exceeds the source limit"
    );
    // Use the same HTML5 parser as the native text renderer. Real nodes, decoded
    // attributes and raw-text elements avoid mistaking code/comments for images.
    check_tokens(source)?;
    let dom = parse_document(RcDom::default(), Default::default()).one(source);
    check_tree(&dom.document)?; // Reject deep/large trees before decoding any image.
    let mut result = Fragment {
        text: String::new(),
        missing_images: false,
        changed: false,
    };
    let mut stack: Vec<(Handle, Option<(Handle, usize)>)> = vec![(dom.document.clone(), None)];
    while let Some((node, location)) = stack.pop() {
        if let NodeData::Element { name, attrs, .. } = &node.data {
            if name.local.as_ref() == "img" {
                let mut attrs = attrs.borrow_mut();
                let src = attrs
                    .iter()
                    .find(|attr| attr.name.local.as_ref() == "src")
                    .map(|attr| attr.value.to_string())
                    .unwrap_or_default();
                let alt = attrs
                    .iter()
                    .find(|attr| attr.name.local.as_ref() == "alt")
                    .map(|attr| attr.value.to_string())
                    .unwrap_or_default();
                result.changed = true;
                let uri = embedded.resolve(&src);
                if let Some(uri) = uri {
                    // Only native image attributes survive. In particular srcset,
                    // event handlers and CSS cannot smuggle another resource URL.
                    attrs.retain(|attr| match attr.name.local.as_ref() {
                        "src" | "alt" | "title" => true,
                        "width" | "height" => dimension(&attr.value),
                        _ => false,
                    });
                    attrs
                        .iter_mut()
                        .find(|attr| attr.name.local.as_ref() == "src")
                        .unwrap()
                        .value = uri.as_str().into();
                } else {
                    result.missing_images = true;
                    if fragment {
                        // Keep the replacement as an HTML node in Markdown, so
                        // alt text cannot become Markdown syntax on the next parse.
                        // The native HTML reader displays a source-less image's alt.
                        attrs.retain(|attr| attr.name.local.as_ref() == "alt");
                    } else {
                        drop(attrs);
                        let (parent, index) = location.context("Image has no parent")?;
                        parent.children.borrow_mut()[index] = Node::new(NodeData::Text {
                            contents: RefCell::new(format!("[{alt}]").into()),
                        });
                    }
                }
                continue;
            }
        }
        let mut children = node.children.borrow_mut();
        children.retain(|child| !matches!(&child.data, NodeData::Element { name, .. }
            if matches!(name.local.as_ref(), "head" | "script" | "style" | "template" | "iframe" | "object" | "embed" | "audio" | "video" | "noscript")));
        stack.extend(
            children
                .iter()
                .enumerate()
                .rev()
                .map(|(index, child)| (child.clone(), Some((node.clone(), index)))),
        );
    }
    let root = if fragment {
        let html = dom.document.children.borrow().iter().find(|node| matches!(&node.data, NodeData::Element {name,..} if name.local.as_ref()=="html")).cloned().context("HTML has no root")?;
        let body = html.children.borrow().iter().find(|node| matches!(&node.data, NodeData::Element {name,..} if name.local.as_ref()=="body")).cloned().context("HTML has no body")?;
        body
    } else {
        dom.document.clone()
    };
    let mut html = Vec::new();
    serialize(
        &mut html,
        &SerializableHandle::from(root),
        Default::default(),
    )?;
    result.text = String::from_utf8(html)?;
    Ok(result)
}

/// Emit a static, self-contained HTML fragment. The resolver is the only source
/// of image URLs; source attributes, CSS and scripts cannot initiate requests.
/// This is deliberately separate from preview preparation, whose HTML is read
/// by a native widget and must never be treated as browser-safe HTML.
pub fn share_html(
    source: &str,
    resolve: &mut dyn FnMut(&str) -> Result<Option<String>>,
) -> Result<String> {
    static_share_html(source, resolve, false)
}

/// The same static fragment for a native AST reader: retain only prepared
/// in-memory image references. This output is never saved as a browser page.
pub fn share_html_for_native(source: &str) -> Result<String> {
    static_share_html(
        source,
        &mut |uri| {
            Ok(uri
                .starts_with(wisp_dto::notebook_preview::ATTACHMENT_URI_PREFIX)
                .then(|| uri.to_owned()))
        },
        true,
    )
}

fn static_share_html(
    source: &str,
    resolve: &mut dyn FnMut(&str) -> Result<Option<String>>,
    native: bool,
) -> Result<String> {
    const LIMIT: usize = 16 * 1024 * 1024;
    ensure!(
        source.len() <= LIMIT,
        "Shared HTML exceeds the source limit"
    );
    check_tokens(source)?;
    let dom = parse_document(RcDom::default(), Default::default()).one(source);
    check_tree(&dom.document)?;
    fn escape(value: &str) -> String {
        value
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    }
    fn walk(
        node: &Handle,
        out: &mut String,
        resolve: &mut dyn FnMut(&str) -> Result<Option<String>>,
        native: bool,
    ) -> Result<()> {
        match &node.data {
            NodeData::Text { contents } => out.push_str(&escape(&contents.borrow())),
            NodeData::Element { name, attrs, .. } => {
                let tag = name.local.as_ref();
                if matches!(
                    tag,
                    "head"
                        | "script"
                        | "style"
                        | "template"
                        | "iframe"
                        | "object"
                        | "embed"
                        | "audio"
                        | "video"
                        | "noscript"
                        | "textarea"
                        | "svg"
                        | "math"
                ) {
                    return Ok(());
                }
                let attrs = attrs.borrow();
                let value = |key: &str| {
                    attrs
                        .iter()
                        .find(|a| a.name.ns.as_ref().is_empty() && a.name.local.as_ref() == key)
                        .map(|a| a.value.as_ref())
                        .unwrap_or("")
                };
                if tag == "img" {
                    if let Some(uri) = resolve(value("src"))? {
                        // The caller supplies encoded native PNG/GIF payloads only.
                        ensure!(
                            uri.starts_with("data:image/png;base64,")
                                || uri.starts_with("data:image/gif;base64,")
                                || (native
                                    && uri.starts_with(
                                        wisp_dto::notebook_preview::ATTACHMENT_URI_PREFIX
                                    )),
                            "Invalid shared image payload"
                        );
                        out.push_str(&format!(
                            "<img src=\"{}\" alt=\"{}\"",
                            escape(&uri),
                            escape(value("alt"))
                        ));
                        for key in ["width", "height"] {
                            if dimension(value(key)) {
                                out.push_str(&format!(" {key}=\"{}\"", escape(value(key))));
                            }
                        }
                        out.push('>');
                    } else {
                        out.push_str(&format!("[{}]", escape(value("alt"))));
                    }
                    ensure!(out.len() <= LIMIT, "Shared HTML exceeds the output limit");
                    return Ok(());
                }
                let allowed = matches!(
                    tag,
                    "p" | "div"
                        | "span"
                        | "section"
                        | "article"
                        | "figure"
                        | "figcaption"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                        | "blockquote"
                        | "ul"
                        | "ol"
                        | "li"
                        | "dl"
                        | "dt"
                        | "dd"
                        | "strong"
                        | "b"
                        | "em"
                        | "i"
                        | "s"
                        | "del"
                        | "u"
                        | "sub"
                        | "sup"
                        | "code"
                        | "pre"
                        | "kbd"
                        | "samp"
                        | "br"
                        | "hr"
                        | "table"
                        | "thead"
                        | "tbody"
                        | "tfoot"
                        | "tr"
                        | "td"
                        | "th"
                        | "caption"
                        | "a"
                );
                if allowed {
                    out.push('<');
                    out.push_str(tag);
                    if !value("id").is_empty() {
                        out.push_str(&format!(" id=\"share-content-{}\"", escape(value("id"))));
                    }
                    if tag == "a" {
                        let href = value("href").trim();
                        // A URL's scheme is ASCII; reject obfuscated controls and
                        // all executable/local protocols before serialization.
                        let safe = !href.chars().any(char::is_control)
                            && !href.contains('\\')
                            && href.split_once(':').is_none_or(|(scheme, _)| {
                                matches!(
                                    scheme.to_ascii_lowercase().as_str(),
                                    "http" | "https" | "mailto"
                                )
                            });
                        if safe && !href.is_empty() {
                            let href = href
                                .strip_prefix('#')
                                .map(|fragment| format!("#share-content-{fragment}"))
                                .unwrap_or_else(|| href.to_owned());
                            out.push_str(&format!(" href=\"{}\"", escape(&href)));
                        }
                    }
                    if tag == "ol" {
                        if let Some(start) = html_list_integer(value("start")) {
                            out.push_str(&format!(" start=\"{start}\""));
                        }
                        if attrs.iter().any(|a| {
                            a.name.ns.as_ref().is_empty() && a.name.local.as_ref() == "reversed"
                        }) {
                            out.push_str(" reversed");
                        }
                    }
                    if tag == "li" {
                        if let Some(value) = html_list_integer(value("value")) {
                            out.push_str(&format!(" value=\"{value}\""));
                        }
                    }
                    if matches!(tag, "th" | "td" | "tr" | "thead" | "tbody" | "tfoot") {
                        let align = value("align").trim().to_ascii_lowercase();
                        if matches!(align.as_str(), "left" | "center" | "right") {
                            out.push_str(&format!(" align=\"{align}\""));
                        }
                    }
                    if matches!(tag, "th" | "td") {
                        for key in ["colspan", "rowspan"] {
                            let raw = value(key).trim();
                            if !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()) {
                                let span = raw
                                    .parse::<u32>()
                                    .context("Table span exceeds the native limit")?;
                                ensure!(span <= 1000, "Table span exceeds the native limit");
                                if span > 0 || key == "rowspan" {
                                    out.push_str(&format!(" {key}=\"{span}\""));
                                }
                            }
                        }
                    }
                    out.push('>');
                } else if tag == "input" && value("type").eq_ignore_ascii_case("checkbox") {
                    out.push_str(
                        if attrs.iter().any(|a| a.name.local.as_ref() == "checked") {
                            "[x] "
                        } else {
                            "[ ] "
                        },
                    );
                }
                for child in node.children.borrow().iter() {
                    walk(child, out, resolve, native)?;
                }
                if allowed && !matches!(tag, "br" | "hr") {
                    out.push_str(&format!("</{tag}>"));
                }
            }
            _ => {
                for child in node.children.borrow().iter() {
                    walk(child, out, resolve, native)?;
                }
            }
        }
        ensure!(out.len() <= LIMIT, "Shared HTML exceeds the output limit");
        Ok(())
    }
    let mut out = String::new();
    walk(&dom.document, &mut out, resolve, native)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use std::io::Cursor;

    #[test]
    fn share_html_list_counters_keep_signed_reversed_and_item_reset_attributes() {
        let source = "<ol start=' -2tail' reversed='false' onclick='bad()'><li value='+4suffix'>A</li><li value='0'>B</li><li value='-7'>C</li></ol><ul start='9' reversed><li value='2'>Bullet</li></ul>";
        let html = share_html_for_native(source).unwrap();
        assert!(html.contains("<ol start=\"-2\" reversed>"), "{html}");
        for value in [4, 0, -7, 2] {
            assert!(html.contains(&format!("value=\"{value}\"")), "{html}");
        }
        assert!(html.contains("<ul>"));
        assert!(!html.contains("onclick") && !html.contains("suffix") && !html.contains("tail"));
        let standalone =
            share_html(source, &mut |_| panic!("list does not load resources")).unwrap();
        assert_eq!(standalone, html);
    }

    #[test]
    fn share_html_list_integer_parser_handles_boundaries_and_refuses_invalid_prefixes() {
        for (raw, expected) in [
            (" -12tail", Some(-12)),
            ("\t+0.5", Some(0)),
            ("-9223372036854775808", Some(i64::MIN)),
            ("9223372036854775807", Some(i64::MAX)),
            ("9223372036854775808", None),
            ("-9223372036854775809", None),
            ("", None),
            ("+", None),
            ("--1", None),
            ("１２", None),
            ("\u{a0}3", None),
        ] {
            assert_eq!(html_list_integer(raw), expected, "{raw}");
        }
        let html = share_html_for_native("<ol start='9223372036854775808' reversed><li value='--1'>A</li><li value='9999999999999999999999999'>B</li></ol>").unwrap();
        assert!(html.contains("<ol reversed>"));
        assert!(!html.contains("start=") && !html.contains("value="));
    }

    #[test]
    fn share_html_table_metadata_keeps_groups_alignment_and_zero_rowspan() {
        let source = "<table><thead align='RIGHT'><tr><th colspan=' 2 '>Values</th></tr></thead><tbody align='right'><tr align='CENTER'><td align='left' rowspan='0'>A</td><td>1</td></tr><tr><td>2</td></tr></tbody><tfoot><tr><td colspan='2'>Total</td></tr></tfoot></table>";
        let html = share_html(source, &mut |_| panic!("no resources")).unwrap();
        for expected in [
            "<thead align=\"right\">",
            "<tbody align=\"right\">",
            "<tr align=\"center\">",
            "<td align=\"left\" rowspan=\"0\">",
            "colspan=\"2\"",
            "<tfoot>",
        ] {
            assert!(html.contains(expected), "{expected}: {html}");
        }
    }

    #[test]
    fn share_html_table_metadata_refuses_oversized_numeric_spans_without_flattening() {
        for size in ["1001", "4294967296", "999999999999999999999999999"] {
            for key in ["rowspan", "colspan"] {
                let source = format!("<table><tr><td {key}='{size}'>Keep</td></tr></table>");
                assert!(share_html(&source, &mut |_| panic!("no resources"))
                    .unwrap_err()
                    .to_string()
                    .contains("Table span"));
            }
        }
        let html = share_html(
            "<table><tr><td colspan='bad' rowspan='-1'>Keep</td></tr></table>",
            &mut |_| panic!("no resources"),
        )
        .unwrap();
        assert!(html.contains("Keep") && !html.contains("colspan") && !html.contains("rowspan"));
    }

    #[test]
    fn share_html_serializes_only_static_content_and_prepared_images() {
        let source = r#"<h2 onclick='bad()'>Title</h2><p style='background:url(https://bad)'><strong>B</strong><em>I</em><a href='https://example.com/?a=1&amp;b=2'>safe</a><a href='java&#10;script:bad()'>bad</a></p><table><tr><th align='right' colspan='2'>A</th></tr></table><img src='known' alt='&quot;figure' width='80' srcset='https://bad'><img src='https://bad' alt='missing'><script>SECRET</script><iframe src='https://bad'>SECRET</iframe><svg><image href='https://bad'/></svg><input type='checkbox' checked>"#;
        let mut requests = Vec::new();
        let html = share_html(source, &mut |src| {
            requests.push(src.to_owned());
            Ok((src == "known").then(|| "data:image/png;base64,AAAA".into()))
        })
        .unwrap();
        for expected in [
            "<h2>Title</h2>",
            "<strong>B</strong>",
            "<em>I</em>",
            "href=\"https://example.com/?a=1&amp;b=2\"",
            "align=\"right\"",
            "colspan=\"2\"",
            "width=\"80\"",
            "alt=\"&quot;figure\"",
            "[missing]",
            "[x]",
        ] {
            assert!(html.contains(expected), "{expected}: {html}");
        }
        for forbidden in [
            "SECRET",
            "<script",
            "<iframe",
            "<svg",
            "https://bad",
            "style=",
            "onclick",
            "srcset",
            "javascript",
            "<input",
        ] {
            assert!(!html.contains(forbidden), "{forbidden}: {html}");
        }
        assert_eq!(requests, ["known", "https://bad"]);
    }

    #[test]
    fn share_html_rejects_excessive_trees_and_non_native_resolver_payloads() {
        assert!(share_html(&"<div>".repeat(130), &mut |_| panic!("no reads")).is_err());
        assert!(share_html(&"<br>".repeat(MAX_NODES + 1), &mut |_| panic!("no reads")).is_err());
        assert!(share_html("<img src='x'>", &mut |_| Ok(Some(
            "https://example.com/x.png".into()
        )))
        .is_err());
    }

    fn raster(format: ImageFormat) -> String {
        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(2, 1, Rgba([255, 0, 0, 255])))
            .to_rgb8()
            .write_to(&mut out, format)
            .unwrap();
        format!(
            "data:{};base64,{}",
            format.to_mime_type(),
            STANDARD.encode(out.into_inner())
        )
    }

    #[test]
    fn html_document_token_budget_stops_large_trees_without_counting_script_strings() {
        assert!(check_tokens(&"<br>".repeat(MAX_NODES + 1)).is_err());
        assert!(check_tokens(&"<!-- x -->".repeat(MAX_NODES + 1)).is_err());
        let script = format!(
            "<script>let value='{}';</script><p>visible</p>",
            "<br>".repeat(MAX_NODES + 1)
        );
        assert!(check_tokens(&script).is_ok());
        assert!(check_tokens(&"测试<br>".repeat(1500)).is_ok());
        let prepared = prepare_document(&script, &mut Budget::default()).unwrap();
        assert!(prepared.text.contains("<p>visible</p>") && !prepared.text.contains("<script>"));
    }

    #[test]
    fn notebook_html_embeds_ordered_static_and_animated_figures_once() {
        let png = raster(ImageFormat::Png);
        let jpeg = raster(ImageFormat::Jpeg);
        let svg = "data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='2'%20height='1'%3E%3Crect%20width='2'%20height='1'%20fill='blue'/%3E%3C/svg%3E";
        let gif = format!(
            "data:image/gif;base64,{}",
            STANDARD.encode(crate::notebook_gif::tests::fixture(2, None))
        );
        let html = format!(
            r#"<table><tr><td>A &amp; B</td><td><IMG SRC="{png}" alt="A &amp; B" title="a &quot;quote&quot;" width="50%" height="8" srcset="https://invalid/secret" onload="execute()" style="width:NaNpx"></td></tr></table><p><img src="{jpeg}"><img src="{svg}"><img src="{gif}"><img src="{png}"></p>"#
        );
        let mut budget = Budget::default();
        let result = prepare(&html, &mut budget).unwrap();
        assert_eq!(
            (
                result.images.len(),
                result.animations.len(),
                budget.images,
                budget.pixels
            ),
            (3, 1, 4, 10)
        );
        assert!(!result.missing_images);
        assert!(result.text.contains("<td>A &amp; B</td>"));
        assert!(result.text.contains("alt=\"A &amp; B\""));
        assert!(result.text.contains("title=\"a &quot;quote&quot;\""));
        assert!(result.text.contains("width=\"50%\" height=\"8\""));
        assert!(
            !result.text.contains("onload")
                && !result.text.contains("srcset")
                && !result.text.contains("style=")
        );
        assert_eq!(result.text.matches(&result.images[0].uri).count(), 2);
        let positions = [
            &result.images[0].uri,
            &result.images[1].uri,
            &result.images[2].uri,
            &result.animations[0].uri,
        ]
        .map(|uri| result.text.find(uri).unwrap());
        assert!(positions.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(result.animations[0].image.frames.len(), 2);
        assert_eq!(result.animations[0].image.total_plays, Some(1));
        for attachment in result.images {
            let image = image::load_from_memory(&attachment.png).unwrap();
            assert_eq!((image.width(), image.height()), (2, 1));
        }
    }

    #[test]
    fn notebook_html_only_real_images_are_prepared() {
        let image = format!("<img src='{}'>", raster(ImageFormat::Png));
        let html = format!("<!-- {image} --><script>const s = \"{image}\";</script><style>{image}</style><template>{image}</template><textarea>{image}</textarea><pre>&lt;img src='literal'&gt;</pre>");
        let mut budget = Budget::default();
        let result = prepare(&html, &mut budget).unwrap();
        assert!(result.images.is_empty() && result.animations.is_empty());
        assert_eq!(budget.images, 0);
        assert!(!result.missing_images);
        assert!(result.text.contains("&lt;img src='literal'&gt;"));
        assert!(
            !result.text.contains("<script>")
                && !result.text.contains("<style>")
                && !result.text.contains("<template>")
        );
    }

    #[test]
    fn notebook_html_refuses_external_and_forged_resources_with_escaped_alternatives() {
        let mut html = String::new();
        for src in [
            "https://invalid/plot.png",
            "file:///secret.png",
            "C:/secret.png",
            "../plot.png",
            "//invalid/plot.png",
            "wisp-notebook-attachment:1",
            "attachment:plot.png",
            "data:text/html;base64,PHNjcmlwdD4=",
        ] {
            html.push_str(&format!(
                "<img src='{src}' alt='&lt;b&gt;bad &amp; image&lt;/b&gt;'>"
            ));
        }
        html.push_str("<img alt='missing source'>");
        let mut budget = Budget::default();
        let result = prepare(&html, &mut budget).unwrap();
        assert!(result.missing_images && result.images.is_empty());
        assert_eq!(budget.images, 0);
        assert!(!result.text.contains("<img") && !result.text.contains("src="));
        assert_eq!(
            result
                .text
                .matches("[&lt;b&gt;bad &amp; image&lt;/b&gt;]")
                .count(),
            8
        );
        assert!(result.text.contains("[missing source]"));
    }

    #[test]
    fn notebook_html_data_encodings_and_dimensions_are_bounded() {
        let source = raster(ImageFormat::Png)
            .replace("data:image/png;base64,", "DATA:IMAGE/PNG;BASE64,")
            .replace('+', "%2B")
            .replace('=', "%3D");
        let mut budget = Budget::default();
        let result = prepare(
            &format!("<img src='{source}' width='NaN' height='-1'>"),
            &mut budget,
        )
        .unwrap();
        assert_eq!(result.images.len(), 1);
        assert!(!result.text.contains("width=") && !result.text.contains("height="));
        for src in ["data:image/png;base64,broken", "data:image/svg+xml;base64,/w==", "data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='2'%20height='1'%3E%3Cimage%20href='file:///secret.png'/%3E%3C/svg%3E", "data:image/png;unknown,abc", "data:image/png;base64;base64,AAAA"] {
            assert!(data_image(src, &mut budget).is_err());
        }
        assert_eq!((budget.images, budget.pixels), (1, 2));
        assert!(dimension("100%") && dimension("16384"));
        assert!(!dimension("101%") && !dimension("16385") && !dimension("0"));
    }

    #[test]
    fn notebook_html_shares_notebook_image_and_animation_pixel_limits() {
        let png = raster(ImageFormat::Png);
        let jpeg = raster(ImageFormat::Jpeg);
        let html = format!("<img src='{png}'><img src='{png}'><img src='{jpeg}' alt='limit'>");
        let mut budget = Budget {
            images: super::super::MAX_IMAGES - 1,
            pixels: 0,
            ..Default::default()
        };
        let result = prepare(&html, &mut budget).unwrap();
        assert_eq!(result.images.len(), 1);
        assert!(result.missing_images && result.text.contains("[limit]"));
        let mut budget = Budget {
            images: 0,
            pixels: super::super::MAX_PIXELS - 3,
            ..Default::default()
        };
        let gif = format!(
            "data:image/gif;base64,{}",
            STANDARD.encode(crate::notebook_gif::tests::fixture(2, None))
        );
        assert!(data_image(&gif, &mut budget).is_err());
        assert_eq!(budget.images, 0);
        assert!(data_image(&png, &mut budget).is_ok());
        assert_eq!(budget.pixels, super::super::MAX_PIXELS - 1);
    }

    #[test]
    fn notebook_html_budget_prefers_earlier_nested_images_in_document_order() {
        let png = raster(ImageFormat::Png);
        let jpeg = raster(ImageFormat::Jpeg);
        let html =
            format!("<div><img src='{png}' alt='first'></div><img src='{jpeg}' alt='later'>");
        let mut budget = Budget {
            images: super::super::MAX_IMAGES - 1,
            pixels: 0,
            ..Default::default()
        };
        let result = prepare(&html, &mut budget).unwrap();
        assert_eq!(result.images.len(), 1);
        assert!(result.text.contains("alt=\"first\"") && result.text.contains("[later]"));
        assert!(!result.text.contains("[first]"));
    }

    #[test]
    fn notebook_html_rejects_large_deep_trees_before_decoding_images() {
        let mut budget = Budget::default();
        for source in [
            "<div>".repeat(MAX_DEPTH + 1),
            "<br>".repeat(MAX_NODES + 1),
            "x".repeat(RICH_OUTPUT_BYTES + 1),
        ] {
            let html = format!("<img src='{}'>{source}", raster(ImageFormat::Png));
            assert!(prepare(&html, &mut budget).is_err());
            assert_eq!((budget.images, budget.pixels), (0, 0));
        }
    }
}
