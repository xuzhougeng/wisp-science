use super::*;

pub(crate) fn normalize_settings_mut(cfg: &mut Settings) {
    cfg.provider = provider_value(&cfg.provider).into();
    cfg.api_url = cfg.api_url.trim().into();
    cfg.model = cfg.model.trim().into();
    cfg.sync_backend = if cfg.sync_backend == "folder" {
        "folder".into()
    } else {
        "relay".into()
    };
    cfg.sync_relay_url = cfg.sync_relay_url.trim().into();
    cfg.sync_folder = cfg.sync_folder.trim().into();
    cfg.auto_continue_limit = cfg.auto_continue_limit.max(1);
}

pub(crate) fn normalized_settings(mut cfg: Settings) -> Settings {
    normalize_settings_mut(&mut cfg);
    cfg
}

pub(crate) fn project_sync_backend_configured(cfg: &Settings) -> bool {
    match cfg.sync_backend.as_str() {
        "folder" => !cfg.sync_folder.trim().is_empty(),
        "relay" => {
            !cfg.sync_relay_url.trim().is_empty()
                && (cfg.has_sync_relay_token || !cfg.sync_relay_token.trim().is_empty())
        }
        _ => false,
    }
}

#[cfg(test)]
mod project_sync_backend_tests {
    use super::{project_sync_backend_configured, Settings};

    #[test]
    fn requires_a_complete_configuration_for_the_selected_backend() {
        let mut settings = Settings::default();
        assert!(!project_sync_backend_configured(&settings));

        settings.sync_relay_url = "https://relay.example.test".into();
        assert!(!project_sync_backend_configured(&settings));

        settings.has_sync_relay_token = true;
        assert!(project_sync_backend_configured(&settings));

        settings.sync_backend = "folder".into();
        assert!(!project_sync_backend_configured(&settings));

        settings.sync_folder = "C:\\Wisp Sync".into();
        assert!(project_sync_backend_configured(&settings));
    }
}

#[cfg(test)]
mod provider_form_tests {
    use super::{
        apply_base_url_suggestions, endpoint_has_stored_key, endpoint_proxy, model_form_proxy,
        new_model_form, profile_to_form, provider_entries_are_pristine, suggested_base_url_models,
        ModelProfile, DEEPSEEK_FLASH_MODEL, DEEPSEEK_PRO_MODEL,
    };

    fn profile(url: &str, has_key: bool) -> ModelProfile {
        ModelProfile {
            id: "m1".into(),
            label: "m".into(),
            provider: "openai".into(),
            api_url: url.into(),
            endpoint_suffix: String::new(),
            model: "x".into(),
            has_api_key: has_key,
            active: false,
            max_tokens: 0,
            context_window: 128_000,
            reasoning_effort: String::new(),
            endpoint_efforts: Vec::new(),
            service_tier: String::new(),
            user_agent: String::new(),
            send_user_agent: true,
            send_session_id: None,
            session_header_name: String::new(),
            supports_vision: false,
            use_for_vision: false,
            use_for_expert: false,
            use_for_image_generation: false,
            image_generation_capable: false,
            image_size: String::new(),
            image_quality: String::new(),
            image_aspect_ratio: String::new(),
            image_resolution: String::new(),
            use_for_video_generation: false,
            video_duration_secs: None,
            video_aspect_ratio: None,
            video_resolution: None,
            proxy_url: String::new(),
        }
    }

    #[test]
    fn deepseek_add_form_starts_with_flash_and_pro() {
        let form = new_model_form();
        let models: Vec<_> = form
            .entries
            .iter()
            .map(|entry| entry.model.as_str())
            .collect();
        assert_eq!(models, [DEEPSEEK_FLASH_MODEL, DEEPSEEK_PRO_MODEL]);
    }

    #[test]
    fn xai_base_url_suggests_chat_and_imagine_image() {
        let models: Vec<_> = suggested_base_url_models("https://api.x.ai/v1")
            .into_iter()
            .map(|entry| (entry.provider, entry.model, entry.use_for_image_generation))
            .collect();
        assert_eq!(
            models,
            vec![
                ("openai".into(), "grok-4.6".into(), false),
                ("openai".into(), "grok-imagine-image-2.0".into(), true),
            ]
        );
    }

    #[test]
    fn openai_base_url_suggests_responses_chat_and_image_models() {
        let models: Vec<_> = suggested_base_url_models("https://api.openai.com/v1")
            .into_iter()
            .map(|entry| (entry.provider, entry.model, entry.use_for_image_generation))
            .collect();
        assert_eq!(
            models,
            vec![
                ("openai_responses".into(), "gpt-5.5".into(), false),
                ("openai_responses".into(), "gpt-image-2".into(), true),
            ]
        );
    }

    #[test]
    fn google_gemini_base_url_suggests_chat_and_native_image_model() {
        let root_models: Vec<_> =
            suggested_base_url_models("https://generativelanguage.googleapis.com")
                .into_iter()
                .map(|entry| {
                    (
                        entry.provider,
                        entry.model,
                        entry.endpoint_suffix,
                        entry.use_for_image_generation,
                    )
                })
                .collect();
        assert_eq!(
            root_models,
            vec![
                (
                    "openai".into(),
                    "gemini-2.5-flash".into(),
                    "/v1beta/openai".into(),
                    false
                ),
                (
                    "gemini".into(),
                    "gemini-2.5-flash-image".into(),
                    "".into(),
                    true
                ),
            ]
        );
        let openai_models: Vec<_> =
            suggested_base_url_models("https://generativelanguage.googleapis.com/v1beta/openai")
                .into_iter()
                .map(|entry| {
                    (
                        entry.provider,
                        entry.model,
                        entry.endpoint_suffix,
                        entry.use_for_image_generation,
                    )
                })
                .collect();
        assert_eq!(
            openai_models,
            vec![
                ("openai".into(), "gemini-2.5-flash".into(), "".into(), false),
                (
                    "openai".into(),
                    "gemini-2.5-flash-image".into(),
                    "".into(),
                    true
                ),
            ]
        );
    }

    #[test]
    fn opencode_endpoints_leave_model_selection_to_the_user() {
        for base in [
            "https://opencode.ai/zen/go",
            "https://opencode.ai/zen/go/v1/",
            "https://opencode.ai/zen/v1",
            "https://opencode.ai.evil.test/zen/go/v1",
        ] {
            let mut form = new_model_form();
            apply_base_url_suggestions(&mut form, base);
            assert_eq!(form.api_url, base);
            assert_eq!(form.entries.len(), 1);
            assert!(form.entries[0].model.is_empty());
            assert!(provider_entries_are_pristine(&form));
        }
    }

    #[test]
    fn changing_url_refreshes_only_pristine_suggestions() {
        let mut form = new_model_form();
        assert!(provider_entries_are_pristine(&form));
        form.entries[0].use_for_expert = true;
        assert!(!provider_entries_are_pristine(&form));
        form.entries[0].use_for_expert = false;
        apply_base_url_suggestions(&mut form, "https://api.kimi.com/coding/v1");
        assert_eq!(form.entries[0].model, "kimi-coding");
        form.entries[0].model = "k3-256k".into();
        let before = form.entries.clone();
        // User edited a row — a later URL tweak must not wipe it.
        let mut edited = form.clone();
        edited.api_url = "https://api.kimi.com/coding/v1/".into();
        assert!(!provider_entries_are_pristine(&edited));
        assert_eq!(edited.entries[0].model, before[0].model);
    }

    #[test]
    fn editing_a_profile_preserves_expert_opt_in() {
        let mut model = profile("https://example.test", true);
        model.use_for_expert = true;
        assert!(profile_to_form(&model).use_for_expert);
    }

