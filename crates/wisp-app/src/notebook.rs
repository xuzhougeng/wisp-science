//! Read saved Jupyter cells and static figures without running a kernel or browser.
//! Call on a worker: parsing, decoding and rasterization can be expensive.
pub use crate::notebook_gif::encode_share_gif;
pub use crate::notebook_gif::frame_at as animation_frame_at;
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
pub use html::{share_html, share_html_for_native};
use image::{ImageFormat, ImageReader};
use markdown::mdast::Node;
use serde_json::Value;
use std::{collections::HashMap, io::Cursor};
use wisp_dto::notebook_preview::{
    AnimatedAttachment, Attachment, DocumentFormat, Part, ATTACHMENT_URI_PREFIX, MAX_SOURCE_BYTES,
};

#[path = "notebook_html.rs"]
mod html;

const OUTPUT_CHARS: usize = 4_000;
const RICH_OUTPUT_BYTES: usize = 1024 * 1024;
const MAX_PARTS: usize = 4_096;
const MAX_IMAGES: usize = 64;
const MAX_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_EDGE: u32 = 16_384;
const IMAGE_MIMES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/svg+xml"];

pub fn is_notebook(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ipynb"))
}

fn joined(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(lines)) => lines.iter().filter_map(Value::as_str).collect(),
        _ => String::new(),
    }
}

fn clipped(text: &str) -> String {
    let text = text.trim_end();
    let mut chars = text.chars();
    let mut shown: String = chars.by_ref().take(OUTPUT_CHARS).collect();
    if chars.next().is_some() {
        shown.push_str("\n…");
    }
    shown
}

fn fenced(text: &str, language: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{text}\n{fence}")
}

fn markdown(parts: &mut Vec<Part>, text: String) {
    if !text.trim().is_empty() {
        parts.push(Part::Markdown { text });
    }
}

fn notice(parts: &mut Vec<Part>, text: &str) {
    parts.push(Part::Notice { text: text.into() });
}

/// Called only for parsed relative images on a worker. The host enforces the
/// document's filesystem scope and the remaining encoded-file byte cap.
pub type ImageLoader<'a> = dyn FnMut(&str, u64) -> Result<Vec<u8>> + 'a;

/// Standalone HTML may load document-owned files and unauthenticated HTTP
/// images. Absolute files retain the opened document's project/host; other SSH
/// hosts are excluded. Notebook outputs retain the relative-only loader above.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HtmlImageSource {
    Relative(String),
    Absolute(String),
    Http(String),
}
pub type HtmlImageLoader<'a> = dyn FnMut(&HtmlImageSource, u64) -> Result<Vec<u8>> + 'a;

/// Explicit image references in selected share rows. Hosts must scope absolute
/// files to the captured project and resolve SSH aliases through their saved
/// host registry. HTTP images use a bounded, unauthenticated host fetcher.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ShareImageSource {
    Relative(String),
    Absolute(String),
    Ssh { alias: String, path: String },
    Http(String),
}
impl ShareImageSource {
    pub fn path(&self) -> &str {
        match self {
            Self::Relative(path)
            | Self::Absolute(path)
            | Self::Ssh { path, .. }
            | Self::Http(path) => path,
        }
    }
}
pub type ShareImageLoader<'a> = dyn FnMut(&ShareImageSource, u64) -> Result<Vec<u8>> + 'a;

/// Validate both initial share URLs and redirect targets. Preserve signed query
/// strings and escaped paths; fragments do not identify a different resource.
pub fn share_http_url(raw: &str) -> Option<url::Url> {
    if raw.len() > 12_288 || raw.chars().any(|c| c.is_control() || c == '\\') {
        return None;
    }
    let mut url = url::Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    url.set_fragment(None);
    Some(url)
}

/// Decode each file path exactly once. Ordinary preview callers keep the stricter
/// relative-only policy; standalone HTML and sharing can opt into absolute
/// files and HTTP images. Only sharing accepts named SSH hosts. UNC, credentials
/// and connection options are refused.
fn share_image_source(url: &str) -> Option<ShareImageSource> {
    if let Some(url) = share_http_url(url) {
        return Some(ShareImageSource::Http(url.into()));
    }
    if let Some(path) = relative_image_path(url) {
        return Some(ShareImageSource::Relative(path));
    }
    let raw = url.trim().split(['?', '#']).next()?;
    if raw.len() > 12_288 {
        return None;
    }
    let prefixed = |prefix: &str| {
        raw.get(..prefix.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
    };
    let (alias, path) = if prefixed("ssh://") {
        let (alias, path) = raw[6..].split_once('/')?;
        if alias.is_empty()
            || alias.len() > 255
            || alias
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || ":@%\\".contains(c))
        {
            return None;
        }
        (Some(alias), format!("/{path}"))
    } else if prefixed("file://") {
        let path = &raw[7..];
        if !path.starts_with('/') || path.starts_with("//") {
            return None;
        }
        (None, path.to_owned())
    } else {
        (None, raw.to_owned())
    };
    let decoded = percent_encoding::percent_decode_str(&path)
        .decode_utf8()
        .ok()?;
    if decoded.len() > 4096 || decoded.chars().any(char::is_control) {
        return None;
    }
    let mut path = decoded.into_owned();
    let prefix;
    if alias.is_some() {
        if path.contains('\\') || path.starts_with("//") {
            return None;
        }
        if path.starts_with("/~/") {
            path.remove(0);
        }
        prefix = if path.starts_with("~/") {
            "~/".to_owned()
        } else {
            "/".to_owned()
        };
    } else {
        // A leading Windows separator without a drive is root-relative or
        // UNC/device syntax, never a POSIX absolute file on another platform.
        if path.starts_with('\\') {
            return None;
        }
        path = path.replace('\\', "/");
        if matches!(path.as_bytes(), [b'/', drive, b':', b'/', ..] if drive.is_ascii_alphabetic()) {
            path.remove(0);
        }
        if path.starts_with("//") {
            return None;
        }
        prefix = if matches!(path.as_bytes(), [drive, b':', b'/', ..] if drive.is_ascii_alphabetic())
        {
            format!("{}:/", path[..1].to_ascii_uppercase())
        } else if path.starts_with('/') {
            "/".into()
        } else {
            return None;
        };
        if path[prefix.len()..].contains(':') {
            return None;
        }
    }
    let mut parts = Vec::new();
    for part in path[prefix.len()..].split('/') {
        if part.eq_ignore_ascii_case(".git") || part.eq_ignore_ascii_case(".wisp") {
            return None;
        }
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    let path = format!("{prefix}{}", parts.join("/"));
    file_image_mime(&path)?;
    Some(match alias {
        Some(alias) => ShareImageSource::Ssh {
            alias: alias.into(),
            path,
        },
        None => ShareImageSource::Absolute(path),
    })
}

#[derive(Default)]
struct Budget<'a> {
    images: usize,
    pixels: u64,
    loader: Option<&'a mut ImageLoader<'a>>,
    html_loader: Option<&'a mut HtmlImageLoader<'a>>,
    share_loader: Option<&'a mut ShareImageLoader<'a>>,
    file_bytes: u64,
    files: HashMap<ShareImageSource, Option<String>>,
}

/// Decode URL paths once, after discarding query/fragment metadata. Schemes,
/// absolute paths, Windows drives/ADS and internal metadata are not resources.
pub fn relative_image_path(url: &str) -> Option<String> {
    let url = url.trim().split(['?', '#']).next()?;
    let decoded = percent_encoding::percent_decode_str(url)
        .decode_utf8()
        .ok()?;
    if decoded.is_empty()
        || decoded.starts_with(['/', '~'])
        || decoded
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | ':'))
    {
        return None;
    }
    let mut parts = Vec::new();
    for part in decoded.split('/') {
        if part.eq_ignore_ascii_case(".git") || part.eq_ignore_ascii_case(".wisp") {
            return None;
        }
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|part| *part != "..") => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    let path = parts.join("/");
    file_image_mime(&path)?;
    Some(path)
}

fn file_image_mime(path: &str) -> Option<&'static str> {
    match path.rsplit('.').next()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "svg" => Some("image/svg+xml"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        _ => None,
    }
}

impl Budget<'_> {
    fn file_image(&mut self, url: &str) -> Option<(String, Option<Part>)> {
        let source = if self.share_loader.is_some() {
            share_image_source(url)?
        } else if self.html_loader.is_some() {
            match share_image_source(url)? {
                ShareImageSource::Ssh { .. } => return None,
                source => source,
            }
        } else {
            ShareImageSource::Relative(relative_image_path(url)?)
        };
        if let Some(uri) = self.files.get(&source) {
            return uri.clone().map(|uri| (uri, None));
        }
        if self.files.len() >= MAX_IMAGES || self.images >= MAX_IMAGES {
            return None;
        }
        let remaining = MAX_SOURCE_BYTES.saturating_sub(self.file_bytes);
        let image = (|| {
            if remaining == 0 {
                return None;
            }
            let bytes = if let Some(loader) = self.share_loader.as_mut() {
                loader(&source, remaining).ok()?
            } else if let Some(loader) = self.html_loader.as_mut() {
                let source = match &source {
                    ShareImageSource::Relative(path) => HtmlImageSource::Relative(path.clone()),
                    ShareImageSource::Absolute(path) => HtmlImageSource::Absolute(path.clone()),
                    ShareImageSource::Http(url) => HtmlImageSource::Http(url.clone()),
                    _ => return None,
                };
                loader(&source, remaining).ok()?
            } else {
                self.loader.as_mut()?(source.path(), remaining).ok()?
            };
            if bytes.len() as u64 > remaining {
                return None;
            }
            // Invalid images consume IO budget too.
            self.file_bytes += bytes.len() as u64;
            let mime = if matches!(source, ShareImageSource::Http(_)) {
                // Download endpoints need no suffix, and neither a URL suffix
                // nor a server's Content-Type can make a non-image executable.
                match image::guess_format(&bytes).ok() {
                    Some(image::ImageFormat::Png) => "image/png",
                    Some(image::ImageFormat::Jpeg) => "image/jpeg",
                    Some(image::ImageFormat::Gif) => "image/gif",
                    Some(image::ImageFormat::WebP) => "image/webp",
                    Some(image::ImageFormat::Bmp) => "image/bmp",
                    None => "image/svg+xml", // bounded native SVG parser below
                    _ => return None,
                }
            } else {
                file_image_mime(source.path())?
            };
            let image = if mime == "image/svg+xml" {
                self.image(mime, std::str::from_utf8(&bytes).ok()?).ok()?
            } else {
                self.image(mime, &STANDARD.encode(bytes)).ok()?
            };
            Some((format!("{ATTACHMENT_URI_PREFIX}{}", self.images), image))
        })();
        self.files
            .insert(source, image.as_ref().map(|(uri, _)| uri.clone()));
        image.map(|(uri, part)| (uri, Some(part)))
    }

    fn check(&self, width: u32, height: u32) -> Result<()> {
        ensure!(self.images < MAX_IMAGES, "Too many notebook figures");
        ensure!(
            width > 0 && height > 0 && width <= MAX_EDGE && height <= MAX_EDGE,
            "Notebook figure dimensions exceed the preview limit"
        );
        ensure!(
            u64::from(width) * u64::from(height) <= MAX_PIXELS - self.pixels,
            "Notebook figures exceed the total pixel limit"
        );
        Ok(())
    }

    fn image(&mut self, mime: &str, source: &str) -> Result<Part> {
        ensure!(self.images < MAX_IMAGES, "Too many notebook figures");
        if mime == "image/gif" {
            let bytes = image_bytes(source)?;
            let image = crate::notebook_gif::decode(&bytes, MAX_PIXELS - self.pixels, MAX_EDGE)?;
            self.images += 1;
            self.pixels +=
                u64::from(image.width) * u64::from(image.height) * image.frames.len() as u64;
            return Ok(Part::Animation { image });
        }
        let (png, width, height) = if mime == "image/svg+xml" {
            let document = crate::svg::Document::parse(source.as_bytes())?;
            let (w, h) = document.size();
            let (w, h) = (w.ceil() as u32, h.ceil() as u32);
            self.check(w, h)?;
            (document.render(w, h)?, w, h)
        } else {
            let bytes = image_bytes(source)?;
            let format = match mime {
                "image/png" => ImageFormat::Png,
                "image/jpeg" => ImageFormat::Jpeg,
                "image/webp" => ImageFormat::WebP,
                "image/bmp" => ImageFormat::Bmp,
                _ => anyhow::bail!("Unsupported image type"),
            };
            let (w, h) = ImageReader::with_format(Cursor::new(&bytes), format).into_dimensions()?;
            self.check(w, h)?;
            let mut reader = ImageReader::with_format(Cursor::new(&bytes), format);
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(MAX_EDGE);
            limits.max_image_height = Some(MAX_EDGE);
            limits.max_alloc = Some(MAX_PIXELS * 8);
            reader.limits(limits);
            let image = reader.decode()?;
            let mut png = Cursor::new(Vec::new());
            // Normalize to 8-bit RGBA so native texture allocation is bounded too.
            image::DynamicImage::ImageRgba8(image.to_rgba8())
                .write_to(&mut png, ImageFormat::Png)?;
            (png.into_inner(), w, h)
        };
        self.images += 1;
        self.pixels += u64::from(width) * u64::from(height);
        Ok(Part::Image { png, width, height })
    }
}

