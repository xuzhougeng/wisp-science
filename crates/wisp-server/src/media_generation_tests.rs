use super::*;
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, Uri},
    response::{IntoResponse, Response},
    routing::any,
    Json, Router,
};
use base64::Engine;
use wisp_dto::media_generation::{MediaConfiguration, MediaKind};

#[tokio::test]
async fn native_media_import_keeps_assigned_models_out_of_chat_and_preserves_source_and_native_settings(
) {
    use desktop::SecretStore;
    let temp = tempfile::tempdir().unwrap();
    let database = temp.path().join("webview/wisp.sqlite");
    let source = wisp_store::Store::open_application(&database)
        .await
        .unwrap();
    source.set_setting("model_profiles", &json!([
        {"id":"chat", "model":"chat", "provider":"openai", "api_url":"https://chat.example.invalid/v1"},
        {"id":"image", "label":"Illustrator", "model":"lab/custom-image", "provider":"openai_responses",
            "api_url":"https://images.example.invalid/", "endpoint_suffix":"/v1/", "proxy_url":"none",
            "image_generation_capable":true, "image_size":"1536x1024", "image_quality":"high",
            "user_agent":"Lab/2", "send_user_agent":false, "send_session_id":true, "session_header_name":"X-Lab-Session"},
        {"id":"video", "label":"Animator", "model":"grok-imagine-video-1.5", "provider":"openai",
            "api_url":"https://video.example.invalid/v1", "video_duration_secs":9,
            "video_aspect_ratio":"9:16", "video_resolution":"1080p", "proxy_url":null},
        {"id":"unassigned", "model":"another-image", "provider":"openai", "image_generation_capable":true},
        {"id":"known-image", "model":"gpt-image-2", "provider":"openai"},
        {"id":"native-gemini", "model":"custom", "provider":"google"},
        {"id":"future-sibling", "model":"gpt-image-2-future-chat"}
    ]).to_string()).await.unwrap();
    source
        .set_setting("image_generation_model_id", "image")
        .await
        .unwrap();
    source
        .set_setting("video_generation_model_id", "video")
        .await
        .unwrap();
    drop(source);
    settle_webview_database(&database).await;
    let before = std::fs::read(&database).unwrap();
    let secrets = Arc::new(desktop::MemorySecrets::default());
    secrets
        .set("model_key:image", "imported-image-secret")
        .unwrap();
    let mut cfg = config(temp.path());
    cfg.model = None;
    let server = Server::open_with(cfg, models(Arc::default(), false), secrets.clone())
        .await
        .unwrap();
    let preview = server.webview_data(&database).await.unwrap();
    assert_eq!(
        preview
            .models
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        ["chat", "future-sibling"]
    );
    let group = preview
        .groups
        .iter()
        .find(|g| g.group == "media_generation")
        .unwrap();
    assert_eq!(
        group.items,
        [
            "Illustrator",
            "another-image",
            "gpt-image-2",
            "custom",
            "Animator"
        ]
    );
    assert_eq!(
        group.without_secret,
        ["another-image", "gpt-image-2", "custom", "Animator"]
    );
    // Even a stale picker explicitly requesting a media id cannot put it in
    // the native chat list. Importing does not contact either provider.
    let result = server
        .import_webview(
            &database,
            &[],
            &["media_generation".into()],
            &["chat".into(), "image".into(), "video".into()],
        )
        .await
        .unwrap();
    assert_eq!(result.models, ["chat"]);
    assert_eq!(result.groups, [group.clone()]);
    let imported = server.media_settings().await.unwrap();
    assert_eq!(imported.profiles.len(), 5);
    assert_eq!(imported.image.label, "Illustrator");
    assert_eq!(imported.video.label, "Animator");
    assert!(imported
        .profiles
        .iter()
        .filter(|entry| entry.profile.id != imported.image.id)
        .all(|entry| !entry.profile.config.enabled));
    assert!(imported.image.config.enabled && imported.image.has_api_key);
    assert_eq!(
        imported.image.config.api_url,
        "https://images.example.invalid/v1"
    );
    assert_eq!(imported.image.config.model, "lab/custom-image");
    assert_eq!(imported.image.config.proxy, "none");
    assert_eq!(imported.image.config.image.provider, "openai");
    assert_eq!(imported.image.config.image.size, "1536x1024");
    assert_eq!(imported.image.config.image.quality, "high");
    assert_eq!(imported.image.config.image.user_agent, "Lab/2");
    assert!(!imported.image.config.image.send_user_agent);
    assert_eq!(imported.image.config.image.send_session_id, Some(true));
    assert_eq!(
        imported.image.config.image.session_header_name,
        "X-Lab-Session"
    );
    assert!(!imported.video.config.enabled || imported.video.has_api_key);
    assert!(!imported.video.has_api_key);
    assert_eq!(imported.video.config.video.duration_secs, 9);
    assert_eq!(imported.video.config.video.resolution, "1080p");
    assert_eq!(imported.video.config.video.aspect_ratio, "9:16");
    assert_eq!(server.media_tools("offline").await.len(), 1);
    let native_key = format!(
        "desktop.media.{}.profile.{}",
        server.key_id().await.unwrap(),
        imported.image.id
    );
    assert_eq!(
        secrets.get(&native_key).as_deref(),
        Some("imported-image-secret")
    );
    assert!(!server
        .0
        .store
        .get_setting(crate::media_generation::LIBRARY)
        .await
        .unwrap()
        .unwrap()
        .contains("imported-image-secret"));
    // Re-import must keep a disabled native choice and the existing secret.
    let mut disabled = imported.image.config.clone();
    disabled.enabled = false;
    disabled.model = "native-changed-image".into();
    server
        .save_media_model(MediaKind::Image, disabled.clone(), None)
        .await
        .unwrap();
    assert!(server
        .import_webview(&database, &[], &["media_generation".into()], &[])
        .await
        .unwrap()
        .groups
        .is_empty());
    assert_eq!(
        server.media_settings().await.unwrap().image.config,
        disabled
    );
    assert!(!server
        .webview_data(&database)
        .await
        .unwrap()
        .groups
        .iter()
        .any(|g| g.group == "media_generation"));
    assert_eq!(
        secrets.get("model_key:image").as_deref(),
        Some("imported-image-secret")
    );
    assert_eq!(std::fs::read(&database).unwrap(), before);
    server.shutdown().await;
}

