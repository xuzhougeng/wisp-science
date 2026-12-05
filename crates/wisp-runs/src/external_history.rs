//! Bounded Codex / Claude history reads in registered SSH and WSL contexts.
//! Transport uses the same command builder as environment probes. Parsing the
//! provider's JSONL and importing messages belong to the application service.

use crate::context_probe::{build_probe_command, ProbeRunner};
use crate::remote_file::{protocol_payload, shell_single_quote};
use wisp_store::{ExecutionContext, ExecutionContextKind};

pub const MAX_BYTES: u64 = 32 * 1024 * 1024;
pub const PREFIX_BYTES: u64 = 256 * 1024;
pub const MAX_FILES: usize = 200;
const LIST_MARKER: &[u8] = b"WISP_HISTORY_LIST_V1\0";
const FILE_MARKER: &[u8] = b"WISP_HISTORY_FILE_V1\0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Codex,
    Claude,
}

impl Provider {
    fn root(self) -> &'static str {
        match self {
            Self::Codex => ".codex/sessions",
            Self::Claude => ".claude/projects",
        }
    }

    fn pattern(self) -> &'static str {
        match self {
            Self::Codex => "rollout-*.jsonl",
            Self::Claude => "*.jsonl",
        }
    }

    pub fn validate_path(self, path: &str) -> Result<(), String> {
        if !path.starts_with('/')
            || path.len() > 4096
            || path.chars().any(char::is_control)
            || path.split('/').any(|part| matches!(part, "." | ".."))
        {
            return Err("Invalid conversation source path".into());
        }
        let marker = format!("/{}/", self.root());
        let relative = path
            .split_once(&marker)
            .map(|(_, relative)| relative)
            .ok_or("Conversation is outside the provider's history folder")?;
        let name = relative.rsplit('/').next().unwrap_or_default();
        if !name.ends_with(".jsonl")
            || (self == Self::Codex && !name.starts_with("rollout-"))
            || (self == Self::Claude && relative.split('/').count() != 2)
            || relative.split('/').any(str::is_empty)
        {
            return Err("Invalid conversation filename".into());
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct HistoryFile {
    pub provider: Provider,
    pub path: String,
    pub size: u64,
    pub modified_ms: i64,
    pub prefix: String,
}

fn list_script(provider: Provider) -> String {
    let root = provider.root();
    let pattern = provider.pattern();
    let depth = if provider == Provider::Claude {
        "-mindepth 2 -maxdepth 2"
    } else {
        ""
    };
    // GNU find supplies timestamps in one pass. BSD find (macOS SSH hosts)
    // falls back to stat. Filenames containing line breaks are not supported.
    format!(
        r#"LC_ALL=C
export LC_ALL
root=$HOME/{root}
printf 'WISP_HISTORY_LIST_V1\000'
if [ ! -d "$root" ]; then printf '\000'; exit 0; fi
if [ ! -r "$root" ] || [ ! -x "$root" ]; then
  printf 'Cannot read the history folder\n' >&2; exit 66
fi
listing=$(find "$root" {depth} -type f -name '{pattern}' -printf '%T@\t%s\t%p\n' 2>/dev/null)
if [ -z "$listing" ]; then
  stamp_format=$(printf '%s\t%s\t%s' '%m' '%z' '%N')
  listing=$(find "$root" {depth} -type f -name '{pattern}' -exec stat -f "$stamp_format" {{}} \; 2>/dev/null)
fi
printf '%s\n' "$listing" | sort -rn | head -{MAX_FILES} |
while IFS="$(printf '\t')" read -r mtime size file; do
  case "$size" in ''|*[!0-9]*) continue ;; esac
  if [ "$size" -gt {MAX_BYTES} ] || [ -L "$file" ]; then continue; fi
  prefix=$size
  if [ "$prefix" -gt {PREFIX_BYTES} ]; then prefix={PREFIX_BYTES}; fi
  printf '%s\000%s\000%s\000%s\000' "$file" "$size" "$mtime" "$prefix"
  head -c "$prefix" "$file" || exit 68
done
printf '\000'"#
    )
}

fn file_script(provider: Provider, path: &str) -> Result<String, String> {
    provider.validate_path(path)?;
    let root = provider.root();
    let file = shell_single_quote(path);
    // Resolve the parent on the remote host: a symlinked directory must not
    // turn an apparently valid history path into a read outside that folder.
    Ok(format!(
        r#"LC_ALL=C
root=$HOME/{root}
file={file}
case "$file" in "$root"/*) ;; *) exit 66 ;; esac
if [ ! -f "$file" ] || [ -L "$file" ]; then
  printf 'Conversation file is missing or is a symbolic link\n' >&2; exit 66
fi
physical_root=$(cd "$root" && pwd -P) || exit 66
parent=$(dirname "$file")
physical_parent=$(cd "$parent" && pwd -P) || exit 66
case "$physical_parent/" in "$physical_root/"*) ;; *)
  printf 'Conversation is outside the history folder\n' >&2; exit 66 ;;
esac
size=$(wc -c < "$file") || exit 66
if [ "$size" -gt {MAX_BYTES} ]; then
  printf 'Conversation exceeds the 32 MB import limit\n' >&2; exit 67
fi
printf 'WISP_HISTORY_FILE_V1\000'
printf '%s\000' "$size"
head -c "$size" "$file""#
    ))
}

fn run(
    context: &ExecutionContext,
    script: &str,
    runner: &mut dyn ProbeRunner,
) -> Result<Vec<u8>, String> {
    if context.kind == ExecutionContextKind::Local {
        return Err("Local histories use the local file reader".into());
    }
    let command = build_probe_command(context, script)?;
    let output = runner.run(&command)?;
    if output.status != 0 {
        return Err(format!(
            "History read failed in {} (exit {}): {}",
            context.label,
            output.status,
            output.stderr.trim()
        ));
    }
    Ok(output.stdout)
}

fn field<'a>(payload: &mut &'a [u8]) -> Result<&'a str, String> {
    let end = payload
        .iter()
        .position(|byte| *byte == 0)
        .ok_or("Incomplete history response")?;
    let value = std::str::from_utf8(&payload[..end]).map_err(|_| "Invalid history field")?;
    *payload = &payload[end + 1..];
    Ok(value)
}

fn parse_list(provider: Provider, stdout: &[u8]) -> Result<Vec<HistoryFile>, String> {
    let mut payload = protocol_payload(stdout, LIST_MARKER)?;
    let mut files = Vec::new();
    loop {
        let path = field(&mut payload)?.to_owned();
        if path.is_empty() {
            if !payload.is_empty() {
                return Err("Unexpected data after history listing".into());
            }
            return Ok(files);
        }
        provider.validate_path(&path)?;
        let size = field(&mut payload)?
            .parse::<u64>()
            .map_err(|_| "Invalid history size")?;
        let seconds = field(&mut payload)?
            .parse::<f64>()
            .map_err(|_| "Invalid history timestamp")?;
        let prefix = field(&mut payload)?
            .parse::<usize>()
            .map_err(|_| "Invalid history prefix")?;
        if files.len() >= MAX_FILES
            || size > MAX_BYTES
            || prefix as u64 > PREFIX_BYTES
            || prefix as u64 > size
            || prefix > payload.len()
            || !seconds.is_finite()
        {
            return Err("History listing exceeds its limits or is incomplete".into());
        }
        files.push(HistoryFile {
            provider,
            path,
            size,
            modified_ms: (seconds * 1000.) as i64,
            prefix: String::from_utf8_lossy(&payload[..prefix]).into_owned(),
        });
        payload = &payload[prefix..];
    }
}

pub fn list(
    context: &ExecutionContext,
    runner: &mut dyn ProbeRunner,
) -> Result<Vec<HistoryFile>, String> {
    let mut files = Vec::new();
    for provider in [Provider::Codex, Provider::Claude] {
        files.extend(parse_list(
            provider,
            &run(context, &list_script(provider), runner)?,
        )?);
    }
    files.sort_by_key(|file| std::cmp::Reverse(file.modified_ms));
    Ok(files)
}

pub fn read(
    context: &ExecutionContext,
    path: &str,
    runner: &mut dyn ProbeRunner,
) -> Result<(Provider, String), String> {
    let provider = [Provider::Codex, Provider::Claude]
        .into_iter()
        .find(|provider| provider.validate_path(path).is_ok())
        .ok_or("Only Codex and Claude Code history files can be imported")?;
    let stdout = run(context, &file_script(provider, path)?, runner)?;
    let mut payload = protocol_payload(&stdout, FILE_MARKER)?;
    let size = field(&mut payload)?
        .trim()
        .parse::<u64>()
        .map_err(|_| "Invalid history size")?;
    if size > MAX_BYTES || size != payload.len() as u64 {
        return Err(
            "Conversation source is oversized or changed while being read; refresh and retry"
                .into(),
        );
    }
    Ok((
        provider,
        std::str::from_utf8(payload)
            .map_err(|_| "Conversation is not UTF-8")?
            .to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_probe::{ProbeCommand, ProbeCommandOutput};
    use std::collections::VecDeque;

    struct FakeRunner(VecDeque<Vec<u8>>);
    impl ProbeRunner for FakeRunner {
        fn run(&mut self, command: &ProbeCommand) -> Result<ProbeCommandOutput, String> {
            assert_eq!(command.program, "wsl.exe");
            assert_eq!(&command.args[..5], ["-d", "Ubuntu", "--exec", "sh", "-lc"]);
            Ok(ProbeCommandOutput {
                status: 0,
                stdout: self.0.pop_front().expect("unexpected command"),
                stderr: String::new(),
            })
        }
    }

    fn frame(path: &str, prefix: &[u8]) -> Vec<u8> {
        let mut bytes = b"login banner\nWISP_HISTORY_LIST_V1\0".to_vec();
        bytes.extend(
            format!(
                "{path}\0{}\01700000000.25\0{}\0",
                prefix.len(),
                prefix.len()
            )
            .as_bytes(),
        );
        bytes.extend(prefix);
        bytes.push(0);
        bytes
    }

    #[test]
    fn history_listing_frames_are_bounded_and_banner_tolerant() {
        let path = "/home/person/.codex/sessions/2026/rollout-1.jsonl";
        let data = frame(path, b"{}\n");
        let files = parse_list(Provider::Codex, &data).unwrap();
        assert_eq!(files[0].path, path);
        assert_eq!(files[0].modified_ms, 1_700_000_000_250);
        assert!(parse_list(Provider::Codex, &data[..data.len() - 2]).is_err());
        assert!(parse_list(Provider::Codex, b"no marker").is_err());
        let mut oversized = LIST_MARKER.to_vec();
        oversized.extend(format!("{path}\0{}\00\01\0x\0", MAX_BYTES + 1).as_bytes());
        assert!(parse_list(Provider::Codex, &oversized).is_err());
    }

    #[test]
    fn history_paths_and_shell_arguments_are_restricted() {
        for path in [
            "/etc/passwd",
            "/x/.codex/sessions/../rollout-a.jsonl",
            "/x/.codex/sessions/rollout-a.jsonl\n",
            "/x/.claude/projects/p/subagents/a.jsonl",
        ] {
            assert!([Provider::Codex, Provider::Claude]
                .iter()
                .all(|p| p.validate_path(path).is_err()));
        }
        let quoted = file_script(
            Provider::Codex,
            "/home/it's me/.codex/sessions/rollout-$(touch x).jsonl",
        )
        .unwrap();
        assert!(
            quoted.contains("file='/home/it'\"'\"'s me/.codex/sessions/rollout-$(touch x).jsonl'")
        );
        assert!(quoted.contains("physical_parent"));
        assert!(quoted.contains("[ -L \"$file\" ]"));
    }

    #[test]
    fn history_reader_routes_through_context_without_real_processes() {
        let context = ExecutionContext::new("wsl:Ubuntu", "Ubuntu").unwrap();
        let path = "/home/user/.claude/projects/p/session.jsonl";
        let mut runner = FakeRunner(VecDeque::from([
            b"motd\nWISP_HISTORY_FILE_V1\0   3\0{}\n".to_vec()
        ]));
        assert_eq!(
            read(&context, path, &mut runner).unwrap(),
            (Provider::Claude, "{}\n".into())
        );
        let mut runner = FakeRunner(VecDeque::from([b"WISP_HISTORY_FILE_V1\04\0{}\n".to_vec()]));
        assert!(read(&context, path, &mut runner).is_err());
        assert!(read(&context, "/etc/passwd", &mut FakeRunner(VecDeque::new())).is_err());
    }

    #[test]
    fn history_ssh_uses_saved_connection_and_reports_scan_errors() {
        struct SshRunner;
        impl ProbeRunner for SshRunner {
            fn run(&mut self, command: &ProbeCommand) -> Result<ProbeCommandOutput, String> {
                assert_eq!(command.program, "ssh");
                assert!(command.args.windows(2).any(|pair| pair == ["-p", "2222"]));
                assert!(command.args.iter().any(|arg| arg == "researcher@lab"));
                assert_eq!(command.args.last(), Some(&command.script));
                Ok(ProbeCommandOutput {
                    status: 255,
                    stdout: Vec::new(),
                    stderr: "connection refused".into(),
                })
            }
        }
        let mut context = ExecutionContext::new("ssh:lab", "Lab server").unwrap();
        context.config_json =
            serde_json::json!({"alias":"lab", "user":"researcher", "port":2222}).to_string();
        let error = list(&context, &mut SshRunner).unwrap_err();
        assert!(
            error.contains("Lab server") && error.contains("connection refused"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn history_scripts_read_only_temp_fixtures_and_reject_symlink_escape() {
        use std::{fs, os::unix::fs::symlink, process::Command};
        let home = std::env::temp_dir().join(format!(
            "wisp-history-{}-it's a fixture",
            uuid::Uuid::new_v4()
        ));
        let codex = home.join(".codex/sessions/2026");
        let claude = home.join(".claude/projects/project");
        fs::create_dir_all(&codex).unwrap();
        fs::create_dir_all(&claude).unwrap();
        let file = codex.join("rollout-$(literal).jsonl");
        fs::write(&file, "{}\n").unwrap();
        fs::write(claude.join("chat.jsonl"), "{}\n").unwrap();
        let run = |script: &str| {
            Command::new("sh")
                .args(["-c", script])
                .env("HOME", &home)
                .output()
                .unwrap()
        };
        for provider in [Provider::Codex, Provider::Claude] {
            let output = run(&list_script(provider));
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let files = parse_list(provider, &output.stdout).unwrap();
            assert_eq!(files.len(), 1);
            assert_eq!(files[0].prefix, "{}\n");
        }
        let output = run(&file_script(Provider::Codex, file.to_str().unwrap()).unwrap());
        assert!(output.status.success());
        let mut payload = protocol_payload(&output.stdout, FILE_MARKER).unwrap();
        assert_eq!(field(&mut payload).unwrap().trim(), "3");
        assert_eq!(payload, b"{}\n");
        let outside = home.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("rollout-secret.jsonl"), "private").unwrap();
        symlink(&outside, codex.join("escape")).unwrap();
        let escaped = codex.join("escape/rollout-secret.jsonl");
        let output = run(&file_script(Provider::Codex, escaped.to_str().unwrap()).unwrap());
        assert!(!output.status.success());
        assert!(!String::from_utf8_lossy(&output.stdout).contains("private"));
        assert_eq!(fs::read(&file).unwrap(), b"{}\n");
        fs::remove_dir_all(home).unwrap();
    }
}
