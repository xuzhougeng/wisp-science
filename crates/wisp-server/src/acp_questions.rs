//! Structured ACP questions use the shared persisted handshake and native
//! question card. Answers resolve the current call, never start another turn.
use crate::{
    output::{Live, Session},
    Server,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::sync::{Arc, Weak};
use tokio::sync::oneshot;
use wisp_tools::{Tool, ToolEnv, ToolResult};

pub(crate) struct PendingQuestion {
    pub turn: String,
    payload: Value,
    sender: Option<oneshot::Sender<String>>,
}

struct Waiting {
    session: Arc<Session>,
    request: String,
}
impl Drop for Waiting {
    fn drop(&mut self) {
        self.session
            .live
            .lock()
            .unwrap()
            .questions
            .remove(&self.request);
    }
}

struct AskUserTool {
    server: Weak<crate::Inner>,
    project: String,
    frame: String,
}

pub(crate) fn tool(server: &Server, project: &str, frame: &str) -> Box<dyn Tool> {
    Box::new(AskUserTool {
        server: Arc::downgrade(&server.0),
        project: project.into(),
        frame: frame.into(),
    })
}

impl AskUserTool {
    async fn ask(&self, args: &Value, env: &dyn ToolEnv) -> Result<String> {
        ensure!(
            env.project_id() == Some(self.project.as_str())
                && env.frame_id() == Some(self.frame.as_str()),
            "The question context does not match this conversation"
        );
        let turn = env
            .turn_id()
            .context("A question requires an active turn")?;
        let server = self
            .server
            .upgrade()
            .map(Server)
            .context("The question host is no longer available")?;
        server.own_conversation(&self.project, &self.frame).await?;
        ensure!(
            server.subagent_parent(&self.frame).await.is_none(),
            "A child task must ask its parent conversation"
        );
        let mut payload = wisp_tools::ask_user::question_body(args).map_err(anyhow::Error::msg)?;
        payload["source"] = json!("acp");
        payload.as_object_mut().unwrap().remove("note");
        let request = format!("native-acp:{}", uuid::Uuid::new_v4());
        payload["request_id"] = json!(request);
        let session = server.session(&self.frame);
        let (sender, receiver) = oneshot::channel();
        {
            let mut live = session.live.lock().unwrap();
            ensure!(
                !env.is_cancelled()
                    && !session.cancel.load(std::sync::atomic::Ordering::Relaxed)
                    && live.running
                    && live.turn_id == turn,
                "The question's turn has ended"
            );
            live.questions.insert(
                request.clone(),
                PendingQuestion {
                    turn: turn.into(),
                    payload: payload.clone(),
                    sender: Some(sender),
                },
            );
        }
        let _waiting = Waiting {
            session,
            request: request.clone(),
        };
        // Register before inserting: a concurrently loaded row always has an
        // owner, or is already expired. The bridge owns this future to cleanup.
        server
            .0
            .store
            .insert_ask_user_request(&request, &self.frame, &payload.to_string())
            .await?;
        let answer = tokio::select! {
            biased;
            () = async {
                while !env.is_cancelled() {
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
            } => Err(anyhow::anyhow!("The question expired with its turn")),
            answer = receiver => answer.context("The question expired with its turn"),
        };
        let result = async {
            let answer = answer?;
            ensure!(!env.is_cancelled(), "The question expired with its turn");
            ensure!(
                server
                    .0
                    .store
                    .answer_ask_user_request(&request, &answer)
                    .await?,
                "The question is no longer pending"
            );
            ensure!(!env.is_cancelled(), "The question expired with its turn");
            match server.0.store.poll_ask_user_answer(&request).await? {
                wisp_store::AskUserPoll::Answered(answer) => Ok(answer),
                _ => anyhow::bail!("The question is no longer pending"),
            }
        }
        .await;
        if result.is_err() {
            server.0.store.expire_ask_user_request(&request).await?;
        }
        result
    }
}

#[async_trait::async_trait]
impl Tool for AskUserTool {
    fn name(&self) -> &str {
        wisp_tools::ask_user::ASK_USER
    }
    fn read_only(&self) -> bool {
        true
    }
    fn schema(&self) -> wisp_llm::ToolSchema {
        let mut schema = wisp_tools::ask_user::AskUserTool.schema();
        schema.function.description = "Ask the user a structured question when only they can supply a missing decision. Offer meaningful choices and allow freeform unless the answer must be one of them. This call waits for the user's answer and returns it in the current ACP turn; do not end the turn while it is pending. It never grants permission to other tools.".into();
        schema.function.parameters["additionalProperties"] = json!(false);
        schema
    }
    fn preview(&self, args: &Value) -> String {
        wisp_tools::ask_user::AskUserTool.preview(args)
    }
    async fn run(&self, args: &Value, env: &dyn ToolEnv) -> ToolResult {
        match self.ask(args, env).await {
            Ok(answer) => ToolResult::ok(answer),
            Err(error) => ToolResult::fail(error.to_string()),
        }
    }
}

impl Server {
    pub async fn answer_acp_question(
        &self,
        project: &str,
        frame: &str,
        request: &str,
        answer: &str,
    ) -> Result<()> {
        self.own_conversation(project, frame).await?;
        let session = self.session(frame);
        let mut live = session.live.lock().unwrap();
        ensure!(
            live.running && !session.cancel.load(std::sync::atomic::Ordering::Relaxed),
            "This question is no longer pending"
        );
        let turn = live.turn_id.clone();
        let pending = live
            .questions
            .get_mut(request)
            .context("This question is no longer pending")?;
        ensure!(
            pending.turn == turn,
            "This question belongs to an earlier turn"
        );
        let answer = wisp_dto::parse_question_card(&pending.payload)
            .validate_answer(answer)
            .map_err(anyhow::Error::msg)?;
        pending
            .sender
            .take()
            .context("This question was already answered")?
            .send(answer)
            .map_err(|_| anyhow::anyhow!("This question is no longer pending"))
    }
}

/// Pending rows are interactive only while this host still owns their exact
/// request. Surviving rows after a crash/restart render as expired history.
pub(crate) fn items(
    live: &Live,
    rows: &[(String, String, String)],
) -> Vec<wisp_dto::native_conversations::Item> {
    rows.iter()
        .filter_map(|(request, raw, status)| {
            let mut body: Value = serde_json::from_str(raw).ok()?;
            let object = body.as_object_mut()?;
            let status = if status == "pending" {
                match live
                    .questions
                    .get(request)
                    .filter(|question| live.running && question.turn == live.turn_id)
                {
                    Some(question) if question.sender.is_some() => "pending",
                    Some(_) => "answered",
                    None => "expired",
                }
            } else {
                status.as_str()
            };
            object.insert("source".into(), json!("acp"));
            object.insert("request_id".into(), json!(request));
            object.insert("status".into(), json!(status));
            let mut item = crate::runtime::item("tool", "");
            // Never truncate serialized card JSON into an unparseable text row.
            item.text = body.to_string();
            item.tool_name = Some(wisp_tools::ask_user::ASK_USER.into());
            item.call_id = Some(request.clone());
            item.ok = Some(true);
            item.status = Some(status.into());
            Some(item)
        })
        .collect()
}
