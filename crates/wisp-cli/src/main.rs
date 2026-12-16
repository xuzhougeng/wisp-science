mod eval;
mod model_limits;
mod rpc;
mod runs;
mod workflows;

use anyhow::{bail, Context, Result};
use std::collections::VecDeque;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use wisp_core::{Agent, MemoryManager, Output};
use wisp_llm::{Message, ProviderConfig, ToolCall};
use wisp_skills::{SkillIndex, SkillSource};

const HELP: &str = "Built-in commands:\n  /q, /quit       Quit\n  /n, /new        Start a new session (old session is backed up)\n  /c, /compact    Compact the context (full history is archived to .wisp/history/ first)\n  /h, /help       Show this help";
const EVENT_SCHEMA: &str = "wisp.agent-event.v1";
const USAGE: &str = "Usage:
  wisp-science
  wisp-science login chatgpt
  wisp-science login codex [--method browser|device]   (legacy ChatGPT sign-in)
  wisp-science login xai
  wisp-science run [--output console|jsonl] <prompt>
  wisp-science rpc
  wisp-science eval [--mode offline|live] [--suite suite.yaml] [options]
  wisp-science cache-report [--json] <probe.jsonl>
  wisp-science dev

Eval defaults to the built-in deterministic offline suite and requires no API key.
Use --mode live for a real configured model. Common options:
  --case ID                 Run one case (repeatable)
  --tag TAG                 Require a case tag (repeatable)
  --model MODEL             Live model to benchmark (repeatable)
  --repeat N                Repeat every selected case
  --parallel N              Maximum concurrent cases
  --timeout-ms N            Per-case wall-time timeout
  --artifacts DIR           Write trajectory JSONL files
  --keep-failed-workspace   Preserve failed workspaces under --artifacts
  --save REPORT             Save the JSON report
  --compare BASELINE        Compare against an eval v1 report
  --min-pass-rate PERCENT   Required attempt pass rate (default 100)

Set WISP_CACHE_PROBE=<file> on any command (or on the desktop app) to append one
prompt-cache record per model request to that file; cache-report summarizes it.

With no command, wisp-science starts the interactive terminal.";

#[derive(Debug, PartialEq, Eq)]
enum CliCommand {
    Interactive,
    Run {
        prompt: String,
        output: OutputFormat,
    },
    Eval(eval::EvalOptions),
    CacheReport {
        path: PathBuf,
        json: bool,
    },
    Rpc,
    Dev,
    Help,
    LoginChatGpt,
    LoginCodex {
        method: String,
    },
    LoginXai,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum OutputFormat {
    #[default]
    Console,
    Jsonl,
}

fn parse_output(value: &str) -> Result<OutputFormat> {
    match value {
        "console" => Ok(OutputFormat::Console),
        "jsonl" => Ok(OutputFormat::Jsonl),
        _ => bail!("unknown output format '{value}'; expected console or jsonl"),
    }
}

fn parse_command(args: impl IntoIterator<Item = String>) -> Result<CliCommand> {
    let mut args = args.into_iter().collect::<Vec<_>>().into_iter();
    let Some(command) = args.next() else {
        return Ok(CliCommand::Interactive);
    };

    match command.as_str() {
        "login" => {
            let provider = args.next().ok_or_else(|| {
                anyhow::anyhow!("login requires a provider; supported: chatgpt, codex, xai")
            })?;
            if provider == "chatgpt" {
                if let Some(arg) = args.next() {
                    bail!("unknown login option '{arg}'; chatgpt always uses browser sign-in");
                }
                return Ok(CliCommand::LoginChatGpt);
            }
            if provider == "xai" {
                if let Some(arg) = args.next() {
                    bail!("unknown login option '{arg}'; xai always uses a device code");
                }
                return Ok(CliCommand::LoginXai);
            }
            if provider != "codex" {
                bail!("login supports: chatgpt, codex, xai");
            }
            let mut method = "browser".to_string();
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--device" => method = "device".into(),
                    "--method" => {
                        method = args.next().ok_or_else(|| {
                            anyhow::anyhow!("--method requires browser or device")
                        })?;
                    }
                    _ => bail!("unknown login option '{arg}'"),
                }
            }
            if !matches!(method.as_str(), "browser" | "device") {
                bail!("--method must be browser or device");
            }
            Ok(CliCommand::LoginCodex { method })
        }
        "dev" => {
            if args.next().is_some() {
                bail!("dev does not accept arguments");
            }
            Ok(CliCommand::Dev)
        }
        "rpc" => {
            if args.next().is_some() {
                bail!("rpc does not accept arguments");
            }
            Ok(CliCommand::Rpc)
        }
        "-h" | "--help" | "help" => Ok(CliCommand::Help),
        "cache-report" => {
            let mut path = None;
            let mut json = false;
            for arg in args {
                if arg == "--json" {
                    json = true;
                } else if arg.starts_with('-') {
                    bail!("unknown cache-report option '{arg}'");
                } else {
                    replace_path(&mut path, "the probe file", arg)?;
                }
            }
            let path = path.ok_or_else(|| {
                anyhow::anyhow!("cache-report requires the file WISP_CACHE_PROBE wrote")
            })?;
            Ok(CliCommand::CacheReport { path, json })
        }
        "run" => {
            let mut output = OutputFormat::Console;
            let mut prompt = Vec::new();
            let mut options = true;
            while let Some(arg) = args.next() {
                if options && arg == "--" {
                    options = false;
                } else if options && arg == "--output" {
                    let value = args
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("--output requires a value"))?;
                    output = parse_output(&value)?;
                } else if options {
                    if let Some(value) = arg.strip_prefix("--output=") {
                        output = parse_output(value)?;
                    } else if arg.starts_with('-') {
                        bail!("unknown run option '{arg}'");
                    } else {
                        prompt.push(arg);
                    }
                } else {
                    prompt.push(arg);
                }
            }
            if prompt.is_empty() {
                bail!("run requires a prompt");
            }
            Ok(CliCommand::Run {
                prompt: prompt.join(" "),
                output,
            })
        }
        "eval" => {
            let mut options = eval::EvalOptions::default();
            while let Some(arg) = args.next() {
                let value = |args: &mut std::vec::IntoIter<String>| -> Result<String> {
                    args.next()
                        .ok_or_else(|| anyhow::anyhow!("{arg} requires a value"))
                };
                match arg.as_str() {
                    "--mode" => options.mode = eval::EvalMode::parse(&value(&mut args)?)?,
                    "--suite" => replace_path(&mut options.suite, &arg, value(&mut args)?)?,
                    "--save" => replace_path(&mut options.save, &arg, value(&mut args)?)?,
                    "--compare" => replace_path(&mut options.compare, &arg, value(&mut args)?)?,
                    "--artifacts" => replace_path(&mut options.artifacts, &arg, value(&mut args)?)?,
                    "--case" => options.cases.push(value(&mut args)?),
                    "--tag" => options.tags.push(value(&mut args)?),
                    "--model" => options.models.push(value(&mut args)?),
                    "--repeat" => options.repeat = parse_usize(&arg, &value(&mut args)?)?,
                    "--parallel" => options.parallel = parse_usize(&arg, &value(&mut args)?)?,
                    "--timeout-ms" => {
                        options.timeout_ms = Some(parse_u64(&arg, &value(&mut args)?)?)
                    }
                    "--max-tool-calls" => {
                        options.max_tool_calls = Some(parse_u64(&arg, &value(&mut args)?)?)
                    }
                    "--max-input-tokens" => {
                        options.max_input_tokens = Some(parse_u64(&arg, &value(&mut args)?)?)
                    }
                    "--max-duration-ms" => {
                        options.max_duration_ms = Some(parse_u64(&arg, &value(&mut args)?)?)
                    }
                    "--max-cost-microusd" => {
                        options.max_cost_microusd = Some(parse_u64(&arg, &value(&mut args)?)?)
                    }
                    "--input-cost-microusd-per-million" => {
                        options.input_cost_microusd_per_million =
                            parse_u64(&arg, &value(&mut args)?)?
                    }
                    "--output-cost-microusd-per-million" => {
                        options.output_cost_microusd_per_million =
                            parse_u64(&arg, &value(&mut args)?)?
                    }
                    "--reasoning-cost-microusd-per-million" => {
                        options.reasoning_cost_microusd_per_million =
                            parse_u64(&arg, &value(&mut args)?)?
                    }
                    "--max-token-regression-percent" => {
                        options.max_token_regression_percent =
                            Some(parse_percent(&arg, &value(&mut args)?)?)
                    }
                    "--max-round-regression" => {
                        options.max_round_regression = Some(parse_u64(&arg, &value(&mut args)?)?)
                    }
                    "--min-pass-rate" => {
                        options.min_pass_rate_percent = parse_percent(&arg, &value(&mut args)?)?
                    }
                    "--keep-failed-workspace" => options.keep_failed_workspace = true,
                    "--allow-regressions" => options.allow_regressions = true,
                    _ => bail!("unknown eval option '{arg}'"),
                }
            }
            Ok(CliCommand::Eval(options))
        }
        _ => bail!("unknown command '{command}'\n\n{USAGE}"),
    }
}

fn replace_path(target: &mut Option<PathBuf>, option: &str, value: String) -> Result<()> {
    if target.replace(PathBuf::from(value)).is_some() {
        bail!("{option} may only be specified once");
    }
    Ok(())
}

