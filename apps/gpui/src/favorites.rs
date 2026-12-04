//! Wording and small rules for favorites: passages, code and figures saved
//! from conversations into one library for every project. No graphics state.
use crate::i18n::tr;
use wisp_server::desktop::{LibraryItem, LibraryItemVersion};

/// Which kind of saved item a list shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Text,
    Code,
    Figures,
}

impl Filter {
    pub const ALL: [Filter; 4] = [Filter::All, Filter::Text, Filter::Code, Filter::Figures];

    pub fn label(self) -> &'static str {
        match self {
            Filter::All => tr("All"),
            Filter::Text => tr("Text"),
            Filter::Code => tr("Code"),
            Filter::Figures => tr("Figures"),
        }
    }

    /// The host's name for the kind; `None` asks for every kind.
    pub fn kind(self) -> Option<&'static str> {
        match self {
            Filter::All => None,
            Filter::Text => Some("text"),
            Filter::Code => Some("code"),
            Filter::Figures => Some("figure"),
        }
    }
}

/// What an item is, in a word or two.
pub fn kind_label(kind: &str, language: Option<&str>) -> String {
    match (
        kind,
        language
            .map(str::trim)
            .filter(|language| !language.is_empty()),
    ) {
        ("code", Some(language)) => crate::i18n::fill(tr("Code · {}"), &[&language]),
        ("code", None) => tr("Code").into(),
        ("figure", _) => tr("Figure").into(),
        _ => tr("Text").into(),
    }
}

pub fn icon(kind: &str) -> &'static str {
    match kind {
        "code" => "code",
        "figure" => "image",
        _ => "doc",
    }
}

/// Where an item came from, as its names were when it was saved.
pub fn source_line(project: &str, conversation: &str) -> String {
    match (project.trim(), conversation.trim()) {
        ("", "") => String::new(),
        (project, "") => project.to_owned(),
        ("", conversation) => conversation.to_owned(),
        (project, conversation) => format!("{project} · {conversation}"),
    }
}

/// The saved item that holds exactly this passage, if the conversation has
/// one. A message is saved whole, so its text is its identity.
pub fn saved_id<'a>(items: &'a [LibraryItem], text: &str) -> Option<&'a str> {
    items
        .iter()
        .find(|item| item.kind == "text" && item.source_path.is_none() && item.code == text)
        .map(|item| item.id.as_str())
}

/// Text saved before source positions were recorded can still be located.
/// A whole starred message is Markdown source; a selection is visible text.
pub fn find_passage(messages: &[(i64, String)], passage: &str) -> Option<i64> {
    let squash = |text: &str| {
        text.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
    };
    let needle = squash(passage);
    if needle.is_empty() {
        return None;
    }
    messages.iter().find_map(|(seq, source)| {
        if source == passage {
            return Some(*seq);
        }
        let visible = markdown::to_mdast(source, &markdown::ParseOptions::gfm())
            .ok()?
            .to_string();
        squash(&visible).contains(&needle).then_some(*seq)
    })
}

/// Whether an item is words that can go into the message box. A figure is
/// not.
pub fn has_text(kind: &str) -> bool {
    kind != "figure"
}

/// An item's body as Markdown: prose as it is, code inside a fence that no
/// run of backticks in the code can close early.
pub fn as_markdown(kind: &str, language: Option<&str>, body: &str) -> String {
    if kind != "code" {
        return body.to_owned();
    }
    let longest = body
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    let fence = "`".repeat(longest.max(2) + 1);
    let language = language.unwrap_or_default().trim();
    format!(
        "{fence}{language}\n{}\n{fence}",
        body.trim_end_matches('\n')
    )
}

/// Whether an item's code can be edited into versions: code, and the code
/// that made a figure when it has any. A passage stays as it was saved, as
/// in the WebView.
pub fn has_versions(kind: &str, code: &str) -> bool {
    match kind {
        "code" => true,
        "figure" => !code.trim().is_empty(),
        _ => false,
    }
}

/// A version as its button names it: "v1 · Original", "v2".
pub fn version_label(version: &LibraryItemVersion) -> String {
    if version.version_number == 1 {
        format!("v1 · {}", tr("Original"))
    } else {
        format!("v{}", version.version_number)
    }
}

/// The version shown when an item's versions are read: the newest.
pub fn newest(versions: &[LibraryItemVersion]) -> usize {
    versions.len().saturating_sub(1)
}

/// Whether the editor holds something to save as a new version: words
/// that differ from the version it started from.
pub fn edit_to_save(started_from: &str, draft: &str) -> bool {
    !draft.trim().is_empty() && draft != started_from
}

/// What Insert into chat puts into the message box: the WebView's request
/// to run this version again, naming the item and the version so the
/// answer can be traced back to them, and the code fenced below it.
pub fn rerun_request(title: &str, version: &LibraryItemVersion) -> String {
    format!(
        "{}\n{}",
        crate::i18n::fill(
            tr("Please re-run version v{} of the starred item \"{}\" (library item {}):"),
            &[&version.version_number, &title, &version.item_id],
        ),
        as_markdown("code", version.language.as_deref(), version.code.trim_end())
    )
}