    #[test]
    fn stored_key_matches_the_same_endpoint_only() {
        let models = vec![profile("https://api.deepseek.com", true)];
        assert!(endpoint_has_stored_key(
            &models,
            "https://api.deepseek.com/v1"
        ));
        assert!(!endpoint_has_stored_key(
            &models,
            "https://api.openai.com/v1"
        ));
        let mut grok = profile("https://api.x.ai/v1", true);
        grok.provider = "xai_oauth".into();
        assert!(!endpoint_has_stored_key(&[grok], "https://api.x.ai"));
        let mut chatgpt = profile("https://api.openai.com/v1", true);
        chatgpt.provider = "openai_chatgpt".into();
        assert!(!endpoint_has_stored_key(
            &[chatgpt],
            "https://api.openai.com/v1"
        ));
    }

    #[test]
    fn model_forms_show_the_endpoint_route_until_edited() {
        let mut gateway = profile("https://gateway.test/v1", true);
        gateway.proxy_url = "none".into();
        let mut subscription = profile("https://api.x.ai/v1", true);
        subscription.id = "grok".into();
        subscription.provider = "xai_oauth".into();
        subscription.proxy_url = "http://localhost:7890".into();
        let models = vec![subscription, gateway];
        // A new model on a routed endpoint shows that endpoint's route.
        assert_eq!(
            endpoint_proxy(&models, None, "https://GATEWAY.test"),
            "none"
        );
        assert_eq!(endpoint_proxy(&models, None, "https://api.x.ai/v1"), "");
        assert_eq!(endpoint_proxy(&models, None, "https://other.test"), "");
        let mut form = profile_to_form(&models[1]);
        assert_eq!(form.proxy_url, None);
        assert_eq!(model_form_proxy(&models, &form), "none");
        // Moving the form to another endpoint shows that endpoint's route.
        form.api_url = "https://other.test/v1".into();
        assert_eq!(model_form_proxy(&models, &form), "");
        form.proxy_url = Some("socks5://localhost:1080".into());
        assert_eq!(model_form_proxy(&models, &form), "socks5://localhost:1080");
    }
}

/// Single source of truth for `invoke` argument payloads.
///
/// Tauri v2 deserializes command arguments from JS **camelCase** keys onto the
/// Rust **snake_case** parameters. A snake_case key (`session_id`) never binds:
/// an `Option` param silently becomes `None`, which once made every send fork a
/// brand-new conversation instead of continuing the active one. Keep every
/// multi-word key camelCase here; `tauri_args_tests` pins them.
pub(crate) mod tauri_args {
    use serde_json::{json, Value};

    pub fn stop_agent(session_id: &Option<String>) -> Value {
        json!({ "sessionId": session_id })
    }
    pub fn review_session(session_id: &Option<String>) -> Value {
        json!({ "sessionId": session_id })
    }
    pub fn analyze_turn_risks(session_id: &Option<String>, turn_index: Option<usize>) -> Value {
        json!({ "sessionId": session_id, "turnIndex": turn_index })
    }
    pub fn branch_session(
        session_id: &Option<String>,
        title: Option<&str>,
        user_index: Option<usize>,
        checkpoint_kind: Option<&str>,
    ) -> Value {
        let mut payload = json!({ "sessionId": session_id });
        if let Some(title) = title.map(str::trim).filter(|s| !s.is_empty()) {
            payload["title"] = json!(title);
        }
        if let Some(user_index) = user_index {
            payload["userIndex"] = json!(user_index);
        }
        if let Some(checkpoint_kind) = checkpoint_kind {
            payload["checkpointKind"] = json!(checkpoint_kind);
        }
        payload
    }
    pub fn render_session_excerpt(
        session_id: &str,
        start_user_index: usize,
        end_user_index: usize,
    ) -> Value {
        json!({
            "id": session_id,
            "startUserIndex": start_user_index,
            "endUserIndex": end_user_index,
        })
    }
    pub fn start_exploration(
        source_frame_id: &str,
        turn_index: Option<usize>,
        name: &str,
    ) -> Value {
        json!({
            "sourceFrameId": source_frame_id,
            "turnIndex": turn_index,
            "name": name,
        })
    }
    pub fn exploration(exploration_id: &str) -> Value {
        json!({ "explorationId": exploration_id })
    }
    pub fn promote_exploration(exploration_id: &str, expected_guard_hash: &str) -> Value {
        json!({
            "explorationId": exploration_id,
            "expectedGuardHash": expected_guard_hash,
        })
    }
    pub fn rewind_session(session_id: &Option<String>, user_index: usize) -> Value {
        json!({ "sessionId": session_id, "userIndex": user_index })
    }
    pub fn undo_compaction(session_id: &Option<String>) -> Value {
        json!({ "sessionId": session_id })
    }
    pub fn load_session_context_view(session_id: &str) -> Value {
        json!({ "sessionId": session_id })
    }
    pub fn turn_undo(session_id: &str, user_index: usize) -> Value {
        json!({ "sessionId": session_id, "userIndex": user_index })
    }
    pub fn confirm_response(
        session_id: &str,
        approved: bool,
        feedback: Option<&str>,
        scope: Option<&str>,
    ) -> Value {
        let mut payload = json!({ "sessionId": session_id, "approved": approved });
        if let Some(feedback) = feedback.map(str::trim).filter(|s| !s.is_empty()) {
            payload["feedback"] = json!(feedback);
        }
        if let Some(scope) = scope.map(str::trim).filter(|s| !s.is_empty()) {
            payload["scope"] = json!(scope);
        }
        payload
    }
    pub fn read_file(path: &str, max_bytes: Option<u64>) -> Value {
        match max_bytes {
            Some(n) => json!({ "path": path, "maxBytes": n }),
            None => json!({ "path": path }),
        }
    }
}

#[cfg(test)]
mod tauri_args_tests {
    use super::*;

    // Guard the exact regression: `session_id` must reach the backend as the
    // camelCase `sessionId`, or `send_message` starts a new conversation.
    #[test]
    fn send_message_args_serialize_camel_case() {
        let v = serde_json::to_value(SendMessageArgs {
            session_id: Some("frame-1".into()),
            message: "hi".into(),
            attachments: vec!["a.png".into()],
            references: vec![],
            resume: false,
            acp_agent_id: None,
            guide: None,
            replace: None,
        })
        .unwrap();
        assert_eq!(v["sessionId"], "frame-1");
        assert_eq!(v["message"], "hi");
        assert_eq!(v["attachments"][0], "a.png");
        assert!(
            v.get("session_id").is_none(),
            "snake_case key would bind to None on the backend"
        );
    }