/// Summarize a prompt-cache probe file (`WISP_CACHE_PROBE`).
fn cache_report(path: &std::path::Path, json: bool) -> Result<String> {
    let file = std::fs::File::open(path)
        .with_context(|| format!("cannot open probe file {}", path.display()))?;
    let records = wisp_llm::cache_probe::read_records(std::io::BufReader::new(file))
        .with_context(|| format!("cannot read probe file {}", path.display()))?;
    let summary = wisp_llm::cache_probe::summarize(&records);
    if json {
        Ok(format!("{}\n", serde_json::to_string_pretty(&summary)?))
    } else {
        Ok(wisp_llm::cache_probe::render_markdown(&summary))
    }
}

fn parse_u64(option: &str, value: &str) -> Result<u64> {
    value
        .parse()
        .with_context(|| format!("{option} requires a non-negative integer"))
}

fn parse_usize(option: &str, value: &str) -> Result<usize> {
    value
        .parse()
        .with_context(|| format!("{option} requires a non-negative integer"))
}

fn parse_percent(option: &str, value: &str) -> Result<u64> {
    parse_u64(option, value.trim_end_matches('%'))
}

struct CliOutput;
impl CliOutput {
    fn dim(&self) -> &'static str {
        if std::io::stdout().is_terminal() {
            "\x1b[2m"
        } else {
            ""
        }
    }
    fn bold(&self) -> &'static str {
        if std::io::stdout().is_terminal() {
            "\x1b[1m"
        } else {
            ""
        }
    }
    fn cyan(&self) -> &'static str {
        if std::io::stdout().is_terminal() {
            "\x1b[36m"
        } else {
            ""
        }
    }
    fn green(&self) -> &'static str {
        if std::io::stdout().is_terminal() {
            "\x1b[32m"
        } else {
            ""
        }
    }
    fn red(&self) -> &'static str {
        if std::io::stdout().is_terminal() {
            "\x1b[31m"
        } else {
            ""
        }
    }
    fn yellow(&self) -> &'static str {
        if std::io::stdout().is_terminal() {
            "\x1b[33m"
        } else {
            ""
        }
    }
    fn reset(&self) -> &'static str {
        if std::io::stdout().is_terminal() {
            "\x1b[0m"
        } else {
            ""
        }
    }
}

impl Output for CliOutput {
    fn assistant_text(&self, delta: &str) {
        print!("{delta}");
        std::io::stdout().flush().ok();
    }
    fn reasoning(&self, delta: &str) {
        print!("{}{}{}", self.dim(), delta, self.reset());
        std::io::stdout().flush().ok();
    }
    fn tool_call(&self, name: &str, preview: &str) {
        println!(
            "\n{}{} {}{} {}{}{}",
            self.cyan(),
            "›",
            name,
            self.reset(),
            self.dim(),
            preview,
            self.reset()
        );
    }
    fn tool_result(&self, name: &str, ok: bool, content: &str, _duration_ms: u64) {
        let icon = if ok { "✓" } else { "✗" };
        let color = if ok { self.green() } else { self.red() };
        println!(
            " {}{}{} {}{}",
            color,
            icon,
            self.reset(),
            self.dim(),
            self.reset()
        );
        // Truncate verbose tool results in the terminal.
        let lines: Vec<&str> = content.lines().collect();
        let show: Vec<&str> = lines.iter().take(20).copied().collect();
        for l in show {
            let l: String = l.chars().take(200).collect();
            println!(" {}⎿ {}{}", self.dim(), l, self.reset());
        }
        if lines.len() > 20 {
            println!(
                " {}⎿ ... and {} more lines{}",
                self.dim(),
                lines.len() - 20,
                self.reset()
            );
        }
        let _ = name;
    }
    fn usage(
        &self,
        round: usize,
        input: u64,
        output: u64,
        reasoning: u64,
        cached: u64,
        ctx_tokens: usize,
        max_context: usize,
        _context_usage: wisp_core::ContextUsage,
    ) {
        let pct = if max_context > 0 {
            (ctx_tokens * 100 / max_context).min(100)
        } else {
            0
        };
        let color = if pct < 50 {
            self.green()
        } else if pct < 70 {
            self.yellow()
        } else {
            self.red()
        };
        let reasoning = if reasoning > 0 {
            format!(" ({reasoning} reasoning)")
        } else {
            String::new()
        };
        let cached = if cached > 0 {
            format!(" ({cached} cached)")
        } else {
            String::new()
        };
        println!(
            "\n{}round {}: {}k in{} / {}k out{} | ctx: {}%{}{}",
            self.dim(),
            round,
            input / 1000,
            cached,
            output / 1000,
            reasoning,
            color,
            pct,
            self.reset()
        );
    }

    fn compaction_started(&self, strategy: &str) {
        println!(
            "{}[compact {strategy}] preparing checkpoint...{}",
            self.yellow(),
            self.reset()
        );
    }
    fn stream_recovery(&self, recovery: &wisp_core::StreamRecovery) {
        use wisp_core::StreamRecoveryPhase;
        let line = match recovery.phase {
            StreamRecoveryPhase::Waiting => format!(
                "[model {} failed: {}] retrying in {}s ({}/{}); completed tool results are kept",
                recovery.kind.as_str(),
                recovery.error,
                recovery.retry_in.as_secs(),
                recovery.attempt,
                recovery.max_attempts
            ),
            StreamRecoveryPhase::Reconnecting => format!(
                "[model reconnecting] attempt {}/{}",
                recovery.attempt, recovery.max_attempts
            ),
            StreamRecoveryPhase::Recovered => {
                format!("[model recovered] after {} retries", recovery.attempt)
            }
        };
        println!("\n{}{line}{}", self.yellow(), self.reset());
    }
    fn compaction(&self, before: usize, after: usize, strategy: &str) {
        println!(
            "{}[compact {}] {} → {} (-{}){}",
            self.yellow(),
            strategy,
            before,
            after,
            before.saturating_sub(after),
            self.reset()
        );
    }
    fn context_warning(&self, ctx_tokens: usize, max_context: usize) {
        let pct = if max_context > 0 {
            (ctx_tokens * 100 / max_context).min(100)
        } else {
            0
        };
        println!(
            "\n{}context is at {pct}% of {}k tokens — run /compact to fold old turns (the full history is archived first, so nothing is lost){}",
            self.yellow(),
            max_context / 1000,
            self.reset()
        );
    }
    fn diff(&self, path: &str, _old: &str, _new: &str) {
        println!("{}diff: {}{}", self.cyan(), path, self.reset());
    }
    fn stdout_chunk(&self, chunk: &str) {
        print!("{}{}{}", self.dim(), chunk, self.reset());
        std::io::stdout().flush().ok();
    }
    fn confirm(&self, message: &str) -> bool {
        println!("{}{} [y/n]: {}", self.yellow(), message, self.reset());
        std::io::stdout().flush().ok();
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).ok();
        matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    }
}

struct JsonlOutput<W> {
    writer: Mutex<W>,
    sequence: AtomicU64,
    session_id: String,
    turn_id: String,
    pending_calls: Mutex<VecDeque<ToolCall>>,
    active_call_ids: Mutex<VecDeque<String>>,
}

impl<W: Write + Send> JsonlOutput<W> {
    fn new(writer: W) -> Self {
        Self {
            writer: Mutex::new(writer),
            sequence: AtomicU64::new(0),
            session_id: uuid::Uuid::new_v4().to_string(),
            turn_id: uuid::Uuid::new_v4().to_string(),
            pending_calls: Mutex::new(VecDeque::new()),
            active_call_ids: Mutex::new(VecDeque::new()),
        }
    }

    fn emit(&self, mut event: serde_json::Value) {
        let sequence = self.sequence.fetch_add(1, Ordering::Relaxed);
        if let Some(object) = event.as_object_mut() {
            object.insert("schema".into(), EVENT_SCHEMA.into());
            object.insert("sequence".into(), sequence.into());
            object.insert("session_id".into(), self.session_id.clone().into());
            object.insert("turn_id".into(), self.turn_id.clone().into());
        }
        let Ok(mut writer) = self.writer.lock() else {
            return;
        };
        if serde_json::to_writer(&mut *writer, &event).is_ok() {
            let _ = writer.write_all(b"\n");
            let _ = writer.flush();
        }
    }

    fn start(&self, prompt: &str, model: &str, root: &std::path::Path) {
        self.emit(serde_json::json!({
            "type": "start",
            "prompt": prompt,
            "model": model,
            "root": root,
        }));
    }

    fn done(&self) {
        self.emit(serde_json::json!({"type": "done", "ok": true}));
    }

    fn error(&self, error: &anyhow::Error) {
        self.emit(serde_json::json!({
            "type": "error",
            "message": error.to_string(),
        }));
    }

    #[cfg(test)]
    fn into_inner(self) -> W {
        self.writer
            .into_inner()
            .expect("JSONL writer mutex poisoned")
    }
}

impl<W: Write + Send> Output for JsonlOutput<W> {
    fn assistant_text(&self, delta: &str) {
        self.emit(serde_json::json!({"type": "text", "delta": delta}));
    }

    fn reasoning(&self, delta: &str) {
        self.emit(serde_json::json!({"type": "reasoning", "delta": delta}));
    }