#[tokio::test]
async fn native_media_import_requires_explicit_valid_assignments_and_rechecks_native_slots() {
    let temp = tempfile::tempdir().unwrap();
    let database = temp.path().join("webview/wisp.sqlite");
    let source = wisp_store::Store::open_application(&database)
        .await
        .unwrap();
    source.set_setting("model_profiles", &json!([
        {"id":"image", "label":"Gemini image", "provider":"google_gemini", "model":"custom-image", "api_url":"https://images.example.invalid/v1beta",
            "image_generation_capable":true, "use_for_image_generation":true, "image_resolution":"2k", "image_aspect_ratio":"4:5"},
        {"id":"video", "label":"Unsupported video", "provider":"openai", "model":"unknown-video", "api_url":"https://video.example.invalid/v1", "use_for_video_generation":true}
    ]).to_string()).await.unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    // Capability and stale UI role flags are never implicit assignments.
    let unassigned = server.webview_data(&database).await.unwrap();
    assert_eq!(unassigned.groups[0].items, ["Gemini image"]);
    assert_eq!(unassigned.groups[0].held[0].0, "Unsupported video");
    assert!(server.media_settings().await.unwrap().image.id.is_empty());
    source
        .set_setting("image_generation_model_id", "image")
        .await
        .unwrap();
    source
        .set_setting("video_generation_model_id", "video")
        .await
        .unwrap();
    let preview = server.webview_data(&database).await.unwrap();
    let group = &preview.groups[0];
    assert_eq!(group.items, ["Gemini image"]);
    assert_eq!(group.held.len(), 1);
    assert_eq!(group.held[0].0, "Unsupported video");
    // The shared validator understands native Gemini options after conversion.
    let result = server
        .import_webview(&database, &[], &["media_generation".into()], &[])
        .await
        .unwrap();
    assert_eq!(result.groups[0].items, ["Gemini image"]);
    assert_eq!(
        server
            .media_settings()
            .await
            .unwrap()
            .image
            .config
            .image
            .resolution,
        "2K"
    );
    assert!(!server.media_settings().await.unwrap().image.config.enabled);
    // An explicitly saved blank slot is also a user choice; an already-built
    // plan must not overwrite it when the editor wins the race.
    server
        .save_media_model(MediaKind::Video, MediaConfiguration::default(), None)
        .await
        .unwrap();
    let result = server
        .adopt_media_profile(crate::media_generation::MediaImport {
            kind: MediaKind::Video,
            source_id: "video".into(),
            label: "Old video".into(),
            assigned: true,
            config: MediaConfiguration {
                enabled: true,
                model: "grok-imagine-video".into(),
                api_url: "https://api.example.invalid/v1".into(),
                ..Default::default()
            },
            api_key: Some("stale-plan-secret".into()),
        })
        .await
        .unwrap();
    let added = result.unwrap();
    assert!(!added.config.enabled && added.has_api_key);
    assert_eq!(
        server.media_settings().await.unwrap().video.config,
        MediaConfiguration::default()
    );
    assert!(!server.media_settings().await.unwrap().video.has_api_key);
    server.shutdown().await;
}

