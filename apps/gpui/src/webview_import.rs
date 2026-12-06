//! Bringing the WebView desktop's (Wisp 1.x) projects and settings into
//! this one: where its database is, which of its projects can come, the new
//! folder each is copied to (1.x's own folders are never written), why a
//! folder is refused, what the copy costs on each disk, what each group of
//! its settings and each of its lists is called, what of a list would stay
//! behind and why, and what to say about how it went. Also whether to offer
//! all this by itself on the first launch.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::i18n::{fill, tr};
use wisp_server::desktop::{
    WebViewChoice, WebViewGroup, WebViewHold, WebViewModel, WebViewOutcome, WebViewPlan,
    WebViewProject, WebViewRefusal, WebViewVolume,
};

/// Where the WebView desktop keeps its database under `data`, the
/// system's application data folder, as Tauri names its folder there.
pub fn database_in(data: &Path) -> PathBuf {
    data.join("science.wisp-science")
        .join("wisp-science")
        .join("wisp.sqlite")
}

/// Where the WebView desktop keeps its database on this computer.
pub fn database() -> Option<PathBuf> {
    dirs::data_dir().map(|data| database_in(&data))
}

/// Why a project cannot be brought over, when it cannot.
pub fn hold(project: &WebViewProject) -> Option<&'static str> {
    if project.here {
        Some(tr("Already here"))
    } else if !project.folder_found {
        Some(tr("Its folder is not on this computer"))
    } else {
        None
    }
}

/// The projects ticked when the list is first shown: every one that can
/// come.
pub fn first_picks(found: &[WebViewProject]) -> BTreeSet<String> {
    found
        .iter()
        .filter(|project| hold(project).is_none())
        .map(|project| project.id.clone())
        .collect()
}

/// The ticked projects in the order they are listed.
pub fn chosen(found: &[WebViewProject], picks: &BTreeSet<String>) -> Vec<String> {
    found
        .iter()
        .filter(|project| picks.contains(&project.id) && hold(project).is_none())
        .map(|project| project.id.clone())
        .collect()
}

/// The line under a project's name: its conversations, or that it keeps
/// its own database, which is copied with its folder.
pub fn detail(project: &WebViewProject) -> String {
    match project.conversations {
        _ if project.own_database => tr("Keeps its own database: copied with its folder").into(),
        Some(count) => crate::organise::conversations(count),
        None => String::new(),
    }
}

/// The folder name a project is copied to under the chosen parent: its
/// name as a new project's folder is named, never one Windows reserves,
/// and its id when its name leaves nothing.
pub fn folder_name(project: &WebViewProject) -> String {
    let mut name = wisp_server::desktop::project_folder_name(&project.name);
    if name.is_empty() {
        name = wisp_server::desktop::project_folder_name(&project.id);
    }
    if name.is_empty() {
        name = "project".into();
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        name.push_str(" project");
    }
    name
}

/// Where each chosen project goes, in the order listed: the folder chosen
/// for it, else a folder named after it under `parent`, numbered when a
/// folder by that name is there (`exists`) or another project of the
/// import takes it.
pub fn destinations(
    parent: &Path,
    found: &[WebViewProject],
    picks: &BTreeSet<String>,
    overrides: &BTreeMap<String, PathBuf>,
    exists: impl Fn(&Path) -> bool,
) -> Vec<WebViewChoice> {
    let mut taken: BTreeSet<String> = overrides
        .values()
        .map(|path| path.to_string_lossy().to_lowercase())
        .collect();
    chosen(found, picks)
        .into_iter()
        .filter_map(|id| found.iter().find(|project| project.id == id))
        .map(|project| {
            let destination = overrides.get(&project.id).cloned().unwrap_or_else(|| {
                let name = folder_name(project);
                let mut number = 1;
                loop {
                    let candidate = if number == 1 {
                        parent.join(&name)
                    } else {
                        parent.join(format!("{name} {number}"))
                    };
                    let key = candidate.to_string_lossy().to_lowercase();
                    if !exists(&candidate) && !taken.contains(&key) {
                        taken.insert(key);
                        break candidate;
                    }
                    number += 1;
                }
            });
            WebViewChoice {
                id: project.id.clone(),
                destination,
            }
        })
        .collect()
}