    fn tool_call(&self, name: &str, preview: &str) {
        let call = self.pending_calls.lock().ok().and_then(|mut calls| {
            calls
                .iter()
                .position(|call| call.function.name == name)
                .and_then(|index| calls.remove(index))
        });
        let (call_id, arguments) = call
            .map(|call| {
                let arguments = call.args_value();
                (Some(call.id), Some(arguments))
            })
            .unwrap_or_default();
        if let Some(call_id) = &call_id {
            if let Ok(mut active) = self.active_call_ids.lock() {
                active.push_back(call_id.clone());
            }
        }
        self.emit(serde_json::json!({
            "type": "tool_call",
            "call_id": call_id,
            "name": name,
            "arguments": arguments,
            "preview": preview,
        }));
    }

    fn tool_result(&self, name: &str, ok: bool, content: &str, duration_ms: u64) {
        let call_id = self
            .active_call_ids
            .lock()
            .ok()
            .and_then(|mut ids| ids.pop_front());
        self.emit(serde_json::json!({
            "type": "tool_result",
            "call_id": call_id,
            "name": name,
            "ok": ok,
            "content": content,
            "duration_ms": duration_ms,
        }));
    }

    fn usage(
        &self,
        round: usize,
        input: u64,
        output: u64,
        reasoning: u64,
        cached: u64,
        ctx_tokens: usize,
        max_context: usize,
        _context_usage: wisp_core::ContextUsage,
    ) {
        self.emit(serde_json::json!({
            "type": "usage",
            "round": round,
            "input_tokens": input,
            "output_tokens": output,
            "reasoning_tokens": reasoning,
            "cached_tokens": cached,
            "context_tokens": ctx_tokens,
            "max_context_tokens": max_context,
        }));
    }

    fn compaction_started(&self, strategy: &str) {
        self.emit(serde_json::json!({
            "type": "compaction_started",
            "strategy": strategy,
        }));
    }

    fn compaction(&self, before: usize, after: usize, strategy: &str) {
        self.emit(serde_json::json!({
            "type": "compaction",
            "before_tokens": before,
            "after_tokens": after,
            "strategy": strategy,
        }));
    }

    fn context_warning(&self, ctx_tokens: usize, max_context: usize) {
        self.emit(serde_json::json!({
            "type": "context_warning",
            "context_tokens": ctx_tokens,
            "max_context_tokens": max_context,
        }));
    }

    fn diff(&self, path: &str, old: &str, new: &str) {
        self.emit(serde_json::json!({
            "type": "diff",
            "path": path,
            "old": old,
            "new": new,
        }));
    }

    fn file_changed(&self, path: &str) {
        self.emit(serde_json::json!({"type": "file_changed", "path": path}));
    }

    fn stdout_chunk(&self, chunk: &str) {
        self.emit(serde_json::json!({"type": "stdout", "chunk": chunk}));
    }

    fn tool_presentation(
        &self,
        kind: &str,
        payload: &serde_json::Value,
        _server: Option<std::sync::Arc<dyn wisp_tools::McpAppServer>>,
    ) {
        self.emit(serde_json::json!({
            "type": "tool_presentation",
            "kind": kind,
            "payload": payload,
        }));
    }

    fn confirm(&self, message: &str) -> bool {
        self.emit(serde_json::json!({
            "type": "approval_required",
            "message": message,
            "approved": false,
        }));
        false
    }

    fn on_message(&self, message: &Message) {
        if !message.tool_calls.is_empty() {
            if let Ok(mut calls) = self.pending_calls.lock() {
                calls.extend(message.tool_calls.iter().cloned());
            }
        }
        self.emit(serde_json::json!({
            "type": "message",
            "role": message.role,
            "content": message.content,
            "reasoning": message.reasoning,
            "tool_call_id": message.tool_call_id,
            "tool_name": message.tool_name,
            "tool_calls": message.tool_calls,
        }));
    }
}

fn env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

fn setup_message(jsonl: bool, message: std::fmt::Arguments<'_>) {
    if jsonl {
        eprintln!("{message}");
    } else {
        println!("{message}");
    }
}

async fn wire_mcp(agent: &mut Agent, command: &str, args: &[String], jsonl: bool) {
    match wisp_mcp::McpClient::launch(command, args).await {
        Ok(client) => {
            register_mcp_tools(
                agent,
                std::sync::Arc::new(client),
                &format!("{command} {}", args.join(" ")),
                jsonl,
            )
            .await
        }
        Err(e) => setup_message(jsonl, format_args!("mcp launch failed: {e}")),
    }
}

/// Servers from `~/.wisp/mcp.json`, used as written and read once at startup.
/// Unit tests never read HOME.
async fn wire_user_mcp(agent: &mut Agent, jsonl: bool) {
    if cfg!(test) {
        return;
    }
    let Some(home) = dirs::home_dir() else {
        return;
    };
    let config = wisp_mcp::user_config::UserMcpConfig::load(&wisp_mcp::user_config::path(&home));
    for error in &config.errors {
        setup_message(jsonl, format_args!("mcp skipped: {error}"));
    }
    for server in &config.servers {
        match server.connect("").await {
            Ok(client) => {
                register_mcp_tools(agent, std::sync::Arc::new(client), &server.name, jsonl).await
            }
            Err(e) => setup_message(
                jsonl,
                format_args!("mcp '{}' launch failed: {e}", server.name),
            ),
        }
    }
}

async fn register_mcp_tools(
    agent: &mut Agent,
    client: std::sync::Arc<wisp_mcp::McpClient>,
    label: &str,
    jsonl: bool,
) {
    match client.tools_list().await {
        Ok(tools) => {
            let n = tools.len();
            let autopilot = wisp_mcp::desktop_autopilot::DesktopAutopilot::for_catalog(
                &tools,
                client.clone(),
                wisp_llm::systemone::DecisionModel::from_env(|k| std::env::var(k).ok()),
                false,
            );
            for t in tools {
                agent.add_tool(Box::new(wisp_mcp::McpTool::new(t, client.clone())));
            }
            if let Some(tool) = autopilot {
                agent.add_tool(Box::new(tool));
            }
            setup_message(
                jsonl,
                format_args!("mcp wired: {n} tool(s) from '{label}'."),
            );
        }
        Err(e) => setup_message(jsonl, format_args!("mcp tools_list failed: {e}")),
    }
}

fn parse_provider_kind(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "anthropic" => "anthropic".into(),
        "openai_responses" | "openai-responses" | "responses" => "openai_responses".into(),
        "openai_codex" | "openai-codex" | "codex" => "openai_codex".into(),
        "openai_chatgpt" | "openai-chatgpt" | "chatgpt" => "openai_chatgpt".into(),
        "xai_oauth" | "xai-oauth" | "grok_oauth" => "xai_oauth".into(),
        _ => "openai".into(),
    }
}

fn default_provider_url(kind: &str) -> &'static str {
    match kind {
        "anthropic" => "https://api.anthropic.com",
        "openai_responses" => "https://api.openai.com/v1",
        "openai_codex" => "https://chatgpt.com/backend-api",
        "openai_chatgpt" => wisp_llm::chatgpt_auth::DEFAULT_BASE_URL,
        "xai_oauth" => wisp_llm::xai_auth::DEFAULT_BASE_URL,
        _ => "https://api.deepseek.com",
    }
}

fn default_provider_model(kind: &str) -> &'static str {
    match kind {
        "anthropic" => "claude-sonnet-5",
        "openai_responses" => "gpt-5.5",
        "openai_codex" => wisp_llm::codex_auth::DEFAULT_MODEL,
        "openai_chatgpt" => wisp_llm::chatgpt_auth::DEFAULT_MODEL,
        "xai_oauth" => wisp_llm::xai_auth::DEFAULT_MODEL,
        _ => "deepseek-v4-flash",
    }
}