fn image_bytes(source: &str) -> Result<Vec<u8>> {
    let compact: String = source
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    STANDARD
        .decode(compact)
        .context("Invalid notebook image base64")
}

fn mime_image(data: &serde_json::Map<String, Value>, budget: &mut Budget) -> Option<Part> {
    IMAGE_MIMES.into_iter().find_map(|mime| {
        data.get(mime)
            .and_then(|value| budget.image(mime, &joined(Some(value))).ok())
    })
}

/// One cell/output owns its URI registry. Markdown and HTML references share
/// decoding, canonical attachment names and the notebook-wide figure budget.
struct EmbeddedImages<'a, 'io> {
    assets: Option<&'a Value>,
    budget: &'a mut Budget<'io>,
    resolved: HashMap<String, Option<String>>,
    images: Vec<Attachment>,
    animations: Vec<AnimatedAttachment>,
    source_limit: usize,
}

fn is_data_image(url: &str) -> bool {
    url.get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
}

impl<'a, 'io> EmbeddedImages<'a, 'io> {
    fn new(assets: Option<&'a Value>, budget: &'a mut Budget<'io>) -> Self {
        Self {
            assets,
            budget,
            resolved: HashMap::new(),
            images: vec![],
            animations: vec![],
            source_limit: RICH_OUTPUT_BYTES,
        }
    }

    fn resolve(&mut self, url: &str) -> Option<String> {
        let url = if url.starts_with("attachment:") {
            url
        } else {
            url.trim()
        };
        let mut attachment = None;
        let key = if let Some(name) = url.strip_prefix("attachment:") {
            let assets = self.assets.and_then(Value::as_object);
            let decoded = percent_encoding::percent_decode_str(name)
                .decode_utf8()
                .ok();
            let name = if assets.is_some_and(|assets| assets.contains_key(name)) {
                name
            } else {
                decoded.as_deref().unwrap_or(name)
            };
            attachment = assets
                .and_then(|assets| assets.get(name))
                .and_then(Value::as_object);
            format!("attachment:{name}")
        } else if is_data_image(url) {
            url.to_owned()
        } else {
            let (uri, image) = self.budget.file_image(url)?;
            return match image {
                Some(image) => self.insert(uri, image),
                None => Some(uri),
            };
        };
        if let Some(uri) = self.resolved.get(&key) {
            return uri.clone();
        }
        let image = if key.starts_with("attachment:") {
            attachment.and_then(|bundle| mime_image(bundle, self.budget))
        } else if url.len() <= self.source_limit {
            html::data_image(url, self.budget).ok()
        } else {
            None
        };
        let uri = image.and_then(|image| {
            let uri = format!("{ATTACHMENT_URI_PREFIX}{}", self.budget.images);
            self.insert(uri, image)
        });
        self.resolved.insert(key, uri.clone());
        uri
    }

    fn insert(&mut self, uri: String, image: Part) -> Option<String> {
        if self.images.iter().any(|image| image.uri == uri)
            || self.animations.iter().any(|image| image.uri == uri)
        {
            return Some(uri);
        }
        match image {
            Part::Image { png, .. } => self.images.push(Attachment {
                uri: uri.clone(),
                png,
            }),
            Part::Animation { image } => self.animations.push(AnimatedAttachment {
                uri: uri.clone(),
                image,
            }),
            _ => return None,
        }
        Some(uri)
    }
}

enum MarkdownResource<'a> {
    Image {
        url: &'a str,
        alt: &'a str,
        title: Option<&'a str>,
    },
    Html(&'a str),
}

fn escape_markdown(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            if c.is_ascii_punctuation() {
                vec!['\\', c]
            } else if matches!(c, '\n' | '\r') {
                vec![' ']
            } else {
                vec![c]
            }
        })
        .collect()
}

/// Replace only parsed image nodes, never lookalike text in code. Definitions
/// and reference images are resolved by the same parser used by the native view.
fn markdown_cell(
    parts: &mut Vec<Part>,
    source: &str,
    attachments: Option<&Value>,
    budget: &mut Budget,
) {
    markdown_cell_with_limit(parts, source, attachments, budget, RICH_OUTPUT_BYTES);
}

fn markdown_cell_with_limit(
    parts: &mut Vec<Part>,
    source: &str,
    attachments: Option<&Value>,
    budget: &mut Budget,
    source_limit: usize,
) {
    if source.trim().is_empty() {
        return;
    }
    let mut options = markdown::ParseOptions::gfm();
    options.constructs.math_flow = true;
    options.constructs.math_text = true;
    let Ok(tree) = markdown::to_mdast(source, &options) else {
        markdown(parts, source.to_owned());
        notice(
            parts,
            "Notebook Markdown could not be parsed; its attachments are not shown.",
        );
        return;
    };
    // Iterative walks keep our own stack bounded on nested Markdown.
    let mut nodes = vec![&tree];
    let mut definitions = HashMap::new();
    while let Some(node) = nodes.pop() {
        if let Node::Definition(def) = node {
            definitions
                .entry(def.identifier.clone())
                .or_insert((def.url.as_str(), def.title.as_deref()));
        }
        if let Some(children) = node.children() {
            nodes.extend(children.iter().rev());
        }
    }
    let mut nodes = vec![&tree];
    let mut references = Vec::new();
    while let Some(node) = nodes.pop() {
        let resource = match node {
            Node::Image(image) => Some(MarkdownResource::Image {
                url: &image.url,
                alt: &image.alt,
                title: image.title.as_deref(),
            }),
            Node::ImageReference(image) => {
                definitions
                    .get(&image.identifier)
                    .map(|(url, title)| MarkdownResource::Image {
                        url,
                        alt: &image.alt,
                        title: *title,
                    })
            }
            Node::Html(html) => Some(MarkdownResource::Html(&html.value)),
            _ => None,
        };
        if let (Some(resource), Some(position)) = (resource, node.position()) {
            references.push((position.start.offset..position.end.offset, resource));
        }
        if let Some(children) = node.children() {
            nodes.extend(children.iter().rev());
        }
    }
    references.sort_by_key(|(range, _)| range.start);
    let mut replacements = Vec::new();
    let mut embedded = EmbeddedImages::new(attachments, budget);
    embedded.source_limit = source_limit;
    let mut missing = false;
    let mut external = false;
    let mut bad_data = false;
    let mut has_html = false;
    let mut missing_html = false;
    let mut limited_html = false;
    let mut html_context = html::MarkdownHtmlContext::default();
    let mut previous_end = 0;
    for (range, resource) in references {
        if html_context.hidden() {
            html_context.feed(&source[previous_end..range.start]);
        }
        previous_end = range.end;
        let hidden = html_context.hidden();
        if let MarkdownResource::Html(value) = &resource {
            has_html = true;
            html_context.feed(value);
        } else if hidden {
            html_context.feed(&source[range.clone()]);
        }
        if hidden {
            continue;
        }
        let replacement = match resource {
            MarkdownResource::Html(source) => {
                has_html = true;
                match html::prepare_fragment(source, &mut embedded) {
                    Ok(fragment) => {
                        missing_html |= fragment.missing_images;
                        if !fragment.changed {
                            continue;
                        }
                        fragment.text
                    }
                    Err(_) => {
                        limited_html = true;
                        escape_markdown(&clipped(source))
                    }
                }
            }
            MarkdownResource::Image { url, alt, title } => match embedded.resolve(url) {
                Some(uri) => {
                    let title = title
                        .map(|title| format!(" \"{}\"", escape_markdown(title)))
                        .unwrap_or_default();
                    format!("![{}]({uri}{title})", escape_markdown(alt))
                }
                None => {
                    if url.starts_with("attachment:") {
                        missing = true;
                    } else if is_data_image(url) {
                        bad_data = true;
                    } else {
                        external = true;
                    }
                    format!("\\[{}\\]", escape_markdown(alt))
                }
            },
        };
        replacements.push((range, replacement));
    }
    let mut text = source.to_owned();
    // Byte offsets are from the untouched source; replace right to left.
    replacements.sort_by_key(|(range, _)| range.start);
    for (range, replacement) in replacements.into_iter().rev() {
        text.replace_range(range, &replacement);
    }
    if embedded.images.is_empty() && embedded.animations.is_empty() {
        markdown(parts, text);
    } else {
        parts.push(Part::MarkdownImages {
            text,
            images: embedded.images,
            animations: embedded.animations,
        });
    }
    if missing {
        notice(parts, "A notebook attachment is missing, invalid, or exceeds the preview limits; its alternative text is shown.");
    }
    if external {
        notice(parts, "A referenced notebook image is unavailable, unsupported, or exceeds the preview limits; its alternative text is shown.");
    }
    if bad_data {
        notice(
            parts,
            "This notebook figure is invalid, unsupported, or exceeds the preview limits.",
        );
    }
    if has_html {
        notice(parts, "Notebook HTML is static: scripts, interactive controls, styles and network images are not supported.");
    }
    if missing_html {
        notice(parts, "A notebook HTML image is external, invalid, or exceeds the preview limits; its alternative text is shown.");
    }
    if limited_html {
        notice(
            parts,
            "Notebook HTML exceeds the preview limits; its source is shown as text.",
        );
    }
}

fn rich_output(parts: &mut Vec<Part>, data: &serde_json::Map<String, Value>, budget: &mut Budget) {
    if let Some(image) = mime_image(data, budget) {
        parts.push(image);
        return;
    }
    if IMAGE_MIMES.iter().any(|mime| data.contains_key(*mime)) {
        notice(
            parts,
            "This notebook figure is invalid, unsupported, or exceeds the preview limits.",
        );
    }
    let plain = clipped(&joined(data.get("text/plain")));
    let html = joined(data.get("text/html"));
    if let Some(prepared) = (!html.trim().is_empty() && html.len() <= RICH_OUTPUT_BYTES)
        .then(|| html::prepare(&html, budget).ok())
        .flatten()
    {
        parts.push(Part::Html {
            text: prepared.text,
            plain: (!plain.is_empty()).then_some(plain),
            images: prepared.images,
            animations: prepared.animations,
        });
        if prepared.missing_images {
            notice(parts, "A notebook HTML image is external, invalid, or exceeds the preview limits; its alternative text is shown.");
        }
        notice(parts, "Notebook HTML is static: scripts, interactive controls, styles and network images are not supported.");
        return;
    }
    let formatted = joined(data.get("text/markdown"));
    if !formatted.trim().is_empty() && formatted.len() <= RICH_OUTPUT_BYTES {
        markdown_cell(parts, &formatted, None, budget);
        return;
    }
    let tex = joined(data.get("text/latex"));
    let tex = tex.trim();
    if !tex.is_empty() && tex.len() <= RICH_OUTPUT_BYTES {
        // Kernel formatters may already surround TeX with display/inline delimiters.
        let tex = tex
            .strip_prefix("$$")
            .and_then(|s| s.strip_suffix("$$"))
            .or_else(|| tex.strip_prefix('$').and_then(|s| s.strip_suffix('$')))
            .or_else(|| tex.strip_prefix("\\[").and_then(|s| s.strip_suffix("\\]")))
            .or_else(|| tex.strip_prefix("\\(").and_then(|s| s.strip_suffix("\\)")))
            .unwrap_or(tex);
        markdown(parts, format!("$$\n{}\n$$", tex.trim()));
        return;
    }
    if !plain.is_empty() {
        markdown(parts, fenced(&plain, "text"));
    }
    if data.keys().any(|key| {
        !matches!(
            key.as_str(),
            "text/plain" | "image/png" | "image/jpeg" | "image/gif" | "image/svg+xml"
        )
    }) {
        notice(parts, "This notebook output requires an unsupported renderer or exceeds the preview limits. Only its plain text is shown when available.");
    }
}