#[tokio::test]
async fn native_media_import_library_preserves_edits_deletions_and_source_keys_across_restart() {
    use desktop::SecretStore;
    let temp = tempfile::tempdir().unwrap();
    let database = temp.path().join("webview/wisp.sqlite");
    let source = wisp_store::Store::open_application(&database)
        .await
        .unwrap();
    let mut entries = json!([
        {"id":"image", "label":"Illustration draft", "provider":"openai", "model":"lab/custom-image", "api_url":"https://images.example.invalid/v1",
            "image_generation_capable":true, "use_for_image_generation":true, "image_quality":"high", "image_size":"1536x1024"},
        {"id":"video", "label":"Video draft", "provider":"openai", "model":"gateway/grok-imagine-video-1.5", "api_url":"https://video.example.invalid/v1",
            "use_for_video_generation":true, "video_duration_secs":7, "video_resolution":"1080p"},
        {"id":"chat", "provider":"openai", "model":"gpt-image-2-future-chat", "api_url":"https://chat.example.invalid/v1"}
    ]);
    source
        .set_setting("model_profiles", &entries.to_string())
        .await
        .unwrap();
    let secrets = Arc::new(desktop::MemorySecrets::default());
    secrets
        .set("model_key:image", "source-image-secret")
        .unwrap();
    secrets
        .set("model_key:video", "source-video-secret")
        .unwrap();
    let mut cfg = config(temp.path());
    cfg.model = None;
    let server = Server::open_with(cfg.clone(), models(Arc::default(), false), secrets.clone())
        .await
        .unwrap();
    let preview = server.webview_data(&database).await.unwrap();
    assert_eq!(
        preview
            .models
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        ["chat"]
    );
    assert_eq!(
        preview.groups[0].items,
        ["Illustration draft", "Video draft"]
    );
    let outcome = server
        .import_webview(
            &database,
            &[],
            &["media_generation".into()],
            &["image".into(), "video".into()],
        )
        .await
        .unwrap();
    assert!(outcome.models.is_empty());
    let imported = server.media_settings().await.unwrap();
    assert_eq!(imported.profiles.len(), 2);
    // Stale role flags do not constitute an assignment, even with saved keys.
    assert!(imported.image.id.is_empty() && imported.video.id.is_empty());
    assert!(imported
        .profiles
        .iter()
        .all(|p| p.profile.has_api_key && !p.profile.config.enabled));
    assert!(server.media_tools("offline").await.is_empty());
    let image = &imported
        .profiles
        .iter()
        .find(|p| p.kind == MediaKind::Image)
        .unwrap()
        .profile;
    let video = &imported
        .profiles
        .iter()
        .find(|p| p.kind == MediaKind::Video)
        .unwrap()
        .profile;
    assert_eq!(image.config.image.size, "1536x1024");
    assert_eq!(video.config.video.duration_secs, 7);
    server
        .select_media_profile(MediaKind::Image, Some(image.id.clone()))
        .await
        .unwrap();
    let mut changed = image.config.clone();
    changed.enabled = true;
    changed.model = "native-edited-image".into();
    server
        .save_media_profile(
            MediaKind::Image,
            Some(image.id.clone()),
            "My renamed image".into(),
            changed.clone(),
            Some("native-replacement-secret".into()),
        )
        .await
        .unwrap();
    server
        .delete_media_profile(MediaKind::Video, &video.id)
        .await
        .unwrap();
    server.shutdown().await;
    drop(server);

    // The old app has changed these same source IDs, selected the deleted
    // video and added a new image. Only the new source identity may come.
    entries[0]["label"] = json!("Old app renamed this too");
    entries.as_array_mut().unwrap().push(json!({"id":"new", "label":"New old-app image", "provider":"openai", "model":"gpt-image-2", "api_url":"https://images.example.invalid/v1"}));
    source
        .set_setting("model_profiles", &entries.to_string())
        .await
        .unwrap();
    source
        .set_setting("image_generation_model_id", "image")
        .await
        .unwrap();
    source
        .set_setting("video_generation_model_id", "video")
        .await
        .unwrap();
    secrets
        .set("model_key:image", "changed-source-secret")
        .unwrap();
    drop(source);
    settle_webview_database(&database).await;
    let before = std::fs::read(&database).unwrap();
    let server = Server::open_with(cfg, models(Arc::default(), false), secrets.clone())
        .await
        .unwrap();
    let preview = server.webview_data(&database).await.unwrap();
    assert_eq!(preview.groups[0].items, ["New old-app image"]);
    assert_eq!(preview.groups[0].without_secret, ["New old-app image"]);
    server
        .import_webview(&database, &[], &["media_generation".into()], &[])
        .await
        .unwrap();
    let after = server.media_settings().await.unwrap();
    assert_eq!(after.profiles.len(), 2);
    assert_eq!(after.image.id, image.id);
    assert_eq!(after.image.label, "My renamed image");
    assert_eq!(after.image.config, changed);
    assert!(after.video.id.is_empty());
    assert!(after.profiles.iter().all(|p| p.kind == MediaKind::Image));
    assert!(server
        .webview_data(&database)
        .await
        .unwrap()
        .groups
        .is_empty());
    let host = server.key_id().await.unwrap();
    assert_eq!(
        secrets
            .get(&format!("desktop.media.{host}.profile.{}", image.id))
            .as_deref(),
        Some("native-replacement-secret")
    );
    assert!(secrets
        .get(&format!("desktop.media.{host}.profile.{}", video.id))
        .unwrap_or_default()
        .is_empty());
    assert_eq!(
        secrets.get("model_key:image").as_deref(),
        Some("changed-source-secret")
    );
    assert_eq!(
        secrets.get("model_key:video").as_deref(),
        Some("source-video-secret")
    );
    let raw = server
        .0
        .store
        .get_setting(crate::media_generation::LIBRARY)
        .await
        .unwrap()
        .unwrap();
    for secret in [
        "source-image-secret",
        "source-video-secret",
        "native-replacement-secret",
        "changed-source-secret",
    ] {
        assert!(!raw.contains(secret));
    }
    assert_eq!(std::fs::read(&database).unwrap(), before);
    server.shutdown().await;
}