/// Whether a project file can be saved as a figure, by its name. The host
/// decides for good; this only hides the button where it cannot work.
pub fn is_image(path: &str) -> bool {
    let extension = path
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    path.contains('.')
        && matches!(
            extension.as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_passages_reveal_visible_markdown_and_ignore_link_destinations() {
        let messages = [
            (3, "[样本](https://example.org/root)".into()),
            (7, "根 **表皮**\n\n细胞 β".into()),
            (10, "根表皮细胞 β".into()),
        ];
        assert_eq!(find_passage(&messages, "根 表皮\n细胞"), Some(7));
        assert_eq!(find_passage(&messages, "example.org"), None);
        assert_eq!(find_passage(&messages, &messages[0].1), Some(3));
        assert_eq!(find_passage(&messages, " "), None);
    }

    fn item(id: &str, kind: &str, code: &str) -> LibraryItem {
        LibraryItem {
            id: id.into(),
            kind: kind.into(),
            title: code.lines().next().unwrap_or_default().into(),
            language: None,
            code: code.into(),
            content_type: None,
            source_project_id: "p".into(),
            source_project_name: "P".into(),
            source_session_id: "s".into(),
            source_session_title: "S".into(),
            source_path: None,
            created_at: 0,
        }
    }

    #[test]
    fn a_message_is_known_as_saved_by_its_exact_text() {
        let items = [
            item("code", "code", "the finding"),
            item("text", "text", "the finding"),
            item("other", "text", "something else"),
        ];
        assert_eq!(saved_id(&items, "the finding"), Some("text"));
        assert_eq!(saved_id(&items, "the finding "), None);
        assert_eq!(saved_id(&[], "the finding"), None);
    }

    #[test]
    fn items_are_labelled_by_kind_and_source() {
        assert_eq!(kind_label("code", Some(" python ")), "Code · python");
        assert_eq!(kind_label("code", Some(" ")), "Code");
        assert_eq!(kind_label("figure", Some("r")), "Figure");
        assert_eq!(kind_label("text", None), "Text");
        assert_eq!(source_line("Lab", "Kinase screen"), "Lab · Kinase screen");
        assert_eq!(source_line("Lab", " "), "Lab");
        assert_eq!(source_line("", ""), "");
        assert_eq!(Filter::Figures.kind(), Some("figure"));
        assert_eq!(Filter::All.kind(), None);
        assert!(has_text("code") && has_text("text") && !has_text("figure"));
    }

    #[test]
    fn code_is_fenced_past_any_backticks_it_contains() {
        assert_eq!(as_markdown("text", None, "**bold**"), "**bold**");
        assert_eq!(
            as_markdown("code", Some("python"), "print(1)\n"),
            "```python\nprint(1)\n```"
        );
        let nested = "```r\nplot(x)\n```";
        let fenced = as_markdown("code", None, nested);
        assert!(fenced.starts_with("````\n") && fenced.ends_with("\n````"));
        assert!(fenced.contains(nested));
    }

    fn version(number: i64, code: &str) -> LibraryItemVersion {
        LibraryItemVersion {
            id: format!("v{number}"),
            item_id: "item-1".into(),
            version_number: number,
            parent_version_id: None,
            language: Some("python".into()),
            code: code.into(),
            origin: if number == 1 { "original" } else { "edit" }.into(),
            created_at: number,
        }
    }

    #[test]
    fn versions_are_named_the_newest_shown_and_an_edit_saved_only_when_changed() {
        let versions = [version(1, "print(1)"), version(2, "print(2)")];
        assert_eq!(version_label(&versions[0]), "v1 · Original");
        assert_eq!(version_label(&versions[1]), "v2");
        assert_eq!(newest(&versions), 1);
        assert_eq!(newest(&[]), 0);
        assert!(!edit_to_save("print(2)", "print(2)"));
        assert!(!edit_to_save("print(2)", "  \n"));
        assert!(edit_to_save("print(2)", "print(3)"));
        assert!(has_versions("code", ""));
        assert!(has_versions("figure", "plot(x)") && !has_versions("figure", " "));
        assert!(!has_versions("text", "a passage"));
    }

    #[test]
    fn insert_into_chat_asks_to_rerun_the_version_with_its_code() {
        let request = rerun_request("Normalise counts", &version(2, "x = 1\n\n"));
        assert_eq!(
            request,
            "Please re-run version v2 of the starred item \"Normalise counts\" \
             (library item item-1):\n```python\nx = 1\n```"
        );
    }

    #[test]
    fn only_image_files_are_offered_as_figures() {
        for path in ["figs/plot.png", "a.JPG", "x.y.webp", "logo.svg"] {
            assert!(is_image(path), "{path}");
        }
        for path in ["notes.txt", "png", "figs/plot", "data.csv", ""] {
            assert!(!is_image(path), "{path}");
        }
    }
}