    #[test]
    fn session_command_args_use_camel_case_keys() {
        let sid = Some("frame-1".to_string());

        let v = tauri_args::stop_agent(&sid);
        assert_eq!(v["sessionId"], "frame-1");
        assert!(v.get("session_id").is_none());

        let v = tauri_args::review_session(&sid);
        assert_eq!(v["sessionId"], "frame-1");

        let v = tauri_args::analyze_turn_risks(&sid, Some(3));
        assert_eq!(v["sessionId"], "frame-1");
        assert_eq!(v["turnIndex"], 3);
        assert!(tauri_args::analyze_turn_risks(&sid, None)["turnIndex"].is_null());

        let v = tauri_args::branch_session(&sid, Some("fork here"), Some(2), Some("before_user"));
        assert_eq!(v["sessionId"], "frame-1");
        assert_eq!(v["title"], "fork here");
        assert_eq!(v["userIndex"], 2);
        assert_eq!(v["checkpointKind"], "before_user");
        assert!(v.get("session_id").is_none());
        assert!(v.get("user_index").is_none());

        let v = tauri_args::render_session_excerpt("frame-1", 1, 3);
        assert_eq!(v["id"], "frame-1");
        assert_eq!(v["startUserIndex"], 1);
        assert_eq!(v["endUserIndex"], 3);
        assert!(v.get("start_user_index").is_none());

        let v = tauri_args::start_exploration("frame-1", Some(2), "Try A");
        assert_eq!(v["sourceFrameId"], "frame-1");
        assert_eq!(v["turnIndex"], 2);
        assert_eq!(v["name"], "Try A");
        let v = tauri_args::exploration("exploration-1");
        assert_eq!(v["explorationId"], "exploration-1");
        let v = tauri_args::promote_exploration("exploration-1", "guard-1");
        assert_eq!(v["explorationId"], "exploration-1");
        assert_eq!(v["expectedGuardHash"], "guard-1");

        let v = tauri_args::rewind_session(&sid, 3);
        assert_eq!(v["sessionId"], "frame-1");
        assert_eq!(v["userIndex"], 3);
        assert!(v.get("user_index").is_none());

        let v = tauri_args::undo_compaction(&sid);
        assert_eq!(v["sessionId"], "frame-1");
        assert!(v.get("session_id").is_none());

        let v = tauri_args::load_session_context_view("frame-1");
        assert_eq!(v["sessionId"], "frame-1");
        assert!(v.get("session_id").is_none());

        let v = tauri_args::turn_undo("frame-1", 4);
        assert_eq!(v["sessionId"], "frame-1");
        assert_eq!(v["userIndex"], 4);
        assert!(v.get("session_id").is_none());
        assert!(v.get("user_index").is_none());

        let v = tauri_args::confirm_response("frame-1", true, None, Some("once"));
        assert_eq!(v["sessionId"], "frame-1");
        assert_eq!(v["approved"], true);
        assert_eq!(v["scope"], "once");
        assert!(v.get("feedback").is_none());

        let v = tauri_args::confirm_response("frame-1", false, Some("split the plan"), None);
        assert_eq!(v["feedback"], "split the plan");
        assert!(v.get("scope").is_none());

        let v = tauri_args::read_file("a.txt", Some(1024));
        assert_eq!(v["path"], "a.txt");
        assert_eq!(v["maxBytes"], 1024);
        assert!(v.get("max_bytes").is_none());
    }

    // The agent is told to emit absolute paths, so a clicked file link must reach
    // the backend intact. Stripping the leading slash turned `/Users/…/fig.png`
    // into a bad root-relative path that 404'd on click (#12).
    #[test]
    fn normalize_path_keeps_absolute_paths() {
        assert_eq!(
            normalize_path("/Users/x/proj/results/fig.png"),
            "/Users/x/proj/results/fig.png"
        );
        assert_eq!(normalize_path("C:\\proj\\out.csv"), "C:\\proj\\out.csv");
        // Redundant current-dir prefixes are still trimmed; relative stays relative.
        assert_eq!(normalize_path("./results/fig.png"), "results/fig.png");
        assert_eq!(normalize_path(".\\results\\fig.png"), "results\\fig.png");
        assert_eq!(normalize_path("results/fig.png"), "results/fig.png");
        assert_eq!(normalize_path("  /a/b.txt  "), "/a/b.txt");
        assert_eq!(
            normalize_path("figures/panel_I_heatmap_4genes_median.png/.pdf"),
            "figures/panel_I_heatmap_4genes_median.png"
        );
        assert_eq!(
            normalize_path("./figures/plot.JPG/.PDF"),
            "figures/plot.JPG"
        );
        assert_eq!(
            normalize_path("C:\\proj\\fig.png\\.pdf"),
            "C:\\proj\\fig.png"
        );
    }

    #[test]
    fn collect_artifacts_normalizes_image_pdf_shorthand() {
        let items = vec![ChatItem::FileChanged(
            "figures/panel_I_heatmap_4genes_median.png/.pdf".into(),
        )];
        let arts = collect_artifacts(&items, Locale::En, &mut ProtoCache::new());
        let a = arts
            .iter()
            .find(|a| a.name == "panel_I_heatmap_4genes_median.png")
            .unwrap();
        assert_eq!(a.kind, "image");
        match &a.data {
            PreviewData::File { path, kind } => {
                assert_eq!(path, "figures/panel_I_heatmap_4genes_median.png");
                assert_eq!(kind, "image");
            }
            _ => panic!("expected file artifact"),
        }
    }
}