fn env_opt(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn build_named_provider_config(
    kind: &str,
    base_url: String,
    api_key: String,
    model: String,
) -> ProviderConfig {
    match kind {
        "anthropic" => ProviderConfig::anthropic(base_url, api_key, model),
        "openai_responses" => ProviderConfig::openai_responses(base_url, api_key, model),
        "openai_codex" => ProviderConfig::openai_codex(base_url, api_key, model),
        "openai_chatgpt" => ProviderConfig::openai_chatgpt(base_url, api_key, model),
        // xai_oauth: the subscription token is a Bearer key for Chat Completions.
        _ => ProviderConfig::openai(base_url, api_key, model),
    }
}

/// Keep routing identity alongside the existing CLI transcript. A fresh or
/// explicitly reset conversation receives a new ID; restarting CLI/RPC resumes it.
fn cli_session_id(root: &std::path::Path, reset: bool) -> Result<String> {
    let directory = root.join(".wisp");
    let path = directory.join("session-id");
    if !reset && directory.join("session.json").is_file() {
        if let Ok(saved) = std::fs::read_to_string(&path) {
            if let Ok(id) = uuid::Uuid::parse_str(saved.trim()) {
                return Ok(id.to_string());
            }
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    std::fs::create_dir_all(&directory)?;
    std::fs::write(path, &id)?;
    Ok(id)
}

async fn load_codex_access_token() -> Result<String> {
    let raw = wisp_store::secrets::Secret::get(wisp_llm::codex_auth::SUBSCRIPTION_SECRET)
        .context("ChatGPT Codex subscription is not signed in. Run `wisp-science login codex`.")?;
    let creds = wisp_llm::codex_auth::CodexCredentials::from_json(&raw).context(
        "Stored Codex subscription is unreadable. Run `wisp-science login codex` again.",
    )?;
    let client = wisp_llm::codex_auth::http_client(None);
    let fresh =
        wisp_llm::codex_auth::refresh_if_due(&client, creds, wisp_llm::codex_auth::now_ms())
            .await
            .map_err(anyhow::Error::msg)?;
    let json = fresh.to_json();
    if json != raw {
        wisp_store::secrets::Secret::set(wisp_llm::codex_auth::SUBSCRIPTION_SECRET, &json)?;
    }
    Ok(fresh.access_token)
}

async fn load_chatgpt_access_token() -> Result<String> {
    use wisp_llm::chatgpt_auth::{ChatGptCredentials, SUBSCRIPTION_SECRET};
    let raw = wisp_store::secrets::Secret::get(SUBSCRIPTION_SECRET)
        .context("ChatGPT is not signed in. Run `wisp-science login chatgpt`.")?;
    let creds = ChatGptCredentials::from_json(&raw)
        .context("Stored ChatGPT sign-in is unreadable. Run `wisp-science login chatgpt` again.")?;
    let client = wisp_llm::codex_auth::http_client(None);
    let fresh =
        wisp_llm::chatgpt_auth::refresh_if_due(&client, creds, wisp_llm::codex_auth::now_ms())
            .await
            .map_err(anyhow::Error::msg)?;
    let json = fresh.to_json();
    if json != raw {
        wisp_store::secrets::Secret::set(SUBSCRIPTION_SECRET, &json)?;
    }
    Ok(fresh.access_token)
}

async fn load_xai_access_token() -> Result<String> {
    let raw = wisp_store::secrets::Secret::get(wisp_llm::xai_auth::SUBSCRIPTION_SECRET)
        .context("SuperGrok subscription is not signed in. Run `wisp-science login xai`.")?;
    let creds = wisp_llm::xai_auth::XaiCredentials::from_json(&raw).context(
        "Stored SuperGrok subscription is unreadable. Run `wisp-science login xai` again.",
    )?;
    let client = wisp_llm::codex_auth::http_client(None);
    let fresh = wisp_llm::xai_auth::refresh_if_due(&client, creds, wisp_llm::codex_auth::now_ms())
        .await
        .map_err(anyhow::Error::msg)?;
    let json = fresh.to_json();
    if json != raw {
        wisp_store::secrets::Secret::set(wisp_llm::xai_auth::SUBSCRIPTION_SECRET, &json)?;
    }
    Ok(fresh.access_token)
}

/// Subscription access token for `kind`, or None for API-key providers.
async fn subscription_access_token(kind: &str) -> Result<Option<String>> {
    Ok(match kind {
        "openai_codex" => Some(load_codex_access_token().await?),
        "openai_chatgpt" => Some(load_chatgpt_access_token().await?),
        "xai_oauth" => Some(load_xai_access_token().await?),
        _ => None,
    })
}

async fn provider_config() -> Result<ProviderConfig> {
    if !cfg!(test) {
        if let Some(connection) = wisp_llm::magpie::startup_connection() {
            return Ok(magpie_provider_config(
                connection,
                std::env::var("WISP_REASONING_EFFORT").ok().as_deref(),
            ));
        }
    }
    let kind = parse_provider_kind(&env("WISP_PROVIDER", "openai"));
    let api_key = env("WISP_API_KEY", "");
    let base_url = env("WISP_API_URL", default_provider_url(&kind));
    let model = env("WISP_MODEL", default_provider_model(&kind));
    let api_key = if api_key.is_empty() {
        subscription_access_token(&kind).await?.unwrap_or_default()
    } else {
        api_key
    };
    if api_key.is_empty() {
        anyhow::bail!("WISP_API_KEY is not set (required). Set it to your provider API key.");
    }
    if kind == "xai_oauth" {
        wisp_llm::xai_auth::validate_xai_url(&base_url).map_err(anyhow::Error::msg)?;
    }
    let mut cfg = build_named_provider_config(&kind, base_url, api_key, model);
    cfg.max_tokens = model_limits::resolve(
        &cfg,
        std::env::var("WISP_MAX_CONTEXT")
            .ok()
            .and_then(|v| v.parse().ok()),
        parse_wisp_max_tokens(std::env::var("WISP_MAX_TOKENS").ok().as_deref()),
    )?
    .1;
    if let Some(effort) =
        parse_wisp_reasoning_effort(std::env::var("WISP_REASONING_EFFORT").ok().as_deref())
    {
        cfg.reasoning_effort = Some(effort);
    }
    Ok(cfg)
}

/// Magpie selects the model; WISP_REASONING_EFFORT still applies when that
/// model supports it, as a conversation's effort does on the desktop.
fn magpie_provider_config(
    connection: wisp_llm::magpie::Connection,
    reasoning_effort: Option<&str>,
) -> ProviderConfig {
    let mut cfg = connection.config;
    cfg.reasoning_effort = wisp_llm::magpie::resolve_effort(
        &connection.info.efforts,
        &reasoning_effort.unwrap_or_default().to_ascii_lowercase(),
    );
    cfg
}

/// Dedicated image-analysis model used when the primary chat model cannot see.
/// `WISP_VISION_MODEL` is the gate; provider/url/key fall back to the primary
/// `WISP_*` values when omitted.
fn vision_provider_from_values(
    model: Option<&str>,
    provider: Option<&str>,
    api_url: Option<&str>,
    api_key: Option<&str>,
    fallback_provider: Option<&str>,
    fallback_url: Option<&str>,
    fallback_key: Option<&str>,
) -> Result<Option<ProviderConfig>> {
    let model = model.map(str::trim).filter(|value| !value.is_empty());
    let provider = provider.map(str::trim).filter(|value| !value.is_empty());
    let api_url = api_url.map(str::trim).filter(|value| !value.is_empty());
    if model.is_none() && provider.is_none() && api_url.is_none() {
        return Ok(None);
    }
    let Some(model) = model else {
        bail!(
            "WISP_VISION_MODEL is required when WISP_VISION_PROVIDER or WISP_VISION_API_URL is set"
        );
    };
    let kind = parse_provider_kind(provider.unwrap_or(fallback_provider.unwrap_or("openai")));
    let base_url = api_url
        .map(str::to_string)
        .or_else(|| provider.map(|_| default_provider_url(&kind).to_string()))
        .or_else(|| fallback_url.map(str::to_string))
        .unwrap_or_else(|| default_provider_url(&kind).to_string());
    let api_key = api_key
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            fallback_key
                .map(str::trim)
                .filter(|value| !value.is_empty())
        })
        .unwrap_or("");
    if api_key.is_empty() {
        bail!("WISP_VISION_API_KEY or WISP_API_KEY is required for the dedicated vision model");
    }
    Ok(Some(build_named_provider_config(
        &kind,
        base_url,
        api_key.to_string(),
        model.to_string(),
    )))
}

async fn vision_provider_config() -> Result<Option<ProviderConfig>> {
    let mut api_key = env_opt("WISP_VISION_API_KEY");
    let provider = env_opt("WISP_VISION_PROVIDER").or_else(|| env_opt("WISP_PROVIDER"));
    if env_opt("WISP_VISION_MODEL").is_some()
        && api_key.is_none()
        && env_opt("WISP_API_KEY").is_none()
    {
        if let Some(kind) = provider.as_deref() {
            api_key = subscription_access_token(&parse_provider_kind(kind)).await?;
        }
    }
    vision_provider_from_values(
        env_opt("WISP_VISION_MODEL").as_deref(),
        env_opt("WISP_VISION_PROVIDER").as_deref(),
        env_opt("WISP_VISION_API_URL").as_deref(),
        api_key.as_deref(),
        env_opt("WISP_PROVIDER").as_deref(),
        env_opt("WISP_API_URL").as_deref(),
        env_opt("WISP_API_KEY").as_deref(),
    )
}

const DEFAULT_HEADLESS_MAX_ITER: usize = 0;
const DEFAULT_HEADLESS_VISION: bool = false;

fn parse_wisp_max_tokens(raw: Option<&str>) -> Option<u64> {
    raw.and_then(|value| value.parse().ok())
}

fn parse_wisp_max_iter(raw: Option<&str>) -> Option<usize> {
    raw.and_then(|value| value.parse().ok())
}

fn parse_wisp_vision(raw: Option<&str>) -> Option<bool> {
    let value = raw?.trim().to_ascii_lowercase();
    match value.as_str() {
        "1" | "true" | "on" | "yes" | "y" => Some(true),
        "0" | "false" | "off" | "no" | "n" => Some(false),
        _ => None,
    }
}

fn parse_wisp_reasoning_effort(raw: Option<&str>) -> Option<String> {
    let value = raw?.trim();
    if value.is_empty() {
        return None;
    }
    let value = value.to_ascii_lowercase();
    matches!(
        value.as_str(),
        "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra"
    )
    .then_some(value)
}

/// Same order and scopes as the desktop, so `~/.wisp/skills` loads as Global
/// (whose top-level skill links are followed).
fn skill_sources(root: &std::path::Path) -> Vec<(PathBuf, SkillSource)> {
    let mut paths = vec![];
    // Bundled catalog shipped inside the Wisp source tree (wisp/skills).
    if let Some(b) = wisp_skills::bundled_dir() {
        paths.push((b, SkillSource::Bundled));
    }
    paths.push((root.join(".wisp").join("skills"), SkillSource::Project));
    if let Some(home) = dirs::home_dir() {
        paths.push((home.join(".wisp").join("skills"), SkillSource::Global));
    }
    if let Ok(extra) = std::env::var("WISP_SKILLS_PATH") {
        // Platform separator (`;` on Windows, `:` elsewhere): splitting on
        // both would cut `C:\skills` in two.
        for p in std::env::split_paths(&extra).filter(|p| !p.as_os_str().is_empty()) {
            paths.push((p, SkillSource::Extra));
        }
    }
    paths
}

/// `~/.wisp/AGENTS.md` for a fresh prompt. Unit tests never read HOME.
fn user_instructions() -> Option<String> {
    if cfg!(test) {
        return None;
    }
    dirs::home_dir().and_then(|home| wisp_core::system_prompt::read_user_instructions(&home))
}

async fn run_prompt(agent: &mut Agent, prompt: &str, output: &dyn Output) -> Result<()> {
    let stamped = format!(
        "{}, Current date: {}",
        prompt,
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
    );
    let result = agent.run(&stamped, output, None).await;
    agent.ctx.clear_runtime_injections();
    agent.save();
    result.map(|_| ())
}

fn open_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(target_os = "windows")]
    let mut command = std::process::Command::new("cmd");
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = std::process::Command::new("xdg-open");
    #[cfg(target_os = "windows")]
    command.args(["/C", "start", "", url]);
    #[cfg(not(target_os = "windows"))]
    command.arg(url);
    command.stdin(std::process::Stdio::null());
    command.stdout(std::process::Stdio::null());
    command.stderr(std::process::Stdio::null());
    command.spawn().map(|_| ())
}

