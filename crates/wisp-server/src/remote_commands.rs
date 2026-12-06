//! What a remote client (a phone or the relay's web page) may do beyond
//! reading and sending: research history, the checklist, queueing while a
//! turn runs, sending a photo, and inline pictures. With the checks every
//! remote request passes before `Server::execute` runs it, these give a
//! remote client what the WebView host's tunnel gave it
//! (`src-tauri/src/channels/remote.rs` before 2.0), with the same limits:
//!
//! - Research reads take the host's privacy filter and at most 32 days.
//!   Checklist sync edits dated plan data only; it never dispatches a plan.
//! - A remote message carries text and at most four pictures the client
//!   sent with `remote_attach_image`, and no references.
//! - A queued message can only be cancelled remotely; editing, reordering
//!   and inserting it into the running turn stay on the desktop.
//! - A photo is at most 768 KiB and a JPEG, PNG or WebP by its bytes; the
//!   host names it and keeps it under the project's `uploads/`.
//! - An inline picture goes back as a PNG re-encoded to at most 1024 px.
//!   No other file bytes are sent, and only the local project is read.
//! - ACP conversations are continued on the desktop only.

use std::{collections::HashSet, io::Cursor, path::Path};

use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use wisp_dto::{
    native_calendar::CalendarRequest,
    native_conversations as dto,
    native_journey::JourneyRequest,
    native_queue::{QueueAction, QueueActionRequest},
    remote_access::{RemoteRequest, COMMANDS},
    research_checklist::SyncRequest,
};
use wisp_store::StateScope;

use crate::Server;

/// The largest photo a remote client may send. The relay caps a client's
/// frame at 1 MiB sealed; this is the host's own bound.
pub(crate) const MAX_IMAGE_BYTES: usize = 768 * 1024;
/// Pictures one remote message may carry.
pub(crate) const MAX_ATTACHMENTS: usize = 4;
/// The longest research range a remote read covers.
const MAX_RESEARCH_SECONDS: i64 = 32 * 86_400;
/// The longest edge of a picture sent back.
const THUMBNAIL_EDGE: u32 = 1024;
/// The largest file an inline picture is made from.
const MAX_IMAGE_SOURCE_BYTES: usize = 32 * 1024 * 1024;
/// Pictures decoded at once, so phones cannot tie up the host.
static DECODERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

fn decode<T: DeserializeOwned>(args: &Value) -> Result<T> {
    Ok(serde_json::from_value(args.clone())?)
}

/// A photo a remote client sends for its next message. Its name and
/// folder are the host's choice, never the client's.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttachImage {
    /// The conversation it is for; `execute` checked it belongs to the
    /// project before this runs.
    #[allow(dead_code)]
    session_id: String,
    base64: String,
}

/// Refuses a remote request this host must not run, before anything is
/// read: a command off the list, or one asking for more than a remote
/// client may have.
pub(crate) fn check(request: &RemoteRequest) -> Result<()> {
    ensure!(
        COMMANDS.contains(&request.command.as_str()) && request.args.is_object(),
        "Unsupported command"
    );
    let project = request
        .project_id
        .as_deref()
        .filter(|id| !id.trim().is_empty());
    match request.command.as_str() {
        "native_research_checklist_sync" => {
            let input: SyncRequest = decode(&request.args)?;
            ensure!(
                request.project_id.is_none() && input.cursor >= 0 && input.changes.len() <= 50,
                "Invalid research checklist sync request"
            );
        }
        "native_research_calendar" => {
            let input: CalendarRequest = decode(&request.args)?;
            ensure!(
                project.is_none()
                    && input.project_ids.len() <= 100
                    && input.project_ids.iter().all(|id| !id.trim().is_empty()),
                "The calendar requires up to 100 explicit projects"
            );
            check_research_range(input.from, input.until)?;
        }
        "native_research_journey" => {
            let input: JourneyRequest = decode(&request.args)?;
            ensure!(project.is_some(), "A project is required");
            check_research_range(input.from, input.until)?;
        }
        "native_conversation_send" | "native_conversation_enqueue" => {
            check_message(&decode(&request.args)?)?;
        }
        // A waiting message can be withdrawn. Reordering, editing and
        // inserting it into the running turn stay on the desktop: an
        // insertion would run under that turn's approvals, not its own.
        "native_conversation_queue_action" => {
            let args: QueueActionRequest = decode(&request.args)?;
            ensure!(
                matches!(args.action, QueueAction::Cancel),
                "Remote clients can only cancel a queued message"
            );
        }
        "remote_attach_image" => {
            decode::<AttachImage>(&request.args)?;
        }
        "native_conversation_image" => {
            decode::<dto::ImageRequest>(&request.args)?;
        }
        "native_conversation_approve" => {
            let args: dto::ApprovalRequest = decode(&request.args)?;
            ensure!(
                args.scope == dto::ApprovalScope::Once,
                "Remote approvals apply once only"
            );
        }
        "native_conversation_create" => {
            let args: dto::CreateRequest = decode(&request.args)?;
            ensure!(
                args.acp_agent_id.is_none(),
                "ACP sessions are not supported by this server"
            );
        }
        "native_conversation_panel_file_directory" | "native_conversation_panel_file_read" => {
            let args: wisp_dto::native_files::Request = decode(&request.args)?;
            ensure!(
                args.context_id.as_deref().is_none_or(|id| id == "local")
                    && !args.render_pdf
                    && !args.render_office,
                "Only local project files can be previewed remotely, as text"
            );
        }
        _ => {}
    }
    Ok(())
}

