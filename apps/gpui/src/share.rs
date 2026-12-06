//! Selected conversation snapshots as native PNG/ZIP or self-contained HTML.
//! Prepared figures and static HTML reuse shared Rust services; the saved page
//! retains the legacy share stylesheet without running a WebView in the app.
use crate::i18n::tr;
use std::sync::Arc;
use wisp_dto::native_conversations::PreparedShare;
use wisp_dto::native_conversations::ShareRow;
use wisp_dto::share_redaction::redact_text;
mod assets;
#[cfg(test)]
mod content_tests;
mod html_export;
mod image_export;
mod markup;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Html,
    Png,
    Pages,
}

/// A checked PNG width. Invalid input uses the same default as the legacy
/// share dialog; valid integers are clamped before any shaping/allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageWidth(u32);

impl Default for ImageWidth {
    fn default() -> Self {
        Self(840)
    }
}

impl ImageWidth {
    pub fn parse(raw: &str) -> Self {
        Self(raw.trim().parse::<u32>().unwrap_or(840).clamp(320, 2400))
    }

    pub fn pixels(self) -> u32 {
        self.0
    }
}

impl Format {
    pub fn encode_prepared(
        self,
        title: &str,
        share: &PreparedShare,
        dark: bool,
        width: ImageWidth,
    ) -> Result<Vec<u8>, String> {
        if share.rows.is_empty() {
            return Err(tr("This conversation has nothing to share yet.").into());
        }
        let rows = export_rows(share);
        match self {
            Self::Html => html_with_images(title, &rows, dark, Some(share)).map(String::into_bytes),
            Self::Png | Self::Pages => image_export::png_with_images(
                title,
                &rows,
                dark,
                matches!(self, Self::Pages),
                width,
                Some(share),
            ),
        }
    }

    #[cfg(test)]
    pub fn encode(
        self,
        title: &str,
        rows: &[ShareRow],
        dark: bool,
        width: ImageWidth,
    ) -> Result<Vec<u8>, String> {
        match self {
            Self::Html => html(title, rows, dark).map(String::into_bytes),
            Self::Png | Self::Pages => {
                image_export::png(title, rows, dark, matches!(self, Self::Pages), width)
            }
        }
    }
}

/// The shared page's stylesheet. This file is its one source: the WebView's
/// share export includes it from here too.
const STYLE: &str = include_str!("../assets/share-export.css");
/// What a page may carry, as the WebView limits it.
const LIMIT: usize = 16 * 1024 * 1024;
/// The dark palette the WebView puts over the stylesheet.
const DARK: &str = ":root{color-scheme:dark;--bg-app:#191817;--bg-elev:#242220;--bg-sunken:#201e1c;--text:#e9e6df;--text-muted:#b2aea3;--text-faint:#979287;--border:#38342f}";