fn authorization_code_from_paste(input: &str, expected_state: &str) -> Result<String> {
    let (code, state) = wisp_llm::codex_auth::parse_authorization_input(input);
    if let Some(state) = state {
        if state != expected_state {
            bail!("That redirect belongs to a different sign-in attempt.");
        }
    }
    code.context("Paste the redirect URL or the authorization code.")
}

async fn read_pasted_redirect() -> Option<String> {
    if !std::io::stdin().is_terminal() {
        return None;
    }
    use tokio::io::AsyncBufReadExt;
    let mut line = String::new();
    let mut stdin = tokio::io::BufReader::new(tokio::io::stdin());
    if stdin.read_line(&mut line).await.unwrap_or(0) == 0 {
        return None;
    }
    let line = line.trim().to_string();
    (!line.is_empty()).then_some(line)
}

async fn login_codex(method: &str) -> Result<()> {
    let client = wisp_llm::codex_auth::http_client(None);
    let creds = if method == "device" {
        let device = wisp_llm::codex_auth::start_device_login(&client)
            .await
            .map_err(anyhow::Error::msg)?;
        println!(
            "Open {} and enter this code:\n",
            wisp_llm::codex_auth::DEVICE_VERIFICATION_URI
        );
        println!("{}\n", device.user_code);
        let _ = open_browser(wisp_llm::codex_auth::DEVICE_VERIFICATION_URI);
        let cancel = std::sync::atomic::AtomicBool::new(false);
        wisp_llm::codex_auth::poll_device_until_complete(&client, device, &cancel)
            .await
            .map_err(anyhow::Error::msg)?
    } else {
        let pkce = wisp_llm::codex_auth::generate_pkce();
        let state = wisp_llm::codex_auth::random_state();
        let url = wisp_llm::codex_auth::authorize_url(&pkce, &state);
        println!("Open this URL if the browser does not:\n{url}\n");
        println!("If the browser cannot return to this machine, paste the full redirect URL and press Enter.");
        let _ = open_browser(&url);
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel_wait = cancel.clone();
        let expected = state.clone();
        let waiter = tokio::task::spawn_blocking(move || {
            wisp_llm::codex_auth::wait_for_browser_callback(&expected, &cancel_wait)
        });
        let code = if std::io::stdin().is_terminal() {
            tokio::select! {
                callback = waiter => match callback? {
                    wisp_llm::codex_auth::BrowserCallback::Code(callback) => callback.code,
                    wisp_llm::codex_auth::BrowserCallback::BindFailed(message) => {
                        eprintln!("{message}");
                        let pasted = read_pasted_redirect().await.context(
                            "Paste the redirect URL or the authorization code.",
                        )?;
                        authorization_code_from_paste(&pasted, &state)?
                    }
                    wisp_llm::codex_auth::BrowserCallback::Cancelled => bail!("Codex sign-in cancelled"),
                    wisp_llm::codex_auth::BrowserCallback::TimedOut => bail!("ChatGPT sign-in timed out"),
                },
                pasted = read_pasted_redirect() => {
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                    let pasted = pasted.context("Paste the redirect URL or the authorization code.")?;
                    authorization_code_from_paste(&pasted, &state)?
                }
            }
        } else {
            match waiter.await? {
                wisp_llm::codex_auth::BrowserCallback::Code(callback) => callback.code,
                wisp_llm::codex_auth::BrowserCallback::BindFailed(message) => bail!("{message}"),
                wisp_llm::codex_auth::BrowserCallback::Cancelled => {
                    bail!("Codex sign-in cancelled")
                }
                wisp_llm::codex_auth::BrowserCallback::TimedOut => {
                    bail!("ChatGPT sign-in timed out")
                }
            }
        };
        wisp_llm::codex_auth::exchange_authorization_code(
            &client,
            &code,
            &pkce.verifier,
            wisp_llm::codex_auth::REDIRECT_URI,
        )
        .await
        .map_err(anyhow::Error::msg)?
    };
    wisp_store::secrets::Secret::set(wisp_llm::codex_auth::SUBSCRIPTION_SECRET, &creds.to_json())?;
    println!("Signed in to ChatGPT account {}.", creds.account_id);
    println!(
        "Start a session with WISP_PROVIDER=openai_codex. Settings → Models can use this same sign-in."
    );
    Ok(())
}

/// Sign in with ChatGPT. The redirect carries the client id OpenAI issued for
/// this installation, so a pasted redirect must be the full URL.
async fn login_chatgpt() -> Result<()> {
    use wisp_llm::chatgpt_auth::{self, HOST_ID_SECRET};
    use wisp_llm::codex_auth::{self, BrowserCallback};
    use wisp_store::secrets::Secret;
    let host_id = match Secret::get(HOST_ID_SECRET)
        .ok()
        .and_then(|saved| uuid::Uuid::parse_str(saved.trim()).ok())
    {
        Some(id) => id,
        None => {
            let id = uuid::Uuid::new_v4();
            Secret::set(HOST_ID_SECRET, &id.to_string())?;
            id
        }
    };
    let client = codex_auth::http_client(None);
    let pkce = codex_auth::generate_pkce();
    let state = codex_auth::random_state();
    let url = chatgpt_auth::authorize_url(&pkce, &state, &codex_auth::random_state(), host_id);
    println!("Open this URL if the browser does not:\n{url}\n");
    println!("If the browser cannot return to this machine, paste the full redirect URL and press Enter.");
    let _ = open_browser(&url);
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel_wait = cancel.clone();
    let expected = state.clone();
    let waiter = tokio::task::spawn_blocking(move || {
        codex_auth::wait_for_browser_callback(&expected, &cancel_wait)
    });
    let pasted_callback = |pasted: Option<String>| {
        let pasted = pasted.context("Paste the full redirect URL.")?;
        chatgpt_auth::callback_from_redirect(&pasted, &state).map_err(anyhow::Error::msg)
    };
    let callback = tokio::select! {
        callback = waiter => match callback? {
            BrowserCallback::Code(callback) => callback,
            BrowserCallback::BindFailed(message) => {
                eprintln!("{message}");
                pasted_callback(read_pasted_redirect().await)?
            }
            BrowserCallback::Cancelled => bail!("ChatGPT sign-in cancelled"),
            BrowserCallback::TimedOut => bail!("ChatGPT sign-in timed out"),
        },
        Some(pasted) = read_pasted_redirect() => {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            pasted_callback(Some(pasted))?
        }
    };
    let creds = chatgpt_auth::exchange_authorization_code(&client, &callback, &pkce.verifier)
        .await
        .map_err(anyhow::Error::msg)?;
    Secret::set(chatgpt_auth::SUBSCRIPTION_SECRET, &creds.to_json())?;
    println!("Signed in with ChatGPT as {}.", creds.display_account());
    println!(
        "Start a session with WISP_PROVIDER=openai_chatgpt. Settings → Models can use this same sign-in."
    );
    Ok(())
}

