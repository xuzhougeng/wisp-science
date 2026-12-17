//! What the Python and R that a Run really started say about themselves.
//!
//! A Run's command is free text, so the interpreter it starts cannot be told
//! from outside: `conda activate x && python fit.py` and `bash pipeline.sh`
//! look alike to Wisp. The job's script therefore puts a startup file in front
//! of every Python and R it starts, each interpreter leaves a small report in
//! the Run's folder, and the reports are read back when the Run ends.
//!
//! An interpreter that could not be reached, such as `Rscript --vanilla`, one
//! inside a container, or a scheduler job that does not pass the environment
//! on, leaves nothing. Then nothing is recorded: a missing report is a gap
//! that shows, a wrong one would not.

use std::collections::BTreeSet;
use std::io::Read;

use base64::Engine;
use serde_json::{json, Value};

use super::{
    checked_output, ssh_script_command, LocalTransport, RemoteRun, RemoteRunHandle,
    RunCommandRunner, REMOTE_RPC_TIMEOUT,
};

const PYTHON_HOOK: &str = include_str!("../../../../python/run_report/sitecustomize.py");
const R_HOOK: &str = include_str!("../../../../r/run_report_profile.R");
const PYTHON_DELIMITER: &str = "__WISP_PYTHON_REPORT__";
const R_DELIMITER: &str = "__WISP_R_REPORT__";
const MARKER: &str = "__WISP_ENVREPORT__";
const HEADER: &str = "wisp-interpreter-report\t1";
/// As many as the startup files write before they leave a note instead.
const MAX_REPORTS: usize = 16;
/// The answer of one script call keeps its last 64 KiB. Package lists shrink
/// to a third or less when compressed, and grow by a third as base64.
const MAX_TOTAL_BYTES: usize = 128 * 1024;
const RPC_LABEL: &str = "collect interpreter reports";

/// Shell lines of the prepare script that put the startup files beside the
/// job's script. A folder that cannot be written is removed again, and the job
/// then runs as it would have without it.
pub(super) fn install_lines() -> String {
    let python = PYTHON_HOOK.trim_end();
    let r = R_HOOK.trim_end();
    format!(
        r#"(
  mkdir -p "$workdir/.wisp-env/python" "$workdir/.wisp-env/reports" &&
  cat > "$workdir/.wisp-env/python/sitecustomize.py" <<'{PYTHON_DELIMITER}' &&
{python}
{PYTHON_DELIMITER}
  cat > "$workdir/.wisp-env/profile.R" <<'{R_DELIMITER}'
{r}
{R_DELIMITER}
) || rm -rf "$workdir/.wisp-env""#
    )
}

/// Lines of the job's script, before the command: every Python and R that the
/// command starts reads its startup file first. What the person set before
/// stays: the search path is added to, and their R profile is still read.
pub(super) const COMMAND_LINES: &str = r#"# Wisp: the Python and R this job starts say which version and packages they are.
if [ -d "$(dirname "$0")/.wisp-env/reports" ]; then
  __wisp_env="$(cd "$(dirname "$0")" && pwd)/.wisp-env"
  export WISP_RUN_REPORT_DIR="$__wisp_env/reports"
  export PYTHONPATH="$__wisp_env/python${PYTHONPATH:+:$PYTHONPATH}"
  if [ -n "${R_PROFILE_USER:-}" ]; then export WISP_R_PROFILE_USER="$R_PROFILE_USER"; fi
  export R_PROFILE_USER="$__wisp_env/profile.R"
  unset __wisp_env
fi
"#;