/// Why a project cannot go to the folder chosen for it, in words.
pub fn refusal(refused: &WebViewRefusal) -> String {
    match refused {
        WebViewRefusal::AlreadyHere => tr("Already here").into(),
        WebViewRefusal::NoSuchProject => tr("The WebView no longer has this project").into(),
        WebViewRefusal::FolderMissing => tr("Its folder is not on this computer").into(),
        WebViewRefusal::NotAbsolute => tr("Choose a full folder path").into(),
        WebViewRefusal::SameFolder => {
            tr("This is its 1.x folder; choose a new one so 1.x keeps its data").into()
        }
        WebViewRefusal::InsideSource => {
            tr("This is inside its 1.x folder; choose a folder outside it").into()
        }
        WebViewRefusal::ContainsSource => {
            tr("This folder holds its 1.x folder; choose one that does not").into()
        }
        WebViewRefusal::InsideWebView => {
            tr("This is inside, or holds, a 1.x project or 1.x's data folder").into()
        }
        WebViewRefusal::InsideHostData => {
            tr("Keep project files separate from the host data directory").into()
        }
        WebViewRefusal::SharedDestination => {
            tr("Another project of this import goes to this folder").into()
        }
        WebViewRefusal::HoldsProject => tr("This folder already holds a project").into(),
        WebViewRefusal::NotEmpty => {
            tr("This folder is not empty; choose an empty or new folder").into()
        }
        WebViewRefusal::NotAFolder => tr("This is a file, not a folder").into(),
        WebViewRefusal::NoSpace { needed, free } => fill(
            tr("Not enough space: needs {}, {} free"),
            &[
                &crate::files::size_label(*needed),
                &crate::files::size_label(*free),
            ],
        ),
        WebViewRefusal::Unreadable(why) => crate::i18n::host(why),
        WebViewRefusal::Cancelled => tr("Cancelled; nothing of it was kept").into(),
    }
}

/// The plan's word on a project, when the plan is for these choices.
pub fn planned<'a>(
    plan: Option<&'a WebViewPlan>,
    id: &str,
) -> Option<&'a wisp_server::desktop::WebViewPlanned> {
    plan?.projects.iter().find(|row| row.id == id)
}

/// Whether `plan` was made for exactly `choices`.
pub fn plan_matches(plan: &WebViewPlan, choices: &[WebViewChoice]) -> bool {
    plan.projects.len() == choices.len()
        && plan
            .projects
            .iter()
            .zip(choices)
            .all(|(row, choice)| row.id == choice.id && row.destination == choice.destination)
}

/// Whether the projects can be copied as planned: the plan is for these
/// choices and refuses none of them. No project chosen needs no plan.
pub fn ready(plan: Option<&WebViewPlan>, choices: &[WebViewChoice]) -> bool {
    choices.is_empty()
        || plan.is_some_and(|plan| {
            plan_matches(plan, choices) && plan.projects.iter().all(|row| row.refused.is_none())
        })
}

/// What copying needs on one disk, and what is free there.
pub fn volume_line(volume: &WebViewVolume, home: Option<&str>) -> String {
    let at = crate::home::short_path(&volume.at.to_string_lossy(), home);
    match volume.free {
        Some(free) => fill(
            tr("{} to copy to {} · {} free"),
            &[
                &crate::files::size_label(volume.needed),
                &at,
                &crate::files::size_label(free),
            ],
        ),
        None => fill(
            tr("{} to copy to {} · free space unknown"),
            &[&crate::files::size_label(volume.needed), &at],
        ),
    }
}

/// Whether to open the dialog by itself at launch: the host has not made
/// the offer before and has no project of the user's own, a WebView
/// profile is where 1.x keeps it, and the first-run guide is not showing.
pub fn offer_at_launch(host_offers: bool, profile_found: bool, guide_open: bool) -> bool {
    host_offers && profile_found && !guide_open
}

