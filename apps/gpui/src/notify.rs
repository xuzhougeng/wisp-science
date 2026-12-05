//! Telling the user that a conversation needs them while the app is in the
//! background: a system notification and, if wanted, a sound.
//!
//! macOS uses osascript and afplay, Linux uses notify-send. Windows sends
//! native toasts under the application ID of the MSI's Start menu shortcut.
use crate::i18n::{Locale, tr};

/// Also used by the installed Windows shortcut and GPUI's window identity.
pub const APP_ID: &str = "science.wisp.gpui";

/// Why the user is being told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// A turn ended on an answer.
    Done,
    /// A turn ended on an error.
    Failed,
    /// A tool is waiting for approval.
    Approval,
    /// A conversation that is not open stopped working and waits for you:
    /// an answer to read or a question to answer.
    NeedsYou,
    /// A Run moved to the background succeeded.
    RunDone,
    /// A Run moved to the background ended otherwise: failed, cancelled,
    /// timed out or lost.
    RunEnded,
}

/// What the user chose in Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub banner: bool,
    pub sound: bool,
}

impl Default for Choice {
    /// The WebView desktop's defaults: told, silently.
    fn default() -> Self {
        Self {
            banner: true,
            sound: false,
        }
    }
}

impl Choice {
    /// Reads the two saved switches; a switch that was never saved keeps
    /// its default.
    pub fn from_saved(banner: Option<&str>, sound: Option<&str>) -> Self {
        let read = |saved: Option<&str>, default| match saved.map(str::trim) {
            Some("true") => true,
            Some("false") => false,
            _ => default,
        };
        let default = Self::default();
        Self {
            banner: read(banner, default.banner),
            sound: read(sound, default.sound),
        }
    }
}

/// Whether to tell the user at all: only when they are not looking at the
/// app, and only when they asked for some way of being told.
pub fn wanted(choice: Choice, window_active: bool) -> bool {
    !window_active && (choice.banner || choice.sound)
}

/// The notification's title for `event`.
pub fn title(event: Event) -> &'static str {
    match event {
        Event::Done => tr("Wisp has answered"),
        Event::Failed => tr("A turn stopped with an error"),
        Event::Approval => tr("Wisp needs your approval"),
        Event::NeedsYou => tr("A conversation needs you"),
        // The WebView's titles for the end of a background Run.
        Event::RunDone => tr("Task completed"),
        Event::RunEnded => tr("Task failed"),
    }
}

/// What to tell when a Run moved to the background has ended, as the
/// WebView tells it: the event, and the line that names the conversation
/// and the run.
pub fn run_ended(status: &str, conversation: &str, run: &str) -> (Event, String) {
    use crate::i18n::fill;
    let (event, line) = if status == "succeeded" {
        (Event::RunDone, tr("Background run finished: {}"))
    } else {
        (Event::RunEnded, tr("Background run ended: {}"))
    };
    let line = fill(line, &[&run]);
    let conversation = conversation.trim();
    if conversation.is_empty() {
        (event, line)
    } else {
        (event, format!("{conversation} · {line}"))
    }
}

/// Whether to tell that a background Run ended: never while its
/// conversation is on screen in the focused window, as in the WebView, and
/// only when the user asked for some way of being told. A window that is
/// focused but shows another conversation is told.
pub fn run_end_wanted(choice: Choice, on_screen: bool) -> bool {
    !on_screen && (choice.banner || choice.sound)
}

/// The notification's body: which conversation, cut to a line.
pub fn body(conversation: &str) -> String {
    let name = conversation
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = name.chars();
    let kept: String = chars.by_ref().take(80).collect();
    match (kept.is_empty(), chars.next().is_some()) {
        (true, _) => match crate::i18n::current() {
            Locale::En => "A conversation".into(),
            Locale::Zh => "某个会话".into(),
        },
        (false, true) => format!("{kept}…"),
        (false, false) => kept,
    }
}