pub(crate) fn split_tags(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

pub(crate) fn join_tags(tags: &[String]) -> String {
    tags.join(", ")
}

pub(crate) fn skill_matches_filter(skill: &SkillRow, tag: &str, query: &str) -> bool {
    let tag_match = match tag {
        "" => true,
        "__untagged" => skill.tags.is_empty(),
        "__enabled" => skill.enabled,
        "__disabled" => !skill.enabled,
        t => skill.tags.iter().any(|s| s == t),
    };
    let q = query.trim().to_ascii_lowercase();
    tag_match
        && (q.is_empty()
            || skill.name.to_ascii_lowercase().contains(&q)
            || skill.description.to_ascii_lowercase().contains(&q))
}

#[cfg(test)]
mod skill_filter_tests {
    use super::*;

    fn skill(name: &str, enabled: bool, tags: &[&str]) -> SkillRow {
        SkillRow {
            name: name.into(),
            description: "Scientific workflow".into(),
            tags: tags.iter().map(|tag| (*tag).into()).collect(),
            scope: "bundled".into(),
            enabled,
            builtin: true,
            managed: false,
            managed_by: None,
            dir: String::new(),
            copies: vec![],
        }
    }

    #[test]
    fn skill_status_filters_compose_with_search() {
        let enabled = skill("remote-compute", true, &["compute"]);
        let disabled = skill("literature-review", false, &[]);

        assert!(skill_matches_filter(&enabled, "__enabled", "remote"));
        assert!(!skill_matches_filter(&enabled, "__disabled", ""));
        assert!(skill_matches_filter(&disabled, "__disabled", "workflow"));
        assert!(!skill_matches_filter(&disabled, "__enabled", ""));
    }
}

pub(crate) fn refresh_capabilities(caps: RwSignal<Option<Capabilities>>) {
    spawn_local(async move {
        let v = invoke("get_capabilities", JsValue::UNDEFINED).await;
        if let Ok(data) = serde_wasm_bindgen::from_value::<Capabilities>(v) {
            caps.set(Some(data));
        }
    });
}

/// Decide how `get_acp_session_agent` should update the picker selection.
///
/// Returning `None` means "leave the current selection alone" — needed when the
/// first ACP turn is still binding the session and the backend still reports
/// `None` (otherwise the picker snaps back to the HTTP model mid-send).
pub(crate) fn acp_agent_selection_after_fetch(
    fetched: Option<String>,
    session_id: &str,
    pending: &HashMap<String, usize>,
    running: &HashSet<String>,
    provisional: Option<&(String, String)>,
) -> Option<Option<String>> {
    match fetched {
        Some(id) => Some(Some(id)),
        None if provisional.is_some_and(|(frame_id, _)| frame_id == session_id) => {
            Some(provisional.map(|(_, agent_id)| agent_id.clone()))
        }
        None if pending.contains_key(session_id) || running.contains(session_id) => None,
        None => Some(None),
    }
}

/// Fold a `CurrentModeUpdate` payload into the stored SessionModeState.
///
/// The update only carries `currentModeId`, so when we already hold the initial
/// `SessionModeState` we keep its `availableModes` (which the mode picker needs)
/// and only swap the current id. With no prior object, the payload stands alone.
pub(crate) fn merge_current_mode(
    existing: Option<&serde_json::Value>,
    payload: serde_json::Value,
) -> serde_json::Value {
    if let (Some(serde_json::Value::Object(existing)), Some(id)) =
        (existing, payload.get("currentModeId"))
    {
        let mut merged = existing.clone();
        merged.insert("currentModeId".into(), id.clone());
        return serde_json::Value::Object(merged);
    }
    payload
}

#[cfg(test)]
mod merge_current_mode_tests {
    use super::merge_current_mode;
    use serde_json::json;

    #[test]
    fn preserves_available_modes_on_update() {
        let existing = json!({
            "currentModeId": "full-access",
            "availableModes": [{"id": "agent", "name": "Agent"}, {"id": "full-access", "name": "Full Access"}],
        });
        let merged = merge_current_mode(Some(&existing), json!({ "currentModeId": "agent" }));
        assert_eq!(merged["currentModeId"], json!("agent"));
        assert_eq!(merged["availableModes"], existing["availableModes"]);
    }

    #[test]
    fn falls_back_to_payload_without_prior_state() {
        let merged = merge_current_mode(None, json!({ "currentModeId": "agent" }));
        assert_eq!(merged, json!({ "currentModeId": "agent" }));
    }
}

#[cfg(test)]
mod acp_agent_selection_tests {
    use super::acp_agent_selection_after_fetch;
    use std::collections::{HashMap, HashSet};

    #[test]
    fn applies_bound_agent() {
        let pending = HashMap::new();
        let running = HashSet::new();
        assert_eq!(
            acp_agent_selection_after_fetch(Some("agent-1".into()), "s1", &pending, &running, None),
            Some(Some("agent-1".into()))
        );
    }

    #[test]
    fn preserves_selection_while_first_turn_pending() {
        let mut pending = HashMap::new();
        pending.insert("s1".into(), 1);
        let running = HashSet::new();
        assert_eq!(
            acp_agent_selection_after_fetch(None, "s1", &pending, &running, None),
            None
        );
    }

    #[test]
    fn preserves_provisional_agent_on_a_fresh_session() {
        let pending = HashMap::new();
        let running = HashSet::new();
        let provisional = ("s1".into(), "agent-1".into());
        assert_eq!(
            acp_agent_selection_after_fetch(None, "s1", &pending, &running, Some(&provisional)),
            Some(Some("agent-1".into()))
        );
    }

    #[test]
    fn clears_when_session_has_no_binding() {
        let pending = HashMap::new();
        let running = HashSet::new();
        assert_eq!(
            acp_agent_selection_after_fetch(None, "s1", &pending, &running, None),
            Some(None)
        );
    }
}

pub(crate) fn reviewer_backend_key(reviewer: &Specialist) -> String {
    match &reviewer.review_backend {
        Some(ReviewBackendConfig::FollowSession) => "follow_session".into(),
        Some(ReviewBackendConfig::AcpAgent { profile_id }) => format!("acp:{profile_id}"),
        Some(ReviewBackendConfig::HttpModel { profile_id }) => format!("http:{profile_id}"),
        None => format!("http:{}", reviewer.model_id),
    }
}

pub(crate) fn set_reviewer_backend(reviewer: &mut Specialist, key: &str) {
    if key == "follow_session" {
        reviewer.review_backend = Some(ReviewBackendConfig::follow_session());
    } else if let Some(profile_id) = key.strip_prefix("acp:") {
        reviewer.review_backend = Some(ReviewBackendConfig::acp(profile_id));
    } else {
        let profile_id = key.strip_prefix("http:").unwrap_or(key);
        reviewer.model_id = profile_id.to_string();
        reviewer.review_backend = Some(ReviewBackendConfig::http(profile_id));
    }
}

pub(crate) fn reviewer_backend_label(
    reviewer: &Specialist,
    models: &[ModelProfile],
    acp_agents: &[AcpAgentProfile],
    follow_session_label: &str,
    missing_acp_label: &str,
) -> Option<String> {
    match &reviewer.review_backend {
        Some(ReviewBackendConfig::FollowSession) => Some(follow_session_label.into()),
        Some(ReviewBackendConfig::AcpAgent { profile_id }) => Some(
            acp_agents
                .iter()
                .find(|profile| profile.id == *profile_id)
                .map(|profile| format!("{} · ACP", profile.label))
                .unwrap_or_else(|| format!("{missing_acp_label} · {profile_id}")),
        ),
        Some(ReviewBackendConfig::HttpModel { profile_id }) => {
            if profile_id.is_empty() {
                None
            } else {
                models
                    .iter()
                    .find(|profile| profile.id == *profile_id)
                    .map(|profile| profile.label.clone())
            }
        }
        None => {
            if reviewer.model_id.is_empty() {
                None
            } else {
                models
                    .iter()
                    .find(|profile| profile.id == reviewer.model_id)
                    .map(|profile| profile.label.clone())
            }
        }
    }
}

pub(crate) fn reviewer_missing_acp_profile_id(
    reviewer: &Specialist,
    acp_agents: &[AcpAgentProfile],
) -> Option<String> {
    let Some(ReviewBackendConfig::AcpAgent { profile_id }) = &reviewer.review_backend else {
        return None;
    };
    (!acp_agents.iter().any(|profile| profile.id == *profile_id)).then(|| profile_id.clone())
}

#[cfg(test)]
mod review_tests {
    use super::{
        reviewer_backend_key, reviewer_backend_label, reviewer_missing_acp_profile_id,
        set_reviewer_backend, upsert_review,
    };
    use crate::dto::{AcpAgentProfile, ChatItem, ReviewBackendConfig, ReviewReport, Specialist};

    fn report(id: &str, summary: &str) -> ReviewReport {
        ReviewReport {
            id: id.into(),
            summary: summary.into(),
            findings: vec![],
            reviewer_model: "review-model".into(),
            reviewer_effort: String::new(),
            reviewer_backend: "http_model".into(),
            review_status: "passed".into(),
            evidence_coverage: 100,
            coverage_gaps: vec![],
        }
    }

    #[test]
    fn follow_up_review_replaces_the_original_card() {
        let mut items = vec![ChatItem::Assistant {
            text: "answer".into(),
            model: None,
            resources: Vec::new(),
        }];
        upsert_review(&mut items, report("r1", "first"));
        upsert_review(&mut items, report("r1", "verified"));

        assert_eq!(items.len(), 2);
        assert!(matches!(
            &items[1],
            ChatItem::Review(report) if report.summary == "verified"
        ));
    }

    #[test]
    fn reviewer_backend_keys_roundtrip_http_acp_and_follow_session() {
        let mut reviewer = Specialist {
            id: "reviewer".into(),
            name: "Reviewer".into(),
            icon: String::new(),
            color: String::new(),
            description: String::new(),
            instructions: String::new(),
            model_id: String::new(),
            review_backend: None,
            skills: Some(vec![]),
            connectors: Some(vec![]),
            builtin: true,
        };

        set_reviewer_backend(&mut reviewer, "acp:codex");
        assert_eq!(reviewer_backend_key(&reviewer), "acp:codex");
        assert_eq!(
            reviewer.review_backend,
            Some(ReviewBackendConfig::acp("codex"))
        );

        set_reviewer_backend(&mut reviewer, "http:review-model");
        assert_eq!(reviewer_backend_key(&reviewer), "http:review-model");
        assert_eq!(reviewer.model_id, "review-model");

        set_reviewer_backend(&mut reviewer, "follow_session");
        assert_eq!(reviewer_backend_key(&reviewer), "follow_session");
    }

    #[test]
    fn missing_acp_reviewer_stays_visible_instead_of_looking_like_http() {
        let mut reviewer = Specialist {
            id: "reviewer".into(),
            name: "Reviewer".into(),
            icon: String::new(),
            color: String::new(),
            description: String::new(),
            instructions: String::new(),
            model_id: String::new(),
            review_backend: None,
            skills: Some(vec![]),
            connectors: Some(vec![]),
            builtin: true,
        };
        set_reviewer_backend(&mut reviewer, "acp:deleted-profile");
        let agents = vec![AcpAgentProfile {
            id: "other".into(),
            label: "Other ACP".into(),
            command: "other-acp".into(),
            args: vec![],
        }];

        assert_eq!(
            reviewer_missing_acp_profile_id(&reviewer, &agents).as_deref(),
            Some("deleted-profile")
        );
        assert_eq!(
            reviewer_backend_label(
                &reviewer,
                &[],
                &agents,
                "Follow session backend",
                "Missing ACP Agent",
            )
            .as_deref(),
            Some("Missing ACP Agent · deleted-profile")
        );
    }
}

pub(crate) fn profile_to_form(m: &ModelProfile) -> ModelForm {
    // The fresh-install placeholder starts with an empty name (the input
    // shows a hint); saving it then names the profile after its model id.
    let placeholder_name = m.id == "default" && m.label.trim() == "Default";
    ModelForm {
        id: Some(m.id.clone()),
        label: if placeholder_name {
            String::new()
        } else {
            m.label.clone()
        },
        provider: m.provider.clone(),
        api_url: m.api_url.clone(),
        endpoint_suffix: m.endpoint_suffix.clone(),
        model: m.model.clone(),
        max_tokens: if m.max_tokens >= 16 {
            m.max_tokens
        } else {
            8192
        },
        context_window: if m.context_window >= 4_096 {
            m.context_window
        } else {
            128_000
        },
        reasoning_effort: m.reasoning_effort.clone(),
        service_tier: m.service_tier.clone(),
        user_agent: m.user_agent.clone(),
        send_user_agent: m.send_user_agent,
        send_session_id: m.send_session_id,
        session_header_name: m.session_header_name.clone(),
        supports_vision: m.supports_vision,
        use_for_vision: m.use_for_vision,
        use_for_expert: m.use_for_expert,
        use_for_image_generation: m.use_for_image_generation,
        image_generation_capable: m.image_generation_capable,
        restore_chat_model: false,
        image_size: m.image_size.clone(),
        image_quality: m.image_quality.clone(),
        image_aspect_ratio: m.image_aspect_ratio.clone(),
        image_resolution: m.image_resolution.clone(),
        use_for_video_generation: m.use_for_video_generation,
        video_duration_secs: m.video_duration_secs,
        video_aspect_ratio: m.video_aspect_ratio.clone(),
        video_resolution: m.video_resolution.clone(),
        proxy_url: None,
        proxy_custom: false,
        entries: Vec::new(),
        endpoint_efforts: m.endpoint_efforts.clone(),
        // A saved non-default limit counts as the user's: fetched endpoint
        // facts never overwrite it.
        max_tokens_edited: m.max_tokens >= 16 && m.max_tokens != 8192,
        context_window_edited: m.context_window >= 4_096 && m.context_window != 128_000,
        ..Default::default()
    }
}

fn next_ui_row_id() -> u64 {
    use std::cell::Cell;
    thread_local! {
        static NEXT: Cell<u64> = const { Cell::new(1) };
    }
    NEXT.with(|next| {
        let id = next.get();
        next.set(id + 1);
        id
    })
}

pub(crate) fn blank_conn_secret_field() -> ConnSecretField {
    ConnSecretField {
        row_id: next_ui_row_id(),
        ..ConnSecretField::default()
    }
}

pub(crate) fn new_conn_form() -> ConnForm {
    ConnForm {
        kind: "stdio".into(),
        enabled: true,
        headers: vec![blank_conn_secret_field()],
        env: vec![blank_conn_secret_field()],
        ..ConnForm::default()
    }
}

pub(crate) fn model_form_entry(
    provider: &str,
    model: &str,
    endpoint_suffix: &str,
    image: bool,
) -> ModelFormEntry {
    let image = image
        || crate::dto::is_image_generation_model(model)
        || crate::dto::is_gemini_provider(provider);
    let video = !image && crate::dto::is_video_generation_model(model);
    ModelFormEntry {
        row_id: next_ui_row_id(),
        provider: provider_value(provider).into(),
        endpoint_suffix: endpoint_suffix.into(),
        label: String::new(),
        model: model.into(),
        supports_vision: false,
        use_for_vision: false,
        use_for_expert: false,
        use_for_image_generation: image,
        use_for_video_generation: video,
    }
}

pub(crate) fn suggested_base_url_models(api_url: &str) -> Vec<ModelFormEntry> {
    let raw = api_url.trim().trim_end_matches('/').to_ascii_lowercase();
    let host = normalize_endpoint(api_url).to_ascii_lowercase();
    match host.as_str() {
        host if host.contains("api.anthropic.com") => {
            vec![model_form_entry("anthropic", "claude-sonnet-5", "", false)]
        }
        host if host.contains("api.openai.com") => vec![
            model_form_entry("openai_responses", "gpt-5.5", "", false),
            model_form_entry("openai_responses", "gpt-image-2", "", true),
        ],
        host if host.contains("api.x.ai") => vec![
            model_form_entry("openai", "grok-4.6", "", false),
            model_form_entry("openai", "grok-imagine-image-2.0", "", true),
        ],
        host if host.contains("generativelanguage.googleapis.com") => {
            if raw.ends_with("/openai") {
                vec![
                    model_form_entry("openai", "gemini-2.5-flash", "", false),
                    model_form_entry("openai", "gemini-2.5-flash-image", "", true),
                ]
            } else {
                let chat_suffix = if raw.ends_with("/v1beta") {
                    "/openai"
                } else {
                    "/v1beta/openai"
                };
                vec![
                    model_form_entry("openai", "gemini-2.5-flash", chat_suffix, false),
                    model_form_entry("gemini", "gemini-2.5-flash-image", "", true),
                ]
            }
        }
        host if host.contains("deepseek.com") || host.is_empty() => vec![
            model_form_entry("openai", DEEPSEEK_FLASH_MODEL, "", false),
            model_form_entry("openai", DEEPSEEK_PRO_MODEL, "", false),
        ],
        host if host.contains("api.kimi.com") && host.contains("/coding") => {
            vec![model_form_entry("openai", "kimi-coding", "", false)]
        }
        host if host.contains("moonshot") || host.contains("api.kimi.com") => {
            vec![model_form_entry("openai", "kimi-k3", "", false)]
        }
        host if host.contains("bigmodel.cn") && host.contains("coding") => {
            vec![model_form_entry("openai", "glm-5.2", "", false)]
        }
        host if host.contains("bigmodel.cn") => {
            vec![model_form_entry("openai", "glm-5", "", false)]
        }
        _ => vec![model_form_entry("openai", "", "", false)],
    }
}

pub(crate) fn provider_entries_are_pristine(form: &ModelForm) -> bool {
    let suggested = suggested_base_url_models(&form.api_url);
    let current: Vec<_> = form
        .entries
        .iter()
        .map(|entry| {
            (
                provider_value(&entry.provider),
                entry.endpoint_suffix.trim(),
                entry.label.trim(),
                entry.model.trim(),
                entry.supports_vision,
                entry.use_for_vision,
                entry.use_for_expert,
                entry.use_for_image_generation,
            )
        })
        .collect();
    let expected: Vec<_> = suggested
        .iter()
        .map(|entry| {
            (
                provider_value(&entry.provider),
                entry.endpoint_suffix.trim(),
                entry.label.trim(),
                entry.model.trim(),
                entry.supports_vision,
                entry.use_for_vision,
                entry.use_for_expert,
                entry.use_for_image_generation,
            )
        })
        .collect();
    current == expected
}

pub(crate) fn apply_base_url_suggestions(form: &mut ModelForm, api_url: &str) {
    form.api_url = api_url.into();
    form.entries = suggested_base_url_models(&form.api_url);
}

/// A reusable API key on this endpoint. Subscription tokens (ChatGPT, Codex,
/// SuperGrok) are never shared, so they do not count.
fn shares_endpoint_key(profile: &ModelProfile, api_url: &str) -> bool {
    profile.has_api_key
        && !matches!(
            profile.provider.as_str(),
            "openai_codex" | "openai_chatgpt" | "xai_oauth"
        )
        && same_endpoint(&profile.api_url, api_url)
}

pub(crate) fn endpoint_has_stored_key(models: &[ModelProfile], api_url: &str) -> bool {
    models
        .iter()
        .any(|profile| shares_endpoint_key(profile, api_url))
}

/// Saved route of `api_url`'s endpoint, as `models::endpoint_proxy` keeps
/// it: the edited profile's own while it stays on that endpoint, else that of
/// another model already there. Empty inherits Settings → Network.
pub(crate) fn endpoint_proxy(models: &[ModelProfile], id: Option<&str>, api_url: &str) -> String {
    models
        .iter()
        .find(|profile| Some(profile.id.as_str()) == id && same_endpoint(&profile.api_url, api_url))
        .or_else(|| {
            models.iter().find(|profile| {
                !matches!(
                    profile.provider.as_str(),
                    "openai_codex" | "openai_chatgpt" | "xai_oauth"
                ) && same_endpoint(&profile.api_url, api_url)
            })
        })
        .map(|profile| profile.proxy_url.clone())
        .unwrap_or_default()
}

/// The route a model form shows and saves: its own choice once edited, else
/// the endpoint's saved route.
pub(crate) fn model_form_proxy(models: &[ModelProfile], form: &ModelForm) -> String {
    form.proxy_url
        .clone()
        .unwrap_or_else(|| endpoint_proxy(models, form.id.as_deref(), &form.api_url))
}

pub(crate) fn sibling_profile_id<'a>(models: &'a [ModelProfile], api_url: &str) -> Option<&'a str> {
    models
        .iter()
        .find(|profile| shares_endpoint_key(profile, api_url))
        .map(|profile| profile.id.as_str())
}