fn check_research_range(from: i64, until: i64) -> Result<()> {
    ensure!(
        from < until && until.saturating_sub(from) <= MAX_RESEARCH_SECONDS,
        "Research history requires a date range of at most 32 days"
    );
    Ok(())
}

/// A path `remote_attach_image` hands out, and nothing that walks
/// elsewhere: one name directly in `uploads/`.
fn uploaded(path: &str) -> bool {
    path.strip_prefix("uploads/")
        .is_some_and(|name| !matches!(name, "" | "." | "..") && !name.contains(['/', '\\']))
}

/// Sending and queueing share one rule: text, plus pictures the client
/// sent, and no ACP agent chosen on the way.
fn check_message(args: &dto::SendRequest) -> Result<()> {
    ensure!(
        args.references.is_empty(),
        "Remote messages cannot carry references yet"
    );
    ensure!(
        args.attachments.len() <= MAX_ATTACHMENTS && args.attachments.iter().all(|p| uploaded(p)),
        "Remote messages can only attach pictures sent from this page"
    );
    ensure!(
        args.acp_agent_id.is_none(),
        "ACP conversations can only be continued on the desktop"
    );
    Ok(())
}

/// JPEG, PNG or WebP by content, never by a name the client supplied.
pub(crate) fn image_extension(bytes: &[u8]) -> Result<&'static str> {
    ensure!(
        bytes.len() <= MAX_IMAGE_BYTES,
        "This picture is too large to send remotely"
    );
    match image::guess_format(bytes) {
        Ok(image::ImageFormat::Jpeg) => Ok("jpg"),
        Ok(image::ImageFormat::Png) => Ok("png"),
        Ok(image::ImageFormat::WebP) => Ok("webp"),
        _ => bail!("Only JPEG, PNG and WebP pictures can be attached remotely"),
    }
}

/// A picture decoded within bounds and re-encoded as a PNG whose longer
/// edge is at most 1024 px: what a remote client sees of an image.
pub(crate) fn thumbnail(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|error| anyhow::anyhow!("image preview unavailable: {error}"))?;
    let image = if image.width() > THUMBNAIL_EDGE || image.height() > THUMBNAIL_EDGE {
        image.thumbnail(THUMBNAIL_EDGE, THUMBNAIL_EDGE)
    } else {
        image
    };
    let mut png = Cursor::new(Vec::new());
    image
        .to_rgba8()
        .write_to(&mut png, image::ImageFormat::Png)?;
    Ok(png.into_inner())
}

