//! Chat-site tools in the user's external browser, with conversation tab grants.
use super::*;
use wisp_runs::browser::chat as protocol;

#[derive(Clone, Copy)]
pub(super) enum Action {
    Send,
    Wait,
    Read,
}

pub(super) struct ChatTool {
    bridge: Arc<Bridge>,
    store: Store,
    action: Action,
}

struct Target {
    tab: Tab,
    site: protocol::ChatSite,
    connection: u64,
}

pub(super) struct PendingAnswer {
    text: String,
    count: Option<u64>,
    saw_streaming: bool,
}

impl ChatTool {
    pub(super) fn new(bridge: Arc<Bridge>, store: Store, action: Action) -> Self {
        Self {
            bridge,
            store,
            action,
        }
    }

    fn target(&self, scope: &str, named: Option<i64>) -> Result<Target, String> {
        let state = self.bridge.state.lock().unwrap();
        let owned = state
            .owned
            .get(scope)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let eligible = |tab: &&Tab| owned.contains(&tab.id) && protocol::detect(&tab.url).is_some();
        let tab = if let Some(id) = named {
            if !owned.contains(&id) { return Err(out_of_scope(id)); }
            state.tabs.iter().find(|tab| tab.id == id)
        } else {
            state.tabs.iter().filter(eligible)
                .find(|tab| state.selected.get(scope) == Some(&tab.id))
                .or_else(|| state.tabs.iter().filter(eligible).find(|tab| tab.active))
                .or_else(|| state.tabs.iter().find(eligible))
        }.ok_or_else(|| format!("No supported chat tab is shared with this conversation. Open {} with web_open_tab, or list unscoped_tabs with web_scan and explicitly request switch_tab_id to ask the user to share one.", protocol::supported_sites_help()))?;
        let site = protocol::detect(&tab.url).ok_or_else(|| {
            format!(
                "This tab is not a supported chat site; use {}",
                protocol::supported_sites_help()
            )
        })?;
        let connection = state.link.as_ref().ok_or(DISCONNECTED)?.id;
        Ok(Target {
            tab: tab.clone(),
            site,
            connection,
        })
    }

    /// Pin the page and the connection for the whole operation. The extension
    /// also checks the URL immediately before touching the page's composer.
    fn check(&self, target: &Target, env: &dyn ToolEnv) -> Result<(), String> {
        if env.is_cancelled() {
            return Err("Browser chat operation stopped".into());
        }
        let state = self.bridge.state.lock().unwrap();
        let link = state.link.as_ref().ok_or(DISCONNECTED)?;
        if link.id != target.connection {
            return Err(
                "The browser connection changed; inspect the tab before trying again".into(),
            );
        }
        if link.paused {
            return Err("Browser control is paused by the user".into());
        }
        if !state
            .owned
            .get(&scope(env))
            .is_some_and(|tabs| tabs.contains(&target.tab.id))
        {
            return Err(out_of_scope(target.tab.id));
        }
        if !state
            .tabs
            .iter()
            .any(|tab| tab.id == target.tab.id && tab.url == target.tab.url)
        {
            return Err(
                "The chat tab navigated or closed; inspect the tab before trying again".into(),
            );
        }
        if state.needs_human.contains_key(&target.tab.id) {
            return Err(needs_human_block_message());
        }
        Ok(())
    }

    async fn request(
        &self,
        target: &Target,
        mut command: Value,
        budget: Duration,
        env: &dyn ToolEnv,
    ) -> Result<Reply, String> {
        self.check(target, env)?;
        command["expected_site"] = json!(target.site.as_str());
        command["expected_url"] = json!(target.tab.url);
        let code = command.to_string();
        tokio::select! {
            biased;
            _ = async { while !env.is_cancelled() { tokio::time::sleep(Duration::from_millis(50)).await; } } => Err("Browser chat operation stopped; a prompt already sent may continue in the browser".into()),
            reply = self.bridge.request(Some(target.tab.id), &code, budget) => reply,
        }
    }

