//! Static HTML with embedded native pictures and outlined formula images.
//! Prepared exports pass through the shared tag/attribute serializer before
//! trusted math fragments are inserted. No source HTML is emitted unchecked.
use super::{LIMIT, escape, markup, tr};
use base64::{Engine, engine::general_purpose::STANDARD};
use markdown::mdast::Node;
use std::{collections::HashMap, ops::Range};

const MAX_EQUATIONS: usize = 512;
const MAX_MATH_BYTES: usize = 8 * 1024 * 1024;
pub(super) const STYLE: &str = ".md img.share-math{display:inline-block;border-radius:0;max-width:100%;height:auto}.md .share-math-display{display:block;text-align:center;margin:0.7em 0;max-width:100%}.md .share-math-source{white-space:pre-wrap}";

fn too_large() -> String {
    tr("This conversation is too long to share as one page.").into()
}

struct Equation<'a> {
    range: Range<usize>,
    source: &'a str,
    display: bool,
}
fn equations(root: &Node) -> Vec<Equation<'_>> {
    let mut equations = Vec::new();
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        let value = match node {
            Node::Math(math) => Some((math.value.as_str(), true)),
            Node::InlineMath(math) => Some((math.value.as_str(), false)),
            _ => None,
        };
        if let (Some((source, display)), Some(position)) = (value, node.position()) {
            equations.push(Equation {
                range: position.start.offset..position.end.offset,
                source,
                display,
            });
        }
        if let Some(children) = node.children() {
            pending.extend(children.iter().rev());
        }
    }
    equations
}

/// One budget/cache for the whole selected page, including multiple messages.
/// Unsupported expressions retain their literal source. Resource exhaustion
/// refuses the export rather than dropping equations or the conversation tail.
pub(super) struct Renderer<'a> {
    dark: bool,
    count: usize,
    math_bytes: usize,
    cache: HashMap<(String, bool), String>,
    images: Option<super::assets::HtmlImages<'a>>,
    fragments: usize,
}
impl<'a> Renderer<'a> {
    #[cfg(test)]
    pub fn new(dark: bool) -> Self {
        Self::with_images(dark, None)
    }
    pub fn with_images(
        dark: bool,
        images: Option<&'a wisp_dto::native_conversations::PreparedShare>,
    ) -> Self {
        Self {
            dark,
            count: 0,
            math_bytes: 0,
            cache: HashMap::new(),
            images: images.map(super::assets::HtmlImages::new),
            fragments: 0,
        }
    }

    pub fn answer(&mut self, text: &str) -> Result<String, String> {
        let parsed = markup::parse(text)?;
        let equations = equations(&parsed.root);
        if equations.is_empty() {
            return self.safe_html(&parsed.source);
        }
        self.count += equations.len();
        if self.count > MAX_EQUATIONS {
            return Err(too_large());
        }
        // A source-absent token keeps arbitrary user HTML escaped by the normal
        // compiler. Replacements apply only to parsed math, never to code,
        // image alternatives, URLs, raw HTML or accidental lookalike strings.
        let prefix = loop {
            let candidate = format!("WispNativeMath{}Q", uuid::Uuid::new_v4().simple());
            if !parsed.source.contains(&candidate) {
                break candidate;
            }
        };
        let mut prepared = String::with_capacity(parsed.source.len());
        let mut cursor = 0;
        for (index, equation) in equations.iter().enumerate() {
            prepared.push_str(&parsed.source[cursor..equation.range.start]);
            prepared.push_str(&format!("{prefix}{index}Z"));
            cursor = equation.range.end;
        }
        prepared.push_str(&parsed.source[cursor..]);
        let html = self.safe_html(&prepared)?;
        let mut result = String::with_capacity(html.len());
        let mut rest = html.as_str();
        while let Some(start) = rest.find(&prefix) {
            result.push_str(&rest[..start]);
            let tail = &rest[start + prefix.len()..];
            let end = tail.find('Z').ok_or_else(too_large)?;
            let index = tail[..end].parse::<usize>().map_err(|_| too_large())?;
            let equation = equations.get(index).ok_or_else(too_large)?;
            let fragment = self.equation(equation.source, equation.display)?;
            if result.len() + fragment.len() > LIMIT {
                return Err(too_large());
            }
            result.push_str(&fragment);
            rest = &tail[end + 1..];
        }
        if result.len() + rest.len() > LIMIT {
            return Err(too_large());
        }
        result.push_str(rest);
        Ok(result)
    }