impl Server {
    /// The remote commands that are not about one conversation: research
    /// history and the checklist. `None` for every other command.
    pub(crate) async fn remote_research(&self, request: &RemoteRequest) -> Result<Option<Value>> {
        Ok(Some(match request.command.as_str() {
            "native_research_calendar" => {
                serde_json::to_value(self.remote_calendar(decode(&request.args)?).await?)?
            }
            "native_research_journey" => {
                let project = request
                    .project_id
                    .as_deref()
                    .context("A project is required")?;
                let input: JourneyRequest = decode(&request.args)?;
                // The calendar's own mainline and privacy gate, so a hidden
                // project's history is not read this way either.
                let row = self
                    .remote_calendar(CalendarRequest {
                        project_ids: vec![project.to_owned()],
                        from: input.from,
                        until: input.until,
                    })
                    .await?
                    .into_iter()
                    .find(|row| row.project_id == project)
                    .context("Project history is unavailable")?;
                if let Some(error) = row.error {
                    bail!("{error}");
                }
                serde_json::to_value(row.history)?
            }
            "native_research_checklist_sync" => {
                let input: SyncRequest = decode(&request.args)?;
                let _admission = self.0.admission.read().await;
                let visible = self.visible_projects().await?;
                serde_json::to_value(
                    self.0
                        .store
                        .sync_research_checklist(&input, &visible)
                        .await?,
                )?
            }
            _ => return Ok(None),
        }))
    }

    /// Projects the user has not hidden for recording.
    async fn visible_projects(&self) -> Result<HashSet<String>> {
        let privacy = self.0.store.project_privacy().await?;
        Ok(self
            .0
            .store
            .list_projects()
            .await?
            .into_iter()
            .map(|project| project.0)
            .filter(|id| !(privacy.active && privacy.project_ids.contains(id)))
            .collect())
    }

    /// The named projects' mainline history, without the research
    /// assistant's own project or any the user hid for recording.
    async fn remote_calendar(
        &self,
        input: CalendarRequest,
    ) -> Result<Vec<wisp_dto::ResearchCalendarProject>> {
        let privacy = self.0.store.project_privacy().await?;
        let ids: Vec<String> = input
            .project_ids
            .into_iter()
            .filter(|id| {
                !wisp_store::is_assistant_project_id(id)
                    && !(privacy.active && privacy.project_ids.contains(id))
            })
            .collect();
        self.0
            .store
            .research_calendar(&ids, input.from, input.until)
            .await
    }

    /// Refuses a remote message to a conversation an ACP agent runs: its
    /// agent works outside Wisp's approvals, so it is continued on the
    /// desktop only.
    pub(crate) async fn refuse_remote_acp(&self, session: &str) -> Result<()> {
        ensure!(
            crate::acp_turn::chosen(&self.0.store, session)
                .await?
                .is_none(),
            "ACP conversations can only be continued on the desktop"
        );
        Ok(())
    }

    /// Keeps a remote message for when the conversation's turn ends; it
    /// goes at once when none runs. It keeps its remote origin while it
    /// waits.
    pub(crate) async fn remote_enqueue(
        &self,
        project: &str,
        root: &str,
        request: dto::SendRequest,
    ) -> Result<Value> {
        ensure!(
            !request.resume && request.resume_after.is_none(),
            "Resume cannot be queued as a new user message"
        );
        ensure!(
            !request.request_id.trim().is_empty() && request.request_id.len() <= 128,
            "Invalid request ID"
        );
        ensure!(
            request.message.len() <= 128 * 1024,
            "Message must contain 1–131072 bytes"
        );
        self.refuse_remote_acp(&request.session_id).await?;
        // What would be refused when its turn came is refused now, so it
        // does not wait at the head of the line for ever.
        ensure!(
            !self.archived(&request.session_id).await?,
            "This conversation's research is archived and it is read-only; continue in a new conversation"
        );
        ensure!(
            self.subagent_parent(&request.session_id).await.is_none(),
            "This subagent conversation only takes instructions from the conversation that started it."
        );
        for path in &request.attachments {
            crate::files::attachable(Path::new(root), path).await?;
        }
        let message = request.message.trim().to_owned();
        let id = self.queue_remote_message(project, request).await?;
        Ok(json!({"queued": true, "message": message, "id": id.to_string()}))
    }