    fn blocked(&self, target: &Target, page: &Value, env: &dyn ToolEnv) -> Result<(), String> {
        let Some(reason) = page
            .get("blocked")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return Ok(());
        };
        if reason == "captcha" {
            let mut state = self.bridge.state.lock().unwrap();
            state.needs_human.insert(
                target.tab.id,
                BrowserNeedsHumanTab {
                    session: self.bridge.lane.clone(),
                    tab_id: target.tab.id,
                    frame_id: scope(env),
                    turn_id: turn(env),
                    url: target.tab.url.clone(),
                    title: target.tab.title.clone(),
                    reason: "captcha_challenge".into(),
                },
            );
            return Err(needs_human_block_message());
        }
        Err(format!("{} needs attention ({reason}). Complete sign-in or the page's request in your external browser, then try again.", target.site.label()))
    }

    fn fresh_answer(&self, tab: i64, page: &Value) -> bool {
        let mut state = self.bridge.state.lock().unwrap();
        let Some(pending) = state.chat_pending.get_mut(&tab) else {
            return true;
        };
        pending.saw_streaming |= page.get("sending").and_then(Value::as_bool) == Some(true);
        pending.saw_streaming
            || text(page, "answer_text") != pending.text
            || pending
                .count
                .zip(page.get("answer_count").and_then(Value::as_u64))
                .is_some_and(|(before, now)| now > before)
    }

    async fn wait_answer(
        &self,
        target: &Target,
        budget: Duration,
        env: &dyn ToolEnv,
    ) -> Result<Value, String> {
        let started = tokio::time::Instant::now();
        let settle = Duration::from_millis(
            target.site.wait_spec()["settle_ms"]
                .as_u64()
                .unwrap_or(1500),
        );
        let mut stable: Option<(String, tokio::time::Instant)> = None;
        loop {
            self.check(target, env)?;
            let Some(remaining) = budget
                .checked_sub(started.elapsed())
                .filter(|d| !d.is_zero())
            else {
                break;
            };
            // The extension's conditional-wait ready flag describes document
            // loading. Poll the actual answer instead, under one total budget.
            let page = match tokio::time::timeout(
                remaining,
                self.request(
                    target,
                    json!({"cmd":"chat","method":"read"}),
                    remaining,
                    env,
                ),
            )
            .await
            {
                Ok(reply) => reply?,
                Err(_) => break,
            };
            self.blocked(target, &page.value, env)?;
            let answer = text(&page.value, "answer_text");
            let ready = self.fresh_answer(target.tab.id, &page.value)
                && page.ready != Some(false)
                && page.value.get("sending").and_then(Value::as_bool) == Some(false)
                && !answer.trim().is_empty();
            if ready {
                if let Some((previous, since)) = &stable {
                    if *previous == answer && since.elapsed() >= settle {
                        self.bridge
                            .state
                            .lock()
                            .unwrap()
                            .chat_pending
                            .remove(&target.tab.id);
                        return Ok(
                            json!({"status":"complete","ready":true,"wait":{"until":"chat_answer_stable","timed_out":false}}),
                        );
                    }
                }
                if stable
                    .as_ref()
                    .is_none_or(|(previous, _)| *previous != answer)
                {
                    stable = Some((answer, tokio::time::Instant::now()));
                }
            } else {
                stable = None;
            }
            let remaining = budget.saturating_sub(started.elapsed());
            tokio::time::sleep(remaining.min(Duration::from_millis(200))).await;
        }
        Ok(
            json!({"status":"waiting","ready":false,"wait":{"until":"chat_answer_stable","timed_out":true}}),
        )
    }

    async fn perform(&self, args: &Value, env: &dyn ToolEnv) -> Result<Value, String> {
        if scope(env).is_empty() {
            return Err("Browser chat tools require a conversation".into());
        }

        let prompt = args
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if matches!(self.action, Action::Send)
            && (prompt.trim().is_empty() || prompt.len() > MAX_SCRIPT_BYTES)
        {
            return Err(format!(
                "prompt must be nonempty and at most {MAX_SCRIPT_BYTES} bytes"
            ));
        }
        if env.is_cancelled() {
            return Err("Browser chat operation stopped".into());
        }
        self.bridge.ensure_extension(None).await;
        self.bridge
            .require_capability("chat_turn")
            .or_else(|_| self.bridge.require_capability("chatgpt_turn"))?;
        self.bridge.require_capability("chat_page_guard")?;
        let named = match args.get("switch_tab_id") {
            Some(value) => Some(value.as_i64().ok_or("switch_tab_id must be an integer")?),
            None => None,
        };
        self.bridge.authorize_tab(&scope(env), named, env).await?;
        let target = self.target(&scope(env), named)?;
        let filters = browser_filters::load(&self.store).await;
        if let Some(rule) = filters.blocked(&target.tab.url) {
            return Err(browser_filters::block_message(&target.tab.url, rule));
        }
        self.check(&target, env)?;
        self.bridge.select(&scope(env), target.tab.id);
        let started = tokio::time::Instant::now();
        let budget = Duration::from_millis(
            args.get("timeout_ms")
                .and_then(Value::as_u64)
                .unwrap_or(if matches!(self.action, Action::Wait) {
                    45_000
                } else {
                    DEFAULT_TIMEOUT_MS
                })
                .clamp(1, MAX_TIMEOUT_MS),
        );
        let mut result = match self.action {
            Action::Send => {
                let ready = self
                    .request(&target, json!({"cmd":"chat","method":"ready"}), budget, env)
                    .await?;
                self.blocked(&target, &ready.value, env)?;
                if ready.ready == Some(false)
                    || ready.value.get("has_composer").and_then(Value::as_bool) != Some(true)
                {
                    return Err(
                        "The chat composer is not ready; inspect the page before sending".into(),
                    );
                }
                if ready.value.get("sending").and_then(Value::as_bool) == Some(true) {
                    return Err("The chat site is still generating a reply; wait before sending another prompt".into());
                }
                let filled = self
                    .request(
                        &target,
                        json!({"cmd":"chat","method":"fill","prompt":prompt}),
                        budget,
                        env,
                    )
                    .await?;
                if filled.ready == Some(false)
                    || filled.value.get("ok").and_then(Value::as_bool) != Some(true)
                {
                    return Err("The chat prompt could not be filled; nothing was sent".into());
                }
                let sent = self
                    .request(&target, json!({"cmd":"chat","method":"send"}), budget, env)
                    .await?;
                if sent.value.get("ok").and_then(Value::as_bool) != Some(true) {
                    return Err("The chat site did not confirm sending the prompt; inspect the page before retrying".into());
                }
                self.bridge.state.lock().unwrap().chat_pending.insert(
                    target.tab.id,
                    PendingAnswer {
                        text: ready
                            .value
                            .pointer("/last/text")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .into(),
                        count: ready.value.get("answer_count").and_then(Value::as_u64),
                        saw_streaming: false,
                    },
                );
                json!({"prompt":prompt,"filled":filled.value,"sent":sent.value,"status":"sent"})
            }
            Action::Wait => self.wait_answer(&target, budget, env).await?,
            Action::Read => {
                let reply = self
                    .request(&target, json!({"cmd":"chat","method":"read"}), budget, env)
                    .await?;
                self.blocked(&target, &reply.value, env)?;
                let mut result = protocol::parse_read(&reply.value);
                let fresh = self.fresh_answer(target.tab.id, &reply.value);
                if !fresh
                    || reply.ready == Some(false)
                    || reply
                        .value
                        .get("sending")
                        .and_then(Value::as_bool)
                        .is_none()
                    || (result["status"] == "complete"
                        && result["answer_text"]
                            .as_str()
                            .is_none_or(|s| s.trim().is_empty()))
                {
                    result["status"] = json!("waiting");
                }
                if !fresh {
                    result["answer_text"] = json!("");
                    result["citations"] = json!([]);
                }
                result
            }
        };
        result["site"] = json!(target.site.as_str());
        result["tab_id"] = json!(target.tab.id);
        result["elapsed_ms"] = json!(started.elapsed().as_millis() as u64);
        Ok(result)
    }
}

