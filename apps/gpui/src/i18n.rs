//! The interface in English and Chinese. The English text is written where
//! it is used and is also the key: `tr("Send")` returns it unchanged in
//! English and looks its translation up in Chinese, falling back to the
//! English when there is none yet. No graphics state; the language in use
//! is one value for the whole app.
use std::{
    collections::HashMap,
    sync::{
        OnceLock,
        atomic::{AtomicU8, Ordering},
    },
};

/// The language the interface is in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Locale {
    #[default]
    En,
    Zh,
}

/// What the user chose in Settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    /// Whatever the system is set to.
    #[default]
    System,
    English,
    Chinese,
}

impl Language {
    pub const ALL: [Language; 3] = [Language::System, Language::English, Language::Chinese];

    /// Each language is named in itself, so it can be found by someone who
    /// cannot read the one that is showing.
    pub fn label(self) -> &'static str {
        match self {
            Language::System => "System",
            Language::English => "English",
            Language::Chinese => "中文",
        }
    }

    /// The word it is saved as.
    pub fn key(self) -> &'static str {
        match self {
            Language::System => "system",
            Language::English => "en",
            Language::Chinese => "zh",
        }
    }

    /// Reads a saved choice; anything else follows the system.
    pub fn from_key(key: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|choice| choice.key() == key.trim())
            .unwrap_or_default()
    }

    /// The language to show for this choice on a system set to `system`
    /// (a tag such as `zh-Hans-CN` or `en_US.UTF-8`).
    pub fn locale(self, system: Option<&str>) -> Locale {
        match self {
            Language::English => Locale::En,
            Language::Chinese => Locale::Zh,
            Language::System => match system {
                Some(tag)
                    if tag
                        .trim()
                        .split(['-', '_', '.', '@'])
                        .next()
                        .is_some_and(|language| language.eq_ignore_ascii_case("zh")) =>
                {
                    Locale::Zh
                }
                _ => Locale::En,
            },
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

/// Sets the language for everything drawn from now on.
pub fn set(locale: Locale) {
    CURRENT.store(locale as u8, Ordering::Relaxed);
}

pub fn current() -> Locale {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Locale::Zh,
        _ => Locale::En,
    }
}

/// Applies the user's choice. Explicit choices never need a system query.
pub fn apply(choice: Language) {
    let system = (choice == Language::System).then(system_language).flatten();
    set(choice.locale(system.as_deref()));
}

/// Application-wide language preference. A delayed read from any project must
/// not undo a newer choice/import in another. Every queued save owns a ticket;
/// closing its originating window must still finish that ticket.
#[derive(Default)]
pub struct Preference {
    pub choice: Language,
    pub error: Option<String>,
    revision: u64,
    pending: std::collections::HashSet<u64>,
}
impl Preference {
    pub fn version(&self) -> u64 {
        self.revision
    }
    pub fn begin_read(&self) -> Option<u64> {
        (self.pending.is_empty() && self.error.is_none()).then_some(self.revision)
    }
    pub fn accept_read(&mut self, ticket: u64, choice: Language) -> bool {
        if self.begin_read() != Some(ticket) {
            return false;
        }
        self.choice = choice;
        true
    }
    pub fn choose(&mut self, choice: Language) -> u64 {
        self.revision = self.revision.wrapping_add(1);
        self.choice = choice;
        self.error = None;
        self.pending.insert(self.revision);
        self.revision
    }
    pub fn saved(&mut self, ticket: u64, result: Result<(), String>) -> bool {
        let current = self.pending.remove(&ticket) && ticket == self.revision;
        if current {
            self.error = result.err();
        }
        current
    }
    pub fn imported(&mut self) {
        // A native edit already queued for storage outranks a legacy import.
        if self.begin_read().is_some() {
            self.revision = self.revision.wrapping_add(1);
        }
    }
}

/// Native display language takes priority over POSIX environment fallback. The
/// first display language decides: Chinese is supported, all others use English.
fn system_language() -> Option<String> {
    let native: Option<String>;
    #[cfg(windows)]
    {
        use windows::{
            Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME},
            core::PWSTR,
        };
        native = windows_language_with(|buffer, count, length| {
            // The helper sizes the writable buffer and keeps both output scalars
            // alive for this call. The first call passes a null buffer and size 0.
            unsafe {
                GetUserPreferredUILanguages(
                    MUI_LANGUAGE_NAME,
                    count,
                    buffer.map(|bytes| PWSTR(bytes.as_mut_ptr())),
                    length,
                )
                .is_ok()
            }
        });
    }
    #[cfg(target_os = "macos")]
    {
        native = objc2_foundation::NSLocale::preferredLanguages()
            .firstObject()
            .map(|tag| tag.to_string());
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        native = None;
    }
    system_language_from(native.as_deref(), |key| std::env::var(key).ok())
}