    fn safe_html(&mut self, text: &str) -> Result<String, String> {
        let Some(images) = self.images.as_mut() else {
            return Ok(safe_html(text));
        };
        let mut options = markdown::Options::gfm();
        // Intermediate only: the static serializer below owns every emitted
        // tag/attribute. Never save or display this unsanitized compilation.
        options.compile.allow_dangerous_html = true;
        options.compile.allow_dangerous_protocol = true;
        options.compile.gfm_tagfilter = false;
        let intermediate =
            markdown::to_html_with_options(text, &options).map_err(|e| e.to_string())?;
        let html = wisp_app::notebook::share_html(&intermediate, &mut |uri| images.resolve(uri))
            .map_err(|e| e.to_string())?;
        // Markdown footnote identifiers restart per message. Keep every link
        // inside its own exported message even when several rows use [^1].
        let prefix = format!("share-content-r{}-", self.fragments);
        self.fragments += 1;
        Ok(html
            .replace("id=\"share-content-", &format!("id=\"{prefix}"))
            .replace("href=\"#share-content-", &format!("href=\"#{prefix}")))
    }

    fn equation(&mut self, source: &str, display: bool) -> Result<String, String> {
        let key = (source.to_owned(), display);
        if let Some(fragment) = self.cache.get(&key) {
            return Ok(fragment.clone());
        }
        let ink = if self.dark {
            [233, 230, 223]
        } else {
            [20, 20, 19]
        };
        let fragment = match gpui_component::text::math_svg(source, display, ink) {
            Ok(math) => {
                if math.svg.len() > MAX_MATH_BYTES {
                    return Err(too_large());
                }
                let image = format!(
                    "<img class=\"share-math\" alt=\"{}\" style=\"width:{:.4}em;vertical-align:{:.4}em\" src=\"data:image/svg+xml;base64,{}\">",
                    escape(source),
                    math.width,
                    -math.descent,
                    STANDARD.encode(math.svg.as_bytes())
                );
                if display {
                    format!("<span class=\"share-math-display\">{image}</span>")
                } else {
                    image
                }
            }
            Err(_) => {
                let literal = if display {
                    format!("$$\n{source}\n$$")
                } else {
                    format!("${source}$")
                };
                let code = format!(
                    "<code class=\"share-math-source\">{}</code>",
                    escape(&literal)
                );
                if display {
                    format!("<span class=\"share-math-display\">{code}</span>")
                } else {
                    code
                }
            }
        };
        self.math_bytes += fragment.len();
        if self.math_bytes > MAX_MATH_BYTES {
            return Err(too_large());
        }
        self.cache.insert(key, fragment.clone());
        Ok(fragment)
    }
}