pub(crate) fn new_model_form() -> ModelForm {
    let (api_url, _) = provider_defaults("openai");
    ModelForm {
        provider: "openai".into(),
        api_url: api_url.into(),
        max_tokens: 8192,
        context_window: 128_000,
        send_user_agent: true,
        entries: suggested_base_url_models(api_url),
        ..Default::default()
    }
}

pub(crate) fn new_acp_form() -> AcpAgentProfile {
    AcpAgentProfile {
        id: String::new(),
        label: String::new(),
        command: String::new(),
        args: Vec::new(),
    }
}

pub(crate) fn model_form_to_settings(form: &ModelForm, has_api_key: bool) -> Settings {
    let mut cfg = Settings::default();
    cfg.provider = provider_value(&form.provider).into();
    cfg.api_url = join_api_url(&form.api_url, &form.endpoint_suffix);
    cfg.model = form.model.trim().into();
    cfg.label = form.label.trim().into();
    cfg.has_api_key = has_api_key;
    cfg.max_tokens = form.max_tokens;
    cfg.reasoning_effort = form.reasoning_effort.clone();
    cfg.service_tier = form.service_tier.clone();
    cfg.user_agent = form.user_agent.clone();
    cfg.send_user_agent = form.send_user_agent;
    cfg.send_session_id = form.send_session_id;
    cfg.session_header_name = form.session_header_name.clone();
    cfg.supports_vision = form.supports_vision;
    cfg
}