fn system_language_from(
    native: Option<&str>,
    mut environment: impl FnMut(&str) -> Option<String>,
) -> Option<String> {
    if let Some(tag) = native.map(str::trim).filter(|tag| !tag.is_empty()) {
        return Some(tag.to_owned());
    }
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|key| environment(key))
        .map(|tag| tag.trim().to_owned())
        .find(|tag| !tag.is_empty())
}

/// Two-call Windows MULTI_SZ query, injectable so tests never read/change the
/// developer's OS preferences. Retry once if preferences change between calls.
#[cfg(any(windows, test))]
fn windows_language_with(
    mut query: impl FnMut(Option<&mut [u16]>, &mut u32, &mut u32) -> bool,
) -> Option<String> {
    for _ in 0..2 {
        let (mut count, mut length) = (0, 0);
        if !query(None, &mut count, &mut length) || !(2..=65_536).contains(&length) {
            return None;
        }
        let mut buffer = vec![0; length as usize];
        if !query(Some(&mut buffer), &mut count, &mut length) {
            continue;
        }
        let data = buffer.get(..length as usize)?;
        if count == 0 || !data.ends_with(&[0, 0]) {
            return None;
        }
        let first = data.split(|unit| *unit == 0).next()?;
        let tag = String::from_utf16(first).ok()?;
        return (!tag.trim().is_empty()).then(|| tag.trim().to_owned());
    }
    None
}

/// `text` in the language in use.
pub fn tr(text: &'static str) -> &'static str {
    in_locale(current(), text)
}

/// `text` in `locale`: itself in English, and in Chinese its translation
/// or, when there is none yet, itself.
pub fn in_locale(locale: Locale, text: &'static str) -> &'static str {
    match locale {
        Locale::En => text,
        Locale::Zh => chinese().get(text).copied().unwrap_or(text),
    }
}

/// `template`, already in the language in use (`fill(tr("…"), …)`), with
/// `values` set into it: each `{}`
/// takes the next value, and `{0}`, `{1}` take one by position, so a
/// translation may put them in another order. A place with no value for it
/// is left as written.
pub fn fill(template: &str, values: &[&dyn std::fmt::Display]) -> String {
    let mut filled = String::with_capacity(template.len() + 16);
    let mut next = 0;
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        filled.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            rest = &rest[open..];
            break;
        };
        let place = &after[..close];
        let value = match place {
            "" => {
                next += 1;
                values.get(next - 1)
            }
            numbered => numbered.parse::<usize>().ok().and_then(|at| values.get(at)),
        };
        match value {
            Some(value) => filled.push_str(&value.to_string()),
            None => filled.push_str(&rest[open..open + close + 2]),
        }
        rest = &after[close + 1..];
    }
    filled.push_str(rest);
    filled
}

/// A message the host wrote, such as a refusal, in the language in use:
/// its translation when the table has this exact message, else itself.
/// Messages that carry a value (a path, an address) stay as written.
pub fn host(message: &str) -> String {
    host_in(current(), message)
}

fn host_in(locale: Locale, message: &str) -> String {
    match locale {
        Locale::En => message.to_owned(),
        Locale::Zh => chinese()
            .get(message)
            .map_or_else(|| message.to_owned(), |zh| (*zh).to_owned()),
    }
}