/// The saved models ticked when the list is first shown: every one not
/// here yet.
pub fn first_model_picks(models: &[WebViewModel]) -> BTreeSet<String> {
    models
        .iter()
        .filter(|model| !model.here)
        .map(|model| model.id.clone())
        .collect()
}

/// The ticked saved models that can come, in the order they are listed.
pub fn chosen_models(models: &[WebViewModel], picks: &BTreeSet<String>) -> Vec<String> {
    models
        .iter()
        .filter(|model| !model.here && picks.contains(&model.id))
        .map(|model| model.id.clone())
        .collect()
}

/// The line under a saved model's name: its id at the provider, and
/// whether its key comes too.
pub fn model_detail(model: &WebViewModel) -> String {
    let key = if model.has_key {
        tr("its key comes too")
    } else {
        tr("no key saved; enter it here")
    };
    let mut parts = vec![model.model.as_str(), key];
    if model.active {
        parts.push(tr("the WebView's everyday model"));
    }
    parts.join(" · ")
}

/// What a group of the WebView's settings is called here.
pub fn setting_label(group: &str) -> &'static str {
    match group {
        "appearance" => tr("Appearance, palettes and fonts"),
        "send_key" => tr("Send key"),
        "selection_popup" => tr("Selection quick actions"),
        "notifications" => tr("Notifications and sounds"),
        "resume_project" => tr("Resuming a project conversation"),
        "language" => tr("Language"),
        "network" => tr("Network routes and mirrors"),
        "skills" => tr("Skills switched off, and skill tags"),
        "connectors" => tr("Connectors switched off"),
        "experts" => tr("Experts"),
        "acp_agents" => tr("ACP agents"),
        "hooks" => tr("Command hooks"),
        "credentials" => tr("Your credentials (their values stay in the keychain)"),
        "browser" => tr("Browser address rules"),
        "review" => tr("Reviewing turns"),
        "failure_analysis" => tr("Analysing failures"),
        "compaction" => tr("Automatic compaction"),
        "continuing" => tr("Continuing cut-off answers"),
        "memory" => tr("Memory"),
        "follow_ups" => tr("Suggesting what to ask next"),
        "update_check" => tr("Checking for updates"),
        "pet" => tr("The pet"),
        "subagent_model" => tr("The sub-agent model"),
        _ => tr("Other settings"),
    }
}

/// What one of the WebView's lists is called here.
pub fn group_label(group: &str) -> &'static str {
    match group {
        "mcp_servers" => tr("Your MCP servers"),
        "decision_model" => tr("Decision model"),
        "media_generation" => tr("Image and video generation"),
        "workflows" => tr("Workflows"),
        "quick_actions" => tr("Quick actions"),
        "favorites" => tr("Favorites"),
        _ => tr("Other lists"),
    }
}

/// What of a list comes and what does not, whatever it holds.
pub fn group_note(group: &str) -> &'static str {
    match group {
        "mcp_servers" => tr(
            "Over HTTP or as a program, switched on or off as they are; the values of their \
             headers, variables and OAuth sign-ins go from the keychain to the keychain.",
        ),
        "decision_model" => tr(
            "Service, model, thinking mode and timeout, switched on or off as it is; each \
             service's key goes from the keychain to the keychain.",
        ),
        "media_generation" => tr(
            "Saved image and video profiles, names, options and routes; keys go from the keychain to the keychain. Unassigned profiles stay unselected. Existing native choices, edits and deletions are kept.",
        ),
        "workflows" => tr(
            "Description, goal, context, approval and each task with what it needs, may do, its expert, \
             model or ACP agent, worktree, token budget and time limit.",
        ),
        "quick_actions" => tr(
            "Each starts its workflow as agents on what you type in the composer, where the \
             WebView started it on a selected passage; their descriptions and icons stay.",
        ),
        "favorites" => tr(
            "Saved code with its versions, figures with their pictures, and passages; a link \
             to a conversation that is not here is dropped.",
        ),
        _ => "",
    }
}