    /// Withdraws a waiting message the client names by id and digest; a
    /// message that started or changed meanwhile is left alone.
    pub(crate) async fn remote_queue_action(
        &self,
        project: &str,
        request: QueueActionRequest,
    ) -> Result<Value> {
        let id = request.queue_id().map_err(anyhow::Error::msg)?;
        ensure!(
            matches!(request.action, QueueAction::Cancel),
            "Remote clients can only cancel a queued message"
        );
        self.own_conversation(project, &request.session_id).await?;
        let session = self.session(&request.session_id);
        let mut waiting = session.queue.lock().unwrap();
        let queued = waiting
            .list()
            .into_iter()
            .find(|queued| queued.id == id)
            .context("This queued turn has already started or changed; refresh the queue")?;
        ensure!(
            queued.digest() == request.digest,
            "This queued turn was edited elsewhere; refresh before continuing"
        );
        waiting.take(id);
        Ok(json!({"session_id": request.session_id, "id": request.id}))
    }

    /// Keeps a photo a remote client sends under the project's `uploads/`
    /// folder, under a name the host picks, for its next message to carry.
    pub(crate) async fn remote_attach_image(&self, root: &str, args: &Value) -> Result<Value> {
        let args: AttachImage = decode(args)?;
        ensure!(
            args.base64.len() <= MAX_IMAGE_BYTES.div_ceil(3) * 4,
            "This picture is too large to send remotely"
        );
        let bytes = STANDARD
            .decode(args.base64.trim())
            .map_err(|_| anyhow::anyhow!("The picture could not be read"))?;
        let extension = image_extension(&bytes)?;
        let _admission = self.0.admission.read().await;
        ensure!(
            !self
                .0
                .shutting_down
                .load(std::sync::atomic::Ordering::Relaxed),
            "Host is shutting down"
        );
        let name = format!(
            "{}.{extension}",
            chrono::Local::now().format("photo-%Y%m%d-%H%M%S")
        );
        let path = crate::files::import_bytes(Path::new(root), &name, &bytes).await?;
        let name = path.rsplit('/').next().unwrap_or(&name).to_owned();
        Ok(serde_json::to_value(dto::ComposerAttachment {
            path,
            name,
        })?)
    }