#[tokio::test]
async fn native_media_import_reports_unreadable_and_unsupported_profiles_without_hiding_valid_ones()
{
    let temp = tempfile::tempdir().unwrap();
    let database = temp.path().join("webview/wisp.sqlite");
    let source = wisp_store::Store::open_application(&database)
        .await
        .unwrap();
    source.set_setting("model_profiles", &json!([
        {"id":"valid", "label":"Good image", "provider":"openai", "model":"gpt-image-2"},
        {"id":"duplicate", "label":"Duplicate", "provider":"openai", "model":"gpt-image-2"},
        {"id":"duplicate", "label":"Other duplicate", "provider":"openai", "model":"gpt-image-2"},
        {"id":42, "label":"Unreadable", "provider":"openai", "model":"gpt-image-2"},
        {"id":"protocol", "label":"Other protocol", "provider":"anthropic", "model":"custom-image", "image_generation_capable":true},
        {"id":"unknown-video", "label":"Other video", "provider":"openai", "model":"custom-video", "use_for_video_generation":true}
    ]).to_string()).await.unwrap();
    source
        .set_setting("image_generation_model_id", "missing")
        .await
        .unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let preview = server.webview_data(&database).await.unwrap();
    let group = &preview.groups[0];
    assert_eq!(group.items, ["Good image"]);
    assert_eq!(
        group
            .held
            .iter()
            .map(|(label, _)| label.as_str())
            .collect::<Vec<_>>(),
        [
            "missing",
            "Duplicate",
            "Unreadable",
            "Other protocol",
            "Other video"
        ]
    );
    let outcome = server
        .import_webview(&database, &[], &["media_generation".into()], &[])
        .await
        .unwrap();
    assert_eq!(outcome.groups[0], *group);
    let settings = server.media_settings().await.unwrap();
    assert_eq!(settings.profiles.len(), 1);
    assert!(settings.image.id.is_empty());
    assert!(server.media_tools("offline").await.is_empty());
    source
        .set_setting("model_profiles", "{broken JSON")
        .await
        .unwrap();
    let unreadable = server.webview_data(&database).await.unwrap();
    assert!(unreadable.groups[0].items.is_empty());
    assert_eq!(
        unreadable.groups[0].held,
        [(String::new(), desktop::WebViewHold::Unreadable)]
    );
    assert_eq!(server.media_settings().await.unwrap(), settings);
    server.shutdown().await;
}

struct Peer {
    root: String,
    png: String,
    calls: std::sync::Mutex<Vec<(String, HeaderMap, serde_json::Value)>>,
    pending: std::sync::atomic::AtomicBool,
    fail_image: std::sync::atomic::AtomicBool,
}
async fn respond(
    State(peer): State<Arc<Peer>>,
    uri: Uri,
    headers: HeaderMap,
    bytes: Bytes,
) -> Response {
    let body = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    peer.calls
        .lock()
        .unwrap()
        .push((uri.path().into(), headers, body));
    match uri.path() {
        "/v1/images/generations" if peer.fail_image.load(Ordering::Relaxed) =>
            (axum::http::StatusCode::BAD_REQUEST, Json(json!({"error":{"message":"Rejected image-secret"}}))).into_response(),
        "/v1/images/generations" => Json(json!({"data":[{"b64_json":peer.png}]})).into_response(),
        "/v1/videos/generations" => Json(json!({"request_id":"offline-job"})).into_response(),
        "/v1/videos/offline-job" if peer.pending.load(Ordering::Relaxed) => Json(json!({"status":"pending"})).into_response(),
        "/v1/videos/offline-job" => Json(json!({"status":"done","video":{"url":format!("{}/clip.mp4", peer.root)}})).into_response(),
        "/clip.mp4" => ([ ("content-type", "video/mp4") ], b"\0\0\0\x18ftypisom\0\0\0\0isomiso2".to_vec()).into_response(),
        path if path.starts_with("/v1/models/") => Json(json!({"id":if path.contains("grok") { "grok-imagine-video-1.5" } else { "gateway/custom-science-image" }})).into_response(),
        _ => axum::http::StatusCode::NOT_FOUND.into_response(),
    }
}