fn collect_payload(workdir: &str) -> String {
    format!(
        r#"set -eu
dir="$HOME/{workdir}/.wisp-env/reports"
if [ ! -d "$dir" ]; then
  printf '{MARKER}:absent\n{MARKER}:done\n'
  exit 0
fi
if ! command -v base64 >/dev/null 2>&1; then
  printf '{MARKER}:noencoder\n{MARKER}:done\n'
  exit 0
fi
if [ -e "$dir/overflow" ]; then printf '{MARKER}:overflow\n'; fi
count=0
total=0
set --
for f in "$dir"/*.report; do
  [ -f "$f" ] || continue
  size=$(wc -c < "$f" | tr -d '[:space:]')
  count=$((count + 1))
  total=$((total + size))
  if [ "$count" -gt {MAX_REPORTS} ] || [ "$total" -gt {MAX_TOTAL_BYTES} ]; then
    printf '{MARKER}:overflow\n'
    break
  fi
  set -- "$@" "$f"
done
if [ "$#" -gt 0 ]; then
  if command -v gzip >/dev/null 2>&1; then
    printf '{MARKER}:gzip\n'
    cat "$@" | gzip -c | base64
  else
    printf '{MARKER}:plain\n'
    cat "$@" | base64
  fi
  printf '{MARKER}:end\n'
fi
printf '{MARKER}:done\n'
"#
    )
}

/// The reports of one Run as they were read back.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Collected {
    pub reports: Vec<Value>,
    /// False when some were left out: too many, too large or unreadable.
    pub complete: bool,
}

/// `None` for a Run that was started without the startup files, or on a host
/// that cannot send the reports back.
pub(super) fn parse_collected(stdout: &str) -> Result<Option<Collected>, String> {
    let normalized = stdout.replace("\r\n", "\n");
    let mut lines = normalized.lines();
    let mut complete = true;
    let mut text = String::new();
    let mut done = false;
    while let Some(line) = lines.next() {
        let Some(rest) = line.strip_prefix(&format!("{MARKER}:")) else {
            continue;
        };
        match rest {
            "done" => {
                done = true;
                break;
            }
            "absent" | "noencoder" => return Ok(None),
            "overflow" => complete = false,
            "gzip" | "plain" => {
                let mut encoded = String::new();
                let mut closed = false;
                for line in lines.by_ref() {
                    if line == format!("{MARKER}:end") {
                        closed = true;
                        break;
                    }
                    encoded.push_str(line.trim());
                }
                if !closed {
                    return Err("interpreter reports ended mid-stream".into());
                }
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(encoded.as_bytes())
                    .map_err(|error| format!("interpreter reports are not base64: {error}"))?;
                let bytes = if rest == "gzip" {
                    let mut plain = Vec::new();
                    flate2::read::GzDecoder::new(bytes.as_slice())
                        .take(4 * MAX_TOTAL_BYTES as u64)
                        .read_to_end(&mut plain)
                        .map_err(|error| format!("interpreter reports are not gzip: {error}"))?;
                    plain
                } else {
                    bytes
                };
                text = String::from_utf8_lossy(&bytes).into_owned();
            }
            other => return Err(format!("unexpected interpreter report marker: {other}")),
        }
    }
    if !done {
        return Err("interpreter reports did not confirm completion".into());
    }
    let (reports, all_read) = parse_reports(&text);
    Ok(Some(Collected {
        reports,
        complete: complete && all_read,
    }))
}

/// The reports in `text`, one after the other as the startup files wrote
/// them. The flag is false when one of them could not be read.
fn parse_reports(text: &str) -> (Vec<Value>, bool) {
    let mut all_read = true;
    let mut reports: Vec<Value> = Vec::new();
    let mut chunks: Vec<Vec<&str>> = Vec::new();
    for line in text.lines() {
        if line.starts_with("wisp-interpreter-report\t") {
            chunks.push(vec![line]);
        } else if let Some(chunk) = chunks.last_mut() {
            chunk.push(line);
        } else if !line.trim().is_empty() {
            all_read = false;
        }
    }
    for chunk in chunks {
        if chunk[0] != HEADER {
            // Written by a newer startup file than this version reads.
            all_read = false;
            continue;
        }
        let field = |name: &str| {
            chunk
                .iter()
                .find_map(|line| line.strip_prefix(name)?.strip_prefix('\t'))
                .map(|value| value.trim().to_owned())
                .unwrap_or_default()
        };
        let language = field("language");
        let version = field("version");
        if !matches!(language.as_str(), "python" | "r") || version.is_empty() {
            all_read = false;
            continue;
        }
        let packages: Vec<Value> = chunk
            .iter()
            .filter_map(|line| line.strip_prefix("package\t"))
            .filter_map(|row| row.split_once('\t'))
            .filter(|(name, version)| !name.is_empty() && !version.is_empty())
            .map(|(name, version)| json!({ "name": name, "version": version }))
            .collect();
        let report = json!({
            "language": language,
            "version": version,
            "platform": field("platform"),
            "executable": field("executable"),
            "packages": packages,
        });
        if !reports.contains(&report) {
            reports.push(report);
        }
    }
    reports.sort_by_cached_key(|report| {
        ["language", "executable", "version"]
            .map(|key| report[key].as_str().unwrap_or("").to_owned())
    });
    (reports, all_read)
}

/// The languages a Run started as far as its command and scripts tell. A word
/// that only looks like one counts too: expecting a report that never comes
/// leaves a gap, and expecting none could hide one.
fn started_languages(command: &str, scripts: &[String]) -> BTreeSet<&'static str> {
    let mut started = BTreeSet::new();
    let words = command
        .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/')))
        .chain(scripts.iter().map(String::as_str));
    for word in words {
        let name = word.rsplit('/').next().unwrap_or(word);
        let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
        let python = name
            .strip_prefix("python")
            .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit() || c == '.'));
        if python || (!stem.is_empty() && extension == "py") {
            started.insert("python");
        }
        if matches!(name, "Rscript" | "R")
            || (!stem.is_empty() && matches!(extension, "R" | "r" | "Rmd" | "rmd" | "qmd"))
        {
            started.insert("r");
        }
    }
    started
}

/// What the Run's snapshot keeps: the reports, whether all of them were read,
/// and the languages the Run started without a report coming back.
fn snapshot_value(collected: &Collected, command: &str, scripts: &[String]) -> Value {
    let unreported: Vec<&str> = started_languages(command, scripts)
        .into_iter()
        .filter(|language| {
            !collected
                .reports
                .iter()
                .any(|report| report["language"] == *language)
        })
        .collect();
    json!({
        "schema": 1,
        "complete": collected.complete,
        "unreported": unreported,
        "reports": collected.reports,
    })
}

async fn collect(
    runner: &dyn RunCommandRunner,
    handle: &RemoteRunHandle,
) -> Result<Option<Collected>, String> {
    let command = match handle {
        RemoteRunHandle::SshDirect {
            connection,
            workdir,
            ..
        } => ssh_script_command(connection, RPC_LABEL, collect_payload(workdir))?,
        RemoteRunHandle::LocalDetached {
            transport: LocalTransport::Posix { .. },
            workdir,
            ..
        } => super::local_detached::transport_script_command(
            handle,
            RPC_LABEL,
            collect_payload(workdir),
        )?,
        // A Run in PowerShell is started without the startup files.
        RemoteRunHandle::LocalDetached {
            transport: LocalTransport::Windows { .. },
            ..
        } => return Ok(None),
    };
    let output = checked_output(RPC_LABEL, runner.run(command, REMOTE_RPC_TIMEOUT).await)?;
    parse_collected(&output.stdout)
}

/// Reads the reports of a Run that has ended and keeps them with it. Nothing
/// here may fail the Run: on any error it stays as it was, without a recorded
/// environment.
pub(super) async fn keep(
    store: &wisp_store::Store,
    runner: &dyn RunCommandRunner,
    owner_id: &str,
    remote: &RemoteRun,
) {
    // Asked once: a Run whose outputs were registered got here before, and so
    // did one that has reports already.
    let asked = match store.get_run(&remote.run_id).await {
        Ok(Some(run)) => {
            run.harvested_at.is_some()
                || serde_json::from_str::<Value>(&run.env_snapshot_json)
                    .is_ok_and(|snapshot| snapshot.get("interpreters").is_some())
        }
        _ => true,
    };
    // Only whoever holds the Run talks to its host.
    if asked
        || !store
            .renew_run_lifecycle(&remote.run_id, owner_id, super::ACTIVE_LEASE_SECS)
            .await
            .unwrap_or(false)
    {
        return;
    }
    let Ok(Some(collected)) = collect(runner, &remote.handle).await else {
        return;
    };
    let scripts: Vec<String> = store
        .list_run_code_snapshots(&remote.run_id)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|snapshot| snapshot.source_path)
        .collect();
    let value = snapshot_value(&collected, &remote.command, &scripts);
    if let Err(error) = store.record_run_interpreters(&remote.run_id, &value).await {
        eprintln!(
            "[run_context] interpreter reports of {} not kept: {error}",
            remote.run_id
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn framed(kind: &str, body: &[u8]) -> String {
        format!(
            "{MARKER}:{kind}\n{}\n{MARKER}:end\n{MARKER}:done\n",
            base64::engine::general_purpose::STANDARD.encode(body)
        )
    }

    fn gzip(text: &str) -> Vec<u8> {
        use std::io::Write;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(text.as_bytes()).unwrap();
        encoder.finish().unwrap()
    }

    const PYTHON: &str = "wisp-interpreter-report\t1\nlanguage\tpython\nversion\t3.11.6\n\
        platform\tlinux-x86_64\nexecutable\t/env/bin/python\npackage\tnumpy\t1.26.0\n\
        package\tscanpy\t1.9.6\n";
    const R: &str = "wisp-interpreter-report\t1\nlanguage\tr\nversion\t4.3.2\n\
        platform\tx86_64-pc-linux-gnu\nexecutable\t/usr/lib/R/bin/R\npackage\tSeurat\t5.0.1\n";

    #[test]
    fn the_startup_files_fit_the_script_that_writes_them() {
        for (text, delimiter) in [(PYTHON_HOOK, PYTHON_DELIMITER), (R_HOOK, R_DELIMITER)] {
            assert!(!text.contains(delimiter));
            assert!(!text.contains('\r'));
        }
        let lines = install_lines();
        assert!(lines.contains("def _wisp_report():"));
        assert!(lines.contains("reg.finalizer(globalenv(), report, onexit = TRUE)"));
        // The folder goes away again when one of the files could not be put.
        assert!(lines.ends_with(r#"|| rm -rf "$workdir/.wisp-env""#));
        // What the person set stays: added to, and read after.
        assert!(COMMAND_LINES.contains(r#"python${PYTHONPATH:+:$PYTHONPATH}"#));
        assert!(COMMAND_LINES.contains(r#"WISP_R_PROFILE_USER="$R_PROFILE_USER""#));
    }

    #[test]
    fn reports_are_read_back_compressed_or_plain() {
        let both = format!("{R}{PYTHON}{PYTHON}");
        for answer in [
            framed("gzip", &gzip(&both)),
            framed("plain", both.as_bytes()),
        ] {
            let collected = parse_collected(&answer).unwrap().unwrap();
            assert!(collected.complete);
            // One per interpreter, however many processes said the same.
            assert_eq!(collected.reports.len(), 2);
            assert_eq!(collected.reports[0]["language"], "python");
            assert_eq!(collected.reports[0]["version"], "3.11.6");
            assert_eq!(collected.reports[0]["executable"], "/env/bin/python");
            assert_eq!(
                collected.reports[0]["packages"],
                json!([
                    { "name": "numpy", "version": "1.26.0" },
                    { "name": "scanpy", "version": "1.9.6" },
                ])
            );
            assert_eq!(collected.reports[1]["language"], "r");
        }
    }

    #[test]
    fn a_run_without_reports_and_a_broken_answer_are_told_apart() {
        let absent = format!("{MARKER}:absent\n{MARKER}:done\n");
        assert_eq!(parse_collected(&absent).unwrap(), None);
        let no_encoder = format!("{MARKER}:noencoder\n{MARKER}:done\n");
        assert_eq!(parse_collected(&no_encoder).unwrap(), None);
        // The folder was there and no interpreter wrote into it.
        let empty = parse_collected(&format!("{MARKER}:done\n"))
            .unwrap()
            .unwrap();
        assert!(empty.complete && empty.reports.is_empty());

        assert!(parse_collected("Last login: yesterday\n").is_err());
        let cut = format!("{MARKER}:plain\nd2lzcA==\n");
        assert!(parse_collected(&cut).is_err());
        let not_gzip = framed("gzip", b"plain text");
        assert!(parse_collected(&not_gzip).is_err());
    }

    #[test]
    fn what_was_left_out_or_unreadable_makes_the_reports_incomplete() {
        let overflow = format!("{MARKER}:overflow\n{}", framed("plain", PYTHON.as_bytes()));
        let collected = parse_collected(&overflow).unwrap().unwrap();
        assert!(!collected.complete);
        assert_eq!(collected.reports.len(), 1);

        for broken in [
            "wisp-interpreter-report\t2\nlanguage\tpython\nversion\t3.13.0\n",
            "wisp-interpreter-report\t1\nlanguage\tjulia\nversion\t1.10\n",
            "wisp-interpreter-report\t1\nlanguage\tr\n",
            // Before any report. A line a report does not know is passed over.
            "something else\n",
        ] {
            let text = format!("{broken}{PYTHON}");
            let collected = parse_collected(&framed("plain", text.as_bytes()))
                .unwrap()
                .unwrap();
            assert!(!collected.complete, "{broken}");
            assert_eq!(collected.reports.len(), 1, "{broken}");
        }
        let newer = format!("{PYTHON}added-later\tvalue\n");
        let collected = parse_collected(&framed("plain", newer.as_bytes()))
            .unwrap()
            .unwrap();
        assert!(collected.complete);
    }

    #[test]
    fn a_language_the_run_started_without_a_report_is_named() {
        let started = |command: &str, scripts: &[&str]| -> Vec<&'static str> {
            let scripts: Vec<String> = scripts.iter().map(|path| (*path).to_owned()).collect();
            started_languages(command, &scripts).into_iter().collect()
        };
        assert_eq!(
            started("conda activate sc && python3.11 fit.py", &[]),
            ["python"]
        );
        assert_eq!(started("Rscript --vanilla plot.R", &[]), ["r"]);
        assert_eq!(
            started("bash pipeline.sh", &["scripts/fit.py", "plot.R"]),
            ["python", "r"]
        );
        assert_eq!(started("/opt/env/bin/python -m scanpy", &[]), ["python"]);
        assert!(started("STAR --runThreadN 8 && samtools sort x.bam", &[]).is_empty());
        // Not a program of that name.
        assert!(started("pythonic-tool --R1 a.fq --r reads", &[]).is_empty());

        let python_only = Collected {
            reports: parse_reports(PYTHON).0,
            complete: true,
        };
        let value = snapshot_value(
            &python_only,
            "python fit.py && Rscript --vanilla plot.R",
            &[],
        );
        assert_eq!(value["unreported"], json!(["r"]));
        assert_eq!(value["complete"], true);
        assert_eq!(value["reports"].as_array().unwrap().len(), 1);
        let value = snapshot_value(&python_only, "bash run.sh", &["fit.py".to_owned()]);
        assert_eq!(value["unreported"], json!([]));
    }

    #[test]
    fn the_collecting_script_keeps_to_its_limits() {
        let payload = collect_payload(".wisp-science/runs/run-1");
        assert!(payload.contains(r#"dir="$HOME/.wisp-science/runs/run-1/.wisp-env/reports""#));
        assert!(payload.contains(&format!(r#"[ "$count" -gt {MAX_REPORTS} ]"#)));
        assert!(payload.contains(&format!(r#"[ "$total" -gt {MAX_TOTAL_BYTES} ]"#)));
    }
}