/// What to tell about conversations other than the open one, from two
/// readings of the recent conversations: each that was working and has
/// stopped, with its title. One that now waits for you says so; one that
/// simply finished has answered.
pub fn elsewhere(
    before: &[wisp_dto::SessionSearchInfo],
    after: &[wisp_dto::SessionSearchInfo],
    open: Option<&str>,
) -> Vec<(Event, String)> {
    stopped(before, after, open)
        .into_iter()
        .map(|row| {
            let event = match row.status.as_str() {
                "needs_you" => Event::NeedsYou,
                _ => Event::Done,
            };
            (event, row.title.clone())
        })
        .collect()
}

/// The conversations other than the open one that were working at the
/// first reading and are not at the second.
pub fn stopped<'a>(
    before: &[wisp_dto::SessionSearchInfo],
    after: &'a [wisp_dto::SessionSearchInfo],
    open: Option<&str>,
) -> Vec<&'a wisp_dto::SessionSearchInfo> {
    after
        .iter()
        .filter(|row| Some(row.id.as_str()) != open && row.status != "running")
        .filter(|row| {
            before
                .iter()
                .any(|was| was.id == row.id && was.status == "running")
        })
        .collect()
}

use wisp_dto::notification_sounds;
use wisp_dto::notification_sounds::WindowsCue;
pub use wisp_dto::notification_sounds::{Platform as System, sounds};

/// A program and what it is given (macOS and Linux use system utilities).
pub type Command = (&'static str, Vec<String>);

pub fn sound_of(system: System, saved: Option<&str>) -> &'static str {
    notification_sounds::resolve(system, saved)
}

pub fn sound_label(sound: &str) -> &str {
    match sound {
        "Notification.Default" => tr("Notification sound"),
        "Notification.IM" => tr("Instant message sound"),
        "Notification.Mail" => tr("Mail sound"),
        "Notification.Reminder" => tr("Reminder sound"),
        "Notification.SMS" => tr("Text message sound"),
        "SystemAsterisk" => tr("System asterisk"),
        "SystemExclamation" => tr("System exclamation"),
        "SystemNotification" => tr("System notification"),
        _ => sound,
    }
}

/// A pure playback plan: testable without making a sound or posting a notification.
fn windows_sound(choice: Choice, sound: &str) -> Option<WindowsCue> {
    choice
        .sound
        .then(|| notification_sounds::windows_cue(sound_of(System::Windows, Some(sound))))
        .flatten()
}

#[cfg(windows)]
fn play_windows_sound(cue: WindowsCue) -> Result<(), String> {
    use notification_sounds::MessageSound;
    use windows::{
        Win32::{
            Media::Audio::{PlaySoundW, SND_ALIAS, SND_ASYNC, SND_NODEFAULT, SND_SYSTEM},
            System::Diagnostics::Debug::MessageBeep,
            UI::WindowsAndMessaging::{
                MB_ICONASTERISK, MB_ICONEXCLAMATION, MB_ICONHAND, MB_ICONQUESTION, MB_OK,
            },
        },
        core::HSTRING,
    };
    match cue {
        WindowsCue::Alias(alias) => {
            // Respect the user's sound scheme and System sounds volume. A
            // missing/muted event must not turn into an unrelated default beep.
            let alias = HSTRING::from(alias);
            let played = unsafe {
                PlaySoundW(
                    &alias,
                    None,
                    SND_ALIAS | SND_ASYNC | SND_NODEFAULT | SND_SYSTEM,
                )
            };
            if played.as_bool() {
                Ok(())
            } else {
                Err(tr("Windows could not play that sound; it may be muted or unavailable.").into())
            }
        }
        WindowsCue::Message(sound) => {
            let kind = match sound {
                MessageSound::Asterisk => MB_ICONASTERISK,
                MessageSound::Beep => MB_OK,
                MessageSound::Exclamation => MB_ICONEXCLAMATION,
                MessageSound::Hand => MB_ICONHAND,
                MessageSound::Question => MB_ICONQUESTION,
            };
            unsafe { MessageBeep(kind) }.map_err(|error| error.to_string())
        }
    }
}