/// Preparation notices travel with the saved snapshot, separately attributed
/// from user/assistant messages and the model's selected thinking text.
fn export_rows(share: &PreparedShare) -> Vec<ShareRow> {
    let mut rows = share.rows.clone();
    rows.extend(share.notices.iter().map(|text| ShareRow {
        role: "export_notice".into(),
        text: crate::i18n::host(text),
    }));
    rows
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The page, in the window's language and light or dark as the window is.
#[cfg(test)]
pub fn html(title: &str, rows: &[ShareRow], dark: bool) -> Result<String, String> {
    html_with_images(title, rows, dark, None)
}

fn html_with_images(
    title: &str,
    rows: &[ShareRow],
    dark: bool,
    images: Option<&PreparedShare>,
) -> Result<String, String> {
    if rows.is_empty() {
        return Err(tr("This conversation has nothing to share yet.").into());
    }
    if title.len() + rows.iter().map(|row| row.text.len()).sum::<usize>() > LIMIT {
        return Err(tr("This conversation is too long to share as one page.").into());
    }
    let title = match title.trim() {
        "" => "Wisp Science",
        title => title,
    };
    let language = match crate::i18n::current() {
        crate::i18n::Locale::Zh => "zh",
        _ => "en",
    };
    let mut page = format!(
        "<!doctype html><html lang=\"{language}\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{}</title><style>{STYLE}{}{}</style></head><body><main class=\"share-page\">\
         <header class=\"share-head\"><h1>{}</h1></header><div class=\"thread\">",
        escape(title),
        if dark { DARK } else { "" },
        html_export::STYLE,
        escape(title),
    );
    let mut renderer = html_export::Renderer::with_images(dark, images);
    for row in rows {
        let (class, label, body) = match row.role.as_str() {
            "user" => (
                "user",
                tr("You"),
                format!(
                    "<div class=\"user-bubble\"><div class=\"body\">{}</div></div>",
                    escape(&row.text)
                ),
            ),
            "assistant" => (
                "assistant",
                "Wisp Science",
                format!(
                    "<div class=\"assistant-wrap\"><div class=\"body md\">{}</div></div>",
                    renderer.answer(&row.text)?
                ),
            ),
            "reasoning" => (
                "reasoning",
                tr("Thinking"),
                format!("<div class=\"body\">{}</div>", escape(&row.text)),
            ),
            "export_notice" => (
                "export-notice",
                tr("Export notes"),
                format!("<div class=\"body\">{}</div>", escape(&row.text)),
            ),
            _ => continue,
        };
        if page.len() + body.len() > LIMIT {
            return Err(tr("This conversation is too long to share as one page.").into());
        }
        page.push_str(&format!(
            "<article class=\"msg {class}\"><div class=\"role\">{}</div>{body}</article>",
            escape(label)
        ));
    }
    page.push_str(&format!(
        "</div><footer class=\"share-foot\">{}</footer></main></body></html>",
        escape(tr("Shared from Wisp Science"))
    ));
    if page.len() > LIMIT {
        return Err(tr("This conversation is too long to share as one page.").into());
    }
    Ok(page)
}

/// What was said in a conversation, each message ticked to go into its
/// shared page or not, as the WebView's share dialog lists them: one row per
/// message, your messages and the answers alike, every one ticked at first.
#[derive(Clone, Debug, Default)]
pub struct ShareChoice {
    rows: Arc<Vec<ShareRow>>,
    picked: Vec<bool>,
}

impl ShareChoice {
    /// The whole conversation, as sharing was before there was a choice.
    pub fn new(rows: Vec<ShareRow>) -> Self {
        let picked = rows.iter().map(|row| row.role != "reasoning").collect();
        Self {
            rows: Arc::new(rows),
            picked,
        }
    }

    pub fn rows(&self) -> &[ShareRow] {
        &self.rows
    }

    pub fn is_picked(&self, index: usize) -> bool {
        self.picked.get(index).copied().unwrap_or(false)
    }

    /// Ticks the message at `index`, or takes its tick away.
    pub fn toggle(&mut self, index: usize) {
        if let Some(picked) = self.picked.get_mut(index) {
            *picked = !*picked;
        }
    }

    /// Select all, or Clear selection.
    pub fn set_all(&mut self, picked: bool) {
        self.picked.fill(picked);
    }

    pub fn count(&self) -> usize {
        self.picked.iter().filter(|picked| **picked).count()
    }

    /// The ticked messages, in the order they were said: what the page shows.
    pub fn chosen(&self, keywords: &[String]) -> Vec<ShareRow> {
        self.rows
            .iter()
            .zip(&self.picked)
            .filter(|(_, picked)| **picked)
            .map(|(row, _)| ShareRow {
                role: row.role.clone(),
                text: redact_text(&row.text, keywords),
            })
            .collect()
    }

    /// How many are ticked, of how many.
    pub fn count_line(&self) -> String {
        crate::i18n::fill(tr("{} of {} selected"), &[&self.count(), &self.rows.len()])
    }
}

/// The share dialog's state: which conversation, under what title, the
/// messages chosen, and whether the page is being saved.
#[derive(Clone, Debug)]
pub struct Sharing {
    pub dialog_id: uuid::Uuid,
    pub project: String,
    pub title: String,
    pub choice: ShareChoice,
    pub saving: bool,
    pub format: Format,
}

/// Who said a message, as its row and the page name them.
pub fn speaker(row: &ShareRow) -> &'static str {
    match row.role.as_str() {
        "reasoning" => tr("Thinking"),
        "export_notice" => tr("Export notes"),
        "user" => tr("You"),
        _ => "Wisp Science",
    }
}