/// Prepare already selected/redacted messages for native share exporters.
/// No conversation is reread and user/thinking rows remain literal. All assistant
/// rows share one image/IO budget, including failed and repeated file references.
/// The caller owns filesystem scope; this function never opens files or URLs.
pub fn prepare_share_content<'a>(
    rows: &[wisp_dto::native_conversations::ShareRow],
    loader: &'a mut ImageLoader<'a>,
) -> Result<wisp_dto::native_conversations::PreparedShare> {
    prepare_share_with_budget(
        rows,
        &mut Budget {
            loader: Some(loader),
            ..Budget::default()
        },
    )
}

/// Share with an explicit project/SSH/HTTP resolver. Source text stays frozen
/// and every image, including failures, uses the same per-export budget/cache.
pub fn prepare_share_with_resources<'a>(
    rows: &[wisp_dto::native_conversations::ShareRow],
    loader: &'a mut ShareImageLoader<'a>,
) -> Result<wisp_dto::native_conversations::PreparedShare> {
    prepare_share_with_budget(
        rows,
        &mut Budget {
            share_loader: Some(loader),
            ..Budget::default()
        },
    )
}

fn prepare_share_with_budget(
    rows: &[wisp_dto::native_conversations::ShareRow],
    budget: &mut Budget,
) -> Result<wisp_dto::native_conversations::PreparedShare> {
    use wisp_dto::native_conversations::PreparedShare;
    ensure!(
        !rows.is_empty(),
        "This conversation has nothing to share yet."
    );
    ensure!(
        rows.iter()
            .all(|row| matches!(row.role.as_str(), "user" | "assistant" | "reasoning")),
        "Only conversation messages can be shared"
    );
    let bytes = rows
        .iter()
        .fold(0usize, |total, row| total.saturating_add(row.text.len()));
    ensure!(
        bytes as u64 <= MAX_SOURCE_BYTES,
        "Shared content exceeds the 32 MiB source limit"
    );
    let mut result = PreparedShare {
        rows: Vec::with_capacity(rows.len()),
        images: vec![],
        animations: vec![],
        notices: vec![],
    };
    for row in rows {
        if row.role != "assistant" {
            result.rows.push(row.clone());
            continue;
        }
        let mut parts = Vec::new();
        markdown_cell_with_limit(
            &mut parts,
            &row.text,
            None,
            budget,
            MAX_SOURCE_BYTES as usize,
        );
        let mut text = String::new();
        for part in parts {
            match part {
                Part::Markdown { text: content } => text.push_str(&content),
                Part::MarkdownImages {
                    text: content,
                    images,
                    animations,
                } => {
                    text.push_str(&content);
                    result.images.extend(images);
                    result.animations.extend(animations);
                }
                Part::Notice { text } => {
                    let text = if budget.share_loader.is_some() {
                        text.replace("styles and network images", "and styles")
                    } else {
                        text
                    };
                    let text = text
                        .replace("Notebook", "Shared content")
                        .replace("notebook", "shared content");
                    if !result.notices.contains(&text) {
                        result.notices.push(text);
                    }
                }
                _ => anyhow::bail!("Unexpected shared Markdown output"),
            }
        }
        result.rows.push(wisp_dto::native_conversations::ShareRow {
            role: row.role.clone(),
            text,
        });
    }
    Ok(result)
}

/// Read a standalone HTML document through the same inert, bounded preview
/// pipeline as notebook HTML outputs. Never resolve filesystem or network URLs.
pub fn read_html_document(text: &str, truncated: bool) -> Result<Vec<Part>> {
    read_html_with_budget(text, truncated, &mut Budget::default())
}

/// Read standalone HTML using a host-owned, bounded image resolver. Only visible
/// image references are resolved; scripts, styles and base URLs stay inert.
/// Files and HTTP responses share the document's decode budget and cache.
pub fn read_html_document_with_resources<'a>(
    text: &str,
    truncated: bool,
    loader: &'a mut HtmlImageLoader<'a>,
) -> Result<Vec<Part>> {
    read_html_with_budget(
        text,
        truncated,
        &mut Budget {
            html_loader: Some(loader),
            ..Budget::default()
        },
    )
}

/// Read with an explicitly scoped image loader. Old callers remain IO-free.
pub fn read_document<'a>(
    format: DocumentFormat,
    text: &str,
    truncated: bool,
    loader: &'a mut ImageLoader<'a>,
) -> Result<Vec<Part>> {
    let mut budget = Budget {
        loader: Some(loader),
        ..Default::default()
    };
    match format {
        DocumentFormat::Html => read_html_with_budget(text, truncated, &mut budget),
        DocumentFormat::Notebook => read_with_budget(text, truncated, &mut budget),
    }
}

fn read_html_with_budget(text: &str, truncated: bool, budget: &mut Budget) -> Result<Vec<Part>> {
    ensure!(
        !truncated && text.len() as u64 <= wisp_dto::native_files::HTML_PREVIEW_MAX_BYTES,
        "HTML page exceeds the 32 MiB preview limit; open a smaller page."
    );
    let prepared = html::prepare_document(text, budget).map_err(|_| {
        anyhow::anyhow!("HTML page exceeds the native preview limits; view its source instead.")
    })?;
    ensure!(
        prepared.text.len() <= RICH_OUTPUT_BYTES,
        "HTML page exceeds the native preview limits; view its source instead."
    );
    let mut parts = vec![Part::Html {
        text: prepared.text,
        plain: None,
        images: prepared.images,
        animations: prepared.animations,
    }];
    if prepared.missing_images {
        notice(&mut parts,"A page image is external, invalid, or exceeds the preview limits; its alternative text is shown.");
    }
    Ok(parts)
}

pub fn read(text: &str, truncated: bool) -> Result<Vec<Part>> {
    read_with_budget(text, truncated, &mut Budget::default())
}