/// Sidebar groups and search aliases. Network / proxy settings are their own
/// item under Runtime & data and must not match General or Models. Each page
/// owns one concern: General has no storage, conversation, or environment
/// settings, and SSH servers live on Servers rather than Environments.
pub(crate) const SETTINGS_NAV_GROUPS: &[(&str, &[(&str, &str)])] = &[
    (
        "settings.nav.preferences",
        &[
            (
                "general",
                "notifications updates language version 通知 更新 语言 版本",
            ),
            ("appearance", "theme font pet companion 主题 字体 宠物 桌宠"),
            (
                "session",
                "context tokens conversation compact semantic shortcut send selection resume 语义压缩 上下文 对话 快捷键 发送 划选 继续",
            ),
        ],
    ),
    (
        "settings.nav.ai",
        &[
            ("models", "api key acp provider chatgpt xai subscription account login 模型 密钥 服务商 订阅 账号 登录"),
            ("specialists", "agents 专家 智能体"),
            ("memory", "notes habits 笔记 习惯"),
            ("permissions", "approval security 审批 安全"),
            (
                "hooks",
                "hook command stop tool review failure 钩子 命令 审查 工具失败",
            ),
        ],
    ),
    (
        "settings.nav.tools",
        &[
            ("skills", "skill 技能"),
            ("workflows", "automation 自动化"),
            ("quick-actions", "shortcuts 快捷"),
            ("plugins", "mcp 插件"),
            ("browser", "web 浏览器"),
            ("connections", "connectors integrations 连接 集成"),
            ("credentials", "api key token secrets 密钥 令牌"),
        ],
    ),
    (
        "settings.nav.system",
        &[
            (
                "environments",
                "python rscript wsl runtime local ssh server host remote gpu cluster 环境 运行环境 运行时 本地 服务器 主机 远程 集群",
            ),
            ("storage", "disk cache workspace folder decentralized 磁盘 缓存 工作区 目录 去中心化"),
            ("channels", "sync feishu weixin device remote 同步 飞书 微信 设备 远程"),
            ("network", "network proxy mirror 网络 代理 镜像"),
            ("usage", "tokens cost diagnostics performance 用量 费用 诊断 性能"),
        ],
    ),
];

/// Section ids that no longer have a page of their own, mapped to the page
/// that now holds their settings, so old deep links keep landing somewhere.
pub(crate) fn canonical_settings_section(section: &str) -> &str {
    match section {
        "pet" => "appearance",
        "servers" => "environments",
        other => other,
    }
}

pub(crate) fn settings_nav_entry_matches(
    query: &str,
    group: &str,
    section: &str,
    aliases: &str,
    loc: Locale,
) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    let haystack = format!(
        "{} {} {} {aliases}",
        t(loc, group),
        settings_section_label(Locale::En, section),
        settings_section_label(Locale::Zh, section)
    )
    .to_lowercase();
    query.split_whitespace().all(|word| haystack.contains(word))
}

pub(crate) fn settings_section_label(loc: Locale, section: &str) -> String {
    match section {
        "general" => t(loc, "settings.nav.general"),
        "network" => t(loc, "settings.nav.network"),
        "session" => t(loc, "settings.nav.session"),
        "appearance" => t(loc, "settings.nav.appearance"),
        "environments" => t(loc, "settings.nav.environments"),
        "models" => t(loc, "settings.nav.models"),
        "subscriptions" => t(loc, "settings.nav.subscriptions"),
        "quick-actions" => t(loc, "settings.nav.quick_actions"),
        "workflows" => t(loc, "settings.nav.workflows"),
        "specialists" => t(loc, "settings.nav.specialists"),
        "memory" => t(loc, "settings.nav.memory"),
        "hooks" => t(loc, "settings.nav.hooks"),
        "skills" => t(loc, "settings.nav.skills"),
        "plugins" => t(loc, "settings.nav.plugins"),
        "browser" => t(loc, "settings.nav.browser"),
        "connections" => t(loc, "settings.nav.connections"),
        "channels" => t(loc, "settings.nav.channels"),
        "credentials" => t(loc, "settings.nav.credentials"),
        "permissions" => t(loc, "settings.nav.permissions"),
        "storage" => t(loc, "settings.nav.storage"),
        "usage" => t(loc, "settings.nav.usage"),
        _ => t(loc, "settings.title"),
    }
    .into()
}

