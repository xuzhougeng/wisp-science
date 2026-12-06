//! Explains a database the host refused because a newer Wisp wrote it.
//! Every host error reaches the views as text; this is where the refusal
//! becomes a sentence in the interface's language instead of the store's
//! English. A refused project leaves the rest of the app working; a refused
//! application database keeps the app from starting, with this message.
use crate::i18n::{Locale, current, fill, in_locale};
use wisp_server::{DatabaseKind, NewerSchemaError, newer_schema_error};

/// A host error as the views show it.
pub fn describe(error: &anyhow::Error) -> String {
    match newer_schema_error(error) {
        Some(newer) => explain(newer, current()),
        None => format!("{error:#}"),
    }
}

fn explain(newer: &NewerSchemaError, locale: Locale) -> String {
    let tr = |text| in_locale(locale, text);
    let what = match newer.kind {
        DatabaseKind::Project => tr(
            "This project was last opened by a newer version of Wisp. Update Wisp to open it; the project was left unchanged.",
        ),
        DatabaseKind::Application => tr(
            "Your Wisp data was last opened by a newer version of Wisp, so this version cannot start with it. Update Wisp to continue; nothing was changed.",
        ),
        DatabaseKind::Library => tr(
            "Your starred items were last opened by a newer version of Wisp. Update Wisp to use them; they were left unchanged.",
        ),
    };
    let mut said = what.to_owned();
    if let Some(version) = &newer.newer_version {
        said.push(' ');
        said.push_str(&fill(tr("Last opened by Wisp {}."), &[version]));
    }
    said.push(' ');
    said.push_str(&fill(
        tr("Database · {}"),
        &[&newer.path.display().to_string()],
    ));
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(kind: DatabaseKind, version: Option<&str>) -> NewerSchemaError {
        NewerSchemaError {
            kind,
            path: "/data/projects/rna/.wisp/project.sqlite".into(),
            newer_version: version.map(str::to_owned),
            unknown_migrations: vec!["0071_from_the_future".into()],
        }
    }

    #[test]
    fn a_refused_project_says_to_update_in_english_and_chinese() {
        let newer = refused(DatabaseKind::Project, Some("2.1.0"));
        let en = explain(&newer, Locale::En);
        assert!(en.starts_with("This project was last opened by a newer version of Wisp."));
        assert!(en.contains("Update Wisp"), "{en}");
        assert!(en.contains("Last opened by Wisp 2.1.0."), "{en}");
        assert!(
            en.contains("/data/projects/rna/.wisp/project.sqlite"),
            "{en}"
        );
        let zh = explain(&newer, Locale::Zh);
        assert!(zh.contains("更新版本的 Wisp"), "{zh}");
        assert!(zh.contains("请更新 Wisp"), "{zh}");
        assert!(zh.contains("2.1.0"), "{zh}");
        assert!(
            zh.contains("/data/projects/rna/.wisp/project.sqlite"),
            "{zh}"
        );
    }

    #[test]
    fn each_kind_of_database_is_named_and_an_unknown_version_is_left_out() {
        let app = explain(&refused(DatabaseKind::Application, None), Locale::En);
        assert!(app.starts_with("Your Wisp data"), "{app}");
        assert!(!app.contains("Last opened by"), "{app}");
        let library = explain(&refused(DatabaseKind::Library, None), Locale::Zh);
        assert!(library.starts_with("收藏内容"), "{library}");
    }

    #[test]
    fn the_refusal_is_found_under_added_context_and_other_errors_keep_theirs() {
        let error =
            anyhow::Error::new(refused(DatabaseKind::Project, None)).context("Open the project");
        assert!(describe(&error).contains("Update Wisp") || describe(&error).contains("更新"));
        let other = anyhow::anyhow!("disk full").context("Save the memo");
        assert_eq!(describe(&other), "Save the memo: disk full");
    }
}