fn read_with_budget(text: &str, truncated: bool, budget: &mut Budget) -> Result<Vec<Part>> {
    ensure!(
        !truncated && text.len() as u64 <= MAX_SOURCE_BYTES,
        "Notebook exceeds the 32 MiB preview limit; open a smaller notebook."
    );
    let book: Value = serde_json::from_str(text).context("Invalid notebook JSON")?;
    let cells = book
        .get("cells")
        .and_then(Value::as_array)
        .context("Notebook has no cells array")?;
    let language = book
        .pointer("/metadata/kernelspec/language")
        .or_else(|| book.pointer("/metadata/language_info/name"))
        .and_then(Value::as_str)
        .unwrap_or("python");
    // Metadata cannot break the opening code fence.
    let language: String = language
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+'))
        .take(64)
        .collect();
    let mut parts = Vec::new();
    'cells: for cell in cells {
        if parts.len() >= MAX_PARTS {
            notice(
                &mut parts,
                "Remaining notebook cells and outputs exceed the preview limit.",
            );
            break;
        }
        let source = joined(cell.get("source"));
        match cell.get("cell_type").and_then(Value::as_str) {
            Some("markdown") => markdown_cell(
                &mut parts,
                source.trim_end(),
                cell.get("attachments"),
                budget,
            ),
            Some("code") => {
                let run = cell
                    .get("execution_count")
                    .and_then(Value::as_u64)
                    .map(|count| count.to_string())
                    .unwrap_or_else(|| " ".into());
                markdown(
                    &mut parts,
                    format!("`[{run}]`\n\n{}", fenced(source.trim_end(), &language)),
                );
                for output in cell
                    .get("outputs")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if parts.len() >= MAX_PARTS {
                        notice(
                            &mut parts,
                            "Remaining notebook cells and outputs exceed the preview limit.",
                        );
                        break 'cells;
                    }
                    match output.get("output_type").and_then(Value::as_str) {
                        Some("stream") => {
                            let text = clipped(&joined(output.get("text")));
                            if !text.is_empty() {
                                markdown(&mut parts, fenced(&text, "text"));
                            }
                        }
                        Some("error") => markdown(
                            &mut parts,
                            fenced(
                                &clipped(&format!(
                                    "{}: {}",
                                    joined(output.get("ename")),
                                    joined(output.get("evalue"))
                                )),
                                "text",
                            ),
                        ),
                        _ => {
                            let Some(data) = output.get("data").and_then(Value::as_object) else {
                                continue;
                            };
                            rich_output(&mut parts, data, budget);
                        }
                    }
                }
            }
            Some(_) if !source.trim().is_empty() => {
                markdown(&mut parts, fenced(source.trim_end(), "text"))
            }
            _ => {}
        }
    }
    // A single rich output may add a notice and a fallback together.
    if parts.len() > MAX_PARTS {
        parts.truncate(MAX_PARTS);
        notice(
            &mut parts,
            "Remaining notebook cells and outputs exceed the preview limit.",
        );
    }
    if parts.is_empty() {
        notice(&mut parts, "This notebook has no cells.");
    }
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn notebook_relative_image_paths_decode_once_and_reject_other_resource_schemes() {
        assert_eq!(
            relative_image_path("./fig/../%E5%9B%BE%201.PNG?v=1#detail"),
            Some("图 1.PNG".into())
        );
        assert_eq!(
            relative_image_path("../fig/a%23b%3Fc.png"),
            Some("../fig/a#b?c.png".into())
        );
        assert_eq!(
            relative_image_path("%252e%252e/a.png"),
            Some("%2e%2e/a.png".into())
        );
        for path in [
            "https://a/a.png",
            "//host/a.png",
            "/a.png",
            "file:///a.png",
            "C:/a.png",
            "C%3a/a.png",
            "a%5cb.png",
            "a%00.png",
            "~/.x.png",
            ".git/a.png",
            "x/../.WISP/a.png",
            "../a.txt",
            "%ff.png",
            "wisp-notebook-attachment:1",
            "",
        ] {
            assert_eq!(relative_image_path(path), None, "{path}");
        }
    }

    #[test]
    fn notebook_file_images_share_one_decode_and_one_payload_across_cells_and_html() {
        let source = json!({"cells":[
            {"cell_type":"markdown","source":"![one](./图.png) <img src='图.png?v=1'>"},
            {"cell_type":"markdown","source":"![two](图.png)"},
            {"cell_type":"code","source":"pass","outputs":[output(json!({"text/html":"<table><tr><td><img src='图.png#x'></td></tr></table>"}))]}
        ]}).to_string();
        let bytes = STANDARD.decode(image_data(ImageFormat::Png)).unwrap();
        let mut calls = Vec::new();
        let mut loader = |path: &str, _: u64| {
            calls.push(path.to_owned());
            Ok(bytes.clone())
        };
        let parts = read_document(DocumentFormat::Notebook, &source, false, &mut loader).unwrap();
        assert_eq!(calls, ["图.png"]);
        let mut payloads = 0;
        let mut mentions = 0;
        for part in parts {
            match part {
                Part::MarkdownImages { text, images, .. } | Part::Html { text, images, .. } => {
                    payloads += images.len();
                    mentions += text.matches(ATTACHMENT_URI_PREFIX).count();
                }
                Part::Markdown { text } => mentions += text.matches(ATTACHMENT_URI_PREFIX).count(),
                _ => {}
            }
        }
        assert_eq!((payloads, mentions), (1, 4));
    }

    #[test]
    fn html_http_images_only_resolve_visible_references_and_cache_successes_and_failures() {
        let png = STANDARD.decode(image_data(ImageFormat::Png)).unwrap();
        let source = r#"
            <base href="https://hidden.invalid/"><style>body{background:url(https://hidden.invalid/css)}</style>
            <script>"<img src='https://hidden.invalid/script'>"</script>
            <template><img src='https://hidden.invalid/template'></template>
            <!-- <img src='https://hidden.invalid/comment'> -->
            <img src="https://images.invalid/download?sig=a%2Fb+%3D&amp;x=1#first">
            <img src="https://images.invalid/download?sig=a%2Fb+%3D&amp;x=1#second">
            <img src="./图.png"><img src="图.png?v=2">
            <img src="https://images.invalid/login.png" alt="login">
            <img src="https://images.invalid/login.png#again" alt="login again">
            <img src="file://other/private.png" alt="authority"><img src="//host/private.png" alt="UNC">
            <img src="ssh://other/plot.png" alt="other host"><img src="//images.invalid/a.png" alt="schemeless">
            <img src="https://user:secret@images.invalid/private" alt="credentials">
            <img src=".wisp/private.png" alt="metadata">
        "#;
        let mut calls = Vec::new();
        let parts = read_html_document_with_resources(source, false, &mut |source, _| {
            calls.push(source.clone());
            Ok(match source {
                HtmlImageSource::Http(url) if url.ends_with("login.png") => {
                    b"<html>login</html>".to_vec()
                }
                _ => png.clone(),
            })
        })
        .unwrap();
        assert_eq!(
            calls,
            [
                HtmlImageSource::Http("https://images.invalid/download?sig=a%2Fb+%3D&x=1".into()),
                HtmlImageSource::Relative("图.png".into()),
                HtmlImageSource::Http("https://images.invalid/login.png".into()),
            ]
        );
        let Part::Html { text, images, .. } = &parts[0] else {
            panic!()
        };
        assert_eq!(images.len(), 2);
        for image in images {
            assert_eq!(text.matches(&image.uri).count(), 2);
        }
        assert!(!text.contains("https://") && !text.contains("secret"));
        for alt in [
            "login",
            "login again",
            "authority",
            "UNC",
            "other host",
            "schemeless",
            "credentials",
            "metadata",
        ] {
            assert!(text.contains(alt), "{alt}");
        }
        assert!(parts.iter().any(|part| matches!(part, Part::Notice { .. })));
    }

    #[test]
    fn html_http_images_sniff_payloads_and_keep_animated_frames() {
        for format in [
            ImageFormat::Png,
            ImageFormat::Jpeg,
            ImageFormat::WebP,
            ImageFormat::Bmp,
        ] {
            let bytes = STANDARD.decode(image_data(format)).unwrap();
            let parts = read_html_document_with_resources(
                "<img src='http://images.invalid/download'>",
                false,
                &mut |_, _| Ok(bytes.clone()),
            )
            .unwrap();
            assert!(
                matches!(&parts[0], Part::Html {images,..} if images.len() == 1),
                "{format:?}"
            );
        }
        let gif =
            crate::notebook_gif::tests::fixture(2, Some(image::codecs::gif::Repeat::Finite(2)));
        let parts = read_html_document_with_resources("<img src='https://images.invalid/gif'><img src='https://images.invalid/svg'>", false, &mut |source, _| {
            Ok(if matches!(source, HtmlImageSource::Http(url) if url.ends_with("gif")) { gif.clone() }
               else { br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="3"><rect width="4" height="3" fill="red"/></svg>"#.to_vec() })
        }).unwrap();
        assert!(
            matches!(&parts[0], Part::Html {images,animations,..} if images.len() == 1 && animations.len() == 1 && animations[0].image.frames.len() == 2)
        );
    }

    #[test]
    fn html_http_images_share_file_limits_and_do_not_expand_older_apis() {
        let png = STANDARD.decode(image_data(ImageFormat::Png)).unwrap();
        let source: String = (0..MAX_IMAGES + 2)
            .map(|i| match i % 3 {
                0 => format!("<img src='https://images.invalid/{i}'>"),
                1 => format!("<img src='{i}.png'>"),
                _ => format!("<img src='/project/{i}.png'>"),
            })
            .collect();
        let mut caps = Vec::new();
        let parts = read_html_document_with_resources(&source, false, &mut |_, cap| {
            caps.push(cap);
            Ok(png.clone())
        })
        .unwrap();
        assert_eq!(caps.len(), MAX_IMAGES);
        assert!(matches!(&parts[0], Part::Html {images,..} if images.len() == MAX_IMAGES));
        for (i, cap) in caps.into_iter().enumerate() {
            assert_eq!(cap, MAX_SOURCE_BYTES - (i * png.len()) as u64);
        }
        let source = "<img src='https://images.invalid/never'>";
        assert!(
            read_html_document_with_resources(source, true, &mut |_, _| panic!(
                "truncated document IO"
            ))
            .is_err()
        );
        read_document(DocumentFormat::Html, source, false, &mut |_, _| {
            panic!("relative-only API gained HTTP")
        })
        .unwrap();
        let book = json!({"cells":[
            {"cell_type":"markdown","source":"![plot](https://images.invalid/never)"},
            {"cell_type":"code","outputs":[output(json!({"text/html":source}))]}
        ]})
        .to_string();
        read_document(DocumentFormat::Notebook, &book, false, &mut |_, _| {
            panic!("notebook gained HTTP")
        })
        .unwrap();
    }

    #[test]
    fn html_absolute_images_normalize_file_urls_once_and_keep_host_references_out() {
        let png = STANDARD.decode(image_data(ImageFormat::Png)).unwrap();
        for (first, second, path) in [
            (
                "/project/图%201.png",
                "file:///project/图%201.png?v=1#view",
                "/project/图 1.png",
            ),
            (
                "C:/project/图%201.png",
                "file:///C:/project/图%201.png",
                "C:/project/图 1.png",
            ),
            (
                "file:///project/%252e%252e.png",
                "/project/%252e%252e.png",
                "/project/%2e%2e.png",
            ),
        ] {
            let source = format!("<img src='{first}'><img src='{second}'><img src='ssh://other/project/plot.png' alt='other host'><img src='file://other/project/plot.png' alt='authority'>");
            let mut calls = Vec::new();
            let parts = read_html_document_with_resources(&source, false, &mut |source, _| {
                calls.push(source.clone());
                Ok(png.clone())
            })
            .unwrap();
            assert_eq!(calls, [HtmlImageSource::Absolute(path.into())]);
            let Part::Html { text, images, .. } = &parts[0] else {
                panic!()
            };
            assert_eq!(images.len(), 1);
            assert_eq!(text.matches(&images[0].uri).count(), 2);
            assert!(text.contains("other host") && text.contains("authority"));
        }
    }

    #[test]
    fn html_absolute_images_refuse_device_stream_metadata_paths_and_keep_notebooks_scoped() {
        let paths = [
            "//server/share/a.png",
            r"\\server\share\a.png",
            r"\\?\C:\a.png",
            "C:/plot.png:secret.png",
            "file:///C:/plot.png:secret.png",
            "/project/.wisp/private.png",
            "file:///project/%2egit/private.png",
            "/../outside.png",
            "file://user@other/project/a.png",
        ];
        let source: String = paths
            .iter()
            .map(|path| format!("<img src='{path}' alt='refused'>"))
            .collect();
        let parts = read_html_document_with_resources(&source, false, &mut |_, _| {
            panic!("refused path reached loader")
        })
        .unwrap();
        assert!(matches!(&parts[0], Part::Html {images, ..} if images.is_empty()));
        let source = "<img src='file:///project/a.png' alt='absolute'>";
        let book = json!({"cells":[
            {"cell_type":"markdown","source":"![absolute](/project/a.png)"},
            {"cell_type":"code","outputs":[output(json!({"text/html":source}))]}
        ]})
        .to_string();
        for (format, source) in [
            (DocumentFormat::Html, source),
            (DocumentFormat::Notebook, book.as_str()),
        ] {
            read_document(format, source, false, &mut |_, _| {
                panic!("relative-only caller gained absolute file access")
            })
            .unwrap();
        }
    }

    #[test]
    fn notebook_file_images_preserve_formats_and_do_not_read_hidden_or_network_sources() {
        let formats = [
            ("a.png", ImageFormat::Png),
            ("a.jpg", ImageFormat::Jpeg),
            ("a.webp", ImageFormat::WebP),
            ("a.bmp", ImageFormat::Bmp),
        ];
        let mut files: HashMap<String, Vec<u8>> = formats
            .into_iter()
            .map(|(name, format)| (name.into(), STANDARD.decode(image_data(format)).unwrap()))
            .collect();
        files.insert("a.svg".into(), b"<svg xmlns='http://www.w3.org/2000/svg' width='2' height='2'><rect width='2' height='2'/></svg>".to_vec());
        files.insert(
            "a.gif".into(),
            crate::notebook_gif::tests::fixture(2, Some(image::codecs::gif::Repeat::Finite(2))),
        );
        let source = "<script>let x=\"<img src='secret.png'>\"</script><template><img src='hidden.png'></template><!-- <img src='comment.png'> --><img src='a.png'><img src='a.jpg'><img src='a.webp'><img src='a.bmp'><img src='a.svg'><img src='a.gif'><img src='https://invalid/a.png' alt='network'><img src='file:///secret.png' alt='file'>";
        let mut calls = Vec::new();
        let mut loader = |path: &str, _: u64| {
            calls.push(path.to_owned());
            Ok(files.get(path).expect("unexpected IO").clone())
        };
        let parts = read_document(DocumentFormat::Html, source, false, &mut loader).unwrap();
        assert_eq!(
            calls,
            ["a.png", "a.jpg", "a.webp", "a.bmp", "a.svg", "a.gif"]
        );
        let Part::Html {
            images,
            animations,
            text,
            ..
        } = &parts[0]
        else {
            panic!()
        };
        assert_eq!((images.len(), animations.len()), (5, 1));
        assert_eq!(animations[0].image.total_plays, Some(3));
        assert!(text.contains("[network]") && text.contains("[file]"));
        assert!(parts.iter().any(|part| matches!(part, Part::Notice { .. })));
    }

    #[test]
    fn notebook_relative_images_share_limits_and_failed_references_are_not_retried() {
        let source = (0..80)
            .map(|i| format!("<img src='{i}.png'><img src='{i}.png'>"))
            .collect::<String>();
        let mut calls = 0;
        let mut loader = |_: &str, _: u64| {
            calls += 1;
            anyhow::bail!("missing")
        };
        let parts = read_document(DocumentFormat::Html, &source, false, &mut loader).unwrap();
        assert_eq!(calls, 64);
        assert!(matches!(&parts[0], Part::Html {images, ..} if images.is_empty()));
        // A full byte budget spent on a corrupt file cannot be spent again.
        let mut calls = 0;
        let mut loader = |_: &str, cap: u64| {
            calls += 1;
            Ok(vec![0; cap as usize])
        };
        let _ = read_document(
            DocumentFormat::Html,
            "<img src='bad.png'><img src='next.png'>",
            false,
            &mut loader,
        )
        .unwrap();
        assert_eq!(calls, 1);
        let mut calls = 0;
        let bytes = STANDARD.decode(image_data(ImageFormat::Png)).unwrap();
        let mut loader = |_: &str, _: u64| {
            calls += 1;
            Ok(bytes.clone())
        };
        let parts = read_document(DocumentFormat::Html, &source, false, &mut loader).unwrap();
        assert_eq!(calls, 64);
        assert!(matches!(&parts[0], Part::Html {images, ..} if images.len()==64));
    }

    #[test]
    fn notebook_relative_images_are_not_requested_for_rejected_documents_or_code() {
        let mut never = |_: &str, _: u64| -> Result<Vec<u8>> { panic!("unexpected resource read") };
        assert!(
            read_document(DocumentFormat::Html, "<img src='a.png'>", true, &mut never).is_err()
        );
        assert!(read_document(
            DocumentFormat::Html,
            &format!("{}<img src='a.png'>", "<div>".repeat(150)),
            false,
            &mut never
        )
        .is_err());
        assert!(read_document(DocumentFormat::Notebook, "not json", false, &mut never).is_err());
        let source = json!({"cells":[{"cell_type":"markdown","source":"`![x](a.png)`\n\n```html\n<img src='b.png'>\n```\n\n<script>\n<img src='c.png'>\n</script>"}]}).to_string();
        read_document(DocumentFormat::Notebook, &source, false, &mut never).unwrap();
        // Legacy callers still do not resolve file resources at all.
        let parts = read_html_document("<img src='a.png' alt='unavailable'>", false).unwrap();
        assert!(
            matches!(&parts[0], Part::Html {images, text, ..} if images.is_empty() && text.contains("[unavailable]"))
        );
    }

    fn image_data(format: ImageFormat) -> String {
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            3,
            2,
            image::Rgb([200, 30, 10]),
        ));
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, format).unwrap();
        STANDARD.encode(bytes.into_inner())
    }

    fn output(data: Value) -> Value {
        json!({"output_type": "display_data", "data": data})
    }
    fn book(outputs: Vec<Value>) -> String {
        json!({"cells": [{"cell_type":"code", "execution_count":3, "source":"plot()", "outputs":outputs}]}).to_string()
    }
    fn words(parts: &[Part]) -> String {
        parts
            .iter()
            .filter_map(|p| match p {
                Part::Markdown { text }
                | Part::MarkdownImages { text, .. }
                | Part::Html { text, .. }
                | Part::Notice { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn notebook_cells_and_outputs_keep_their_order_and_safe_fences() {
        let source = json!({"metadata":{"language_info":{"name":"python\n```"}}, "cells":[
            {"cell_type":"markdown","source":["# QC\n","Results"]},
            {"cell_type":"code", "execution_count":3, "source":"print('```')", "outputs":[
                {"output_type":"stream","text":["one\n","two"]},
                output(json!({"image/png":image_data(ImageFormat::Png),"text/plain":"<Figure>"})),
                {"output_type":"error","ename":"KeyError","evalue":"depth"}
            ]},
            {"cell_type":"raw","source":"raw notes"}
        ]})
        .to_string();
        let parts = read(&source, false).unwrap();
        assert_eq!(parts.len(), 6);
        assert_eq!(
            parts[0],
            Part::Markdown {
                text: "# QC\nResults".into()
            }
        );
        assert_eq!(
            parts[1],
            Part::Markdown {
                text: "`[3]`\n\n````python\nprint('```')\n````".into()
            }
        );
        assert!(matches!(&parts[2],Part::Markdown { text } if text.contains("one\ntwo")));
        assert!(matches!(parts[3], Part::Image { .. }));
        assert!(matches!(&parts[4],Part::Markdown { text } if text.contains("KeyError: depth")));
        assert!(!words(&parts).contains("<Figure>"));
    }

    #[test]
    fn notebook_png_jpeg_and_svg_become_bounded_native_png_pixels() {
        let png = image_data(ImageFormat::Png);
        let split = png.len() / 2;
        let parts=read(&book(vec![
            output(json!({"image/png":[format!("{}\n",&png[..split]),&png[split..]]})),
            output(json!({"image/jpeg":image_data(ImageFormat::Jpeg)})),
            output(json!({"image/svg+xml":["<svg xmlns='http://www.w3.org/2000/svg' width='3' height='2'>", "<rect width='3' height='2' fill='red'/></svg>"]})),
        ]),false).unwrap();
        for part in &parts[1..] {
            let Part::Image { png, width, height } = part else {
                panic!("{part:?}")
            };
            assert_eq!((*width, *height), (3, 2));
            let image = image::load_from_memory_with_format(png, ImageFormat::Png)
                .unwrap()
                .to_rgba8();
            assert_eq!(image.dimensions(), (3, 2));
            assert!(image.get_pixel(0, 0)[0] > 150);
            assert_eq!(image.get_pixel(0, 0)[3], 255);
        }
        assert_eq!(parts.len(), 4);
    }

    #[test]
    fn notebook_mime_alternatives_are_used_once_and_bad_figures_keep_plain_text() {
        let parts=read(&book(vec![
            output(json!({"image/png":image_data(ImageFormat::Png),"image/jpeg":image_data(ImageFormat::Jpeg),"text/plain":"duplicate"})),
            output(json!({"image/png":"bad", "image/jpeg":image_data(ImageFormat::Jpeg)})),
            output(json!({"image/png":"bad", "text/plain":["figure ","description"]})),
        ]),false).unwrap();
        assert_eq!(
            parts
                .iter()
                .filter(|p| matches!(p, Part::Image { .. }))
                .count(),
            2
        );
        assert_eq!(
            parts
                .iter()
                .filter(|p| matches!(p, Part::Notice { .. }))
                .count(),
            1
        );
        assert!(words(&parts).contains("figure description"));
        assert!(!words(&parts).contains("duplicate"));
    }

    #[test]
    fn notebook_static_html_keeps_plain_text_and_widgets_remain_explicit_gaps() {
        let parts = read(
            &book(vec![
                output(
                    json!({"text/html":"<script>execute()</script>","text/plain":"table fallback"}),
                ),
                output(json!({"application/vnd.jupyter.widget-view+json":{"model_id":"x"}})),
            ]),
            false,
        )
        .unwrap();
        assert_eq!(
            parts
                .iter()
                .filter(|p| matches!(p, Part::Notice { .. }))
                .count(),
            2
        );
        assert!(
            matches!(&parts[1], Part::Html { plain: Some(text), .. } if text == "table fallback")
        );
        assert!(words(&parts).contains("HTML is static"));
        let attached=read(&json!({"cells":[{"cell_type":"markdown","source":"![plot](attachment:p.png)","attachments":{"p.png":{"image/png":"x"}}}]}).to_string(),false).unwrap();
        assert!(words(&attached).contains("attachment is missing, invalid"));
    }

    #[test]
    fn notebook_external_svg_references_are_never_loaded() {
        let parts=read(&book(vec![output(json!({"image/svg+xml":"<svg xmlns='http://www.w3.org/2000/svg' width='3' height='2'><image href='file:///missing.png' width='3' height='2'/></svg>","text/plain":"external picture"}))]),false).unwrap();
        assert!(!parts.iter().any(|p| matches!(p, Part::Image { .. })));
        assert!(words(&parts).contains("external picture"));
        assert!(parts.iter().any(|p| matches!(p, Part::Notice { .. })));
    }

    #[test]
    fn notebook_limits_cover_total_pixels_dimensions_count_and_text() {
        let mut budget = Budget {
            images: 0,
            pixels: MAX_PIXELS - 5,
            ..Default::default()
        };
        assert!(budget
            .image("image/png", &image_data(ImageFormat::Png))
            .is_err());
        assert_eq!(budget.pixels, MAX_PIXELS - 5);
        assert!(budget.check(MAX_EDGE + 1, 1).is_err());
        assert!(budget.check(0, 1).is_err());
        let source=book((0..MAX_IMAGES+1).map(|_|output(json!({"image/png":image_data(ImageFormat::Png),"text/plain":"limit fallback"}))).collect());
        let parts = read(&source, false).unwrap();
        assert_eq!(
            parts
                .iter()
                .filter(|p| matches!(p, Part::Image { .. }))
                .count(),
            MAX_IMAGES
        );
        assert!(words(&parts).contains("limit fallback"));
        let log = read(
            &book(vec![
                json!({"output_type":"stream","text":"字".repeat(OUTPUT_CHARS+1)}),
            ]),
            false,
        )
        .unwrap();
        assert_eq!(words(&log).matches('字').count(), OUTPUT_CHARS);
        assert!(words(&log).contains('…'));
        let many = json!({"cells":vec![json!({"cell_type":"markdown","source":"x"});MAX_PARTS+1]})
            .to_string();
        let parts = read(&many, false).unwrap();
        assert_eq!(parts.len(), MAX_PARTS + 1);
        assert!(matches!(parts.last(),Some(Part::Notice {text}) if text.contains("exceed")));
    }

    #[test]
    fn notebook_multiple_parts_at_the_boundary_still_obey_the_cap() {
        let mut cells = vec![json!({"cell_type":"markdown","source":"x"}); MAX_PARTS - 2];
        cells.push(json!({"cell_type":"code","source":"plot()","outputs":[output(json!({"image/png":"bad","text/plain":"fallback","text/html":"<p>fallback</p>"}))]}));
        let parts = read(&json!({"cells": cells}).to_string(), false).unwrap();
        assert_eq!(parts.len(), MAX_PARTS + 1);
        assert!(matches!(parts.last(), Some(Part::Notice { text }) if text.contains("Remaining")));
    }

    #[test]
    fn notebook_preview_dto_preserves_native_pixels_and_notices() {
        let parts = read(
            &book(vec![
                output(json!({"image/png": image_data(ImageFormat::Png)})),
                output(json!({"text/html":"<p>unsupported</p>"})),
            ]),
            false,
        )
        .unwrap();
        let wire = serde_json::to_value(&parts).unwrap();
        let restored: Vec<Part> = serde_json::from_value(wire).unwrap();
        assert_eq!(parts, restored);
    }

    fn cell(source: &str, attachments: Value) -> Value {
        json!({"cell_type":"markdown", "source":source, "attachments":attachments})
    }
    fn cells(cells: Vec<Value>) -> Vec<Part> {
        read(&json!({"cells":cells}).to_string(), false).unwrap()
    }

    #[test]
    fn notebook_attachments_stay_inline_and_reference_images_share_one_decode() {
        let source="# 数据\n\nBefore ![first](attachment:fig%20one.png) after.\n\n- ![second][plot]\n\n[PLOT]: attachment:fig%20one.png\n\n$x^2$";
        let parts = cells(vec![cell(
            source,
            json!({"fig one.png":{"image/png":image_data(ImageFormat::Png)}}),
        )]);
        let Part::MarkdownImages { text, images, .. } = &parts[0] else {
            panic!("{parts:?}")
        };
        assert_eq!(parts.len(), 1);
        assert_eq!(images.len(), 1);
        assert!(text.starts_with("# 数据\n\nBefore ![first](wisp-notebook-attachment:1) after."));
        assert!(text.contains("- ![second](wisp-notebook-attachment:1)"));
        assert!(text.ends_with("$x^2$"));
        assert_eq!(images[0].uri, "wisp-notebook-attachment:1");
        assert_eq!(image::load_from_memory(&images[0].png).unwrap().width(), 3);
        assert_eq!(
            serde_json::from_value::<Vec<Part>>(serde_json::to_value(&parts).unwrap()).unwrap(),
            parts
        );
    }

    #[test]
    fn notebook_attachment_titles_and_surrounding_links_survive_rewriting() {
        let source = r#"[![inline](attachment:p.png "Plate A")](https://example.invalid/paper)

![reference][id]

[ID]: attachment:p.png "Plate B"
"#;
        let parts = cells(vec![cell(
            source,
            json!({"p.png":{"image/png":image_data(ImageFormat::Png)}}),
        )]);
        let Part::MarkdownImages { text, images, .. } = &parts[0] else {
            panic!()
        };
        assert_eq!(images.len(), 1);
        assert!(text.contains(
            r#"[![inline](wisp-notebook-attachment:1 "Plate A")](https://example.invalid/paper)"#
        ));
        assert!(text.contains(r#"![reference](wisp-notebook-attachment:1 "Plate B")"#));
    }

    #[test]
    fn notebook_attachment_lookalikes_in_code_and_unused_assets_do_not_decode() {
        let source =
            "`![inline](attachment:unused.png)`\n\n```md\n![fenced](attachment:unused.png)\n```";
        let parts = cells(vec![cell(
            source,
            json!({"unused.png":{"image/png":"broken"}}),
        )]);
        assert_eq!(
            parts,
            vec![Part::Markdown {
                text: source.into()
            }]
        );
        let escaped = r"\![escaped](attachment:unused.png)";
        assert_eq!(
            cells(vec![cell(escaped, json!({}))]),
            vec![Part::Markdown {
                text: escaped.into()
            }]
        );
    }

    #[test]
    fn notebook_attachment_names_are_cell_local_and_uri_names_are_unique() {
        let parts = cells(vec![
            cell(
                "![A](attachment:plot.png)",
                json!({"plot.png":{"image/png":image_data(ImageFormat::Png)}}),
            ),
            cell("![missing](attachment:plot.png)", json!({})),
            cell(
                "![C](attachment:plot.png)",
                json!({"plot.png":{"image/svg+xml":"<svg xmlns='http://www.w3.org/2000/svg' width='1' height='1'><rect width='1' height='1' fill='blue'/></svg>"}}),
            ),
        ]);
        let Part::MarkdownImages { images: a, .. } = &parts[0] else {
            panic!()
        };
        let Part::MarkdownImages { images: c, .. } = &parts[3] else {
            panic!("{parts:?}")
        };
        assert_ne!(a[0].uri, c[0].uri);
        assert_ne!(a[0].png, c[0].png);
        assert!(
            matches!(&parts[1],Part::Markdown {text} if text.contains("missing") && !text.contains(ATTACHMENT_URI_PREFIX))
        );
        assert!(matches!(&parts[2],Part::Notice {text} if text.contains("attachment is missing")));
    }

    #[test]
    fn notebook_missing_external_and_unsupported_attachments_keep_alt_text() {
        let parts=cells(vec![cell("![missing](attachment:lost.png) ![file](file:///secret.png) ![web](https://example.invalid/a.png) ![movie](attachment:movie)",json!({"movie":{"video/mp4":"bytes"}}))]);
        assert!(
            matches!(&parts[0],Part::Markdown {text} if !text.contains("file:") && !text.contains("https:") && text.contains("missing") && text.contains("movie"))
        );
        assert_eq!(
            parts
                .iter()
                .filter(|p| matches!(p, Part::Notice { .. }))
                .count(),
            2
        );
        assert!(!parts
            .iter()
            .any(|p| matches!(p, Part::MarkdownImages { .. })));
    }

    #[test]
    fn notebook_attachments_use_alternative_mimes_and_exact_then_decoded_names() {
        let parts=cells(vec![cell("![exact](attachment:x%20y) ![decoded](attachment:z%20q) ![unicode](attachment:%E5%9B%BE.png)",json!({
            "x%20y":{"image/png":"bad","image/jpeg":image_data(ImageFormat::Jpeg)},
            "x y":{"image/png":"must not choose this"},
            "z q":{"image/png":image_data(ImageFormat::Png)},
            "图.png":{"image/png":image_data(ImageFormat::Png)}
        }))]);
        assert!(matches!(&parts[0],Part::MarkdownImages {images,..} if images.len()==3));
        assert_eq!(parts.len(), 1);
    }

    #[test]
    fn notebook_attachments_share_output_budgets_and_repeated_references_cost_once() {
        let repeated = "![figure](attachment:p.png) ".repeat(MAX_IMAGES + 1);
        let mut budget = Budget::default();
        let mut parts = vec![];
        markdown_cell(
            &mut parts,
            &repeated,
            Some(&json!({"p.png":{"image/png":image_data(ImageFormat::Png)}})),
            &mut budget,
        );
        assert_eq!((budget.images, budget.pixels), (1, 6));
        assert!(matches!(&parts[0],Part::MarkdownImages {images,..} if images.len()==1));
        let outputs = (0..MAX_IMAGES)
            .map(|_| output(json!({"image/png":image_data(ImageFormat::Png)})))
            .collect::<Vec<_>>();
        let parts = cells(vec![
            json!({"cell_type":"code","source":"plot()","outputs":outputs}),
            cell(
                "![limit](attachment:p.png)",
                json!({"p.png":{"image/png":image_data(ImageFormat::Png)}}),
            ),
        ]);
        assert_eq!(
            parts
                .iter()
                .filter(|p| matches!(p, Part::Image { .. }))
                .count(),
            MAX_IMAGES
        );
        assert!(!parts
            .iter()
            .any(|p| matches!(p, Part::MarkdownImages { .. })));
        assert!(words(&parts).contains("attachment is missing, invalid"));
        let mut budget = Budget {
            images: 0,
            pixels: MAX_PIXELS - 5,
            ..Default::default()
        };
        let mut parts = vec![];
        markdown_cell(
            &mut parts,
            "![limit](attachment:p.png)",
            Some(&json!({"p.png":{"image/png":image_data(ImageFormat::Png)}})),
            &mut budget,
        );
        assert_eq!(budget.images, 0);
        assert!(parts.iter().any(|p| matches!(p, Part::Notice { .. })));
    }

    #[test]
    fn html_document_preview_reads_large_embedded_figures_and_keeps_native_markup_small() {
        let source=format!("<h1>Report</h1><p><img src='data:image/png;base64,{}{}' alt='plot'></p><table><tr><td>42</td></tr></table>"," ".repeat(RICH_OUTPUT_BYTES+1),image_data(ImageFormat::Png));
        let parts = read_html_document(&source, false).unwrap();
        assert_eq!(parts.len(), 1);
        let Part::Html {
            text,
            images,
            animations,
            plain,
        } = &parts[0]
        else {
            panic!("expected HTML");
        };
        assert_eq!(images.len(), 1);
        assert!(animations.is_empty() && plain.is_none());
        assert!(text.contains("<td>42</td>") && text.contains(&images[0].uri));
        assert!(text.len() < 1000);
        assert!(html::prepare(&source, &mut Budget::default()).is_err());
    }

    #[test]
    fn html_document_preview_keeps_animations_and_external_image_alternatives() {
        let gif = STANDARD.encode(crate::notebook_gif::tests::fixture(2, None));
        let source=format!("<img src='data:image/gif;base64,{gif}'><img src='figure.png' alt='relative'><img src='file:///private.png' alt='file'><img src='https://invalid/image' alt='web'>");
        let parts = read_html_document(&source, false).unwrap();
        let Part::Html {
            text,
            images,
            animations,
            ..
        } = &parts[0]
        else {
            panic!("expected HTML");
        };
        assert!(images.is_empty());
        assert_eq!(animations.len(), 1);
        assert_eq!(animations[0].image.frames.len(), 2);
        assert_eq!(animations[0].image.total_plays, Some(1));
        for alt in ["[relative]", "[file]", "[web]"] {
            assert!(text.contains(alt));
        }
        assert!(words(&parts).contains("A page image is external"));
        assert!(!text.contains("file://") && !text.contains("https://"));
    }

    #[test]
    fn html_document_preview_refuses_truncated_large_or_complex_pages() {
        assert!(read_html_document("<h1>Partial</h1>", true).is_err());
        let too_large = "x".repeat(wisp_dto::native_files::HTML_PREVIEW_MAX_BYTES as usize + 1);
        assert!(read_html_document(&too_large, false)
            .unwrap_err()
            .to_string()
            .contains("32 MiB"));
        for source in [
            "<p>x</p>".repeat(33000),
            "<div>".repeat(150),
            "x".repeat(RICH_OUTPUT_BYTES + 1),
        ] {
            assert!(read_html_document(&source, false)
                .unwrap_err()
                .to_string()
                .contains("view its source"));
        }
    }

    #[test]
    fn notebook_markdown_and_html_share_cell_attachments_and_data_images() {
        let png = image_data(ImageFormat::Png);
        let data = format!("data:image/png;base64,{png}");
        let source = format!("Before ![Markdown](attachment:图.png) <img src='attachment:%E5%9B%BE.png' alt='HTML' width='25%'> after.\n\n<div><img src='{data}' title='embedded'></div>\n\n![Again]({data})");
        let parts = read(
            &json!({"cells":[cell(&source, json!({"图.png":{"image/png":png}}))]}).to_string(),
            false,
        )
        .unwrap();
        let Part::MarkdownImages {
            text,
            images,
            animations,
        } = &parts[0]
        else {
            panic!("missing images");
        };
        assert_eq!(images.len(), 2);
        assert!(animations.is_empty());
        assert_eq!(text.matches(&images[0].uri).count(), 2);
        assert_eq!(text.matches(&images[1].uri).count(), 2);
        assert!(text.contains("Before ![Markdown]") && text.contains("after."));
        assert!(text.contains("width=\"25%\""));
        assert!(!text.contains("<html>") && !text.contains("<body>"));
    }

    #[test]
    fn notebook_markdown_html_attachments_are_cell_local_and_keep_animation() {
        let gif = STANDARD.encode(crate::notebook_gif::tests::fixture(2, None));
        let parts = read(&json!({"cells":[
            cell("<p><img src='attachment:figure' alt='first'></p>",json!({"figure":{"image/gif":gif}})),
            cell("<img src='attachment:figure' alt='second'>",json!({"figure":{"image/png":image_data(ImageFormat::Png)}}))
        ]}).to_string(),false).unwrap();
        let pictures = parts
            .iter()
            .filter_map(|part| {
                if let Part::MarkdownImages {
                    images, animations, ..
                } = part
                {
                    Some((images, animations))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(pictures.len(), 2);
        assert_eq!(pictures[0].1.len(), 1);
        assert_eq!(pictures[0].1[0].image.frames.len(), 2);
        assert_eq!(pictures[0].1[0].image.total_plays, Some(1));
        assert_eq!(pictures[1].0.len(), 1);
        assert_ne!(pictures[0].1[0].uri, pictures[1].0[0].uri);
    }

    #[test]
    fn notebook_markdown_html_invalid_images_keep_inert_alt_nodes() {
        let source = "Before <img src='https://invalid/plot.png' alt='![injected](https://invalid/tracker) **bold** &amp; &lt;script&gt;'> after\n\n<img src='attachment:missing' alt='missing'>";
        let parts = read(
            &json!({"cells":[cell(source,json!({}))]}).to_string(),
            false,
        )
        .unwrap();
        let Part::Markdown { text } = &parts[0] else {
            panic!("unexpected image registration");
        };
        assert!(text.contains("<img alt=\"![injected](https://invalid/tracker) **bold** &amp;"));
        assert!(!text.contains("src="));
        let tree = markdown::to_mdast(text, &markdown::ParseOptions::gfm()).unwrap();
        let mut nodes = vec![&tree];
        while let Some(node) = nodes.pop() {
            assert!(!matches!(
                node,
                Node::Image(_) | Node::Link(_) | Node::Strong(_)
            ));
            if let Some(children) = node.children() {
                nodes.extend(children);
            }
        }
        assert!(words(&parts).contains("HTML image is external"));
    }

    #[test]
    fn notebook_markdown_html_code_comments_and_scripts_do_not_decode_lookalikes() {
        let html = "<img src='attachment:plot' alt='not a figure'>";
        let source = format!("`{html}`\n\n```html\n{html}\n```\n\n<!-- {html} -->\n\n<script>const s = \"{html}\";</script>\n\nText <script>const s = \"{html}\";</script> end");
        let parts = read(&json!({"cells":[cell(&source,json!({"plot":{"image/png":image_data(ImageFormat::Png)}}))]}).to_string(),false).unwrap();
        assert!(!parts.iter().any(|p| matches!(
            p,
            Part::MarkdownImages { .. } | Part::Image { .. } | Part::Animation { .. }
        )));
        assert!(words(&parts).contains(&format!("`{html}`")));
    }

    #[test]
    fn notebook_markdown_html_context_resumes_after_raw_text_and_nested_templates() {
        let assets = json!({"hidden":{"image/png":image_data(ImageFormat::Png)},"visible":{"image/jpeg":image_data(ImageFormat::Jpeg)}});
        for hidden in [
            "<SCRIPT>\"<img src='attachment:hidden'>\"</SCRIPT>",
            "<textarea><img src='attachment:hidden'> ![hidden](attachment:hidden)</textarea>",
            "<template><template><img src='attachment:hidden'></template><img src='attachment:hidden'></template>",
            "<script><!--<script><img src='attachment:hidden'></script> <img src='attachment:hidden'> --></script>",
        ] {
            let source=format!("Before {hidden} after <img src='attachment:visible' alt='visible'> end");
            let parts=cells(vec![cell(&source,assets.clone())]);
            let Part::MarkdownImages{text,images,..}=&parts[0] else {panic!("missing visible image: {hidden}");};
            assert_eq!(images.len(),1,"{hidden}");
            assert!(text.contains(&format!("src=\"{}\" alt=\"visible\"",images[0].uri)),"{text}");
        }
    }

    #[test]
    fn notebook_markdown_html_and_markdown_obey_one_budget_in_source_order() {
        let assets = json!({"first":{"image/png":image_data(ImageFormat::Png)},"later":{"image/jpeg":image_data(ImageFormat::Jpeg)}});
        for source in [
            "<span><img src='attachment:first'></span> ![later](attachment:later)",
            "![first](attachment:first) <img src='attachment:later' alt='later'>",
        ] {
            let mut parts = Vec::new();
            let mut budget = Budget {
                images: MAX_IMAGES - 1,
                pixels: 0,
                ..Default::default()
            };
            markdown_cell(&mut parts, source, Some(&assets), &mut budget);
            let Part::MarkdownImages { text, images, .. } = &parts[0] else {
                panic!("missing first image");
            };
            assert_eq!(images.len(), 1);
            assert!(text.contains(&images[0].uri));
            assert_eq!(budget.images, MAX_IMAGES);
            assert!(words(&parts).contains("exceeds"));
        }
    }

    #[test]
    fn notebook_markdown_html_limits_keep_bounded_literal_source() {
        let source = format!("<div>{}</div>", "<div>".repeat(150));
        let parts = read(
            &json!({"cells":[cell(&source,json!({}))]}).to_string(),
            false,
        )
        .unwrap();
        assert!(words(&parts).contains("its source is shown as text"));
        assert!(!parts
            .iter()
            .any(|p| matches!(p, Part::MarkdownImages { .. })));
        let Part::Markdown { text } = &parts[0] else {
            panic!("expected source fallback");
        };
        assert!(text.starts_with("\\<div\\>"));
    }

    #[test]
    fn notebook_html_output_registers_embedded_images_and_preserves_plain_fallback() {
        let html = format!("<p>Figure <img src='data:image/png;base64,{}' alt='QC'></p><img src='https://invalid/plot.png' alt='external'>", image_data(ImageFormat::Png));
        let parts = read(
            &book(vec![output(
                json!({"text/html": html, "text/plain":"saved table"}),
            )]),
            false,
        )
        .unwrap();
        assert!(
            matches!(&parts[1], Part::Html { text, plain:Some(plain), images, animations } if text.contains(&images[0].uri) && images.len()==1 && animations.is_empty() && plain=="saved table" && text.contains("[external]"))
        );
        assert!(words(&parts).contains("HTML image is external"));
        let wire = serde_json::to_string(&parts).unwrap();
        assert_eq!(serde_json::from_str::<Vec<Part>>(&wire).unwrap(), parts);
        let old = json!({"kind":"html", "text":"<p>Old output</p>", "plain":"Old output"});
        let parsed: Part = serde_json::from_value(old.clone()).unwrap();
        assert!(
            matches!(&parsed, Part::Html {images,animations,..} if images.is_empty() && animations.is_empty())
        );
        assert_eq!(serde_json::to_value(parsed).unwrap(), old);
    }

    #[test]
    fn notebook_html_structure_limits_fall_back_to_saved_text() {
        let parts = read(
            &book(vec![output(
                json!({"text/html":"<div>".repeat(150),"text/plain":"saved fallback"}),
            )]),
            false,
        )
        .unwrap();
        assert!(!parts.iter().any(|p| matches!(p, Part::Html { .. })));
        assert!(
            words(&parts).contains("saved fallback") && words(&parts).contains("preview limits")
        );
    }

    #[test]
    fn notebook_static_outputs_choose_one_native_representation_and_keep_html_fallback() {
        let parts=read(&book(vec![
            output(json!({"text/html":["<table><tr><th>Sample</th><th>Count</th></tr>","<tr><td>A</td><td>17</td></tr></table>"],"text/plain":["Sample Count\n","A 17"]})),
            output(json!({"text/markdown":"**Summary**\n\n- A: 17", "text/plain":"duplicate"})),
            output(json!({"image/png":image_data(ImageFormat::Png),"text/html":"<p>duplicate</p>"})),
            output(json!({"application/javascript":"run()", "text/plain":"static fallback"})),
        ]),false).unwrap();
        assert!(
            matches!(&parts[1],Part::Html {text,plain:Some(plain),..} if text.contains("<td>17</td>") && plain=="Sample Count\nA 17")
        );
        assert!(words(&parts).contains("**Summary**"));
        assert!(!words(&parts).contains("duplicate"));
        assert!(words(&parts).contains("static fallback"));
        assert!(!words(&parts).contains("run()"));
    }

    #[test]
    fn notebook_latex_outputs_use_native_display_math_and_respect_size_bounds() {
        for tex in [
            r"x^2 + \frac{1}{2}",
            r"$$x^2 + \frac{1}{2}$$",
            r"$x^2 + \frac{1}{2}$",
            r"\[x^2 + \frac{1}{2}\]",
            r"\(x^2 + \frac{1}{2}\)",
        ] {
            let parts = read(
                &book(vec![output(
                    json!({"text/latex":tex,"text/plain":"duplicate"}),
                )]),
                false,
            )
            .unwrap();
            assert_eq!(
                parts[1],
                Part::Markdown {
                    text: "$$\nx^2 + \\frac{1}{2}\n$$".into()
                }
            );
        }
        for mime in ["text/html", "text/markdown", "text/latex"] {
            let parts = read(
                &book(vec![output(
                    json!({mime:"x".repeat(RICH_OUTPUT_BYTES+1),"text/plain":"bounded fallback"}),
                )]),
                false,
            )
            .unwrap();
            assert!(words(&parts).contains("bounded fallback"));
            assert!(words(&parts).contains("exceeds the preview limits"));
            assert!(words(&parts).len() < 2000);
        }
    }

    #[test]
    fn notebook_gif_outputs_and_attachments_share_the_same_decoded_animation() {
        let gif =
            crate::notebook_gif::tests::fixture(2, Some(image::codecs::gif::Repeat::Infinite));
        let encoded = STANDARD.encode(gif);
        let source=json!({"cells":[
            {"cell_type":"code","source":"animate()","outputs":[output(json!({"image/gif":[encoded[..8].to_owned()+"\n",encoded[8..].to_owned()],"text/plain":"animation fallback"}))]},
            cell("![a](attachment:movie.gif) ![b](attachment:movie.gif)",json!({"movie.gif":{"image/gif":encoded}}))
        ]}).to_string();
        let parts = read(&source, false).unwrap();
        let Part::Animation { image } = &parts[1] else {
            panic!("{parts:?}")
        };
        let Part::MarkdownImages {
            images,
            animations,
            text,
        } = &parts[2]
        else {
            panic!("{parts:?}")
        };
        assert!(images.is_empty());
        assert_eq!(animations.len(), 1);
        assert_eq!(&animations[0].image, image);
        assert_eq!(text.matches(&animations[0].uri).count(), 2);
        assert_eq!(
            serde_json::from_value::<Vec<Part>>(serde_json::to_value(&parts).unwrap()).unwrap(),
            parts
        );
        assert!(!words(&parts).contains("animation fallback"));
    }

    #[test]
    fn notebook_gif_budget_is_atomic_and_counts_all_frames_with_static_figures() {
        let gif = STANDARD.encode(crate::notebook_gif::tests::fixture(2, None));
        let mut budget = Budget {
            images: 1,
            pixels: MAX_PIXELS - 3,
            ..Default::default()
        };
        assert!(budget.image("image/gif", &gif).is_err());
        assert_eq!((budget.images, budget.pixels), (1, MAX_PIXELS - 3));
        budget.pixels = MAX_PIXELS - 4;
        assert!(matches!(
            budget.image("image/gif", &gif).unwrap(),
            Part::Animation { .. }
        ));
        assert_eq!((budget.images, budget.pixels), (2, MAX_PIXELS));
        assert!(budget
            .image("image/png", &image_data(ImageFormat::Png))
            .is_err());
        let parts=read(&book(vec![output(json!({"image/gif":"broken","image/svg+xml":"<svg xmlns='http://www.w3.org/2000/svg' width='1' height='1'/>","text/plain":"duplicate"})),output(json!({"image/gif":"broken","text/plain":"kept fallback"}))]),false).unwrap();
        assert!(matches!(parts[1], Part::Image { .. }));
        assert!(words(&parts).contains("kept fallback"));
        assert!(!words(&parts).contains("duplicate"));
        let mut budget = Budget {
            images: MAX_IMAGES,
            pixels: 0,
            ..Default::default()
        };
        assert!(budget.image("image/gif", &gif).is_err());
    }

    #[test]
    fn notebook_static_attachment_wire_shape_remains_readable_without_animation_fields() {
        let old = json!({"kind":"markdown_images","text":"![plot](wisp-notebook-attachment:1)","images":[{"uri":"wisp-notebook-attachment:1","png":[1,2,3]}]});
        let part: Part = serde_json::from_value(old.clone()).unwrap();
        assert!(matches!(&part,Part::MarkdownImages {animations,..} if animations.is_empty()));
        assert_eq!(serde_json::to_value(part).unwrap(), old);
    }

    #[test]
    fn notebook_refuses_incomplete_invalid_or_oversized_input() {
        assert!(read("{\"cells\":[]}", true)
            .unwrap_err()
            .to_string()
            .contains("32 MiB"));
        assert!(read("{", false).is_err());
        assert!(read("{}", false).is_err());
        assert!(read(&" ".repeat(MAX_SOURCE_BYTES as usize + 1), false).is_err());
        assert!(words(&read("{\"cells\":[]}", false).unwrap()).contains("no cells"));
        assert!(is_notebook("folder/QC.IPYNB"));
        assert!(!is_notebook("qc.ipynb.json"));
    }

    fn share_row(role: &str, text: &str) -> wisp_dto::native_conversations::ShareRow {
        wisp_dto::native_conversations::ShareRow {
            role: role.into(),
            text: text.into(),
        }
    }

    #[test]
    fn share_resources_parse_portable_project_files_and_saved_ssh_references_once() {
        use ShareImageSource::*;
        for raw in [
            "C:/lab/fig/../图 1.PNG",
            r"c:\lab\图 1.PNG",
            "file:///C:/lab/%E5%9B%BE%201.PNG?rev=1#detail",
        ] {
            assert_eq!(
                share_image_source(raw),
                Some(Absolute("C:/lab/图 1.PNG".into())),
                "{raw}"
            );
        }
        assert_eq!(
            share_image_source("file:///work/fig/a%23b%3Fc.png#view"),
            Some(Absolute("/work/fig/a#b?c.png".into()))
        );
        assert_eq!(
            share_image_source("SSH://GPU/work/fig/../%E5%9B%BE.png"),
            Some(Ssh {
                alias: "GPU".into(),
                path: "/work/图.png".into()
            })
        );
        assert_eq!(
            share_image_source("ssh://gpu/~/data/%252e%252e.png"),
            Some(Ssh {
                alias: "gpu".into(),
                path: "~/data/%2e%2e.png".into()
            })
        );
        assert_eq!(
            share_image_source("./fig/../plot.png?rev=2"),
            Some(Relative("plot.png".into()))
        );
        // Existing document preview policy never adopts the new file capability.
        for raw in [
            "/work/plot.png",
            "file:///work/plot.png",
            "C:/lab/plot.png",
            "ssh://gpu/work/plot.png",
        ] {
            assert!(relative_image_path(raw).is_none());
        }
    }

    #[test]
    fn share_resources_refuse_connection_options_metadata_and_bad_paths() {
        for raw in [
            "https://user:secret@example.invalid/plot.png",
            "ftp://example.invalid/plot.png",
            "//server/plot.png",
            r"\\server\plot.png",
            r"\work\plot.png",
            "file://server/plot.png",
            "file:////server/plot.png",
            "C:plot.png",
            "C:/plot.png:stream",
            "C:/../plot.png",
            "/../plot.png",
            "file:///work/.WiSp/../plot.png",
            "ssh://user@gpu/work/plot.png",
            "ssh://gpu:22/work/plot.png",
            "ssh:///work/plot.png",
            "ssh://gpu//work/plot.png",
            "ssh://gpu/work/.git/plot.png",
            "ssh://gpu/~/../plot.png",
            "ssh://gpu/work/%0aimage.png",
            "ssh://gpu/work/%5cimage.png",
            "ssh://gpu/work/data.txt",
        ] {
            assert_eq!(share_image_source(raw), None, "{raw}");
        }
    }

    #[test]
    fn share_resources_prepare_absolute_and_ssh_images_with_one_budget_and_no_history_reads() {
        let bytes = STANDARD.decode(image_data(ImageFormat::Png)).unwrap();
        let rows = vec![
            share_row("user", "![literal](ssh://gpu/secret.png)"),
            share_row("reasoning", "![literal](file:///private.png)"),
            share_row("assistant", "![local](C:/lab/plot.png) <img src='file:///C:/lab/plot.png' alt='same'> ![remote](ssh://gpu/~/data/plot.png) ![missing](ssh://gone/work/missing.png)"),
            share_row("assistant", "![again](ssh://gpu/~/data/plot.png?rev=2) ![failed](ssh://gone/work/missing.png)"),
        ];
        let mut calls = Vec::new();
        let prepared = prepare_share_with_resources(&rows, &mut |source, cap| {
            calls.push(source.clone());
            assert!(cap <= MAX_SOURCE_BYTES);
            if source.path().ends_with("missing.png") {
                anyhow::bail!("host unavailable");
            }
            Ok(bytes.clone())
        })
        .unwrap();
        assert_eq!(calls.len(), 3);
        assert_eq!(
            calls[0],
            ShareImageSource::Absolute("C:/lab/plot.png".into())
        );
        assert_eq!(
            calls[1],
            ShareImageSource::Ssh {
                alias: "gpu".into(),
                path: "~/data/plot.png".into()
            }
        );
        assert_eq!(prepared.images.len(), 2);
        assert_eq!(prepared.rows[0].text, rows[0].text);
        assert_eq!(prepared.rows[1].text, rows[1].text);
        assert_eq!(
            prepared.rows[2]
                .text
                .matches(&prepared.images[0].uri)
                .count(),
            2
        );
        assert!(prepared.rows[3].text.contains(&prepared.images[1].uri));
        assert!(prepared.rows[3].text.contains("failed"));
        assert!(!prepared.notices.is_empty());
    }

    #[test]
    fn share_resources_obey_redaction_code_filtering_and_cross_kind_limits() {
        let original = "![redacted](ssh://private-host/work/plot.png)";
        let redacted = wisp_dto::share_redaction::redact_text(original, &["private-host".into()]);
        let rows = vec![share_row("assistant", &format!("{redacted}\n\n`![code](file:///private.png)`\n\n<script><img src='ssh://hidden/a.png'></script>\n\n![http](https://example.invalid/a.png)"))];
        let mut calls = Vec::new();
        let prepared = prepare_share_with_resources(&rows, &mut |source, _| {
            calls.push(source.clone());
            anyhow::bail!("not saved")
        })
        .unwrap();
        assert_eq!(
            calls,
            [
                ShareImageSource::Ssh {
                    alias: "xxx".into(),
                    path: "/work/plot.png".into()
                },
                ShareImageSource::Http("https://example.invalid/a.png".into())
            ]
        );
        assert!(!serde_json::to_string(&prepared)
            .unwrap()
            .contains("private-host"));

        let bytes = STANDARD.decode(image_data(ImageFormat::Png)).unwrap();
        let rows: Vec<_> = (0..65)
            .map(|i| {
                let source = match i % 4 {
                    0 => format!("plot-{i}.png"),
                    1 => format!("file:///work/{i}.png"),
                    2 => format!("ssh://gpu/work/{i}.png"),
                    _ => format!("https://example.invalid/image?id={i}"),
                };
                share_row("assistant", &format!("![plot]({source})"))
            })
            .collect();
        let mut count = 0;
        let prepared = prepare_share_with_resources(&rows, &mut |_, _| {
            count += 1;
            Ok(bytes.clone())
        })
        .unwrap();
        assert_eq!(count, 64);
        assert_eq!(prepared.images.len(), 64);
        assert!(!prepared.notices.is_empty());
    }

    #[test]
    fn share_http_urls_preserve_signatures_deduplicate_fragments_and_keep_queries_distinct() {
        let url = "https://images.invalid/a%2Fb?sig=x%2Fy+%3D&v=2";
        assert_eq!(
            share_image_source(&format!("{url}#view")),
            Some(ShareImageSource::Http(url.into()))
        );
        for invalid in [
            "https://user:password@images.invalid/a",
            "https://images.invalid/\na",
            "https://images.invalid/\\a",
            "data:image/png;base64,abc",
            "//images.invalid/a",
            "file:///a.png",
        ] {
            assert!(share_http_url(invalid).is_none(), "{invalid}");
        }
        assert!(
            share_http_url(&format!("https://images.invalid/{}", "x".repeat(12_288))).is_none()
        );
        let rows = [share_row(
            "assistant",
            &format!("![one]({url}#one) ![again]({url}#two) ![other]({url}&v=3)"),
        )];
        let mut calls = vec![];
        let bytes = STANDARD.decode(image_data(ImageFormat::Png)).unwrap();
        let result = prepare_share_with_resources(&rows, &mut |source, _| {
            calls.push(source.clone());
            Ok(bytes.clone())
        })
        .unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0], ShareImageSource::Http(url.into()));
        assert_eq!(calls[1], ShareImageSource::Http(format!("{url}&v=3")));
        assert_eq!(result.images.len(), 2);
        assert_eq!(
            result.rows[0].text.matches(&result.images[0].uri).count(),
            2
        );
        // Relative-only preview/legacy callers never gain network IO implicitly.
        prepare_share_content(&rows, &mut |_, _| {
            panic!("network request in relative-only API")
        })
        .unwrap();
    }

    #[test]
    fn share_http_images_sniff_supported_formats_and_cache_failed_payloads() {
        for format in [
            ImageFormat::Png,
            ImageFormat::Jpeg,
            ImageFormat::Gif,
            ImageFormat::WebP,
            ImageFormat::Bmp,
        ] {
            let bytes = STANDARD.decode(image_data(format)).unwrap();
            let prepared = prepare_share_with_resources(
                &[share_row(
                    "assistant",
                    "![figure](https://images.invalid/download?x=1)",
                )],
                &mut |_, _| Ok(bytes.clone()),
            )
            .unwrap();
            assert_eq!(
                prepared.images.len() + prepared.animations.len(),
                1,
                "{format:?}"
            );
        }
        let rows = [share_row("assistant", "![svg](https://images.invalid/vector) ![login](https://images.invalid/login.png) ![again](https://images.invalid/login.png#view)")];
        let mut calls = 0;
        let prepared = prepare_share_with_resources(&rows, &mut |source, _| {
            calls += 1;
            Ok(if source.path().ends_with("vector") { br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="3"><rect width="4" height="3" fill="red"/></svg>"#.to_vec() } else { b"<html><script>login()</script></html>".to_vec() })
        }).unwrap();
        assert_eq!(calls, 2);
        assert_eq!(prepared.images.len(), 1);
        assert!(prepared.rows[0].text.contains("login") && prepared.rows[0].text.contains("again"));
        assert!(!prepared.rows[0].text.contains("<script>"));
        assert!(!prepared.notices.is_empty());
    }

    #[test]
    fn share_preparation_uses_only_selected_redacted_assistant_sources() {
        let bytes = STANDARD.decode(image_data(ImageFormat::Png)).unwrap();
        let selected =
            wisp_dto::share_redaction::redact_text("![ALICE](ALICE.png)", &["ALICE".into()]);
        let rows = vec![
            share_row("user", "![literal](user.png)"),
            share_row("reasoning", "![literal](thinking.png)"),
            share_row("assistant", &selected),
            share_row("assistant", "![again](./xxx.png#v)"),
        ];
        let mut calls = Vec::new();
        let prepared = prepare_share_content(&rows, &mut |path, cap| {
            calls.push(path.to_owned());
            assert!(cap > 0);
            Ok(bytes.clone())
        })
        .unwrap();
        assert_eq!(calls, ["xxx.png"]);
        assert_eq!(prepared.rows[0].text, rows[0].text);
        assert_eq!(prepared.rows[1].text, rows[1].text);
        assert_eq!(rows[2].text, selected);
        assert_eq!(prepared.images.len(), 1);
        assert!(prepared.rows[2].text.contains(&prepared.images[0].uri));
        assert!(prepared.rows[3].text.contains(&prepared.images[0].uri));
        assert!(!serde_json::to_string(&prepared).unwrap().contains("ALICE"));
        let encoded = serde_json::to_value(&prepared).unwrap();
        let restored: wisp_dto::native_conversations::PreparedShare =
            serde_json::from_value(encoded.clone()).unwrap();
        assert_eq!(serde_json::to_value(restored).unwrap(), encoded);
    }

    #[test]
    fn share_preparation_retains_embedded_pixels_html_images_and_gif_timing() {
        let gif =
            crate::notebook_gif::tests::fixture(2, Some(image::codecs::gif::Repeat::Infinite));
        let rows = vec![share_row("assistant", &format!("![PNG](data:image/png;base64,{})\n\n<img src='data:image/jpeg;base64,{}' alt='JPEG'>\n\n![GIF](data:image/gif;base64,{})\n\n![SVG](data:image/svg+xml;base64,{})", image_data(ImageFormat::Png), image_data(ImageFormat::Jpeg), STANDARD.encode(gif), STANDARD.encode("<svg xmlns='http://www.w3.org/2000/svg' width='2' height='1'><rect width='2' height='1' fill='red'/></svg>")))];
        let prepared =
            prepare_share_content(&rows, &mut |_, _| anyhow::bail!("no file reads expected"))
                .unwrap();
        assert_eq!(prepared.images.len(), 3);
        for figure in &prepared.images {
            assert!(image::load_from_memory(&figure.png).is_ok());
            assert!(prepared.rows[0].text.contains(&figure.uri));
        }
        assert_eq!(prepared.animations.len(), 1);
        let animation = &prepared.animations[0].image;
        assert_eq!(animation.frames.len(), 2);
        assert_eq!(animation.total_plays, None);
        assert!(animation.frames.iter().all(|frame| frame.delay_millis > 0));
        assert_ne!(animation.frames[0].png, animation.frames[1].png);
        assert!(prepared.rows[0].text.contains(&prepared.animations[0].uri));
    }

    #[test]
    fn share_preparation_keeps_one_image_budget_across_messages_and_reuses_old_assets() {
        let bytes = STANDARD.decode(image_data(ImageFormat::Png)).unwrap();
        let mut rows: Vec<_> = (0..65)
            .map(|i| share_row("assistant", &format!("![image {i}](plot-{i}.png)")))
            .collect();
        rows.push(share_row("assistant", "![reuse](plot-0.png)"));
        let mut calls = 0;
        let prepared = prepare_share_content(&rows, &mut |_, _| {
            calls += 1;
            Ok(bytes.clone())
        })
        .unwrap();
        assert_eq!(calls, 64);
        assert_eq!(prepared.images.len(), 64);
        assert!(!prepared.rows[64].text.contains(ATTACHMENT_URI_PREFIX));
        assert!(prepared.rows[64].text.contains("image 64"));
        assert!(prepared.rows[65].text.contains(&prepared.images[0].uri));
        assert!(prepared
            .notices
            .iter()
            .any(|notice| notice.contains("unavailable")));
        assert!(prepared
            .notices
            .iter()
            .all(|notice| !notice.contains("notebook")));
    }

    #[test]
    fn share_preparation_does_not_read_code_hidden_html_network_or_absolute_images() {
        let rows = vec![share_row("assistant", "`![code](secret.png)`\n\n```\n![fenced](secret.png)\n```\n\n<script>![hidden](secret.png)</script>\n\n![network](https://example.com/plot.png) ![absolute](file:///private.png) ![metadata](.wisp/secret.png) ![broken](bad.png) ![again](bad.png)")];
        let mut calls = Vec::new();
        let prepared = prepare_share_content(&rows, &mut |path, _| {
            calls.push(path.to_owned());
            anyhow::bail!("missing")
        })
        .unwrap();
        assert_eq!(calls, ["bad.png"]);
        assert!(prepared.images.is_empty() && prepared.animations.is_empty());
        assert!(prepared.rows[0].text.contains("![code](secret.png)"));
        assert!(
            prepared.rows[0].text.contains("network") && prepared.rows[0].text.contains("absolute")
        );
        assert!(!prepared.notices.is_empty());
    }

    #[test]
    fn share_preparation_rejects_invalid_requests_before_resource_reads() {
        let mut calls = 0;
        let mut loader = |_: &str, _: u64| {
            calls += 1;
            anyhow::bail!("unexpected read")
        };
        assert!(prepare_share_content(&[], &mut loader).is_err());
        assert!(prepare_share_content(
            &[
                share_row("assistant", "![valid](plot.png)"),
                share_row("tool", "secret")
            ],
            &mut loader
        )
        .is_err());
        assert!(prepare_share_content(
            &[share_row(
                "assistant",
                &"x".repeat(MAX_SOURCE_BYTES as usize + 1)
            )],
            &mut loader
        )
        .is_err());
        assert_eq!(calls, 0);
    }
}