#[cfg(test)]
mod settings_section_label_tests {
    use super::*;
    use crate::i18n::Locale;

    #[test]
    fn session_nav_has_its_own_label() {
        assert_eq!(settings_section_label(Locale::En, "session"), "Session");
        assert_eq!(settings_section_label(Locale::Zh, "session"), "对话");
    }

    fn aliases(section: &str) -> &'static str {
        SETTINGS_NAV_GROUPS
            .iter()
            .flat_map(|(_, entries)| entries.iter())
            .find(|(id, _)| *id == section)
            .map(|(_, aliases)| *aliases)
            .unwrap()
    }

    fn group_of(section: &str) -> &'static str {
        SETTINGS_NAV_GROUPS
            .iter()
            .find(|(_, entries)| entries.iter().any(|(id, _)| *id == section))
            .map(|(group, _)| *group)
            .unwrap()
    }

    #[test]
    fn every_section_appears_exactly_once() {
        let mut ids: Vec<&str> = SETTINGS_NAV_GROUPS
            .iter()
            .flat_map(|(_, entries)| entries.iter().map(|(id, _)| *id))
            .collect();
        let total = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), total, "a section is listed twice");
        assert!(!ids.contains(&"pet"), "the pet lives on Appearance now");
    }

    #[test]
    fn sections_sit_in_the_group_that_names_their_concern() {
        assert_eq!(group_of("permissions"), "settings.nav.ai");
        assert_eq!(group_of("hooks"), "settings.nav.ai");
        assert_eq!(group_of("workflows"), "settings.nav.tools");
        assert_eq!(group_of("quick-actions"), "settings.nav.tools");
        assert_eq!(group_of("credentials"), "settings.nav.tools");
        assert_eq!(group_of("network"), "settings.nav.system");
        assert_eq!(group_of("environments"), "settings.nav.system");
    }

    #[test]
    fn runtime_page_holds_local_environments_and_ssh_servers() {
        assert_eq!(
            settings_section_label(Locale::En, "environments"),
            "Environments"
        );
        assert_eq!(
            settings_section_label(Locale::Zh, "environments"),
            "运行环境"
        );
        for query in ["ssh", "服务器", "wsl", "运行环境", "python"] {
            assert!(
                settings_nav_entry_matches(
                    query,
                    "settings.nav.system",
                    "environments",
                    aliases("environments"),
                    Locale::Zh
                ),
                "{query} should match the runtime page"
            );
        }
        let ids: Vec<&str> = SETTINGS_NAV_GROUPS
            .iter()
            .flat_map(|(_, entries)| entries.iter().map(|(id, _)| *id))
            .collect();
        assert!(
            !ids.contains(&"servers"),
            "servers live on the runtime page"
        );
    }

    #[test]
    fn retired_pet_section_lands_on_appearance() {
        assert_eq!(canonical_settings_section("pet"), "appearance");
        assert_eq!(canonical_settings_section("environments"), "environments");
    }

    #[test]
    fn retired_servers_section_lands_on_runtime_environments() {
        assert_eq!(canonical_settings_section("servers"), "environments");
    }

    #[test]
    fn network_nav_has_its_own_label() {
        assert_eq!(settings_section_label(Locale::En, "network"), "Network");
        assert_eq!(settings_section_label(Locale::Zh, "network"), "网络");
    }

    #[test]
    fn network_search_aliases_match_network_not_general_or_models() {
        for query in ["proxy", "网络", "代理", "network"] {
            assert!(
                settings_nav_entry_matches(
                    query,
                    "settings.nav.system",
                    "network",
                    aliases("network"),
                    Locale::Zh
                ),
                "{query} should match Network in zh"
            );
            assert!(
                settings_nav_entry_matches(
                    query,
                    "settings.nav.system",
                    "network",
                    aliases("network"),
                    Locale::En
                ),
                "{query} should match Network in en"
            );
            assert!(
                !settings_nav_entry_matches(
                    query,
                    "settings.nav.preferences",
                    "general",
                    aliases("general"),
                    Locale::Zh
                ),
                "{query} must not match General"
            );
            assert!(
                !settings_nav_entry_matches(
                    query,
                    "settings.nav.ai",
                    "models",
                    aliases("models"),
                    Locale::Zh
                ),
                "{query} must not match Models"
            );
        }
    }
}

/// A field within a credential service group: (credential id, i18n label key,
/// whether to mask the value like a password).
pub(crate) struct CredField {
    pub(crate) id: &'static str,
    pub(crate) label_key: &'static str,
    pub(crate) secret: bool,
}

/// An official setup destination shown below a built-in credential group.
pub(crate) struct CredLink {
    pub(crate) label_key: &'static str,
    pub(crate) url: &'static str,
}

/// A credential service shown in Settings → Credentials: display name,
/// structured help, setup guidance, official links, and its fields. Mirrors
/// the backend `CREDENTIALS` registry in models.rs — keep ids in sync.
pub(crate) struct CredGroup {
    pub(crate) id: &'static str,
    pub(crate) name_key: &'static str,
    pub(crate) about_key: &'static str,
    pub(crate) configured_key: &'static str,
    pub(crate) unconfigured_key: &'static str,
    pub(crate) hint_key: &'static str,
    pub(crate) links: &'static [CredLink],
    pub(crate) fields: &'static [CredField],
}

pub(crate) const CRED_GROUPS: &[CredGroup] = &[
    CredGroup {
        id: "openalex",
        name_key: "cred.openalex.name",
        about_key: "cred.openalex.about",
        configured_key: "cred.openalex.configured",
        unconfigured_key: "cred.openalex.unconfigured",
        hint_key: "cred.openalex.hint",
        links: &[CredLink {
            label_key: "cred.openalex.link",
            url: "https://openalex.org/settings/api",
        }],
        fields: &[CredField {
            id: "openalex_api_key",
            label_key: "cred.openalex_api_key.label",
            secret: true,
        }],
    },
    CredGroup {
        id: "ncbi",
        name_key: "cred.ncbi.name",
        about_key: "cred.ncbi.about",
        configured_key: "cred.ncbi.configured",
        unconfigured_key: "cred.ncbi.unconfigured",
        hint_key: "cred.ncbi.hint",
        links: &[CredLink {
            label_key: "cred.ncbi.link",
            url: "https://www.ncbi.nlm.nih.gov/account/",
        }],
        fields: &[
            CredField {
                id: "ncbi_api_key",
                label_key: "cred.ncbi_api_key.label",
                secret: true,
            },
            CredField {
                id: "ncbi_email",
                label_key: "cred.ncbi_email.label",
                secret: false,
            },
        ],
    },
    // TypeSafe's key lives in Settings → Models → Decision model.
];