/// What is run to tell the user, in order. Title and body are handed over
/// as data: on macOS inside a quoted AppleScript string with its quotes
/// and backslashes escaped, elsewhere as arguments of their own.
#[cfg(test)]
pub fn commands(system: System, choice: Choice, title: &str, body: &str) -> Vec<Command> {
    commands_with(system, choice, sound_of(system, None), title, body)
}

/// [`commands`] with the sound chosen in Settings, one of [`sounds`].
pub fn commands_with(
    system: System,
    choice: Choice,
    sound: &str,
    title: &str,
    body: &str,
) -> Vec<Command> {
    let sound = sound_of(system, Some(sound));
    let mut run = Vec::new();
    match system {
        System::Mac => {
            if choice.banner {
                let quoted = |text: &str| {
                    format!(
                        "\"{}\"",
                        text.replace('\\', "\\\\")
                            .replace('"', "\\\"")
                            .replace(['\n', '\r'], " ")
                    )
                };
                run.push((
                    "/usr/bin/osascript",
                    vec![
                        "-e".into(),
                        format!(
                            "display notification {} with title {}",
                            quoted(body),
                            quoted(title)
                        ),
                    ],
                ));
            }
            if choice.sound {
                run.push((
                    "/usr/bin/afplay",
                    vec![format!("/System/Library/Sounds/{sound}.aiff")],
                ));
            }
        }
        System::Linux => {
            if choice.banner {
                run.push((
                    "notify-send",
                    vec![
                        "--app-name=Wisp".into(),
                        "--".into(),
                        title.into(),
                        body.into(),
                    ],
                ));
            }
            if choice.sound {
                run.push((
                    "canberra-gtk-play",
                    vec![format!("--id={sound}"), "--description=Wisp".into()],
                ));
            }
        }
        // Windows uses the native APIs in post_text, with no shell process.
        System::Windows => {}
    }
    run
}

/// Tells the user. A system without the program simply does not tell; the
/// app goes on either way.
pub fn post(choice: Choice, sound: &str, event: Event, conversation: &str) {
    post_text(choice, sound, title(event), &body(conversation));
}

/// Tells the user that a Run moved to the background ended with `status`,
/// naming its conversation and the run.
pub fn post_run_end(choice: Choice, sound: &str, status: &str, conversation: &str, run: &str) {
    let (event, line) = run_ended(status, conversation, run);
    post_text(choice, sound, title(event), &body(&line));
}

/// Run only a sound. The two runners keep OS playback outside offline tests.
fn execute_sound(
    system: System,
    sound: &str,
    mut native: impl FnMut(WindowsCue) -> Result<(), String>,
    mut process: impl FnMut(Command) -> Result<(), String>,
) -> Result<(), String> {
    let audible = Choice {
        banner: false,
        sound: true,
    };
    if system == System::Windows {
        return native(windows_sound(audible, sound).expect("the catalog has a Windows default"));
    }
    for command in commands_with(system, audible, sound, "", "") {
        process(command)?;
    }
    Ok(())
}

/// Preview ignores focus and the saved switch, but reports playback/start errors.
pub fn preview(sound: &str) -> Result<(), String> {
    execute_sound(
        System::current(),
        sound,
        |cue| {
            #[cfg(windows)]
            {
                play_windows_sound(cue)
            }
            #[cfg(not(windows))]
            {
                let _ = cue;
                Err("Windows sound is unavailable on this system".into())
            }
        },
        start_program,
    )
}