fn safe_html(text: &str) -> String {
    markdown::to_html_with_options(text, &markdown::Options::gfm())
        .unwrap_or_else(|_| format!("<pre>{}</pre>", escape(text)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::share::{ShareChoice, ShareRow, html};
    fn row(role: &str, text: &str) -> ShareRow {
        ShareRow {
            role: role.into(),
            text: text.into(),
        }
    }
    fn images(html: &str) -> Vec<String> {
        html.split("src=\"data:image/svg+xml;base64,")
            .skip(1)
            .map(|part| {
                let encoded = part.split('"').next().unwrap();
                String::from_utf8(STANDARD.decode(encoded).unwrap()).unwrap()
            })
            .collect()
    }

    #[test]
    fn html_math_is_self_contained_and_keeps_markdown_containers() {
        let text = "# Formula $x^2$\n\n**Inline $\\frac{a}{b}$** and [linked $y$](https://example.com).\n\n> $$\n> \\sum_{i=1}^{n} i\n> $$\n\n1. Result $z$\n\n| Value |\n| --- |\n| $\\sqrt{x}$ |";
        let html = Renderer::new(false).answer(text).unwrap();
        assert_eq!(images(&html).len(), 6);
        for marker in [
            "<h1>",
            "<strong>",
            "<a href=\"https://example.com\">",
            "<blockquote>",
            "<ol>",
            "<table>",
            "class=\"share-math-display\"",
            "vertical-align:-",
        ] {
            assert!(html.contains(marker), "missing {marker}: {html}");
        }
        assert!(!html.contains("WispNativeMath"));
        for (start, end) in [
            ("<h1>", "</h1>"),
            ("<strong>", "</strong>"),
            ("<blockquote>", "</blockquote>"),
            ("<ol>", "</ol>"),
            ("<table>", "</table>"),
            ("<a href=\"https://example.com\">", "</a>"),
        ] {
            let section = html.split_once(start).unwrap().1.split_once(end).unwrap().0;
            assert_eq!(
                images(section).len(),
                1,
                "equation escaped its {start} container"
            );
        }
        for svg in images(&html) {
            assert!(svg.contains("<path") && svg.contains("rgb(20,20,19)"));
            for forbidden in ["<script", "<text", "<image", "href=", "url("] {
                assert!(!svg.contains(forbidden), "{forbidden}");
            }
            let document = wisp_app::svg::Document::parse(svg.as_bytes()).unwrap();
            assert!(document.render(180, 100).unwrap().starts_with(b"\x89PNG"));
        }
    }

    #[test]
    fn html_math_delimiters_leave_fences_code_and_escaped_dollars_literal() {
        let text = r"\(x^2\) and \[y^2\]. `\(literal\)` and `$code$` and \$5.00.

```math
$not_math$ \[not_display\]
```

    $indented_code$
";
        let result = Renderer::new(false).answer(text).unwrap();
        assert_eq!(images(&result).len(), 2);
        assert!(result.contains("<code>\\(literal\\)</code>"));
        assert!(result.contains("<code>$code$</code>"));
        assert!(result.contains("$not_math$") && result.contains("$indented_code$"));
        assert!(result.contains("$5.00"));
    }

    #[test]
    fn html_unsupported_formula_stays_escaped_and_cannot_enable_html() {
        let text = r#"$\unknowncommand{<img src=x onerror="bad()">}$ and <script>bad()</script> [bad](javascript:bad())"#;
        let html = Renderer::new(false).answer(text).unwrap();
        assert!(html.contains("share-math-source"));
        assert!(html.contains("&lt;img") && html.contains("&lt;script&gt;"));
        assert!(
            !html.contains("<script")
                && !html.contains("<img src=x")
                && !html.contains("href=\"javascript:")
        );
        assert_eq!(images(&html).len(), 0);
    }

    #[test]
    fn html_math_does_not_parse_user_thinking_image_alts_urls_or_raw_html() {
        let page = html("$literal title$", &[row("user", "$user$"), row("reasoning", "$thinking$"), row("assistant", "![literal $alt$](https://example.com/a.png)\n\n<div>$raw_html$</div>\n\n[link](https://example.com/$url$)\n\n$real$")], false).unwrap();
        assert_eq!(images(&page).len(), 1);
        for literal in [
            "$literal title$",
            "$user$",
            "$thinking$",
            "$alt$",
            "$raw_html$",
            "$url$",
        ] {
            assert!(page.contains(literal), "{literal}");
        }
        assert!(page.contains("&lt;div&gt;"));
    }

    #[test]
    fn html_math_preserves_redaction_and_does_not_mutate_the_selection() {
        let choice = ShareChoice::new(vec![row("assistant", "$\\text{ALICE} + x$")]);
        let page = html("masked", &choice.chosen(&["ALICE".into()]), false).unwrap();
        assert!(page.contains("alt=\"\\text{xxx} + x\""));
        assert!(!page.contains("ALICE"));
        assert_eq!(images(&page).len(), 1);
        assert_eq!(choice.rows()[0].text, "$\\text{ALICE} + x$");
    }

    #[test]
    fn html_math_uses_the_saved_theme_and_retains_explicit_tex_colors() {
        let source = "$\\textcolor{red}{x}+y$";
        let light = Renderer::new(false).answer(source).unwrap();
        let dark = Renderer::new(true).answer(source).unwrap();
        let light = images(&light).pop().unwrap();
        let dark = images(&dark).pop().unwrap();
        assert!(light.contains("rgb(20,20,19)"));
        assert!(dark.contains("rgb(233,230,223)"));
        assert!(light.contains("rgb(255,0,0)") && dark.contains("rgb(255,0,0)"));
    }

    #[test]
    fn html_math_bounds_apply_across_messages_even_for_cached_formulas() {
        let mut renderer = Renderer::new(false);
        let answer = renderer.answer(&"$x$ ".repeat(300)).unwrap();
        assert_eq!(images(&answer).len(), 300);
        assert_eq!(renderer.cache.len(), 1);
        assert!(renderer.answer(&"$x$ ".repeat(213)).is_err());
        let oversized = "$".to_owned() + &"x".repeat(16_385) + "$";
        let answer = Renderer::new(false).answer(&oversized).unwrap();
        assert!(answer.contains("share-math-source") && images(&answer).is_empty());
    }

    #[test]
    fn html_share_checks_title_and_encoded_document_size() {
        assert!(html(&"x".repeat(LIMIT + 1), &[row("user", "small")], false).is_err());
        assert!(html("Title", &[row("user", &"<".repeat(LIMIT / 4))], false).is_err());
        assert!(
            Renderer::new(false)
                .answer(&("> ".repeat(140) + "$x$"))
                .is_err()
        );
    }

    #[test]
    fn html_math_unicode_offsets_and_repeated_equations_keep_the_surrounding_text() {
        let text = "中文 $x$ 结果、**$x$**，接着 $y$。";
        let mut renderer = Renderer::new(false);
        let one = renderer.answer(text).unwrap();
        let two = renderer.answer(text).unwrap();
        assert_eq!(one, two); // Temporary random markers never enter the saved file.
        assert_eq!(images(&one).len(), 3);
        for word in ["中文", "结果", "接着", "。"] {
            assert!(one.contains(word));
        }
        assert_eq!(renderer.cache.len(), 2);
    }

    #[test]
    fn standalone_html_math_fixture_contains_only_embedded_formula_resources() {
        let source = "# Research notes\n\nInline $\\frac{x^2}{1+y}$, code `log2(x)`, and **formatted evidence**.\n\n| Measure | Formula |\n|---|---|\n| Spread | $\\sqrt{x}$ |\n\n$$\n\\sum_{i=1}^{n} i = \\frac{n(n+1)}{2}\n$$\n\n最后一行 FINAL RESULT";
        for dark in [false, true] {
            let page = html(
                "研究记录 / Native math",
                &[row("user", "Keep the formulas."), row("assistant", source)],
                dark,
            )
            .unwrap();
            assert_eq!(images(&page).len(), 3);
            assert!(page.contains("FINAL RESULT") && page.contains(".md img.share-math"));
            assert!(
                !page.contains("<script")
                    && !page.contains("src=\"http")
                    && !page.contains("WispNativeMath")
            );
            if std::env::var_os("WISP_SHARE_PREVIEW").is_some() {
                let name = if dark {
                    "share-math-dark.html"
                } else {
                    "share-math-light.html"
                };
                std::fs::write(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("target")
                        .join(name),
                    page,
                )
                .unwrap();
            }
        }
    }

    #[test]
    fn html_math_does_not_rewrite_tex_lookalikes_inside_raw_html_blocks() {
        let source = "<div>\\(literal HTML\\) \\[also literal\\]</div>\n\nActual \\(x^2\\).\n\n`\\(inline code\\)`";
        let result = Renderer::new(false).answer(source).unwrap();
        assert_eq!(images(&result).len(), 1);
        assert!(result.contains(r"\(literal HTML\)") && result.contains(r"\[also literal\]"));
        assert!(result.contains(r"\(inline code\)"));
        assert!(!result.contains("<div>"));
    }

    #[test]
    fn raised_and_lowered_math_use_valid_signed_css_offsets() {
        for source in [r"$\raisebox{1em}{x}$", r"$\raisebox{-1em}{x}$"] {
            let page = Renderer::new(false).answer(source).unwrap();
            assert_eq!(images(&page).len(), 1);
            assert!(!page.contains("vertical-align:--"));
            let value = page
                .split_once("vertical-align:")
                .unwrap()
                .1
                .split_once("em")
                .unwrap()
                .0;
            assert!(value.parse::<f32>().unwrap().is_finite());
        }
    }
}