pub(crate) fn settings_subpage_label(
    loc: Locale,
    section: &str,
    model_form: Option<&ModelForm>,
    conn_form: Option<&ConnForm>,
    open_conn: Option<&str>,
    memory_selected: Option<&str>,
    specialist_form: Option<&Specialist>,
    acp_form: Option<&AcpAgentProfile>,
    channels_open: Option<&str>,
) -> Option<String> {
    match section {
        "models" => acp_form
            .map(|f| {
                if f.id.is_empty() {
                    t(loc, "models.add_acp").into()
                } else {
                    t(loc, "models.edit_acp").into()
                }
            })
            .or_else(|| {
                model_form.map(|f| {
                    if f.id.is_some() {
                        t(loc, "models.edit").into()
                    } else {
                        t(loc, "models.add").into()
                    }
                })
            }),
        "specialists" => specialist_form.map(|s| {
            if s.id.is_empty() {
                t(loc, "specialists.add")
            } else {
                s.name.clone()
            }
        }),
        "connections" => conn_form
            .map(|f| {
                if f.id.is_some() {
                    t(loc, "conn.edit").into()
                } else {
                    t(loc, "conn.add").into()
                }
            })
            .or_else(|| open_conn.map(|s| s.to_string())),
        "memory" => memory_selected.map(|s| s.to_string()),
        "channels" => channels_open.map(|key| match key {
            "feishu" => t(loc, "channels.feishu.title").into(),
            "weixin" => t(loc, "channels.weixin.title").into(),
            "sticks3" => t(loc, "channels.device.title").into(),
            "remote" => t(loc, "channels.remote.title").into(),
            "lab" => t(loc, "channels.lab.title").into(),
            other => other.to_string(),
        }),
        _ => None,
    }
}

fn secret_fields_json(fields: &[ConnSecretField]) -> Vec<serde_json::Value> {
    fields
        .iter()
        .filter(|field| !field.name.trim().is_empty())
        .map(|field| {
            let name = field.name.trim();
            let value = field.value.trim();
            if value.is_empty() {
                serde_json::json!({ "name": name })
            } else {
                serde_json::json!({ "name": name, "value": value })
            }
        })
        .collect()
}

fn secret_fields_from_entries(entries: &[McpSecretEntry]) -> Vec<ConnSecretField> {
    let mut fields: Vec<ConnSecretField> = entries
        .iter()
        .map(|entry| {
            let mut field = ConnSecretField::from_entry(entry);
            field.row_id = next_ui_row_id();
            field
        })
        .collect();
    if fields.is_empty() {
        fields.push(blank_conn_secret_field());
    }
    fields
}

pub(crate) fn build_conn_json(f: &ConnForm, assign_id: bool) -> serde_json::Value {
    let id = f.id.clone().unwrap_or_else(|| {
        if assign_id {
            format!("conn-{}", (js_sys::Math::random() * 1e9) as u64)
        } else {
            "test".into()
        }
    });
    let transport = if f.kind == "http" {
        let auth = if f.auth == "oauth" { "oauth" } else { "none" };
        serde_json::json!({
            "kind": "http",
            "url": f.url.trim(),
            "headers": secret_fields_json(&f.headers),
            "auth": auth
        })
    } else {
        let args: Vec<String> = f.args.split_whitespace().map(|s| s.to_string()).collect();
        serde_json::json!({
            "kind": "stdio",
            "command": f.command.trim(),
            "args": args,
            "env": secret_fields_json(&f.env),
            "cwd": null
        })
    };
    serde_json::json!({
        "id": id,
        "name": f.name.trim(),
        "enabled": f.enabled,
        "transport": transport,
        "proxy_url": f.proxy_url.trim(),
    })
}

pub(crate) fn conn_form_from_row(row: &ConnRow) -> ConnForm {
    match &row.transport {
        ConnTransport::Stdio {
            command, args, env, ..
        } => ConnForm {
            id: Some(row.id.clone()),
            name: row.name.clone(),
            kind: "stdio".into(),
            command: command.clone(),
            args: args.join(" "),
            url: String::new(),
            headers: vec![blank_conn_secret_field()],
            env: secret_fields_from_entries(env),
            auth: "none".into(),
            enabled: row.enabled,
            proxy_url: row.proxy_url.clone(),
            proxy_custom: false,
        },
        ConnTransport::Http { url, headers, auth } => ConnForm {
            id: Some(row.id.clone()),
            name: row.name.clone(),
            kind: "http".into(),
            command: String::new(),
            args: String::new(),
            url: url.clone(),
            headers: secret_fields_from_entries(headers),
            env: vec![blank_conn_secret_field()],
            auth: if auth == "oauth" {
                "oauth".into()
            } else {
                "none".into()
            },
            enabled: row.enabled,
            proxy_url: row.proxy_url.clone(),
            proxy_custom: false,
        },
    }
}

#[cfg(test)]
mod mcp_secret_form_tests {
    use super::{blank_conn_secret_field, build_conn_json, conn_form_from_row, new_conn_form};
    use crate::dto::{ConnForm, ConnRow, ConnSecretField, ConnTransport, McpSecretEntry};

    #[test]
    fn build_conn_json_omits_empty_secret_values() {
        let json = build_conn_json(
            &ConnForm {
                id: Some("conn-1".into()),
                name: "remote".into(),
                kind: "http".into(),
                url: "https://example.test/mcp".into(),
                headers: vec![ConnSecretField {
                    name: "Authorization".into(),
                    value: String::new(),
                    has_value: true,
                    ..ConnSecretField::default()
                }],
                enabled: true,
                ..ConnForm::default()
            },
            false,
        );
        assert_eq!(
            json["transport"]["headers"],
            serde_json::json!([{ "name": "Authorization" }])
        );
        assert!(json["transport"]["headers"][0].get("value").is_none());
        assert_eq!(json["proxy_url"], "");
    }

    #[test]
    fn connection_route_round_trips_through_the_form() {
        let row = ConnRow {
            id: "conn-1".into(),
            name: "local".into(),
            enabled: true,
            transport: ConnTransport::Stdio {
                command: "uvx".into(),
                args: vec![],
                env: vec![],
                cwd: None,
            },
            proxy_url: "none".into(),
        };
        let mut form = conn_form_from_row(&row);
        assert_eq!(form.proxy_url, "none");
        assert!(!form.proxy_custom);
        form.proxy_url = " http://localhost:7890 ".into();
        assert_eq!(
            build_conn_json(&form, false)["proxy_url"],
            "http://localhost:7890"
        );
    }

    #[test]
    fn conn_form_from_row_never_copies_listed_values() {
        let row = ConnRow {
            id: "conn-1".into(),
            name: "remote".into(),
            enabled: true,
            transport: ConnTransport::Http {
                url: "https://example.test/mcp".into(),
                headers: vec![McpSecretEntry::plaintext("Authorization", "secret-value")],
                auth: "none".into(),
            },
            proxy_url: String::new(),
        };
        let form = conn_form_from_row(&row);
        assert_eq!(form.headers[0].name, "Authorization");
        assert!(form.headers[0].value.is_empty());
        assert!(form.headers[0].has_value);
        assert_ne!(form.headers[0].row_id, 0);
    }

    #[test]
    fn secret_rows_get_unique_ids() {
        let a = blank_conn_secret_field();
        let b = blank_conn_secret_field();
        assert_ne!(a.row_id, 0);
        assert_ne!(b.row_id, 0);
        assert_ne!(a.row_id, b.row_id);

        let form = new_conn_form();
        assert_eq!(form.env.len(), 1);
        assert_eq!(form.headers.len(), 1);
        assert_ne!(form.env[0].row_id, form.headers[0].row_id);

        let row = ConnRow {
            id: "conn-1".into(),
            name: "local".into(),
            enabled: true,
            transport: ConnTransport::Stdio {
                command: "npx".into(),
                args: vec![],
                env: vec![
                    McpSecretEntry::plaintext("A", "1"),
                    McpSecretEntry::plaintext("B", "2"),
                ],
                cwd: None,
            },
            proxy_url: String::new(),
        };
        let form = conn_form_from_row(&row);
        assert_eq!(form.env.len(), 2);
        assert_ne!(form.env[0].row_id, form.env[1].row_id);
        assert_ne!(form.env[0].row_id, 0);
    }
}