fn start_program((program, arguments): Command) -> Result<(), String> {
    if program == "/usr/bin/afplay"
        && arguments
            .first()
            .is_none_or(|path| !std::path::Path::new(path).is_file())
    {
        return Err(tr("The selected system sound file is unavailable.").into());
    }
    let mut command = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = command
        .args(arguments)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("{program}: {error}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// [`post`] with the body as it is to be shown. Background failures are nonfatal.
fn post_text(choice: Choice, sound: &str, title: &str, body: &str) {
    #[cfg(windows)]
    if choice.banner {
        let _ = windows_toast(title, body).and_then(|toast| show_windows_toast(&toast));
    }
    for command in commands_with(
        System::current(),
        Choice {
            sound: false,
            ..choice
        },
        sound,
        title,
        body,
    ) {
        let _ = start_program(command);
    }
    if choice.sound {
        let _ = preview(sound);
    }
}

#[cfg(windows)]
fn windows_toast(
    title: &str,
    body: &str,
) -> windows::core::Result<windows::UI::Notifications::ToastNotification> {
    use windows::{
        Data::Xml::Dom::XmlDocument,
        UI::Notifications::ToastNotification,
        core::{HSTRING, h},
    };

    let doc = XmlDocument::new()?;
    // The sound switch chooses a separate system sound. The banner itself is silent.
    doc.LoadXml(h!(r#"<toast><visual><binding template="ToastGeneric"><text/><text/></binding></visual><audio silent="true"/></toast>"#))?;
    let fields = doc.GetElementsByTagName(h!("text"))?;
    for (index, value) in [title, body].into_iter().enumerate() {
        let node = doc.CreateTextNode(&HSTRING::from(value))?;
        fields.Item(index as u32)?.AppendChild(&node)?;
    }
    ToastNotification::CreateToastNotification(&doc)
}

#[cfg(windows)]
fn show_windows_toast(
    toast: &windows::UI::Notifications::ToastNotification,
) -> windows::core::Result<()> {
    use windows::{UI::Notifications::ToastNotificationManager, core::HSTRING};

    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?;
    notifier.Show(toast)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conversation_that_is_not_open_is_told_about_when_it_stops() {
        let row = |id: &str, status: &str| -> wisp_dto::SessionSearchInfo {
            serde_json::from_value(serde_json::json!({
                "id": id, "project_id": "p", "project_name": "Lab",
                "title": format!("About {id}"), "status": status
            }))
            .unwrap()
        };
        let before = [
            row("a", "running"),
            row("b", "running"),
            row("c", "running"),
            row("d", "complete"),
        ];
        let after = [
            row("a", "needs_you"),
            row("b", "complete"),
            row("c", "running"),
            row("d", "needs_you"),
            row("e", "complete"),
        ];
        assert_eq!(
            elsewhere(&before, &after, None),
            [
                (Event::NeedsYou, "About a".to_string()),
                (Event::Done, "About b".to_string()),
            ]
        );
        // The open conversation is told about on its own.
        assert_eq!(
            elsewhere(&before, &after, Some("a")),
            [(Event::Done, "About b".to_string())]
        );
        assert!(elsewhere(&[], &after, None).is_empty());
        assert_eq!(title(Event::NeedsYou), "A conversation needs you");
    }

    const BOTH: Choice = Choice {
        banner: true,
        sound: true,
    };

    #[test]
    fn the_user_is_told_only_when_away_and_only_as_they_chose() {
        let quiet = Choice {
            banner: false,
            sound: false,
        };
        assert!(wanted(Choice::default(), false));
        assert!(!wanted(Choice::default(), true));
        assert!(!wanted(quiet, false));
        assert!(wanted(
            Choice {
                banner: false,
                sound: true
            },
            false
        ));
        // Saved switches are read back; anything else keeps the default.
        assert_eq!(Choice::from_saved(None, None), Choice::default());
        assert_eq!(
            Choice::from_saved(Some("false"), Some(" true ")),
            Choice {
                banner: false,
                sound: true
            }
        );
        assert_eq!(
            Choice::from_saved(Some("maybe"), Some("")),
            Choice::default()
        );
    }

    #[test]
    fn sound_preview_reports_errors_and_never_posts_a_banner() {
        let mut native_calls = 0;
        let result = execute_sound(
            System::Windows,
            "Notification.Mail",
            |cue| {
                native_calls += 1;
                assert_eq!(cue, WindowsCue::Alias("Notification.Mail"));
                Err("muted or missing".into())
            },
            |_| panic!("Windows does not launch a player"),
        );
        assert_eq!(result, Err("muted or missing".into()));
        assert_eq!(native_calls, 1);
        for system in [System::Mac, System::Linux] {
            let mut commands = Vec::new();
            assert_eq!(
                execute_sound(
                    system,
                    "../../bad",
                    |_| panic!("not Windows"),
                    |command| {
                        commands.push(command);
                        Err("player unavailable".into())
                    }
                ),
                Err("player unavailable".into())
            );
            assert_eq!(commands.len(), 1);
            assert_eq!(
                commands[0].0,
                if system == System::Mac {
                    "/usr/bin/afplay"
                } else {
                    "canberra-gtk-play"
                }
            );
        }
    }

    #[test]
    fn windows_notification_sounds_use_native_events_without_a_shell_or_an_extra_banner_sound() {
        let audible = Choice {
            banner: false,
            sound: true,
        };
        for alias in &notification_sounds::WINDOWS[..8] {
            assert_eq!(
                windows_sound(audible, alias),
                Some(WindowsCue::Alias(alias))
            );
            assert!(commands_with(System::Windows, audible, alias, "title", "body").is_empty());
            assert_eq!(windows_sound(Choice::default(), alias), None);
        }
        assert_eq!(
            windows_sound(audible, "C:/payload.wav"),
            Some(WindowsCue::Alias("Notification.Default"))
        );
        for old in ["Asterisk", "Beep", "Exclamation", "Hand", "Question"] {
            assert!(matches!(
                windows_sound(audible, old),
                Some(WindowsCue::Message(_))
            ));
        }
    }

    #[test]
    fn the_chosen_sound_is_played_and_only_a_known_one() {
        let chosen = |system, sound| {
            commands_with(
                system,
                Choice {
                    banner: false,
                    sound: true,
                },
                sound,
                "t",
                "b",
            )
            .remove(0)
        };
        assert_eq!(
            chosen(System::Mac, "Submarine").1,
            ["/System/Library/Sounds/Submarine.aiff"]
        );
        // A name the system does not have, or a path, falls back to its
        // default rather than reaching the player.
        assert_eq!(
            chosen(System::Mac, "../../etc/passwd").1,
            ["/System/Library/Sounds/Glass.aiff"]
        );
        assert_eq!(chosen(System::Linux, "bell").1[0], "--id=bell");
        assert_eq!(chosen(System::Linux, "Glass").1[0], "--id=complete");
        assert_eq!(
            windows_sound(
                Choice {
                    banner: false,
                    sound: true
                },
                "Exclamation"
            ),
            Some(WindowsCue::Message(
                notification_sounds::MessageSound::Exclamation
            ))
        );
        assert_eq!(sound_of(System::Mac, None), "Glass");
        assert_eq!(sound_of(System::Mac, Some(" Ping ")), "Ping");
        for system in [System::Mac, System::Linux, System::Windows] {
            assert!(!sounds(system).is_empty());
        }
    }

    #[test]
    fn the_end_of_a_background_run_is_told_as_the_webview_tells_it() {
        assert_eq!(
            run_ended("succeeded", " Count the reads ", "Align"),
            (
                Event::RunDone,
                "Count the reads · Background run finished: Align".to_string()
            )
        );
        for status in ["failed", "cancelled", "timed_out", "lost"] {
            assert_eq!(
                run_ended(status, "", "Align"),
                (Event::RunEnded, "Background run ended: Align".to_string()),
                "{status}"
            );
        }
        assert_eq!(title(Event::RunDone), "Task completed");
        assert_eq!(title(Event::RunEnded), "Task failed");
        // Not while its conversation is on screen in the focused window,
        // and only as the user chose.
        assert!(run_end_wanted(Choice::default(), false));
        assert!(!run_end_wanted(Choice::default(), true));
        let quiet = Choice {
            banner: false,
            sound: false,
        };
        assert!(!run_end_wanted(quiet, false));
    }

    #[test]
    fn the_body_names_the_conversation_on_one_short_line() {
        assert_eq!(body("  count\nthe   reads "), "count the reads");
        assert_eq!(body(&"x".repeat(100)), format!("{}…", "x".repeat(80)));
        assert_eq!(body("  "), "A conversation");
    }

    #[test]
    fn a_title_with_quotes_cannot_end_the_script_it_is_quoted_in() {
        let run = commands(
            System::Mac,
            BOTH,
            "Wisp has answered",
            "say \"hi\" \\ then\ndisplay dialog \"x\"",
        );
        assert_eq!(run.len(), 2);
        assert_eq!(run[0].0, "/usr/bin/osascript");
        assert_eq!(
            run[0].1,
            [
                "-e",
                "display notification \"say \\\"hi\\\" \\\\ then display dialog \\\"x\\\"\" \
                 with title \"Wisp has answered\""
            ]
        );
        assert_eq!(run[1].0, "/usr/bin/afplay");
        // Only what was chosen is run.
        let silent = commands(System::Mac, Choice::default(), "t", "b");
        assert_eq!(silent.len(), 1);
        let none = commands(
            System::Mac,
            Choice {
                banner: false,
                sound: false,
            },
            "t",
            "b",
        );
        assert!(none.is_empty());
    }

    #[test]
    fn other_systems_are_told_their_own_way_or_not_at_all() {
        let linux = commands(System::Linux, BOTH, "-t", "--body");
        // After `--`, a title that begins with a dash is still a title.
        assert_eq!(linux[0].0, "notify-send");
        assert_eq!(linux[0].1, ["--app-name=Wisp", "--", "-t", "--body"]);
        assert_eq!(linux[1].0, "canberra-gtk-play");
        // Both the banner and optional sound are native on Windows.
        let windows = commands(System::Windows, BOTH, "t", "b");
        assert!(windows.is_empty());
        assert_eq!(
            windows_sound(BOTH, "Notification.Mail"),
            Some(WindowsCue::Alias("Notification.Mail"))
        );
        assert_eq!(windows_sound(Choice::default(), "Notification.Mail"), None);
        assert!(commands(System::Windows, Choice::default(), "t", "b").is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn windows_toast_keeps_the_saved_text_and_plays_only_the_chosen_sound() {
        use windows::core::h;

        let title = "Wisp <&> needs you";
        let body = "中文 </text><audio silent=\"false\"/>";
        let doc = windows_toast(title, body).unwrap().Content().unwrap();
        let text = doc.GetElementsByTagName(h!("text")).unwrap();
        assert_eq!(text.Length().unwrap(), 2);
        assert_eq!(text.Item(0).unwrap().InnerText().unwrap(), title);
        assert_eq!(text.Item(1).unwrap().InnerText().unwrap(), body);
        let audio = doc.GetElementsByTagName(h!("audio")).unwrap();
        assert_eq!(audio.Length().unwrap(), 1);
        assert!(
            audio
                .Item(0)
                .unwrap()
                .GetXml()
                .unwrap()
                .to_string()
                .contains("silent=\"true\"")
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "needs the GPUI MSI installed and a desktop notification session"]
    fn installed_windows_app_delivers_a_toast_to_its_own_history() -> windows::core::Result<()> {
        use std::time::{Duration, Instant};
        use windows::{
            UI::Notifications::ToastNotificationManager,
            core::{HSTRING, h},
        };

        let app_id = HSTRING::from(APP_ID);
        let tag = HSTRING::from(&uuid::Uuid::new_v4().simple().to_string()[..16]);
        let group = h!("install-test");
        let history = ToastNotificationManager::History()?;
        let toast = windows_toast("Wisp Science GPUI", "Checking notification delivery")?;
        toast.SetTag(&tag)?;
        toast.SetGroup(group)?;
        toast.SetSuppressPopup(true)?;
        show_windows_toast(&toast)?;
        let delivery = (|| -> windows::core::Result<bool> {
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                let items = history.GetHistoryWithId(&app_id)?;
                for i in 0..items.Size()? {
                    let entry = items.GetAt(i)?;
                    if entry.Tag()? == tag && entry.Group()? == *group {
                        return Ok(true);
                    }
                }
                if Instant::now() >= deadline {
                    return Ok(false);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        })();
        history.RemoveGroupedTagWithId(&tag, group, &app_id)?;
        assert!(
            delivery?,
            "Windows did not retain the tagged notification under the installed application ID"
        );
        Ok(())
    }
}