    /// A picture in a conversation, for a remote client: a resource bound
    /// to one of its messages (always the version captured then), or a
    /// file in the conversation's local project folder. Sent as a PNG of
    /// at most 1024 px; never the file's own bytes.
    pub(crate) async fn remote_image(&self, project: &str, args: &Value) -> Result<Value> {
        let args: dto::ImageRequest = decode(args)?;
        let store = &self.0.store;
        let (working, scope) = crate::explorations::service::working_project_in(
            store,
            &self.0.config.data,
            &args.session_id,
        )
        .await
        .map_err(anyhow::Error::msg)?;
        ensure!(
            working.id == project && scope.project_id() == project,
            "image project does not match the conversation"
        );
        let (bytes, label) = match (args.resource_id, args.path) {
            (Some(id), None) if !id.is_empty() => {
                let link = store
                    .list_message_resource_links(&args.session_id, 0, None)
                    .await?
                    .into_iter()
                    .find(|link| link.id == id)
                    .context("image resource is not bound to this conversation")?;
                ensure!(
                    link.status == "ready" && link.mime_type.starts_with("image/"),
                    "image resource is unavailable"
                );
                let version_id = link
                    .artifact_version_id
                    .context("image has no captured version")?;
                let version = store
                    .get_artifact_version(&version_id)
                    .await?
                    .context("captured image version is unavailable")?;
                ensure!(
                    link.artifact_id.as_deref() == Some(version.artifact_id.as_str())
                        && store
                            .artifact_visible_in_scope(&version.artifact_id, &scope)
                            .await?,
                    "image version is outside the conversation state"
                );
                let artifact = store
                    .get_artifact_detail(&version.artifact_id)
                    .await?
                    .context("image artifact is unavailable")?;
                ensure!(
                    artifact.project_id == project,
                    "image artifact belongs to another project"
                );
                let root = if matches!(scope, StateScope::Exploration { .. }) {
                    working.root.clone()
                } else {
                    artifact.project_root.into()
                };
                // The captured snapshot, checked against its checksum: a
                // figure overwritten since is not shown in its place.
                let (_, bytes) = crate::method_search::coordinator::load_artifact_bytes(
                    store,
                    &root,
                    project,
                    &version_id,
                    MAX_IMAGE_SOURCE_BYTES,
                )
                .await
                .map_err(anyhow::Error::msg)?;
                (bytes, format!("artifact-version:{version_id}"))
            }
            (None, Some(path)) if !path.is_empty() && !path.contains("://") => {
                use tokio::io::AsyncReadExt;
                let resolved = crate::files::resolve(&working.root, &path).await?;
                let file = tokio::fs::File::open(&resolved).await?;
                let metadata = file.metadata().await?;
                ensure!(metadata.is_file(), "Select a regular file");
                ensure!(
                    metadata.len() <= MAX_IMAGE_SOURCE_BYTES as u64,
                    "This picture is too large to preview remotely"
                );
                let mut bytes = Vec::new();
                file.take(MAX_IMAGE_SOURCE_BYTES as u64)
                    .read_to_end(&mut bytes)
                    .await?;
                (bytes, path)
            }
            _ => bail!("provide exactly one local image path or resource id"),
        };
        let total = bytes.len() as u64;
        let permit = DECODERS.acquire().await?;
        let png = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            thumbnail(&bytes)
        })
        .await??;
        Ok(serde_json::to_value(wisp_dto::FileContent {
            path: label,
            mime: "image/png".into(),
            text: None,
            base64: Some(STANDARD.encode(png)),
            truncated: false,
            total_bytes: Some(total),
        })?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(command: &str, args: Value) -> RemoteRequest {
        RemoteRequest {
            nonce: "n".into(),
            seq: 1,
            id: "1".into(),
            command: command.into(),
            project_id: Some("p".into()),
            args,
        }
    }

    #[test]
    fn nothing_beyond_the_shared_list_is_reachable() {
        for command in [
            "native_conversation_terminal_write",
            "native_conversation_panel_runtime_execute",
            "native_conversation_panel_savefile",
            "native_conversation_panel_file_action",
            "native_conversation_attach",
            "native_conversation_panel_file_upload",
            "native_conversation_panel_file_download",
            "native_conversation_panel_file_locations",
            "native_conversation_panel_export",
            "native_conversation_delete",
            "native_research_journey_add",
            "write_terminal",
            "set_remote_access",
            "reset_remote_access_code",
            "register_local_project",
            "lab_join",
        ] {
            assert!(check(&request(command, json!({}))).is_err(), "{command}");
        }
        assert!(check(&request("list_projects", json!({}))).is_ok());
        assert!(check(&request("list_projects", json!([]))).is_err());
    }

    #[test]
    fn research_requests_are_bounded_and_explicit() {
        let mut calendar = request(
            "native_research_calendar",
            json!({"project_ids": ["p"], "from": 0, "until": 86400}),
        );
        assert!(check(&calendar).is_err());
        calendar.project_id = None;
        assert!(check(&calendar).is_ok());
        calendar.args["project_ids"] = json!([" "]);
        assert!(check(&calendar).is_err());
        let mut journey = request(
            "native_research_journey",
            json!({"from": 0, "until": 86400}),
        );
        assert!(check(&journey).is_ok());
        journey.args["session_id"] = json!("another-scope");
        assert!(check(&journey).is_err());
        journey.args = json!({"from": 0, "until": 32 * 86400 + 1});
        assert!(check(&journey).is_err());
        journey.args = json!({"from": 0, "until": 86400});
        journey.project_id = Some(" ".into());
        assert!(check(&journey).is_err());
        let mut sync = request("native_research_checklist_sync", json!({}));
        assert!(check(&sync).is_err());
        sync.project_id = None;
        assert!(check(&sync).is_ok());
        sync.args["cursor"] = json!(-1);
        assert!(check(&sync).is_err());
    }

    #[test]
    fn messages_carry_only_uploaded_pictures_and_queues_only_cancel() {
        for command in ["native_conversation_send", "native_conversation_enqueue"] {
            let with = |extra: Value| {
                let mut args = json!({"session_id": "s", "request_id": "r", "message": "hi"});
                args.as_object_mut()
                    .unwrap()
                    .extend(extra.as_object().unwrap().clone());
                check(&request(command, args))
            };
            assert!(with(json!({})).is_ok(), "{command}");
            assert!(with(json!({"attachments": ["uploads/photo-1.jpg"]})).is_ok());
            for path in [
                "a.txt",
                "uploads/",
                "uploads/.",
                "uploads/..",
                "uploads/../.env",
                "uploads/a/b.png",
                "uploads\\a.png",
                "/etc/passwd",
            ] {
                assert!(with(json!({"attachments": [path]})).is_err(), "{path}");
            }
            let many = vec!["uploads/a.jpg"; MAX_ATTACHMENTS + 1];
            assert!(with(json!({"attachments": many})).is_err());
            assert!(with(json!({"references": [{"kind": "session", "id": "x"}]})).is_err());
            assert!(with(json!({"acp_agent_id": "codex"})).is_err());
        }
        let queued = |action: Value| {
            let args = json!({"session_id": "s", "id": "7", "digest": "d", "action": action});
            check(&request("native_conversation_queue_action", args))
        };
        assert!(queued(json!({"kind": "cancel"})).is_ok());
        for kind in ["cut_in", "move_up", "move_down", "replace"] {
            assert!(queued(json!({"kind": kind})).is_err(), "{kind}");
        }
        assert!(queued(json!({"kind": "edit", "message": "rm -rf"})).is_err());
    }

    #[test]
    fn grants_files_and_agents_stay_on_the_desktop() {
        let approve = |scope: &str| json!({"session_id": "s", "approval_id": "a", "approved": true, "scope": scope});
        assert!(check(&request("native_conversation_approve", approve("once"))).is_ok());
        for scope in ["session", "project", "global"] {
            assert!(check(&request("native_conversation_approve", approve(scope))).is_err());
        }
        let acp = json!({"acp_agent_id": "codex"});
        assert!(check(&request("native_conversation_create", acp)).is_err());
        for command in [
            "native_conversation_panel_file_directory",
            "native_conversation_panel_file_read",
        ] {
            let file = |extra: Value| {
                let mut args = json!({"session_id": "s", "path": "results"});
                args.as_object_mut()
                    .unwrap()
                    .extend(extra.as_object().unwrap().clone());
                check(&request(command, args))
            };
            assert!(file(json!({})).is_ok(), "{command}");
            assert!(file(json!({"context_id": "local"})).is_ok());
            assert!(file(json!({"context_id": "ssh:lab"})).is_err());
            assert!(file(json!({"render_pdf": true})).is_err());
            assert!(file(json!({"render_office": true})).is_err());
        }
        let picture = json!({"session_id": "s", "base64": "AAEC"});
        assert!(check(&request("remote_attach_image", picture)).is_ok());
        let named = json!({"session_id": "s", "base64": "AAEC", "path": "/etc/passwd"});
        assert!(check(&request("remote_attach_image", named)).is_err());
        let image = json!({"session_id": "s", "resource_id": null, "path": "figures/a.png"});
        assert!(check(&request("native_conversation_image", image)).is_ok());
        let remote = json!({"session_id": "s", "resource_id": null, "path": "a.png", "context_id": "ssh:lab"});
        assert!(check(&request("native_conversation_image", remote)).is_err());
    }

    #[test]
    fn pictures_are_recognised_by_content_and_bounded() {
        let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];
        assert_eq!(image_extension(&png).unwrap(), "png");
        assert_eq!(
            image_extension(&[0xff, 0xd8, 0xff, 0xe0, 0, 0]).unwrap(),
            "jpg"
        );
        assert_eq!(image_extension(b"RIFF\0\0\0\0WEBPVP8 ").unwrap(), "webp");
        assert!(image_extension(b"#!/bin/sh\nrm -rf ~").is_err());
        assert!(image_extension(b"<svg xmlns='http://www.w3.org/2000/svg'/>").is_err());
        let mut huge = png.to_vec();
        huge.resize(MAX_IMAGE_BYTES + 1, 0);
        assert!(image_extension(&huge).is_err());
    }

    #[test]
    fn thumbnails_keep_the_aspect_within_1024_px_as_png() {
        let wide = image::RgbImage::from_pixel(2400, 1200, image::Rgb([10, 0, 0]));
        let mut encoded = Cursor::new(Vec::new());
        wide.write_to(&mut encoded, image::ImageFormat::Jpeg)
            .unwrap();
        let png = thumbnail(encoded.get_ref()).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let image = image::load_from_memory(&png).unwrap();
        assert_eq!((image.width(), image.height()), (1024, 512));
        assert!(thumbnail(b"not an image").is_err());
    }
}