fn chinese() -> &'static HashMap<&'static str, &'static str> {
    static TABLE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    TABLE.get_or_init(|| crate::i18n_zh::ZH.iter().copied().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n_zh::ZH;

    #[test]
    fn mcp_working_folder_notices_have_chinese_translations() {
        for text in [
            "Working folder",
            "Optional folder for this program. Spaces need no quotes; leave empty to use the app's working folder.",
            "Enter a working folder without control characters, up to 8192 bytes",
        ] {
            assert_ne!(in_locale(Locale::Zh, text), text);
        }
    }

    #[test]
    fn native_pet_notices_have_chinese_translations() {
        for key in [
            "Wisp pet",
            "Running: {}",
            "Could not show desktop pet: {}",
            "An animated companion that walks and looks toward the pointer when idle. On Windows, a separate desktop pet follows all projects and background runs; drag it to move it or click when it needs you to open that conversation.",
        ] {
            assert_ne!(host_in(Locale::Zh, key), key);
        }
    }

    #[test]
    fn project_resume_choices_have_chinese_translations() {
        for key in [
            "Resume the last conversation when opening a project",
            "Reopen the most recently active conversation with a user message. Unused drafts and archived conversations stay closed.",
            "Resuming a project conversation",
        ] {
            assert_ne!(host_in(Locale::Zh, key), key);
        }
    }

    #[test]
    fn notification_sound_import_notices_have_chinese_translations() {
        for key in [
            "Could not preview sound: {}",
            "Windows could not play that sound; it may be muted or unavailable.",
            "The selected system sound file is unavailable.",
            "Notifications and sounds",
            "Notification sound",
            "Instant message sound",
            "Mail sound",
            "Reminder sound",
            "Text message sound",
            "System asterisk",
            "System exclamation",
            "System notification",
        ] {
            assert_ne!(host_in(Locale::Zh, key), key);
        }
    }

    #[test]
    fn native_appearance_import_notices_have_chinese_translations() {
        for key in [
            "Appearance, palettes and fonts",
            "Send key",
            "Custom theme CSS is not supported by the native desktop and is not imported.",
            "The chosen text size, from 0 to 30 pixels; controls stay at least 8 pixels for readability.",
            "The chosen code size, from 0 to 30 pixels; code stays at least 1 pixel.",
        ] {
            assert_ne!(host_in(Locale::Zh, key), key);
        }
    }

    #[test]
    fn selection_popup_notices_have_chinese_translations() {
        for key in [
            "Selection quick actions",
            "Show actions when selecting text. When off, right-click a selection in chat or a file preview; local files also offer actions in More.",
        ] {
            assert_ne!(host_in(Locale::Zh, key), key);
        }
    }

    #[test]
    fn builtin_literature_notices_have_chinese_translations() {
        for text in [
            "Research literature",
            wisp_dto::native_quick_actions::LITERATURE_DESCRIPTION,
            wisp_dto::native_quick_actions::LITERATURE_PROMPT,
            "Literature review prepared in this conversation. Review the request, then send it when ready.",
            "Quotes selected text and attaches literature-review in this conversation; send when ready.",
            "Built-in quick actions cannot be removed; disable them instead",
        ] {
            assert_ne!(host_in(Locale::Zh, text), text, "{text}");
        }
    }

    #[test]
    fn builtin_workflow_notices_have_chinese_translations() {
        for text in [
            "Make an editable copy",
            "{} (copy)",
            "Built-in",
            "Built-in workflows cannot be changed; make a copy first",
            "Built-in workflows cannot be removed",
            "A workflow task has an invalid or duplicate identifier",
        ] {
            assert_ne!(host_in(Locale::Zh, text), text, "{text}");
        }
    }

    #[test]
    fn quick_metadata_notices_have_chinese_translations() {
        for text in [
            "Shown in menus; never added to the request.",
            "Action icon",
            "Default icon",
            "Enabled",
            "A quick action description is at most 4000 characters",
            "A quick action icon must be a name of at most 64 lowercase letters, digits or hyphens",
            "This quick action is disabled",
        ] {
            assert_ne!(host_in(Locale::Zh, text), text, "{text}");
        }
    }

    #[test]
    fn quick_selection_notices_have_chinese_translations() {
        for text in [
            "Quick actions on selected text",
            "Starts a workflow on the selected text",
            "Add quick actions in Settings.",
            "Preparing workflow…",
            "Workflow prepared in a new conversation; your current draft was kept.",
            "Select some text before running this Quick Action.",
            "The selection is too long for a Quick Action (maximum 6000 characters).",
            "The selection source is too long for a Quick Action (maximum 4096 characters).",
        ] {
            assert_eq!(host_in(Locale::En, text), text);
            assert_ne!(host_in(Locale::Zh, text), text, "{text}");
        }
    }

    #[test]
    fn workflow_description_notices_have_chinese_translations() {
        for text in [
            "Optional: describe this workflow for browsing and search, up to 4000 characters.",
            "A workflow description is at most 4000 characters",
            "Description, goal, context, approval and each task with what it needs, may do, its expert, model or ACP agent, worktree, token budget and time limit.",
        ] {
            assert_eq!(host_in(Locale::En, text), text);
            assert_ne!(host_in(Locale::Zh, text), text, "{text}");
        }
    }

    #[test]
    fn html_document_preview_notices_have_chinese_translations() {
        for message in [
            "HTML page exceeds the 32 MiB preview limit; open a smaller page.",
            "HTML page exceeds the native preview limits; view its source instead.",
            "A page image is external, invalid, or exceeds the preview limits; its alternative text is shown.",
            "HTML page is not UTF-8 text",
            "Document grew beyond the 32 MiB preview limit; reopen a smaller file.",
            "Cannot preview this HTML page: {}",
            "Native page preview with embedded, file and HTTP images. Scripts, interactive controls and styles are not supported.",
        ] {
            assert_eq!(host_in(Locale::En, message), message);
            assert_ne!(host_in(Locale::Zh, message), message, "{message}");
        }
    }

    #[test]
    fn share_export_notices_have_chinese_translations() {
        for message in [
            "Export notes",
            "Shared content Markdown could not be parsed; its attachments are not shown.",
            "A shared content attachment is missing, invalid, or exceeds the preview limits; its alternative text is shown.",
            "A referenced shared content image is unavailable, unsupported, or exceeds the preview limits; its alternative text is shown.",
            "This shared content figure is invalid, unsupported, or exceeds the preview limits.",
            "Shared content HTML is static: scripts, interactive controls, styles and network images are not supported.",
            "Shared content HTML is static: scripts, interactive controls, and styles are not supported.",
            "A shared content HTML image is external, invalid, or exceeds the preview limits; its alternative text is shown.",
            "Shared content HTML exceeds the preview limits; its source is shown as text.",
        ] {
            assert_eq!(host_in(Locale::En, message), message);
            assert_ne!(host_in(Locale::Zh, message), message, "{message}");
        }
    }

    #[test]
    fn office_images_notices_have_chinese_translations() {
        for text in [
            "Cannot preview this document: {}",
            "Cannot preview this document",
            "This document exceeds the native preview limits.",
            "Document exceeds the 32 MiB preview limit.",
            "Document text, tables and embedded pictures. Original page layout and interactive content are not shown.",
            "Large document: only a bounded preview is shown.",
            "Some pictures are external, missing or unsupported; their alternative text is shown.",
        ] {
            assert_ne!(host_in(Locale::Zh, text), text, "{text}");
        }
    }

    #[test]
    fn delimited_selection_notices_have_chinese_translations() {
        for text in [
            "Copy cell value",
            "Select a cell to inspect its full value.",
            "Read {} rows × {} columns",
            "Large table: only a bounded preview is shown.",
            "Source cell values, including whitespace; formula-like text remains literal.",
            "The source was cut at the preview limit; only complete records are shown.",
        ] {
            assert_ne!(host_in(Locale::Zh, text), text, "{text}");
        }
    }

    #[test]
    fn sequence_selection_notices_have_chinese_translations() {
        for text in [
            "Sequence rows {}–{}",
            "Copy selected FASTA",
            "Alignment columns {}–{}",
            "Drag or Shift-click to select residues; Shift+arrows extends, Ctrl/Cmd+A selects the preview.",
        ] {
            assert_ne!(host_in(Locale::Zh, text), text, "{text}");
        }
    }

    #[test]
    fn pdf_selection_notices_have_chinese_translations() {
        for text in [
            "Copy selected text",
            "No selectable text on this page. OCR is not available.",
            "Some PDF text is unavailable or exceeds the preview limit; selections may be incomplete.",
            "Drag across text to select; Shift-click extends, Ctrl/Cmd+A selects the loaded pages.",
        ] {
            assert_ne!(host_in(Locale::Zh, text), text, "{text}");
        }
    }

    #[test]
    fn workbook_preview_notices_have_chinese_translations() {
        for text in [
            "Copy selected cells",
            "Drag or Shift-click to select cells; Shift+arrows extends, Ctrl/Cmd+A selects the preview.",
            "The selected cells are too large; select a smaller range.",
            "Loading workbook…",
            "Saved cell values; formulas are shown without recalculation.",
            "Large workbook: only a bounded preview is shown.",
            "{} rows × {} columns",
            "Copy cell value or formula",
            "Merged range: {}",
            "Invalid or overlapping merged ranges were adjusted for this preview.",
            "Open link",
            "Select a cell to inspect its value or formula.",
            "Workbook exceeds the 32 MiB preview limit.",
            "Workbook archive exceeds the preview limits.",
            "Workbook archive is incomplete.",
            "Cannot preview this workbook",
            "Workbook contains no worksheets.",
            "This worksheet could not be read.",
            "Workbook parser could not read this file.",
            "Binary workbook could not be read within the preview limits.",
            "Workbook number formats exceed the preview limits.",
            "Unsupported workbook format.",
            "Invalid worksheet repeat or span count.",
            "Invalid worksheet XML.",
            "Unsupported worksheet XML declaration.",
        ] {
            assert!(
                ZH.iter()
                    .any(|(english, chinese)| *english == text && *chinese != text),
                "{text}"
            );
        }
    }

    #[test]
    fn notebook_preview_notices_have_chinese_translations() {
        for message in [
            "This notebook has no cells.",
            "Notebook exceeds the 32 MiB preview limit; open a smaller notebook.",
            "Invalid notebook JSON",
            "Notebook has no cells array",
            "Notebook is not UTF-8 text",
            "Remaining notebook cells and outputs exceed the preview limit.",
            "Notebook Markdown could not be parsed; its attachments are not shown.",
            "A notebook attachment is missing, invalid, or exceeds the preview limits; its alternative text is shown.",
            "A referenced notebook image is unavailable, unsupported, or exceeds the preview limits; its alternative text is shown.",
            "A notebook HTML image is external, invalid, or exceeds the preview limits; its alternative text is shown.",
            "Notebook HTML exceeds the preview limits; its source is shown as text.",
            "Notebook HTML is static: scripts, interactive controls, styles and network images are not supported.",
            "This notebook figure is invalid, unsupported, or exceeds the preview limits.",
            "This notebook output requires an unsupported renderer or exceeds the preview limits. Only its plain text is shown when available.",
        ] {
            assert_eq!(host_in(Locale::En, message), message);
            assert_ne!(host_in(Locale::Zh, message), message, "{message}");
        }
    }

    #[test]
    fn a_host_message_is_translated_when_the_table_has_it_exactly() {
        let refusal = "This decision model service needs an API key.";
        assert_eq!(host_in(Locale::En, refusal), refusal);
        assert_eq!(
            host_in(Locale::Zh, refusal),
            "此决策模型服务需要 API 密钥。"
        );
        assert_eq!(
            host_in(Locale::Zh, "The model did not return a draft"),
            "模型没有返回草稿"
        );
        // One that carries a value is left as the host wrote it.
        let named = "not a host: host is not a valid domain or URL";
        assert_eq!(host_in(Locale::Zh, named), named);
        // Text the app already put in Chinese goes through unchanged.
        assert_eq!(host_in(Locale::Zh, "模型没有返回草稿"), "模型没有返回草稿");
    }

    #[test]
    fn native_language_preference_rejects_other_windows_stale_reads_and_delayed_writes() {
        let mut preference = Preference::default();
        let first_window = preference.begin_read().unwrap();
        let second_window = preference.begin_read().unwrap();
        assert!(preference.accept_read(first_window, Language::English));
        let first_write = preference.choose(Language::Chinese);
        let last_write = preference.choose(Language::English);
        assert!(!preference.accept_read(second_window, Language::System));
        assert_eq!(preference.begin_read(), None);
        // UI completion can arrive out of order even though storage is ordered.
        assert!(preference.saved(last_write, Ok(())));
        assert_eq!(preference.begin_read(), None);
        assert!(!preference.saved(first_write, Err("earlier failure".into())));
        assert_eq!(preference.choice, Language::English);
        assert!(preference.error.is_none());
        assert!(preference.begin_read().is_some());
        assert!(!preference.accept_read(second_window, Language::Chinese));
        assert!(!preference.saved(last_write, Err("duplicate completion".into())));
        assert!(preference.error.is_none());
    }

    #[test]
    fn native_language_failure_keeps_unsaved_choice_visible_and_can_be_retried() {
        let mut preference = Preference::default();
        let ticket = preference.choose(Language::Chinese);
        // No originating window is involved in completing the shared ticket.
        assert!(preference.saved(ticket, Err("disk unavailable".into())));
        assert_eq!(preference.choice, Language::Chinese);
        assert_eq!(preference.error.as_deref(), Some("disk unavailable"));
        assert_eq!(preference.begin_read(), None);
        preference.imported();
        assert_eq!(preference.version(), ticket);
        let retry = preference.choose(Language::Chinese);
        assert!(preference.error.is_none());
        assert!(preference.saved(retry, Ok(())));
        let read = preference.begin_read().unwrap();
        assert!(preference.accept_read(read, Language::Chinese));
        assert!(preference.error.is_none());
    }

    #[test]
    fn native_language_import_invalidates_all_old_reads_but_never_a_pending_native_choice() {
        let mut preference = Preference::default();
        let old = preference.begin_read().unwrap();
        preference.imported();
        assert!(!preference.accept_read(old, Language::English));
        let imported = preference.begin_read().unwrap();
        assert!(preference.accept_read(imported, Language::Chinese));
        let native = preference.choose(Language::System);
        preference.imported();
        assert!(!preference.accept_read(imported, Language::Chinese));
        assert_eq!(preference.version(), native);
        assert!(preference.saved(native, Ok(())));
        assert_eq!(preference.choice, Language::System);
    }

    #[test]
    fn native_language_takes_priority_and_environment_fallback_is_ordered() {
        assert_eq!(
            system_language_from(Some(" zh-Hans-CN "), |_| panic!(
                "native UI preference wins"
            )),
            Some("zh-Hans-CN".into())
        );
        assert_eq!(
            system_language_from(Some("en-US"), |_| Some("zh-CN".into())),
            Some("en-US".into())
        );
        let fallback = |key: &str| {
            Some(
                match key {
                    "LC_ALL" => " ",
                    "LC_MESSAGES" => " zh_TW.UTF-8 ",
                    _ => "en_US",
                }
                .into(),
            )
        };
        assert_eq!(
            system_language_from(None, fallback),
            Some("zh_TW.UTF-8".into())
        );
        assert_eq!(
            system_language_from(Some(""), |key| Some(
                if key == "LC_ALL" { "C" } else { "zh-CN" }.into()
            )),
            Some("C".into())
        );
        assert_eq!(system_language_from(None, |_| None), None);
        for tag in ["zh", "ZH_hant_TW", "zh-Hans-CN", " zh_CN.UTF-8 "] {
            assert_eq!(Language::System.locale(Some(tag)), Locale::Zh);
        }
        for tag in ["zhang", "zhuang", "en-US", "C.UTF-8", "ja-JP", ""] {
            assert_eq!(Language::System.locale(Some(tag)), Locale::En);
        }
    }

    #[test]
    fn native_language_windows_query_reads_first_display_language_and_retries_changed_size() {
        let data: Vec<u16> = "zh-Hant-TW\0en-US\0\0".encode_utf16().collect();
        let mut calls = 0;
        let language = windows_language_with(|buffer, count, length| {
            calls += 1;
            *count = 2;
            *length = data.len() as u32;
            if let Some(buffer) = buffer {
                if calls == 2 {
                    return false;
                } // language list changed after sizing
                buffer.copy_from_slice(&data);
            }
            true
        });
        assert_eq!(calls, 4);
        assert_eq!(language.as_deref(), Some("zh-Hant-TW"));
        assert_eq!(Language::System.locale(language.as_deref()), Locale::Zh);
    }

    #[test]
    fn native_language_windows_query_rejects_failed_oversized_or_malformed_answers() {
        assert_eq!(windows_language_with(|_, _, _| false), None);
        assert_eq!(
            windows_language_with(|_, _, size| {
                *size = u32::MAX;
                true
            }),
            None
        );
        for data in [
            vec![0, 0],
            vec![0xd800, 0, 0],
            vec![b'e' as u16, b'n' as u16, 0],
        ] {
            assert_eq!(
                windows_language_with(|buffer, count, size| {
                    *count = 1;
                    *size = data.len() as u32;
                    if let Some(buffer) = buffer {
                        buffer.copy_from_slice(&data);
                    }
                    true
                }),
                None
            );
        }
        assert_eq!(
            windows_language_with(|buffer, count, size| {
                *count = 1;
                *size = if buffer.is_some() { 100 } else { 4 }; // invalid returned size
                true
            }),
            None
        );
        let mut calls = 0;
        assert_eq!(
            windows_language_with(|buffer, count, size| {
                calls += 1;
                *count = 1;
                *size = 10;
                buffer.is_none() // both fetch attempts fail
            }),
            None
        );
        assert_eq!(calls, 4);
    }

    #[test]
    fn a_choice_is_saved_read_back_and_resolved_against_the_system() {
        for choice in Language::ALL {
            assert_eq!(Language::from_key(choice.key()), choice);
        }
        assert_eq!(Language::from_key("klingon"), Language::System);
        assert_eq!(Language::System.locale(Some("zh-Hans-CN")), Locale::Zh);
        assert_eq!(Language::System.locale(Some("ZH_TW.UTF-8")), Locale::Zh);
        assert_eq!(Language::System.locale(Some("en-US")), Locale::En);
        assert_eq!(Language::System.locale(Some("ja-JP")), Locale::En);
        assert_eq!(Language::System.locale(None), Locale::En);
        // A choice outranks the system.
        assert_eq!(Language::English.locale(Some("zh-CN")), Locale::En);
        assert_eq!(Language::Chinese.locale(Some("en-US")), Locale::Zh);
    }

    #[test]
    fn text_is_itself_in_english_and_translated_or_itself_in_chinese() {
        assert_eq!(in_locale(Locale::En, "Send"), "Send");
        assert_eq!(in_locale(Locale::Zh, "Send"), "发送");
        assert_eq!(
            in_locale(Locale::Zh, "No such text anywhere"),
            "No such text anywhere"
        );
    }

    #[test]
    fn the_table_has_each_text_once_and_says_something_for_it() {
        let mut seen = std::collections::HashSet::new();
        for (english, chinese) in ZH {
            assert!(seen.insert(*english), "listed twice: {english}");
            assert!(!chinese.trim().is_empty(), "no translation: {english}");
            // A translation that is the English again is a missing one.
            assert_ne!(english, chinese, "not translated: {english}");
            // What the English ends a sentence or opens a dialog with, the
            // Chinese does too.
            assert_eq!(
                english.ends_with('…'),
                chinese.ends_with('…'),
                "ellipsis differs: {english}"
            );
        }
    }

    #[test]
    fn values_are_set_into_a_sentence_in_order_or_by_position() {
        assert_eq!(fill("Context {}%", &[&42]), "Context 42%");
        assert_eq!(
            fill("{} could not be read: {}", &[&"a.txt", &"denied"]),
            "a.txt could not be read: denied"
        );
        // A translation may turn the order round.
        assert_eq!(
            fill("{1} 中的 {0}", &[&"file", &"folder"]),
            "folder 中的 file"
        );
        // Too few values, or a brace that is not a place, is left alone.
        assert_eq!(fill("{} and {}", &[&"one"]), "one and {}");
        assert_eq!(fill("a { b", &[&1]), "a { b");
        assert_eq!(fill("{name}", &[&1]), "{name}");
        assert_eq!(fill("plain", &[]), "plain");
    }

    #[test]
    fn counts_and_sentences_with_values_read_in_chinese() {
        let zh = |text| in_locale(Locale::Zh, text);
        // A count says its number before the noun, whatever the English plural.
        assert_eq!(fill(zh("1 file"), &[]), "1 个文件");
        assert_eq!(fill(zh("{} files"), &[&4]), "4 个文件");
        assert_eq!(fill(zh("{} min {} s"), &[&3, &"05"]), "3 分 05 秒");
        // Where Chinese puts the whole first, the values go by position.
        assert_eq!(fill(zh("{} on of {}"), &[&2, &3]), "共 3 个，2 个开启");
        assert_eq!(
            fill(zh("{} checked of {}"), &[&1, &2]),
            "共 2 个，1 个已检查"
        );
        assert_eq!(
            fill(
                zh("{} is in {} in the project folder. Nothing was erased."),
                &[&"a.txt", &".trash"]
            ),
            "a.txt 已在项目文件夹的 .trash 中。没有删除任何内容。"
        );
        assert_eq!(
            fill(
                zh("{} messages, about {} tokens by length."),
                &[&13, &"4.3k"]
            ),
            "13 条消息，按长度估算约 4.3k 个 token。"
        );
    }

    #[test]
    fn a_translated_sentence_takes_the_values_its_english_takes() {
        let places = |text: &str| text.matches('{').count();
        for (english, chinese) in ZH {
            assert_eq!(places(english), places(chinese), "places differ: {english}");
        }
    }

    /// Every text the app passes to `tr` has a translation, so a new
    /// string cannot be added in one language only.
    #[test]
    fn every_text_the_app_translates_is_in_the_table() {
        let listed: std::collections::HashSet<&str> = ZH.iter().map(|(text, _)| *text).collect();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut missing = Vec::new();
        let sources = |folder: std::path::PathBuf| {
            std::fs::read_dir(folder)
                .unwrap()
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|kind| kind == "rs"))
                // This file's own tests pass made-up text to `tr`.
                .filter(|path| !path.ends_with("i18n.rs"))
                .collect::<Vec<_>>()
        };
        let mut files = sources(root.clone());
        files.extend(sources(root.join("workspace")));
        assert!(files.len() > 40, "the sources were not found");
        for file in files {
            let source = std::fs::read_to_string(&file).unwrap();
            for text in translated(&source) {
                if !listed.contains(text.as_str()) {
                    missing.push(format!("{}: {text}", file.display()));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "no Chinese for:\n{}",
            missing.join("\n")
        );
    }

    /// The string literals passed to `tr(` in `source`, as they read once
    /// compiled.
    fn translated(source: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut rest = source;
        while let Some(at) = rest.find("tr(") {
            // `tr(` and not the end of a longer name.
            let named = rest[..at]
                .chars()
                .next_back()
                .is_some_and(|before| before.is_alphanumeric() || before == '_');
            rest = &rest[at + 3..];
            // The literal may start on the next line, as rustfmt puts a
            // long one there.
            let Some(literal) = rest.trim_start().strip_prefix('"') else {
                continue;
            };
            rest = literal;
            if named {
                continue;
            }
            let mut text = String::new();
            let mut chars = rest.chars();
            while let Some(ch) = chars.next() {
                match ch {
                    '"' => break,
                    '\\' => match chars.next() {
                        // A line continuation swallows the indentation.
                        Some('\n') => {
                            let after = chars.as_str().trim_start();
                            chars = after.chars();
                        }
                        Some('n') => text.push('\n'),
                        Some(other) => text.push(other),
                        None => break,
                    },
                    other => text.push(other),
                }
            }
            found.push(text);
        }
        found
    }

    #[test]
    fn the_scanner_reads_literals_the_way_the_compiler_does() {
        let source = "x.label(tr(\"Send\")).child(tr(\"Two \\\n             lines\")); \
                      attr(\"no\"); tr(\"Say \\\"hi\\\"\"); tr(\n    \"Next line\"); tr(x)";
        assert_eq!(
            translated(source),
            ["Send", "Two lines", "Say \"hi\"", "Next line"]
        );
    }
    #[test]
    fn enhanced_stereo_notices_have_chinese_translations() {
        let text = "Enhanced stereo: ABS specifies a configuration; AND is a mixture; OR is one unknown configuration. Numbers identify independent groups.";
        assert_ne!(in_locale(Locale::Zh, text), text);
    }
    #[test]
    fn query_bonds_legend_has_a_chinese_translation() {
        let text = "Grey query bonds show single/double/aromatic alternatives; a fully dashed grey bond means any order.";
        assert_ne!(in_locale(Locale::Zh, text), text);
        assert!(in_locale(Locale::Zh, text).contains("任意键阶"));
    }
    #[test]
    fn attachment_orders_legend_has_a_chinese_translation() {
        let text = "Rose AP labels or boxed numbers beside R-group bonds identify the member attachment site for each neighbour; they do not change bond order.";
        assert_eq!(in_locale(Locale::En, text), text);
        assert_eq!(
            in_locale(Locale::Zh, text),
            "R 基团键旁的玫红色 AP 标签或方框数字表示各相邻原子对应的成员连接位点，不改变键阶。"
        );
    }
    #[test]
    fn attachment_points_legend_has_a_chinese_translation() {
        let text = "Rose AP labels or numbered circles mark R-group attachment sites (1, 2 or both); no atom or bond is added.";
        assert_eq!(in_locale(Locale::En, text), text);
        assert_eq!(
            in_locale(Locale::Zh, text),
            "玫红色 AP 标签或数字圆圈标示 R 基团的连接位点（1、2 或两者），不会添加原子或化学键。"
        );
    }
    #[test]
    fn link_nodes_legend_has_a_chinese_translation() {
        let text = "Purple brackets mark repeating link atoms; the range is the permitted number of copies. The preview shows one source copy, including its substituents.";
        assert_eq!(in_locale(Locale::En, text), text);
        assert_eq!(
            in_locale(Locale::Zh, text),
            "紫色括号标示可重复的链接原子，数字范围表示允许的重复次数。预览只显示源文件的一份结构及其取代基。"
        );
    }

    #[test]
    fn multi_attachment_legend_has_a_chinese_translation() {
        let text = "Endpoint guides: solid teal = ALL endpoints; dashed amber = ANY candidate endpoint. Guides annotate the source bond without adding chemical bonds.";
        assert_eq!(in_locale(Locale::En, text), text);
        assert_eq!(
            in_locale(Locale::Zh, text),
            "端点引导线：青绿色实线表示全部端点（ALL），琥珀色虚线表示任一候选端点（ANY）。引导线只标注原始键，不添加化学键。"
        );
    }

    #[test]
    fn hydrogen_bonds_legend_has_a_chinese_translation() {
        let text =
            "Dotted blue bonds are hydrogen bonds; they do not contribute to covalent valence.";
        assert_eq!(
            in_locale(Locale::Zh, text),
            "蓝色点线表示氢键，不计入共价键价态。"
        );
        assert_eq!(in_locale(Locale::En, text), text);
    }

    #[test]
    fn bond_topology_legend_has_a_chinese_translation() {
        let text = "Hexagon: ring-bond constraint; linked circles: chain-bond constraint. These marks do not add bonds.";
        assert_ne!(in_locale(Locale::Zh, text), text);
        assert!(in_locale(Locale::Zh, text).contains("环键约束"));
    }
}