/// The lists ticked when they are first shown: every one that has
/// something to bring.
pub fn first_group_picks(groups: &[WebViewGroup]) -> BTreeSet<String> {
    groups
        .iter()
        .filter(|group| !group.items.is_empty())
        .map(|group| group.group.clone())
        .collect()
}

/// The ticked lists that have something to bring, in the order listed.
pub fn chosen_groups(groups: &[WebViewGroup], picks: &BTreeSet<String>) -> Vec<String> {
    groups
        .iter()
        .filter(|group| !group.items.is_empty() && picks.contains(&group.group))
        .map(|group| group.group.clone())
        .collect()
}

/// The names of what in a list comes without its secret: for the
/// decision model, its service.
fn without_secret(group: &WebViewGroup) -> Vec<&str> {
    group
        .without_secret
        .iter()
        .map(|name| match group.group.as_str() {
            "decision_model" => crate::decision::preset_label(name),
            _ => name.as_str(),
        })
        .collect()
}

/// The line under a list's name: how many come, which need a key or value
/// entered again, how many favorites lose their link, and how many are
/// left behind.
pub fn group_detail(group: &WebViewGroup) -> String {
    let mut parts = Vec::new();
    match (group.group.as_str(), group.items.first()) {
        (_, None) => parts.push(tr("Nothing of it can come").to_owned()),
        ("decision_model", Some(preset)) => {
            parts.push(crate::decision::preset_label(preset).to_owned())
        }
        _ => parts.push(fill(tr("{} to come"), &[&group.items.len()])),
    }
    if !group.without_secret.is_empty() {
        parts.push(fill(
            tr("credentials or sign-in needed: {}"),
            &[&without_secret(group).join(", ")],
        ));
    }
    if group.unlinked > 0 {
        parts.push(fill(
            tr("{} unlinked from conversations not here"),
            &[&group.unlinked],
        ));
    }
    if !group.held.is_empty() {
        parts.push(fill(tr("{} left behind"), &[&group.held.len()]));
    }
    parts.join(" · ")
}

/// Why something of a list stays behind.
pub fn hold_reason(hold: &WebViewHold) -> String {
    match hold {
        WebViewHold::Unreadable => tr("the WebView's entry could not be read").into(),
        WebViewHold::OwnFolder => {
            tr("it starts in a folder of its own, which servers here cannot").into()
        }
        WebViewHold::Activity => tr("an unsupported run activity or input binding").into(),
        WebViewHold::Skills => tr("a task is bound to skills").into(),
        WebViewHold::NamedModel => {
            tr("a task needs a saved model profile that is missing here").into()
        }
        WebViewHold::Executor => tr("a task uses an unsupported executor").into(),
        WebViewHold::AcpAgent(id) => fill(
            tr("a task needs an ACP agent that is missing here: {}"),
            &[id],
        ),
        WebViewHold::Capability(capability) => fill(
            tr("a task may do what agents here are not given: {}"),
            &[capability],
        ),
        WebViewHold::Expert(expert) => fill(
            tr("a task is done as an expert that is not here: {}"),
            &[expert],
        ),
        WebViewHold::Off => tr("switched off in the WebView; actions here are always on").into(),
        WebViewHold::BuiltInWorkflow => tr("it starts one of the WebView's own workflows").into(),
        WebViewHold::NoWorkflow => tr("its workflow does not come").into(),
        WebViewHold::NameTaken => tr("one here already has its name").into(),
        WebViewHold::Full => tr("the list here is full").into(),
        WebViewHold::Refused(why) => crate::i18n::host(why),
    }
}

/// One line for what stays behind: its name, when it has one, and why.
pub fn held_line(name: &str, hold: &WebViewHold) -> String {
    let why = hold_reason(hold);
    if name.is_empty() {
        why
    } else {
        format!("{name}: {why}")
    }
}