#[async_trait]
impl Tool for ChatTool {
    fn name(&self) -> &str {
        match self.action {
            Action::Send => "web_agent_send",
            Action::Wait => "web_agent_wait",
            Action::Read => "web_agent_read",
        }
    }
    fn schema(&self) -> ToolSchema {
        let purpose = match self.action {
            Action::Send => "Send a prompt to a supported chat site in the user's external browser. Then call web_agent_wait and web_agent_read.",
            Action::Wait => "Wait for the chat site's latest answer to settle. Returns waiting on timeout or while still streaming; repeat or read the partial answer.",
            Action::Read => "Read the latest chat-site answer and citation URLs. Reports streaming, complete, or waiting.",
        };
        let mut parameters = json!({"type":"object","properties":{
            "switch_tab_id":{"type":"integer","description":"A conversation-owned chat tab. Naming an unclaimed user tab asks for explicit sharing approval; other conversations' tabs are private."},
            "session":{"type":"string","enum":["shared","workspace"]},
            "timeout_ms":{"type":"integer","minimum":1,"maximum":60000}
        }});
        if matches!(self.action, Action::Send) {
            parameters["properties"]["prompt"] =
                json!({"type":"string","description":"Prompt to send (maximum 64 KiB)"});
            parameters["required"] = json!(["prompt"]);
        }
        ToolSchema::new(self.name(), &format!("{purpose} Supports {}. Uses the selected/active supported tab already shared with this conversation; never automatically shares a user tab. Login and verification must be completed by the user in the external browser.", protocol::supported_sites_help()), parameters)
    }
    fn minimum_approval(&self) -> Approval {
        Approval::Ask
    }
    async fn run(&self, args: &Value, env: &dyn ToolEnv) -> ToolResult {
        let bridge = match self.bridge.for_tool(args, env) {
            Ok(bridge) => bridge,
            Err(error) => return ToolResult::fail(error),
        };
        let tool = Self {
            bridge,
            store: self.store.clone(),
            action: self.action,
        };
        match tool.perform(args, env).await {
            Ok(value) => ToolResult::ok(render(&value)),
            Err(error) => ToolResult::fail(error),
        }
    }
}