struct MediaModel;
#[async_trait]
impl Provider for MediaModel {
    fn name(&self) -> &str {
        "offline"
    }
    fn model(&self) -> &str {
        "offline"
    }
    async fn complete(&self, _: &[Message], _: &[ToolSchema]) -> wisp_llm::Result<Completion> {
        Ok(Completion::default())
    }
    async fn stream(
        &self,
        messages: &[Message],
        schemas: &[ToolSchema],
        _: &mut dyn StreamSink,
    ) -> wisp_llm::Result<Completion> {
        if messages.iter().any(|m| m.role == wisp_llm::Role::Tool) {
            return Ok(Completion {
                content: "Generated the requested artifact.".into(),
                finish_reason: Some("stop".into()),
                ..Default::default()
            });
        }
        let video = messages
            .iter()
            .any(|m| m.role == wisp_llm::Role::User && m.content.as_text().contains("video"));
        let cancelled = messages
            .iter()
            .any(|m| m.role == wisp_llm::Role::User && m.content.as_text().contains("cancel"));
        let name = if video {
            "generate_video"
        } else {
            "generate_image"
        };
        assert!(schemas.iter().any(|schema| schema.function.name == name));
        let path = if cancelled {
            "media/cancelled.mp4"
        } else if video {
            "media/clip.mp4"
        } else {
            "figures/plot.png"
        };
        Ok(Completion {
            finish_reason: Some("tool_calls".into()),
            tool_calls: vec![ToolCall {
                id: "media-call".into(),
                kind: "function".into(),
                function: wisp_llm::FunctionCall {
                    name: name.into(),
                    arguments: json!({"prompt":"scientific diagram","path":path}).to_string(),
                },
            }],
            ..Default::default()
        })
    }
}