/// What a finished import says, before the reasons for any project left
/// behind.
pub fn summary(outcome: &WebViewOutcome) -> String {
    let done = &outcome.projects;
    let brought = done.iter().filter(|done| done.error.is_none()).count();
    let projects = match (brought, done.len()) {
        (_, 0) => None,
        (0, _) => Some(tr("No project was brought over.").to_owned()),
        (1, 1) => Some(tr("The project was brought over.").to_owned()),
        (brought, all) if brought == all => {
            Some(fill(tr("All {} projects were brought over."), &[&brought]))
        }
        (brought, all) => Some(fill(
            tr("{} of {} projects were brought over."),
            &[&brought, &all],
        )),
    };
    let models = match outcome.models.len() {
        0 => None,
        1 => Some(tr("1 saved model was brought over.").to_owned()),
        count => Some(fill(tr("{} saved models were brought over."), &[&count])),
    };
    let settings = (!outcome.settings.is_empty()).then(|| {
        let names: Vec<&str> = outcome
            .settings
            .iter()
            .map(|group| setting_label(group))
            .collect();
        fill(tr("Settings brought over: {}."), &[&names.join(", ")])
    });
    let came: Vec<String> = outcome
        .groups
        .iter()
        .filter(|group| !group.items.is_empty())
        .map(|group| format!("{} ({})", group_label(&group.group), group.items.len()))
        .collect();
    let lists = (!came.is_empty()).then(|| fill(tr("Also brought over: {}."), &[&came.join(", ")]));
    let again: Vec<&str> = outcome.groups.iter().flat_map(without_secret).collect();
    let again = (!again.is_empty()).then(|| {
        fill(
            tr("Enter credentials or sign in again in Settings: {}."),
            &[&again.join(", ")],
        )
    });
    let cancelled = outcome.cancelled.then(|| {
        tr("Cancelled: the project being copied was removed, and nothing after it came.").to_owned()
    });
    let lines: Vec<String> = [cancelled, projects, models, settings, lists, again]
        .into_iter()
        .flatten()
        .collect();
    if lines.is_empty() {
        tr("Nothing was brought over.").into()
    } else {
        lines.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(id: &str, here: bool, folder_found: bool) -> WebViewProject {
        WebViewProject {
            id: id.into(),
            name: id.into(),
            folder: format!("/research/{id}"),
            conversations: Some(2),
            own_database: false,
            starred: false,
            here,
            folder_found,
        }
    }

    fn done(id: &str, error: Option<&str>) -> wisp_server::desktop::WebViewImport {
        wisp_server::desktop::WebViewImport {
            id: id.into(),
            name: id.into(),
            error: error.map(String::from),
            refused: None,
            destination: None,
            skipped: Vec::new(),
        }
    }

    #[test]
    fn the_webview_database_is_where_tauri_keeps_the_app_data() {
        assert_eq!(
            database_in(Path::new("/data")),
            Path::new("/data/science.wisp-science/wisp-science/wisp.sqlite")
        );
    }

    #[test]
    fn only_projects_not_here_with_their_folder_can_be_chosen() {
        let found = [
            project("new", false, true),
            project("here", true, true),
            project("moved", false, false),
            project("other", false, true),
        ];
        assert_eq!(hold(&found[0]), None);
        assert_eq!(hold(&found[1]), Some("Already here"));
        assert_eq!(hold(&found[2]), Some("Its folder is not on this computer"));
        let picks = first_picks(&found);
        assert_eq!(
            picks.iter().map(String::as_str).collect::<Vec<_>>(),
            ["new", "other"]
        );
        // Listed order, and a held one is never sent even if ticked.
        let ticked: BTreeSet<String> = ["other", "here", "new"].map(String::from).into();
        assert_eq!(chosen(&found, &ticked), ["new", "other"]);
    }

    #[test]
    fn a_project_says_what_it_brings() {
        let mut row = project("lab", false, true);
        assert_eq!(detail(&row), "2 conversations");
        row.own_database = true;
        row.conversations = None;
        assert_eq!(
            detail(&row),
            "Keeps its own database: copied with its folder"
        );
    }

    fn named(id: &str, name: &str) -> WebViewProject {
        WebViewProject {
            name: name.into(),
            ..project(id, false, true)
        }
    }

    #[test]
    fn each_project_gets_a_new_folder_named_after_it() {
        let found = [
            named("a", "RNA: day 3"),
            named("b", "RNA: day 3"),
            named("c", "Taken"),
            named("d", "con"),
            named("e", " ... "),
            named("f", "Chosen"),
        ];
        let picks: BTreeSet<String> = ["a", "b", "c", "d", "e", "f"].map(String::from).into();
        let parent = Path::new("/space/wisp");
        let overrides: BTreeMap<String, PathBuf> =
            [("f".to_owned(), PathBuf::from("/elsewhere/mine"))].into();
        let taken = parent.join("Taken");
        let choices = destinations(parent, &found, &picks, &overrides, |path| path == taken);
        let folders: Vec<(&str, PathBuf)> = choices
            .iter()
            .map(|choice| (choice.id.as_str(), choice.destination.clone()))
            .collect();
        assert_eq!(
            folders,
            [
                ("a", parent.join("RNA- day 3")),
                ("b", parent.join("RNA- day 3 2")),
                ("c", parent.join("Taken 2")),
                ("d", parent.join("con project")),
                ("e", parent.join("e")),
                ("f", PathBuf::from("/elsewhere/mine")),
            ]
        );
        // Only ticked projects that can come are sent.
        let one: BTreeSet<String> = ["b".to_owned()].into();
        let choices = destinations(parent, &found, &one, &BTreeMap::new(), |_| false);
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0].destination, parent.join("RNA- day 3"));
    }

    fn planned_row(
        id: &str,
        refused: Option<WebViewRefusal>,
    ) -> wisp_server::desktop::WebViewPlanned {
        wisp_server::desktop::WebViewPlanned {
            id: id.into(),
            source: PathBuf::from(format!("/research/{id}")),
            destination: PathBuf::from(format!("/new/{id}")),
            files: 3,
            bytes: 2048,
            refused,
        }
    }

    #[test]
    fn copying_waits_for_a_plan_for_these_folders_that_refuses_nothing() {
        let choice = |id: &str, to: &str| WebViewChoice {
            id: id.into(),
            destination: PathBuf::from(to),
        };
        let choices = [choice("a", "/new/a"), choice("b", "/new/b")];
        assert!(ready(None, &[]));
        assert!(!ready(None, &choices));
        let mut plan = WebViewPlan {
            projects: vec![planned_row("a", None), planned_row("b", None)],
            volumes: Vec::new(),
        };
        assert!(ready(Some(&plan), &choices));
        // A plan for other folders is stale.
        assert!(!ready(
            Some(&plan),
            &[choice("a", "/new/a"), choice("b", "/other")]
        ));
        assert!(!ready(Some(&plan), &choices[..1]));
        plan.projects[1].refused = Some(WebViewRefusal::NotEmpty);
        assert!(!ready(Some(&plan), &choices));
        assert_eq!(
            planned(Some(&plan), "b")
                .and_then(|row| row.refused.as_ref())
                .map(refusal),
            Some("This folder is not empty; choose an empty or new folder".to_owned())
        );
    }

    #[test]
    fn every_refusal_says_why_in_words() {
        let all = [
            WebViewRefusal::AlreadyHere,
            WebViewRefusal::NoSuchProject,
            WebViewRefusal::FolderMissing,
            WebViewRefusal::NotAbsolute,
            WebViewRefusal::SameFolder,
            WebViewRefusal::InsideSource,
            WebViewRefusal::ContainsSource,
            WebViewRefusal::InsideWebView,
            WebViewRefusal::InsideHostData,
            WebViewRefusal::SharedDestination,
            WebViewRefusal::HoldsProject,
            WebViewRefusal::NotEmpty,
            WebViewRefusal::NotAFolder,
            WebViewRefusal::NoSpace {
                needed: 3 * 1024 * 1024,
                free: 1024,
            },
            WebViewRefusal::Unreadable("Permission denied".into()),
            WebViewRefusal::Cancelled,
        ];
        let words: BTreeSet<String> = all.iter().map(refusal).collect();
        assert_eq!(words.len(), all.len());
        assert_eq!(
            refusal(&all[4]),
            "This is its 1.x folder; choose a new one so 1.x keeps its data"
        );
        assert_eq!(
            refusal(&all[13]),
            "Not enough space: needs 3.0 MB, 1.0 KB free"
        );
        assert_eq!(refusal(&all[14]), "Permission denied");
    }

    #[test]
    fn each_disk_says_what_the_copy_needs_and_what_is_free() {
        let volume = WebViewVolume {
            at: PathBuf::from("/home/me/wisp"),
            needed: 5 * 1024 * 1024,
            free: Some(2 * 1024 * 1024 * 1024),
        };
        assert_eq!(
            volume_line(&volume, Some("/home/me")),
            "5.0 MB to copy to ~/wisp · 2.0 GB free"
        );
        let unknown = WebViewVolume {
            free: None,
            ..volume
        };
        assert_eq!(
            volume_line(&unknown, Some("/home/me")),
            "5.0 MB to copy to ~/wisp · free space unknown"
        );
    }

    #[test]
    fn the_dialog_opens_by_itself_only_on_a_first_launch_with_1x_data() {
        assert!(offer_at_launch(true, true, false));
        // Made before, or projects of the user's own are here.
        assert!(!offer_at_launch(false, true, false));
        // No 1.x profile where 1.x keeps it.
        assert!(!offer_at_launch(true, false, false));
        // The first-run guide goes first; the offer follows it.
        assert!(!offer_at_launch(true, true, true));
    }

    #[test]
    fn a_cancelled_import_says_so_first() {
        let outcome = WebViewOutcome {
            projects: vec![
                done("a", None),
                done(
                    "b",
                    Some("The import was cancelled; nothing of it was kept"),
                ),
            ],
            cancelled: true,
            ..Default::default()
        };
        assert_eq!(
            summary(&outcome),
            "Cancelled: the project being copied was removed, and nothing after it came. \
             1 of 2 projects were brought over."
        );
    }

    #[test]
    fn the_summary_counts_what_came() {
        let outcome = |projects: Vec<wisp_server::desktop::WebViewImport>, settings: &[&str]| {
            WebViewOutcome {
                projects,
                models: Vec::new(),
                settings: settings.iter().map(|group| (*group).to_owned()).collect(),
                groups: Vec::new(),
                cancelled: false,
            }
        };
        assert_eq!(
            summary(&outcome(vec![done("a", None)], &[])),
            "The project was brought over."
        );
        assert_eq!(
            summary(&outcome(vec![done("a", None), done("b", None)], &[])),
            "All 2 projects were brought over."
        );
        assert_eq!(
            summary(&outcome(
                vec![done("a", None), done("b", Some("It is already here"))],
                &[]
            )),
            "1 of 2 projects were brought over."
        );
        assert_eq!(
            summary(&outcome(vec![done("a", Some("gone"))], &[])),
            "No project was brought over."
        );
        assert_eq!(
            summary(&outcome(vec![done("a", None)], &["memory", "experts"])),
            "The project was brought over. Settings brought over: Memory, Experts."
        );
        assert_eq!(
            summary(&outcome(Vec::new(), &["network"])),
            "Settings brought over: Network routes and mirrors."
        );
        assert_eq!(
            summary(&outcome(Vec::new(), &[])),
            "Nothing was brought over."
        );
        let mut with_models = outcome(vec![done("a", None)], &["memory"]);
        with_models.models = vec!["m1".into(), "m2".into()];
        assert_eq!(
            summary(&with_models),
            "The project was brought over. 2 saved models were brought over. \
             Settings brought over: Memory."
        );
        with_models.models.pop();
        with_models.projects.clear();
        with_models.settings.clear();
        assert_eq!(summary(&with_models), "1 saved model was brought over.");
    }

    #[test]
    fn a_saved_model_says_whether_its_key_comes() {
        let mut model = WebViewModel {
            id: "m".into(),
            name: "Flash".into(),
            model: "flash-model".into(),
            provider: "openai".into(),
            has_key: true,
            active: true,
            here: false,
        };
        assert_eq!(
            model_detail(&model),
            "flash-model · its key comes too · the WebView's everyday model"
        );
        model.has_key = false;
        model.active = false;
        assert_eq!(
            model_detail(&model),
            "flash-model · no key saved; enter it here"
        );
        let mut here = model.clone();
        here.id = "h".into();
        here.here = true;
        let models = [model, here];
        assert_eq!(first_model_picks(&models).len(), 1);
        let ticked: BTreeSet<String> = ["h", "m"].map(String::from).into();
        assert_eq!(chosen_models(&models, &ticked), ["m"]);
    }

    #[test]
    fn every_group_of_settings_the_host_offers_has_a_name() {
        for (group, _) in wisp_server::desktop::WEBVIEW_SETTING_GROUPS {
            assert_ne!(setting_label(group), "Other settings", "{group}");
        }
        for group in wisp_server::desktop::WEBVIEW_LIST_GROUPS {
            assert_ne!(group_label(group), "Other lists", "{group}");
            assert!(!group_note(group).is_empty(), "{group}");
        }
    }

    fn list(group: &str, items: &[&str]) -> WebViewGroup {
        WebViewGroup {
            group: group.into(),
            items: items.iter().map(|item| (*item).to_owned()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_list_says_what_comes_what_needs_a_secret_and_what_stays() {
        let mut servers = list("mcp_servers", &["Lab tools", "Papers"]);
        assert_eq!(group_detail(&servers), "2 to come");
        servers.without_secret = vec!["Papers".into()];
        servers.held = vec![
            ("Local tools".into(), WebViewHold::OwnFolder),
            (String::new(), WebViewHold::Unreadable),
        ];
        assert_eq!(
            group_detail(&servers),
            "2 to come · credentials or sign-in needed: Papers · 2 left behind"
        );
        assert_eq!(
            held_line("Local tools", &WebViewHold::OwnFolder),
            "Local tools: it starts in a folder of its own, which servers here cannot"
        );
        assert_eq!(
            hold_reason(&WebViewHold::AcpAgent("worker".into())),
            "a task needs an ACP agent that is missing here: worker"
        );
        assert_eq!(
            held_line("", &WebViewHold::Unreadable),
            "the WebView's entry could not be read"
        );
        assert_eq!(
            hold_reason(&WebViewHold::Expert("stats".into())),
            "a task is done as an expert that is not here: stats"
        );
        assert_eq!(
            hold_reason(&WebViewHold::Refused("Give the server a name".into())),
            "Give the server a name"
        );

        let mut decision = list("decision_model", &["typesafe"]);
        decision.without_secret = vec!["typesafe".into()];
        assert_eq!(
            group_detail(&decision),
            "TypeSafe Jev · credentials or sign-in needed: TypeSafe Jev"
        );
        let mut favorites = list("favorites", &["a", "b", "c"]);
        favorites.unlinked = 2;
        assert_eq!(
            group_detail(&favorites),
            "3 to come · 2 unlinked from conversations not here"
        );
        let mut nothing = list("quick_actions", &[]);
        nothing.held = vec![("Off one".into(), WebViewHold::Off)];
        assert_eq!(
            group_detail(&nothing),
            "Nothing of it can come · 1 left behind"
        );

        // Only a list with something to bring is ticked or sent.
        let groups = [servers, nothing, favorites];
        let picks = first_group_picks(&groups);
        assert_eq!(
            picks.iter().map(String::as_str).collect::<Vec<_>>(),
            ["favorites", "mcp_servers"]
        );
        let ticked: BTreeSet<String> = ["quick_actions", "favorites", "mcp_servers"]
            .map(String::from)
            .into();
        assert_eq!(
            chosen_groups(&groups, &ticked),
            ["mcp_servers", "favorites"]
        );

        let outcome = WebViewOutcome {
            groups: vec![groups[0].clone(), groups[1].clone(), decision],
            ..Default::default()
        };
        assert_eq!(
            summary(&outcome),
            "Also brought over: Your MCP servers (2), Decision model (1). Enter credentials or \
             sign in again in Settings: Papers, TypeSafe Jev."
        );
    }
}