/// The start of a message on one line, for its row in the share dialog.
pub fn preview(row: &ShareRow, keywords: &[String]) -> String {
    const LIMIT: usize = 160;
    let text = redact_text(&row.text, keywords);
    let line: String = text
        .split_whitespace()
        .enumerate()
        .flat_map(|(i, word)| (i > 0).then_some(' ').into_iter().chain(word.chars()))
        .take(LIMIT + 1)
        .collect();
    if line.chars().count() <= LIMIT {
        return line;
    }
    let mut short: String = line.chars().take(LIMIT - 1).collect();
    short.truncate(short.trim_end().len());
    short.push('…');
    short
}

/// The file name a page is offered under: the conversation's export name
/// as HTML.
pub fn file_name(title: &str, format: Format) -> String {
    let name = crate::organise::export_name(title);
    let stem = name.strip_suffix(".md").unwrap_or(&name);
    let extension = match format {
        Format::Html => "html",
        Format::Png => "png",
        Format::Pages => "zip",
    };
    format!("{stem}.{extension}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(role: &str, text: &str) -> ShareRow {
        ShareRow {
            role: role.into(),
            text: text.into(),
        }
    }

    #[test]
    fn a_page_shows_what_was_said_and_runs_nothing() {
        let page = html(
            "Reads <today>",
            &[
                row("user", "Is <b>this</b> right?"),
                row(
                    "assistant",
                    "**98%** <script>alert(1)</script> [bad](javascript:alert(1)) [ok](https://example.org)\n\n| a | b |\n|---|---|\n| 1 | 2 |",
                ),
                row("tool", "secret"),
            ],
            false,
        )
        .unwrap();
        assert!(page.starts_with("<!doctype html>"));
        assert!(page.contains("<title>Reads &lt;today&gt;</title>"));
        assert!(page.contains("Is &lt;b&gt;this&lt;/b&gt; right?"));
        assert!(page.contains("<strong>98%</strong>"));
        assert!(page.contains("<table>"));
        assert!(page.contains("href=\"https://example.org\""));
        assert!(!page.contains("<script>"));
        assert!(!page.contains("javascript:"));
        assert!(!page.contains("secret"));
        assert!(page.contains("share-page"));
        assert!(!page.contains("color-scheme:dark"));
        assert!(
            html("", &[row("user", "hi")], true)
                .unwrap()
                .contains("color-scheme:dark")
        );
        assert!(html("", &[], false).is_err());
    }

    #[test]
    fn every_message_is_shared_until_one_is_unticked() {
        let mut choice = ShareChoice::new(vec![
            row("user", "Align the reads"),
            row("assistant", "Mapped: **98%**."),
            row("user", "And the duplicates?"),
            row("assistant", "12% duplicates."),
        ]);
        // At first the page is the whole conversation, as it was before.
        assert_eq!(choice.count(), 4);
        assert_eq!(choice.chosen(&[]).len(), 4);
        assert_eq!(choice.count_line(), "4 of 4 selected");
        // A single message goes, its question or answer stays.
        choice.toggle(1);
        assert!(!choice.is_picked(1) && choice.is_picked(0));
        let said: Vec<_> = choice.chosen(&[]).into_iter().map(|row| row.text).collect();
        assert_eq!(
            said,
            ["Align the reads", "And the duplicates?", "12% duplicates."]
        );
        let page = html("Reads", &choice.chosen(&[]), false).unwrap();
        assert!(!page.contains("98%") && page.contains("12% duplicates."));
        // A row that is not there changes nothing.
        choice.toggle(9);
        assert!(!choice.is_picked(9));
        assert_eq!(choice.count_line(), "3 of 4 selected");
        // Clear selection leaves nothing to share; Select all brings all back.
        choice.set_all(false);
        assert_eq!(choice.count(), 0);
        assert!(html("Reads", &choice.chosen(&[]), false).is_err());
        choice.set_all(true);
        assert_eq!(choice.chosen(&[]).len(), choice.rows().len());
        choice.toggle(1);
        choice.toggle(1);
        assert!(choice.is_picked(1));
    }

    #[test]
    fn a_row_names_who_spoke_and_begins_the_message_on_one_line() {
        assert_eq!(speaker(&row("user", "x")), "You");
        assert_eq!(speaker(&row("assistant", "x")), "Wisp Science");
        assert_eq!(preview(&row("user", "  one\n\ntwo  "), &[]), "one two");
        let long = preview(&row("assistant", &"序列 ".repeat(200)), &[]);
        assert!(long.chars().count() <= 160);
        assert!(long.ends_with('…') && !long.ends_with(" …"));
    }

    #[test]
    fn masked_exports_use_selected_messages_and_keep_the_original() {
        let mut choice =
            ShareChoice::new(vec![row("user", "项目 ALICE"), row("assistant", "omitted")]);
        choice.toggle(1);
        let keywords = wisp_dto::share_redaction::parse_redact_keywords("Alice，项目,Alic");
        let title = redact_text("ALICE", &keywords);
        assert_eq!(preview(&choice.rows()[0], &keywords), "xxx xxx");
        assert_eq!(file_name(&title, Format::Png), "xxx.png");
        let chosen = choice.chosen(&keywords);
        assert_eq!(chosen.len(), 1);
        let page = html(&title, &chosen, false).unwrap();
        assert!(page.contains("xxx xxx") && !page.contains("ALICE") && !page.contains("omitted"));
        assert_eq!(choice.rows()[0].text, "项目 ALICE");
        let png = Format::Png
            .encode(&title, &chosen, false, ImageWidth::default())
            .unwrap();
        let (width, height) = crate::pdf_pages::png_size(&png).unwrap();
        assert_eq!(width, 840);
        assert!(height > 80);
        assert!(
            Format::Png
                .encode(
                    "",
                    &[row("user", &"data\n".repeat(600))],
                    false,
                    ImageWidth::default()
                )
                .is_err()
        );
    }

    #[test]
    fn share_image_width_uses_legacy_default_and_clamping() {
        for raw in ["", " ", "abc", "-320", "840.5", "4294967296"] {
            assert_eq!(ImageWidth::parse(raw), ImageWidth::default(), "{raw}");
        }
        for (raw, expected) in [
            (" 320 ", 320),
            ("0", 320),
            ("319", 320),
            ("1200", 1200),
            ("2401", 2400),
        ] {
            assert_eq!(ImageWidth::parse(raw).pixels(), expected, "{raw}");
        }
    }

    #[test]
    fn share_png_width_changes_pixels_and_reflows_text() {
        let rows = [row(
            "user",
            &"Shared research results must remain readable. ".repeat(25),
        )];
        let dimensions: Vec<_> = ["320", "840", "2400"]
            .into_iter()
            .map(|width| {
                let png = Format::Png
                    .encode("研究记录", &rows, false, ImageWidth::parse(width))
                    .unwrap();
                crate::pdf_pages::png_size(&png).unwrap()
            })
            .collect();
        assert_eq!(
            dimensions.iter().map(|size| size.0).collect::<Vec<_>>(),
            [320, 840, 2400]
        );
        assert!(dimensions[0].1 > dimensions[1].1 && dimensions[1].1 > dimensions[2].1);
    }

    #[test]
    fn share_width_keeps_the_wide_image_allocation_bounded() {
        // This fits the old height limit, but would exceed its pixel budget at
        // 2400 px. Fail before allocating a larger surface or dropping the tail.
        let rows = [row("user", &"results\n".repeat(200))];
        assert!(
            Format::Png
                .encode("", &rows, false, ImageWidth::parse("2400"))
                .is_err()
        );
        assert!(
            Format::Png
                .encode("", &rows, false, ImageWidth::default())
                .is_ok()
        );
    }

    #[test]
    fn share_width_does_not_change_html_or_redaction() {
        let choice = ShareChoice::new(vec![row("assistant", "**ALICE** results")]);
        let rows = choice.chosen(&["ALICE".into()]);
        let narrow = Format::Html
            .encode("xxx", &rows, false, ImageWidth::parse("320"))
            .unwrap();
        let wide = Format::Html
            .encode("xxx", &rows, false, ImageWidth::parse("2400"))
            .unwrap();
        assert_eq!(narrow, wide);
        assert!(
            String::from_utf8(narrow)
                .unwrap()
                .contains("<strong>xxx</strong>")
        );
        assert_eq!(choice.rows()[0].text, "**ALICE** results");
    }

    #[test]
    fn share_paged_png_respects_the_selected_width_on_every_page() {
        use std::io::{Cursor, Read};
        let rows = [row("user", &"研究结果\n".repeat(68))];
        let bytes = Format::Pages
            .encode("", &rows, false, ImageWidth::parse("320"))
            .unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        assert!(archive.len() > 1);
        for index in 0..archive.len() {
            let mut bytes = Vec::new();
            archive
                .by_index(index)
                .unwrap()
                .read_to_end(&mut bytes)
                .unwrap();
            assert_eq!(crate::pdf_pages::png_size(&bytes).unwrap().0, 320);
        }
    }

    #[test]
    fn a_page_is_offered_as_an_html_file() {
        assert_eq!(file_name("Read: counts", Format::Html), "Read- counts.html");
        assert_eq!(file_name("", Format::Html), "conversation.html");
    }

    #[test]
    fn a_saved_thinking_row_is_only_shared_when_selected() {
        let mut choice = ShareChoice::new(vec![
            row("reasoning", "consider <labels>"),
            row("assistant", "final answer"),
        ]);
        assert_eq!(choice.count(), 1);
        assert!(
            !html("", &choice.chosen(&[]), false)
                .unwrap()
                .contains("labels")
        );
        choice.toggle(0);
        let page = html("", &choice.chosen(&[]), false).unwrap();
        assert!(page.contains("consider &lt;labels&gt;") && page.contains("msg reasoning"));
    }

    #[test]
    fn paged_pngs_keep_the_last_line_and_do_not_split_glyphs() {
        use std::io::{Cursor, Read};
        let rows = [row("user", &"有一个结果\n".repeat(68))];
        let bytes = Format::Pages
            .encode("研究记录", &rows, true, ImageWidth::default())
            .unwrap();
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        assert!(zip.len() > 1);
        for index in 0..zip.len() {
            let name = format!("page-{:03}.png", index + 1);
            let mut bytes = Vec::new();
            zip.by_name(&name).unwrap().read_to_end(&mut bytes).unwrap();
            let mut reader = png::Decoder::new(Cursor::new(bytes)).read_info().unwrap();
            let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
            let info = reader.next_frame(&mut pixels).unwrap();
            assert_eq!(info.width, 840);
            assert_eq!(info.height, 1120);
            // Every 3:4 page has content and uncut top/bottom margins.
            assert!(pixels.iter().any(|v| *v != 32));
            assert!(pixels[..840 * 3 * 30].iter().all(|v| *v == 32));
            assert!(
                pixels[pixels.len() - 840 * 3 * 30..]
                    .iter()
                    .all(|v| *v == 32)
            );
        }
    }

    /// This stylesheet is the shared page's one source, so the test holds it
    /// to the page itself: the page carries it whole and needs nothing from
    /// the network, and every class the page is built from has a rule, so a
    /// renamed class cannot leave a part of the page unstyled.
    #[test]
    fn the_page_carries_a_stylesheet_for_every_part() {
        let rows = [
            row("user", "Question"),
            row("assistant", "Answer"),
            row("reasoning", "Thinking"),
        ];
        let page = html("Title", &rows, false).unwrap();
        assert!(page.contains(&format!("<style>{STYLE}")));
        assert!(!STYLE.contains("@import") && !STYLE.contains("url("));
        let mut classes: Vec<&str> = page
            .split("class=\"")
            .skip(1)
            .flat_map(|rest| rest[..rest.find('"').unwrap()].split_whitespace())
            .collect();
        classes.sort_unstable();
        classes.dedup();
        assert_eq!(
            classes,
            [
                "assistant",
                "assistant-wrap",
                "body",
                "md",
                "msg",
                "reasoning",
                "role",
                "share-foot",
                "share-head",
                "share-page",
                "thread",
                "user",
                "user-bubble",
            ]
        );
        for class in classes {
            let styled = STYLE.match_indices(&format!(".{class}")).any(|(at, _)| {
                !STYLE[at + class.len() + 1..]
                    .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            });
            assert!(styled, "the stylesheet has no rule for .{class}");
        }
    }
}