async fn login_xai() -> Result<()> {
    let client = wisp_llm::codex_auth::http_client(None);
    let token_endpoint = wisp_llm::xai_auth::discover_token_endpoint(&client)
        .await
        .map_err(anyhow::Error::msg)?;
    let device = wisp_llm::xai_auth::start_device_login(&client)
        .await
        .map_err(anyhow::Error::msg)?;
    println!(
        "Open {} and approve the sign-in. If it asks for a code, enter:\n",
        device.verification_uri_complete
    );
    println!("{}\n", device.user_code);
    let _ = open_browser(&device.verification_uri_complete);
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let creds =
        wisp_llm::xai_auth::poll_device_until_complete(&client, device, &token_endpoint, &cancel)
            .await
            .map_err(anyhow::Error::msg)?;
    wisp_store::secrets::Secret::set(wisp_llm::xai_auth::SUBSCRIPTION_SECRET, &creds.to_json())?;
    println!("Signed in to {}.", creds.display_account());
    println!(
        "Start a session with WISP_PROVIDER=xai_oauth. Settings → Models can use this same sign-in."
    );
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let command = parse_command(std::env::args().skip(1))?;
    if command == CliCommand::Help {
        println!("{USAGE}");
        return Ok(());
    }
    if let CliCommand::CacheReport { path, json } = &command {
        print!("{}", cache_report(path, *json)?);
        return Ok(());
    }
    // `cargo run dev` passes "dev" as argv[1]; forward to the desktop shell.
    if command == CliCommand::Dev {
        let status = std::process::Command::new("cargo")
            .args(["tauri", "dev"])
            .status()?;
        std::process::exit(status.code().unwrap_or(1));
    }
    let jsonl = matches!(
        &command,
        CliCommand::Rpc
            | CliCommand::Run {
                output: OutputFormat::Jsonl,
                ..
            }
    );

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env().add_directive("wisp=info".parse()?),
        )
        // stdout carries the `rpc` and `run --output jsonl` protocols.
        .with_writer(std::io::stderr)
        .init();

    if let CliCommand::Eval(options) = &command {
        let live_config = if options.mode == eval::EvalMode::Live {
            Some(provider_config().await?)
        } else {
            None
        };
        let live_vision = if options.mode == eval::EvalMode::Live {
            vision_provider_config().await?
        } else {
            None
        };
        return eval::run(live_config, live_vision, options).await;
    }
    if command == CliCommand::LoginChatGpt {
        return login_chatgpt().await;
    }
    if let CliCommand::LoginCodex { method } = &command {
        return login_codex(method).await;
    }
    if command == CliCommand::LoginXai {
        return login_xai().await;
    }
    let mut cfg = match provider_config().await {
        Ok(cfg) => cfg,
        Err(error) => {
            if command == CliCommand::Rpc {
                rpc::startup_error(&error);
            } else if jsonl {
                JsonlOutput::new(std::io::stdout()).error(&error);
            }
            return Err(error);
        }
    };
    let root = match std::env::current_dir() {
        Ok(root) => root,
        Err(error) => {
            let error = anyhow::Error::from(error);
            if command == CliCommand::Rpc {
                rpc::startup_error(&error);
            } else if jsonl {
                JsonlOutput::new(std::io::stdout()).error(&error);
            }
            return Err(error);
        }
    };
    let (max_context, max_tokens) = model_limits::resolve(
        &cfg,
        std::env::var("WISP_MAX_CONTEXT")
            .ok()
            .and_then(|v| v.parse().ok()),
        Some(cfg.max_tokens),
    )?;
    cfg.max_tokens = max_tokens;
    let max_iter = parse_wisp_max_iter(std::env::var("WISP_MAX_ITER").ok().as_deref())
        .unwrap_or(DEFAULT_HEADLESS_MAX_ITER);

    let skills = Arc::new(SkillIndex::load_scoped(&skill_sources(&root)));
    let memory = Arc::new(MemoryManager::new(&root));

    let mut vision_cfg = match vision_provider_config().await {
        Ok(cfg) => cfg,
        Err(error) => {
            if command == CliCommand::Rpc {
                rpc::startup_error(&error);
            } else if jsonl {
                JsonlOutput::new(std::io::stdout()).error(&error);
            }
            return Err(error);
        }
    };
    cfg.session_id = cli_session_id(&root, false)?;
    if let Some(vision) = &mut vision_cfg {
        vision.session_id = cfg.session_id.clone();
    }
    let mut agent = Agent::new(
        cfg.clone(),
        skills.clone(),
        memory.clone(),
        root.clone(),
        max_context,
        max_iter,
        true,
        vision_cfg.clone(),
    );
    agent.add_tool(Box::new(
        wisp_core::MapItemsTool::from_config(cfg.clone(), max_context).with_decision(
            wisp_llm::systemone::DecisionModel::from_env(|k| std::env::var(k).ok())
                .map(|model| model.with_proxy(cfg.proxy.clone())),
        ),
    ));
    agent.ctx.supports_vision = parse_wisp_vision(std::env::var("WISP_VISION").ok().as_deref())
        .unwrap_or(DEFAULT_HEADLESS_VISION);
    if let Some(vision) = &vision_cfg {
        setup_message(jsonl, format_args!("vision model wired ({})", vision.model));
    }
    let run_store = wisp_runs::open_project_store(&root, runs::CLI_PROJECT_ID, "CLI").await?;
    let run_manager = wisp_runs::RunManager::new();
    runs::register_run_tools(
        &mut agent.tools,
        run_store.clone(),
        run_manager.clone(),
        runs::CLI_PROJECT_ID,
    );
    workflows::register(
        &mut agent.tools,
        run_store.clone(),
        skills.clone(),
        cfg.clone(),
        run_manager.clone(),
        max_context,
        max_iter,
    );
    let compute = wisp_runs::cli_compute_section(&run_store).await;
    agent.seed_system_prompt(&skills, Some(compute), user_instructions());

    // Python is prepared on demand through local-env-setup.
    let app_data = root.join(".wisp");

    // Python REPL: needs a kernel_worker path. Default to the bundled worker.
    let worker = std::env::var("WISP_KERNEL_WORKER")
        .ok()
        .or_else(|| wisp_runtime::bundled_worker_path().map(|p| p.to_string_lossy().to_string()))
        .unwrap_or_default();
    let worker_path = wisp_runtime::resolve_bundled_script(&worker);
    let r_worker = std::env::var("WISP_R_KERNEL_WORKER")
        .ok()
        .or_else(|| {
            wisp_runtime::bundled_r_worker_path().map(|path| path.to_string_lossy().into_owned())
        })
        .unwrap_or_default();
    let r_worker_path = wisp_runtime::resolve_bundled_script(&r_worker);
    let runtime_manager = wisp_runtime::RuntimeManager::local(
        app_data.clone(),
        worker_path.clone(),
        Some(r_worker_path.clone()),
        vec![],
    );
    if worker_path.is_file() {
        agent.add_tool(Box::new(wisp_runtime::ReplTool::new(
            runtime_manager.clone(),
            root.to_string_lossy(),
        )));
        setup_message(jsonl, format_args!("python repl wired ({worker})."));
    } else {
        setup_message(
            jsonl,
            format_args!("(kernel worker not found at {worker}; set WISP_KERNEL_WORKER=<path>)"),
        );
    }

    if r_worker_path.is_file() {
        agent.add_tool(Box::new(wisp_runtime::RTool::new(
            runtime_manager.clone(),
            root.to_string_lossy(),
        )));
        setup_message(jsonl, format_args!("r repl wired ({r_worker})."));
    } else {
        setup_message(
            jsonl,
            format_args!("(R worker not found at {r_worker}; set WISP_R_KERNEL_WORKER=<path>)"),
        );
    }

    let bio_package = std::env::var("WISP_MCP_PKG").unwrap_or_else(|_| "mcp_bio".into());
    let native_bio =
        std::env::var("WISP_MCP_COMMAND").is_err() && wisp_bio::selected_by_package(&bio_package);
    if native_bio {
        let credentials: Vec<_> = std::env::vars()
            .filter(|(key, value)| {
                !value.is_empty()
                    && (key.ends_with("_API_KEY")
                        || key.ends_with("_EMAIL")
                        || key.ends_with("_TOKEN")
                        || key == "NCBI_EMAIL")
            })
            .collect();
        match wisp_bio::NativeBio::new(&credentials) {
            Ok(client) => {
                for tool in wisp_bio::tools_for_package(std::sync::Arc::new(client), &bio_package) {
                    agent.add_tool(tool);
                }
            }
            Err(error) => setup_message(jsonl, format_args!("native bio: {error}")),
        }
    }

    // Explicit stdio override; WISP_MCP_PKG selects native tools above.
    if let Ok(cmdline) = std::env::var("WISP_MCP_COMMAND") {
        let parts: Vec<String> = cmdline
            .split_whitespace()
            .map(|s| {
                if s.ends_with(".py") {
                    wisp_runtime::resolve_bundled_script(s)
                        .to_string_lossy()
                        .to_string()
                } else {
                    s.to_string()
                }
            })
            .collect();
        if let Some((program, args)) = parts.split_first() {
            wire_mcp(&mut agent, program, args, jsonl).await;
        }
    } else if !wisp_bio::selected_by_package(&bio_package) {
        setup_message(
            jsonl,
            format_args!("Unknown native bio package: {bio_package}"),
        );
    }
    wire_user_mcp(&mut agent, jsonl).await;

    let out = CliOutput;
    if command == CliCommand::Rpc {
        let result = rpc::serve(agent).await;
        runtime_manager.shutdown_all().await;
        return result;
    }
    if let CliCommand::Run { prompt, output } = command {
        let result = match output {
            OutputFormat::Console => {
                let result = run_prompt(&mut agent, &prompt, &out).await;
                println!();
                result
            }
            OutputFormat::Jsonl => {
                let jsonl_out = JsonlOutput::new(std::io::stdout());
                jsonl_out.start(&prompt, agent.provider.model(), &root);
                let result = run_prompt(&mut agent, &prompt, &jsonl_out).await;
                match &result {
                    Ok(()) => jsonl_out.done(),
                    Err(error) => jsonl_out.error(error),
                }
                result
            }
        };
        runtime_manager.shutdown_all().await;
        return result;
    }

    println!(
        "{}wisp-science{} | {} | {}",
        out.bold(),
        out.reset(),
        agent.provider.model(),
        root.display()
    );
    if skills.is_empty() {
        println!(
            "{}(no skills loaded; set WISP_SKILLS_PATH to a SKILL.md catalog){}",
            out.dim(),
            out.reset()
        );
    }
    println!("{HELP}\n");

    let stdin = std::io::stdin();
    loop {
        print!("{}❯{} ", out.bold(), out.reset());
        std::io::stdout().flush().ok();
        let mut line = String::new();
        if stdin.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let input = line.trim().to_string();
        if input.is_empty() {
            continue;
        }
        match input.as_str() {
            "/q" | "/quit" => break,
            "/h" | "/help" => {
                println!("{HELP}");
                continue;
            }
            "/c" | "/compact" => {
                match agent.compact().await {
                    Ok((before, after, archive)) => {
                        out.compaction(before, after, "manual");
                        println!(
                            "{}full history archived to {}{}",
                            out.dim(),
                            archive.display(),
                            out.reset()
                        );
                        agent.save();
                    }
                    Err(e) => println!("{}compact failed: {e}{}", out.red(), out.reset()),
                }
                continue;
            }
            "/n" | "/new" => {
                let session_id = cli_session_id(&root, true)?;
                cfg.session_id = session_id.clone();
                if let Some(vision) = &mut vision_cfg {
                    vision.session_id = session_id;
                }
                agent.provider = wisp_llm::build(cfg.clone());
                agent.vision_provider = vision_cfg.clone().map(wisp_llm::build);
                agent
                    .tools
                    .replace(Box::new(wisp_core::subagent::ExploreTool::from_config(
                        cfg.clone(),
                        max_context,
                    )));
                agent.ctx.backup(&agent.session_path);
                agent.ctx.clear();
                let compute = wisp_runs::cli_compute_section(&run_store).await;
                agent.seed_system_prompt(&skills, Some(compute), user_instructions());
                println!("{}New session created.{}", out.green(), out.reset());
                agent.save();
                continue;
            }
            _ => {}
        }

        if let Err(e) = run_prompt(&mut agent, &input, &out).await {
            eprintln!("{}Error: {}{}", out.red(), e, out.reset());
        }
        println!();
    }
    runtime_manager.shutdown_all().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn cli_routing_identity_resumes_and_rotates_with_new_conversations() {
        let root = std::env::temp_dir().join(format!("wisp-cli-session-{}", uuid::Uuid::new_v4()));
        let first = super::cli_session_id(&root, false).unwrap();
        std::fs::write(root.join(".wisp/session.json"), "[]").unwrap();
        assert_eq!(super::cli_session_id(&root, false).unwrap(), first);
        let second = super::cli_session_id(&root, true).unwrap();
        assert_ne!(second, first);
        assert_eq!(super::cli_session_id(&root, false).unwrap(), second);
        std::fs::remove_file(root.join(".wisp/session.json")).unwrap();
        let third = super::cli_session_id(&root, false).unwrap();
        assert_ne!(third, second);
        std::fs::write(root.join(".wisp/session.json"), "[]").unwrap();
        std::fs::write(root.join(".wisp/session-id"), "bad\r\nheader: injected").unwrap();
        assert!(uuid::Uuid::parse_str(&super::cli_session_id(&root, false).unwrap()).is_ok());
        std::fs::remove_dir_all(root).unwrap();
    }

    use super::*;

    fn command(args: &[&str]) -> Result<CliCommand> {
        parse_command(args.iter().map(|arg| (*arg).to_string()))
    }

    #[test]
    fn parses_cache_report_command() {
        assert_eq!(
            command(&["cache-report", "probe.jsonl"]).unwrap(),
            CliCommand::CacheReport {
                path: PathBuf::from("probe.jsonl"),
                json: false,
            }
        );
        assert_eq!(
            command(&["cache-report", "--json", "probe.jsonl"]).unwrap(),
            CliCommand::CacheReport {
                path: PathBuf::from("probe.jsonl"),
                json: true,
            }
        );
        assert!(command(&["cache-report"])
            .unwrap_err()
            .to_string()
            .contains("requires the file"));
        assert!(command(&["cache-report", "a.jsonl", "b.jsonl"])
            .unwrap_err()
            .to_string()
            .contains("only be specified once"));
        assert!(command(&["cache-report", "--wat", "a.jsonl"])
            .unwrap_err()
            .to_string()
            .contains("unknown cache-report option"));
    }

    #[test]
    fn cache_report_summarizes_a_probe_file() {
        let dir = std::env::temp_dir().join(format!("wisp-cache-report-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("probe.jsonl");
        {
            let probe = wisp_llm::CacheProbe::to_file(&path).unwrap();
            let lineage = wisp_llm::cache_probe::Lineage {
                session_id: "frame-1".into(),
                provider: "openai-compatible".into(),
                endpoint: "api.example.com".into(),
                model: "model-a".into(),
            };
            let mut messages = vec![serde_json::json!({"role": "system", "content": "rules"})];
            for (input_tokens, cached_input_tokens) in [(1_000, 0), (3_000, 900)] {
                let body = serde_json::json!({ "messages": messages });
                let pending = probe.begin(&lineage, wisp_llm::cache_probe::chat_segments(&body));
                probe.finish(
                    pending,
                    Ok(&wisp_llm::Usage {
                        input_tokens,
                        cached_input_tokens,
                        output_tokens: 5,
                        reasoning_tokens: 0,
                    }),
                );
                messages.push(serde_json::json!({"role": "user", "content": "next"}));
            }
        }

        let markdown = cache_report(&path, false).unwrap();
        assert!(
            markdown.contains("## openai-compatible · api.example.com · model-a"),
            "{markdown}"
        );
        assert!(
            markdown.contains("| 2 | 1 | 4000 | 900 | 22.5% |"),
            "{markdown}"
        );
        assert!(markdown.contains("extends 1, first 1"), "{markdown}");

        let json: serde_json::Value =
            serde_json::from_str(&cache_report(&path, true).unwrap()).unwrap();
        assert_eq!(json["schema"], "wisp.cache-probe-summary.v1");
        assert_eq!(json["groups"][0]["requests"], 2);
        assert_eq!(json["groups"][0]["cached_input_tokens"], 900);

        let missing = cache_report(&dir.join("absent.jsonl"), false).unwrap_err();
        assert!(missing.to_string().contains("cannot open probe file"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn parses_interactive_and_dev_commands() {
        assert_eq!(command(&[]).unwrap(), CliCommand::Interactive);
        assert_eq!(command(&["dev"]).unwrap(), CliCommand::Dev);
        assert_eq!(command(&["rpc"]).unwrap(), CliCommand::Rpc);
        assert_eq!(command(&["--help"]).unwrap(), CliCommand::Help);
        assert_eq!(
            command(&["login", "codex"]).unwrap(),
            CliCommand::LoginCodex {
                method: "browser".into()
            }
        );
        assert_eq!(
            command(&["login", "codex", "--method", "device"]).unwrap(),
            CliCommand::LoginCodex {
                method: "device".into()
            }
        );
        assert_eq!(command(&["login", "xai"]).unwrap(), CliCommand::LoginXai);
        assert_eq!(
            command(&["login", "chatgpt"]).unwrap(),
            CliCommand::LoginChatGpt
        );
        assert!(command(&["login", "chatgpt", "--method", "device"]).is_err());
        assert!(command(&["login", "xai", "--method", "browser"]).is_err());
        assert!(command(&["login", "openai"]).is_err());
    }

    #[test]
    fn parses_one_shot_output_and_prompt() {
        assert_eq!(
            command(&["run", "summarize", "results"]).unwrap(),
            CliCommand::Run {
                prompt: "summarize results".into(),
                output: OutputFormat::Console,
            }
        );
        assert_eq!(
            command(&["run", "--output=jsonl", "inspect", "--", "-data"]).unwrap(),
            CliCommand::Run {
                prompt: "inspect -data".into(),
                output: OutputFormat::Jsonl,
            }
        );
        assert_eq!(
            command(&["run", "--output", "jsonl", "inspect"]).unwrap(),
            CliCommand::Run {
                prompt: "inspect".into(),
                output: OutputFormat::Jsonl,
            }
        );
    }

    #[test]
    fn rejects_invalid_one_shot_arguments() {
        assert!(command(&["run"])
            .unwrap_err()
            .to_string()
            .contains("prompt"));
        assert!(command(&["run", "--output"])
            .unwrap_err()
            .to_string()
            .contains("value"));
        assert!(command(&["run", "--output", "xml", "inspect"])
            .unwrap_err()
            .to_string()
            .contains("unknown output format"));
        assert!(command(&["run", "--wat", "inspect"])
            .unwrap_err()
            .to_string()
            .contains("unknown run option"));
    }

    #[test]
    fn parses_eval_paths_and_rejects_duplicate_options() {
        let mut expected = eval::EvalOptions::default();
        expected.save = Some(PathBuf::from("current.json"));
        expected.compare = Some(PathBuf::from("baseline.json"));
        assert_eq!(
            command(&[
                "eval",
                "--save",
                "current.json",
                "--compare",
                "baseline.json"
            ])
            .unwrap(),
            CliCommand::Eval(expected)
        );
        assert!(command(&["eval", "--save"])
            .unwrap_err()
            .to_string()
            .contains("requires a value"));
        assert!(command(&["eval", "--save", "one", "--save", "two"])
            .unwrap_err()
            .to_string()
            .contains("only be specified once"));
    }

    #[test]
    fn parses_live_model_matrix() {
        let mut expected = eval::EvalOptions::default();
        expected.mode = eval::EvalMode::Live;
        expected.models = vec!["model-a".into(), "model-b".into()];
        assert_eq!(
            command(&["eval", "--mode", "live", "--model", "model-a", "--model", "model-b"])
                .unwrap(),
            CliCommand::Eval(expected)
        );
    }

    #[test]
    fn jsonl_output_emits_one_valid_object_per_line() {
        let output = JsonlOutput::new(Vec::new());
        output.start("inspect", "test-model", std::path::Path::new("project"));
        output.assistant_text("hello\nworld");
        output.tool_call("read", "README.md");
        output.tool_result("read", true, "contents", 12);
        output.usage(2, 10, 20, 3, 4, 30, 100, wisp_core::ContextUsage::default());
        assert!(!output.confirm("delete file?"));
        output.done();

        let bytes = output.into_inner();
        let events: Vec<serde_json::Value> = String::from_utf8(bytes)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();

        assert_eq!(events.len(), 7);
        assert_eq!(events[0]["type"], "start");
        assert_eq!(events[1]["delta"], "hello\nworld");
        assert_eq!(events[3]["duration_ms"], 12);
        assert_eq!(events[4]["input_tokens"], 10);
        assert_eq!(events[5]["approved"], false);
        assert_eq!(events[6]["type"], "done");
        assert_eq!(events[6]["ok"], true);
        for (sequence, event) in events.iter().enumerate() {
            assert_eq!(event["schema"], EVENT_SCHEMA);
            assert_eq!(event["sequence"], sequence);
            assert!(event["session_id"].is_string());
            assert!(event["turn_id"].is_string());
        }
    }

    #[test]
    fn jsonl_output_correlates_full_tool_calls_and_results() {
        let output = JsonlOutput::new(Vec::new());
        let mut message = Message::assistant("");
        message.tool_calls.push(ToolCall {
            id: "call-42".into(),
            kind: "function".into(),
            function: wisp_llm::FunctionCall {
                name: "read".into(),
                arguments: serde_json::json!({"path": "notes.txt"}).to_string(),
            },
        });
        output.on_message(&message);
        output.tool_call("read", "notes.txt");
        output.tool_result("read", true, "contents", 3);

        let events: Vec<serde_json::Value> = String::from_utf8(output.into_inner())
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(events[1]["call_id"], "call-42");
        assert_eq!(events[1]["arguments"]["path"], "notes.txt");
        assert_eq!(events[2]["call_id"], "call-42");
    }

    #[test]
    fn wisp_max_tokens_override_parses_set_unset_and_invalid() {
        assert_eq!(parse_wisp_max_tokens(None), None);
        assert_eq!(parse_wisp_max_tokens(Some("65536")), Some(65536));
        assert_eq!(parse_wisp_max_tokens(Some("nope")), None);
        assert_eq!(parse_wisp_max_tokens(Some("")), None);
    }

    #[test]
    fn wisp_max_iter_override_parses_set_unset_and_invalid() {
        assert_eq!(parse_wisp_max_iter(None), None);
        assert_eq!(
            parse_wisp_max_iter(None).unwrap_or(DEFAULT_HEADLESS_MAX_ITER),
            0
        );
        assert_eq!(parse_wisp_max_iter(Some("50")), Some(50));
        assert_eq!(parse_wisp_max_iter(Some("0")), Some(0));
        assert_eq!(parse_wisp_max_iter(Some("nope")), None);
        assert_eq!(
            parse_wisp_max_iter(Some("nope")).unwrap_or(DEFAULT_HEADLESS_MAX_ITER),
            0
        );
    }

    #[test]
    fn wisp_vision_override_parses_set_unset_and_invalid() {
        assert_eq!(parse_wisp_vision(None), None);
        assert_eq!(
            parse_wisp_vision(None).unwrap_or(DEFAULT_HEADLESS_VISION),
            false
        );
        assert_eq!(parse_wisp_vision(Some("0")), Some(false));
        assert_eq!(parse_wisp_vision(Some("1")), Some(true));
        assert_eq!(parse_wisp_vision(Some("TRUE")), Some(true));
        assert_eq!(parse_wisp_vision(Some("off")), Some(false));
        assert_eq!(parse_wisp_vision(Some("nope")), None);
        assert_eq!(
            parse_wisp_vision(Some("nope")).unwrap_or(DEFAULT_HEADLESS_VISION),
            false
        );
    }

    #[test]
    fn dedicated_vision_model_is_optional_until_any_vision_env_is_set() {
        assert!(
            vision_provider_from_values(None, None, None, None, None, None, None)
                .unwrap()
                .is_none()
        );
        let err =
            vision_provider_from_values(None, Some("openai"), None, Some("sk"), None, None, None)
                .unwrap_err()
                .to_string();
        assert!(err.contains("WISP_VISION_MODEL"), "{err}");
    }

    #[test]
    fn dedicated_vision_model_falls_back_to_primary_endpoint() {
        let cfg = vision_provider_from_values(
            Some("qwen-vl"),
            None,
            None,
            None,
            Some("openai"),
            Some("https://api.example.com/v1"),
            Some("primary-key"),
        )
        .unwrap()
        .expect("vision config");
        assert_eq!(cfg.model, "qwen-vl");
        assert_eq!(cfg.base_url, "https://api.example.com/v1");
        assert_eq!(cfg.api_key, "primary-key");
    }

    #[test]
    fn dedicated_vision_model_uses_its_own_provider_url_and_key() {
        let cfg = vision_provider_from_values(
            Some("gpt-4o-mini"),
            Some("openai_responses"),
            Some("https://api.openai.com/v1"),
            Some("vision-key"),
            Some("anthropic"),
            Some("https://api.anthropic.com"),
            Some("primary-key"),
        )
        .unwrap()
        .expect("vision config");
        assert_eq!(cfg.model, "gpt-4o-mini");
        assert_eq!(cfg.base_url, "https://api.openai.com/v1");
        assert_eq!(cfg.api_key, "vision-key");
        assert!(matches!(cfg.kind, wisp_llm::ProviderKind::OpenAiResponses));
    }

    #[test]
    fn dedicated_vision_provider_without_url_uses_that_provider_default() {
        let cfg = vision_provider_from_values(
            Some("claude-sonnet-5"),
            Some("anthropic"),
            None,
            Some("sk"),
            Some("openai"),
            Some("https://api.deepseek.com"),
            Some("primary-key"),
        )
        .unwrap()
        .expect("vision config");
        assert_eq!(cfg.base_url, "https://api.anthropic.com");
        assert!(matches!(cfg.kind, wisp_llm::ProviderKind::Anthropic));
    }

    #[test]
    fn dedicated_vision_model_requires_an_api_key() {
        let err = vision_provider_from_values(
            Some("qwen-vl"),
            Some("openai"),
            None,
            None,
            None,
            None,
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("WISP_VISION_API_KEY"), "{err}");
    }

    #[test]
    fn magpie_reasoning_effort_uses_supported_env_value_or_model_default() {
        let file = |info: serde_json::Value| {
            let text = serde_json::json!({"baseURL":"https://gateway.example/v1","apiKey":"k","model":"p/m","modelInfo":info});
            wisp_llm::magpie::parse(text.to_string().as_bytes()).unwrap()
        };
        let known = || {
            file(serde_json::json!({"id":"p/m","output":64000,"efforts":["low","medium","high"]}))
        };
        let effort = |connection, raw| magpie_provider_config(connection, raw).reasoning_effort;
        assert_eq!(effort(known(), Some("HIGH")).as_deref(), Some("high"));
        assert_eq!(effort(known(), None).as_deref(), Some("medium"));
        assert_eq!(effort(known(), Some("max")).as_deref(), Some("medium"));
        assert_eq!(magpie_provider_config(known(), None).max_tokens, 64000);
        assert_eq!(
            effort(file(serde_json::json!({"id":"p/m"})), Some("high")),
            None
        );
        // `.wisp/session-id` replaces `session_id` later; the gateway header stays on.
        let cfg = magpie_provider_config(known(), None);
        assert_eq!(cfg.send_session_id, Some(true));
        assert_eq!(cfg.session_header_name, "X-Session-Id");
    }

    #[test]
    fn wisp_reasoning_effort_override_parses_set_unset_and_invalid() {
        assert_eq!(parse_wisp_reasoning_effort(None), None);
        assert_eq!(
            parse_wisp_reasoning_effort(Some("high")),
            Some("high".into())
        );
        assert_eq!(parse_wisp_reasoning_effort(Some("MAX")), Some("max".into()));
        assert_eq!(parse_wisp_reasoning_effort(Some("nope")), None);
        assert_eq!(parse_wisp_reasoning_effort(Some("")), None);
        assert_eq!(parse_wisp_reasoning_effort(Some("  ")), None);
    }
}
