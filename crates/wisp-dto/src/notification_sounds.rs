//! Portable notification sound identities. Values never name arbitrary files or commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Mac,
    Linux,
    Windows,
}
impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Mac
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

pub const MAC: &[&str] = &[
    "Glass",
    "Basso",
    "Blow",
    "Bottle",
    "Frog",
    "Funk",
    "Hero",
    "Morse",
    "Ping",
    "Pop",
    "Purr",
    "Sosumi",
    "Submarine",
    "Tink",
];
pub const LINUX: &[&str] = &[
    "complete",
    "message",
    "message-new-instant",
    "bell",
    "dialog-information",
    "dialog-warning",
];
/// The legacy desktop's Windows event aliases, followed by existing GPUI choices.
pub const WINDOWS: &[&str] = &[
    "Notification.Default",
    "Notification.IM",
    "Notification.Mail",
    "Notification.Reminder",
    "Notification.SMS",
    "SystemAsterisk",
    "SystemExclamation",
    "SystemNotification",
    "Asterisk",
    "Beep",
    "Exclamation",
    "Hand",
    "Question",
];

pub fn sounds(platform: Platform) -> &'static [&'static str] {
    match platform {
        Platform::Mac => MAC,
        Platform::Linux => LINUX,
        Platform::Windows => WINDOWS,
    }
}
pub fn resolve(platform: Platform, saved: Option<&str>) -> &'static str {
    let offered = sounds(platform);
    saved
        .map(str::trim)
        .and_then(|value| offered.iter().copied().find(|id| *id == value))
        .unwrap_or(offered[0])
}
/// Import known identities from any platform; the current platform resolves its fallback.
pub fn imported(value: &str) -> Option<&str> {
    let value = value.trim();
    (value.is_empty() || MAC.contains(&value) || LINUX.contains(&value) || WINDOWS.contains(&value))
        .then_some(value)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageSound {
    Asterisk,
    Beep,
    Exclamation,
    Hand,
    Question,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowsCue {
    Alias(&'static str),
    Message(MessageSound),
}

pub fn windows_cue(value: &str) -> Option<WindowsCue> {
    let value = WINDOWS.iter().copied().find(|id| *id == value)?;
    Some(match value {
        "Asterisk" => WindowsCue::Message(MessageSound::Asterisk),
        "Beep" => WindowsCue::Message(MessageSound::Beep),
        "Exclamation" => WindowsCue::Message(MessageSound::Exclamation),
        "Hand" => WindowsCue::Message(MessageSound::Hand),
        "Question" => WindowsCue::Message(MessageSound::Question),
        alias => WindowsCue::Alias(alias),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn notification_sound_catalog_preserves_windows_events_and_existing_native_choices() {
        for alias in &WINDOWS[..8] {
            assert_eq!(windows_cue(alias), Some(WindowsCue::Alias(alias)));
        }
        for (id, kind) in [
            ("Asterisk", MessageSound::Asterisk),
            ("Beep", MessageSound::Beep),
            ("Exclamation", MessageSound::Exclamation),
            ("Hand", MessageSound::Hand),
            ("Question", MessageSound::Question),
        ] {
            assert_eq!(resolve(Platform::Windows, Some(id)), id);
            assert_eq!(windows_cue(id), Some(WindowsCue::Message(kind)));
        }
        for platform in [Platform::Mac, Platform::Linux, Platform::Windows] {
            let all = sounds(platform);
            assert_eq!(
                all.iter().collect::<std::collections::HashSet<_>>().len(),
                all.len()
            );
            for id in all {
                assert_eq!(imported(id), Some(*id));
            }
        }
    }
    #[test]
    fn notification_sound_catalog_rejects_paths_and_uses_the_platform_default() {
        for bad in [
            "../Ping",
            "C:/secret.wav",
            "Notification.Mail; bad",
            "unknown",
        ] {
            assert_eq!(imported(bad), None);
            assert_eq!(windows_cue(bad), None);
            assert_eq!(
                resolve(Platform::Windows, Some(bad)),
                "Notification.Default"
            );
        }
        assert_eq!(resolve(Platform::Mac, Some("Notification.Mail")), "Glass");
        assert_eq!(resolve(Platform::Linux, Some("Ping")), "complete");
        assert_eq!(imported(" Ping "), Some("Ping"));
        assert_eq!(imported(""), Some(""));
    }
}