#[tokio::test]
async fn native_media_models_generate_artifacts_keep_keys_private_and_stop_pending_jobs() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 2)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let peer = Arc::new(Peer {
        root: root.clone(),
        png: base64::engine::general_purpose::STANDARD.encode(png.into_inner()),
        calls: Default::default(),
        pending: false.into(),
        fail_image: false.into(),
    });
    let router = Router::new()
        .fallback(any(respond))
        .with_state(peer.clone());
    let serving = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let temp = tempfile::tempdir().unwrap();
    let secrets = Arc::new(desktop::MemorySecrets::default());
    let server = Server::open_with(
        config(temp.path()),
        Arc::new(|_| Box::new(MediaModel)),
        secrets.clone(),
    )
    .await
    .unwrap();
    assert!(server.media_tools("frame").await.is_empty());
    let config_for = |model: &str| MediaConfiguration {
        enabled: true,
        api_url: format!("{root}/v1"),
        model: model.into(),
        proxy: "none".into(),
        ..Default::default()
    };
    let mut image = config_for("gateway/custom-science-image");
    image.image.quality = "high".into();
    image.image.user_agent = "offline-science".into();
    image.image.send_session_id = Some(true);
    image.image.session_header_name = "x-science-session".into();
    assert!(server
        .save_media_model(MediaKind::Image, image.clone(), None)
        .await
        .is_err());
    let profile = server
        .save_media_model(MediaKind::Image, image.clone(), Some("image-secret".into()))
        .await
        .unwrap();
    assert!(profile.has_api_key && profile.problem.is_none());
    let mut video = config_for("grok-imagine-video-1.5");
    video.video.duration_secs = 3;
    video.video.resolution = "1080p".into();
    server
        .save_media_model(MediaKind::Video, video.clone(), Some("video-secret".into()))
        .await
        .unwrap();
    assert!(
        peer.calls.lock().unwrap().is_empty(),
        "saving must not contact a provider"
    );
    server
        .test_media_model(MediaKind::Image, image.clone(), None)
        .await
        .unwrap();
    server
        .test_media_model(MediaKind::Video, video.clone(), None)
        .await
        .unwrap();
    assert!(
        peer.calls
            .lock()
            .unwrap()
            .iter()
            .all(|call| call.0.starts_with("/v1/models/")),
        "Test must never create media"
    );
    for (kind, config, message, path, mime) in [
        (
            MediaKind::Image,
            image.clone(),
            "Create an image",
            "figures/plot.png",
            "image/png",
        ),
        (
            MediaKind::Video,
            video.clone(),
            "Create a video",
            "media/clip.mp4",
            "video/mp4",
        ),
    ] {
        let frame = create(&server).await;
        server
            .set_session_permission(PROJECT, &frame, true)
            .await
            .unwrap();
        server
            .set_conversation_options(
                PROJECT,
                &frame,
                desktop::ConversationOptions {
                    full_access: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        send(&server, &frame, message).await.unwrap();
        let done = wait_for(&server, &frame, |s| !s.running).await;
        assert!(done.error.is_none(), "{:?}", done.error);
        let artifacts = server
            .artifacts(PROJECT, Some(&frame), "", 10)
            .await
            .unwrap();
        assert_eq!(artifacts.len(), 1, "{:?}", done.items);
        assert_eq!(artifacts[0].path.as_deref(), Some(path));
        let versions = server
            .artifact_versions(PROJECT, &artifacts[0].id)
            .await
            .unwrap();
        assert!(!versions.is_empty());
        assert_eq!(versions[0].kind, mime);
        assert_eq!(
            server.reply_artifacts(PROJECT, &frame).await.unwrap()[0].call_id,
            "media-call"
        );
        let calls = peer.calls.lock().unwrap();
        let request = calls
            .iter()
            .find(|call| {
                call.0
                    == if kind == MediaKind::Image {
                        "/v1/images/generations"
                    } else {
                        "/v1/videos/generations"
                    }
            })
            .unwrap();
        assert_eq!(request.2["model"], config.model);
        if kind == MediaKind::Image {
            assert_eq!(request.1["x-science-session"], frame);
            assert_eq!(request.1["user-agent"], "offline-science");
        } else {
            assert_eq!(request.2["duration"], 3);
            assert_eq!(request.2["resolution"], "1080p");
        }
    }
    // Provider errors can echo the API key; it must not enter the transcript.
    peer.fail_image.store(true, Ordering::Relaxed);
    let failed_frame = create(&server).await;
    server
        .set_session_permission(PROJECT, &failed_frame, true)
        .await
        .unwrap();
    server
        .set_conversation_options(
            PROJECT,
            &failed_frame,
            desktop::ConversationOptions {
                full_access: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    send(&server, &failed_frame, "Create an image")
        .await
        .unwrap();
    let failed = wait_for(&server, &failed_frame, |s| !s.running).await;
    assert!(!serde_json::to_string(&failed)
        .unwrap()
        .contains("image-secret"));
    assert!(serde_json::to_string(&failed)
        .unwrap()
        .contains("[redacted]"));
    assert!(server
        .artifacts(PROJECT, Some(&failed_frame), "", 10)
        .await
        .unwrap()
        .is_empty());
    // Stop interrupts polling and leaves no half-generated local artifact.
    peer.pending.store(true, Ordering::Relaxed);
    let before = peer.calls.lock().unwrap().len();
    let frame = create(&server).await;
    server
        .set_session_permission(PROJECT, &frame, true)
        .await
        .unwrap();
    server
        .set_conversation_options(
            PROJECT,
            &frame,
            desktop::ConversationOptions {
                full_access: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    send(&server, &frame, "Create a video then cancel")
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !peer.calls.lock().unwrap()[before..]
            .iter()
            .any(|call| call.0 == "/v1/videos/offline-job")
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    call(
        &server,
        "native_conversation_stop",
        PROJECT,
        json!({"session_id":frame}),
    )
    .await
    .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        wait_for(&server, &frame, |s| !s.running),
    )
    .await
    .unwrap();
    assert!(!server
        .0
        .config
        .workspace
        .join("media/cancelled.mp4")
        .exists());
    assert!(server
        .artifacts(PROJECT, Some(&frame), "", 10)
        .await
        .unwrap()
        .is_empty());
    // Keys never enter settings; removing one disables that generation tool.
    let raw = server
        .0
        .store
        .get_setting(crate::media_generation::LIBRARY)
        .await
        .unwrap()
        .unwrap();
    assert!(!raw.contains("image-secret") && !raw.contains("video-secret"));
    image.enabled = false;
    server
        .save_media_model(MediaKind::Image, image, Some(String::new()))
        .await
        .unwrap();
    assert!(!server.media_settings().await.unwrap().image.has_api_key);
    assert_eq!(
        server
            .media_tools("frame")
            .await
            .iter()
            .map(|tool| tool.name().to_owned())
            .collect::<Vec<_>>(),
        ["generate_video"]
    );
    assert!(server
        .model_settings()
        .await
        .unwrap()
        .profiles
        .iter()
        .all(|p| !p.fields.model.contains("science-image")));
    server.shutdown().await;
    serving.abort();
}

#[tokio::test]
async fn native_media_library_selects_only_explicit_profiles_and_keeps_keys_separate() {
    use desktop::SecretStore;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 2)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let peer = Arc::new(Peer {
        root: root.clone(),
        png: base64::engine::general_purpose::STANDARD.encode(png.into_inner()),
        calls: Default::default(),
        pending: false.into(),
        fail_image: false.into(),
    });
    let router = Router::new()
        .fallback(any(respond))
        .with_state(peer.clone());
    let serving = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let temp = tempfile::tempdir().unwrap();
    let secrets = Arc::new(desktop::MemorySecrets::default());
    let server = Server::open_with(
        config(temp.path()),
        Arc::new(|_| Box::new(MediaModel)),
        secrets.clone(),
    )
    .await
    .unwrap();
    let mut config = MediaConfiguration {
        api_url: format!("{root}/v1"),
        model: "gateway/custom-science-image".into(),
        proxy: "none".into(),
        ..Default::default()
    };
    config.image.size = "1024x1024".into();
    let first = server
        .save_media_profile(
            MediaKind::Image,
            None,
            "First".into(),
            config.clone(),
            Some("first-private-key".into()),
        )
        .await
        .unwrap();
    config.image.size = "1536x1024".into();
    let second = server
        .save_media_profile(
            MediaKind::Image,
            None,
            "Second".into(),
            config.clone(),
            Some("second-private-key".into()),
        )
        .await
        .unwrap();
    let no_key = server
        .save_media_profile(
            MediaKind::Image,
            None,
            "No key".into(),
            config.clone(),
            None,
        )
        .await
        .unwrap();
    assert_ne!(first.id, second.id);
    let settings = server.media_settings().await.unwrap();
    assert_eq!(settings.profiles.len(), 3);
    assert!(settings.image.id.is_empty());
    assert!(server.media_tools("frame").await.is_empty());
    assert!(peer.calls.lock().unwrap().is_empty());

    server
        .select_media_profile(MediaKind::Image, Some(first.id.clone()))
        .await
        .unwrap();
    // A new draft cannot borrow the selected profile's key. Saved inactive
    // profiles test their own key, without changing which one is selected.
    assert!(server
        .test_media_profile(MediaKind::Image, None, config.clone(), None)
        .await
        .is_err());
    assert!(peer.calls.lock().unwrap().is_empty());
    for profile in [&first, &second] {
        server
            .test_media_profile(
                MediaKind::Image,
                Some(profile.id.clone()),
                profile.config.clone(),
                None,
            )
            .await
            .unwrap();
    }
    {
        let calls = peer.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|call| call.0.starts_with("/v1/models/")));
        assert_eq!(calls[0].1["authorization"], "Bearer first-private-key");
        assert_eq!(calls[1].1["authorization"], "Bearer second-private-key");
    }
    assert_eq!(server.media_settings().await.unwrap().image.id, first.id);
    for (kind, id) in [
        (MediaKind::Image, no_key.id.clone()),
        (MediaKind::Video, first.id.clone()),
        (MediaKind::Image, "gone".into()),
    ] {
        assert!(server.select_media_profile(kind, Some(id)).await.is_err());
    }
    assert_eq!(server.media_settings().await.unwrap().image.id, first.id);
    server
        .select_media_profile(MediaKind::Image, Some(second.id.clone()))
        .await
        .unwrap();
    let frame = create(&server).await;
    server
        .set_session_permission(PROJECT, &frame, true)
        .await
        .unwrap();
    server
        .set_conversation_options(
            PROJECT,
            &frame,
            desktop::ConversationOptions {
                full_access: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    send(&server, &frame, "Create an image").await.unwrap();
    let done = wait_for(&server, &frame, |s| !s.running).await;
    assert!(done.error.is_none(), "{:?}", done.error);
    assert_eq!(
        server
            .artifacts(PROJECT, Some(&frame), "", 10)
            .await
            .unwrap()
            .len(),
        1
    );
    {
        let calls = peer.calls.lock().unwrap();
        let generated = calls
            .iter()
            .find(|call| call.0 == "/v1/images/generations")
            .unwrap();
        assert_eq!(generated.1["authorization"], "Bearer second-private-key");
        assert_eq!(generated.2["size"], "1536x1024");
    }
    let key_address = |id: &str, host: &str| format!("desktop.media.{host}.profile.{id}");
    let host = server.key_id().await.unwrap();
    let raw = server
        .0
        .store
        .get_setting(crate::media_generation::LIBRARY)
        .await
        .unwrap()
        .unwrap();
    let public = serde_json::to_string(&server.media_settings().await.unwrap()).unwrap();
    for value in [&raw, &public] {
        assert!(!value.contains("first-private-key") && !value.contains("second-private-key"));
    }
    let unselected = server
        .select_media_profile(MediaKind::Image, None)
        .await
        .unwrap();
    assert!(unselected.image.id.is_empty());
    assert_eq!(unselected.profiles.len(), 3);
    assert!(server.media_tools("frame").await.is_empty());
    assert_eq!(
        secrets.get(&key_address(&second.id, &host)).as_deref(),
        Some("second-private-key")
    );
    server
        .select_media_profile(MediaKind::Image, Some(second.id.clone()))
        .await
        .unwrap();
    let after = server
        .delete_media_profile(MediaKind::Image, &first.id)
        .await
        .unwrap();
    assert_eq!(after.image.id, second.id);
    assert!(secrets
        .get(&key_address(&first.id, &host))
        .unwrap_or_default()
        .is_empty());
    assert!(server
        .delete_media_profile(MediaKind::Video, &second.id)
        .await
        .is_err());
    let mut disabled = second.config.clone();
    disabled.enabled = false;
    let forgotten = server
        .save_media_profile(
            MediaKind::Image,
            Some(second.id.clone()),
            "Renamed".into(),
            disabled,
            Some(String::new()),
        )
        .await
        .unwrap();
    assert!(!forgotten.has_api_key);
    assert!(server.media_tools("frame").await.is_empty());
    let after = server
        .delete_media_profile(MediaKind::Image, &second.id)
        .await
        .unwrap();
    assert!(after.image.id.is_empty());
    assert_eq!(after.profiles.len(), 1);
    assert_eq!(after.profiles[0].profile.id, no_key.id);
    assert!(server.media_tools("frame").await.is_empty());
    server.shutdown().await;
    serving.abort();
}

#[tokio::test]
async fn native_media_library_migrates_once_and_never_revives_removed_legacy_profiles() {
    use desktop::SecretStore;
    let temp = tempfile::tempdir().unwrap();
    let cfg = config(temp.path());
    let secrets = Arc::new(desktop::MemorySecrets::default());
    let server = Server::open_with(cfg.clone(), models(Arc::default(), false), secrets.clone())
        .await
        .unwrap();
    let config = MediaConfiguration {
        model: "custom-image".into(),
        api_url: "https://images.example.invalid/v1".into(),
        enabled: false,
        ..Default::default()
    };
    let old_slot = crate::media_generation::setting(MediaKind::Image);
    server
        .0
        .store
        .set_setting(&old_slot, &serde_json::to_string(&config).unwrap())
        .await
        .unwrap();
    let old_key = format!("desktop.media.{}.image", server.key_id().await.unwrap());
    secrets.set(&old_key, "legacy-private-key").unwrap();
    let migrated = server.media_settings().await.unwrap();
    assert_eq!(migrated.profiles.len(), 1);
    assert_eq!(migrated.image.id, "legacy-image");
    assert_eq!(migrated.image.config, config);
    assert!(migrated.image.has_api_key);
    assert!(server.media_tools("frame").await.is_empty());
    assert_eq!(secrets.get(&old_key).as_deref(), Some("legacy-private-key"));
    // Once migrated, stale single-slot metadata is ignored, even if corrupted.
    server
        .0
        .store
        .set_setting(&old_slot, "invalid old JSON")
        .await
        .unwrap();
    assert_eq!(server.media_settings().await.unwrap(), migrated);
    let changed = server
        .save_media_profile(
            MediaKind::Image,
            Some("legacy-image".into()),
            "Renamed legacy".into(),
            config.clone(),
            Some("replacement-private-key".into()),
        )
        .await
        .unwrap();
    assert_eq!(changed.id, "legacy-image");
    assert_eq!(
        secrets.get(&old_key).as_deref(),
        Some("replacement-private-key")
    );
    server.shutdown().await;
    drop(server);

    let server = Server::open_with(cfg.clone(), models(Arc::default(), false), secrets.clone())
        .await
        .unwrap();
    assert_eq!(
        server.media_settings().await.unwrap().image.label,
        "Renamed legacy"
    );
    let deleted = server
        .delete_media_profile(MediaKind::Image, "legacy-image")
        .await
        .unwrap();
    assert!(deleted.profiles.is_empty() && deleted.image.id.is_empty());
    assert!(secrets.get(&old_key).unwrap_or_default().is_empty());
    server.shutdown().await;
    drop(server);

    let server = Server::open_with(cfg, models(Arc::default(), false), secrets)
        .await
        .unwrap();
    let settings = server.media_settings().await.unwrap();
    assert!(settings.profiles.is_empty() && settings.image.id.is_empty());
    server.shutdown().await;
}

#[test]
fn native_media_validation_keeps_custom_image_ids_and_rejects_invalid_video_options() {
    let mut grok = MediaConfiguration {
        enabled: true,
        model: "grok-imagine-image-2.0".into(),
        ..Default::default()
    };
    grok.image.aspect_ratio = "19.5:9".into();
    grok.image.resolution = "1k".into();
    grok.image.quality = "medium".into();
    assert!(crate::media_generation::checked(MediaKind::Image, grok).is_ok());
    let mut gemini = MediaConfiguration {
        enabled: true,
        model: "custom-image".into(),
        ..Default::default()
    };
    gemini.image.provider = "gemini".into();
    gemini.image.resolution = "2k".into();
    assert_eq!(
        crate::media_generation::checked(MediaKind::Image, gemini)
            .unwrap()
            .image
            .resolution,
        "2K"
    );
    let config = MediaConfiguration {
        enabled: true,
        model: "proxy/custom-new-image".into(),
        ..Default::default()
    };
    assert_eq!(
        crate::media_generation::checked(MediaKind::Image, config.clone())
            .unwrap()
            .model,
        config.model
    );
    assert!(crate::media_generation::checked(MediaKind::Video, config).is_err());
    let mut config = MediaConfiguration {
        enabled: true,
        model: "grok-imagine-video".into(),
        ..Default::default()
    };
    config.video.duration_secs = 0;
    assert!(crate::media_generation::checked(MediaKind::Video, config.clone()).is_err());
    config.video.duration_secs = 5;
    config.api_url = "https://user:secret@example.invalid".into();
    assert!(crate::media_generation::checked(MediaKind::Video, config).is_err());
}
