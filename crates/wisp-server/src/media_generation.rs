//! Native media settings and tool construction. Provider protocols live in
//! wisp-tools; secrets stay in this host's existing keyring.
use crate::Server;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use wisp_dto::media_generation::*;
use wisp_tools::{generate_image::GenerateImageTool, generate_video::GenerateVideoTool, Tool};

pub(crate) fn setting(kind: MediaKind) -> String {
    format!("desktop.media.{}", kind.key())
}

pub(crate) fn checked(
    kind: MediaKind,
    mut config: MediaConfiguration,
) -> Result<MediaConfiguration> {
    config.api_url = config.api_url.trim().trim_end_matches('/').into();
    config.model = config.model.trim().into();
    config.proxy = crate::network::own_route("Media model route", &config.proxy)?;
    config.image.provider = config.image.provider.trim().to_ascii_lowercase();
    // A blank disabled form is a valid way to leave this feature unconfigured.
    if !config.enabled && config.model.is_empty() && config.api_url.is_empty() {
        return Ok(config);
    }
    ensure!(!config.model.is_empty(), "Enter a media model ID");
    ensure!(
        !config.model.chars().any(char::is_control),
        "Media model ID must be one line"
    );
    match kind {
        MediaKind::Image => {
            ensure!(
                matches!(config.image.provider.as_str(), "" | "openai" | "gemini"),
                "Choose OpenAI compatible or Gemini for image generation"
            );
            let image = &mut config.image;
            image.size = image.size.trim().into();
            image.quality = image.quality.trim().into();
            image.aspect_ratio = image.aspect_ratio.trim().into();
            image.resolution = image.resolution.trim().into();
            if is_grok_imagine_model(&config.model) {
                ensure!(
                    image.aspect_ratio.is_empty()
                        || wisp_dto::GROK_IMAGE_ASPECT_RATIOS
                            .contains(&image.aspect_ratio.as_str()),
                    "Unsupported image aspect ratio"
                );
                ensure!(
                    image.resolution.is_empty()
                        || wisp_dto::GROK_IMAGE_RESOLUTIONS.contains(&image.resolution.as_str()),
                    "Unsupported image resolution"
                );
                ensure!(
                    image.quality.is_empty()
                        || wisp_dto::GROK_IMAGE_QUALITIES.contains(&image.quality.as_str()),
                    "Unsupported image quality"
                );
                image.size.clear();
            } else if is_gemini_provider(&image.provider) || is_gemini_image_model(&config.model) {
                ensure!(
                    image.aspect_ratio.is_empty()
                        || GEMINI_IMAGE_ASPECT_RATIOS.contains(&image.aspect_ratio.as_str()),
                    "Unsupported image aspect ratio"
                );
                if !image.resolution.is_empty() {
                    image.resolution = GEMINI_IMAGE_RESOLUTIONS
                        .iter()
                        .find(|resolution| resolution.eq_ignore_ascii_case(&image.resolution))
                        .context("Unsupported image resolution")?
                        .to_string();
                }
                image.size.clear();
                image.quality.clear();
            } else {
                ensure!(
                    image.size.is_empty()
                        || wisp_dto::OPENAI_IMAGE_SIZES.contains(&image.size.as_str()),
                    "Unsupported image size"
                );
                ensure!(
                    image.quality.is_empty()
                        || wisp_dto::OPENAI_IMAGE_QUALITIES.contains(&image.quality.as_str()),
                    "Unsupported image quality"
                );
                image.aspect_ratio.clear();
                image.resolution.clear();
            }
        }
        MediaKind::Video => {
            ensure!(
                is_video_generation_model(&config.model),
                "{VIDEO_GENERATION_UNSUPPORTED}"
            );
            ensure!(
                (VIDEO_DURATION_MIN_SECS..=VIDEO_DURATION_MAX_SECS)
                    .contains(&config.video.duration_secs),
                "Video duration must be between 1 and 15 seconds"
            );
            config.video.aspect_ratio = config.video.aspect_ratio.trim().into();
            config.video.resolution = config.video.resolution.trim().into();
            ensure!(
                VIDEO_ASPECT_RATIOS.contains(&config.video.aspect_ratio.as_str()),
                "Unsupported video aspect ratio"
            );
            ensure!(
                VIDEO_RESOLUTIONS.contains(&config.video.resolution.as_str()),
                "Unsupported video resolution"
            );
        }
    }
    if config.api_url.is_empty() {
        config.api_url = match kind {
            MediaKind::Image if is_gemini_provider(&config.image.provider) => {
                "https://generativelanguage.googleapis.com/v1beta"
            }
            MediaKind::Image => "https://api.openai.com/v1",
            MediaKind::Video => "https://api.x.ai/v1",
        }
        .into();
    }
    let url = url::Url::parse(&config.api_url).context("Invalid media API URL")?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "Media API URL must be HTTP(S), without credentials, query or fragment"
    );
    let (user_agent, header) = match kind {
        MediaKind::Image => (&config.image.user_agent, &config.image.session_header_name),
        MediaKind::Video => (&config.video.user_agent, &config.video.session_header_name),
    };
    ensure!(
        !user_agent.chars().any(char::is_control),
        "User agent must be one line"
    );
    ensure!(
        header.is_empty() || crate::mcp::valid_header_name(header),
        "Invalid session header name"
    );
    Ok(config)
}

enum Configured {
    Image(GenerateImageTool),
    Video(GenerateVideoTool),
}
impl Configured {
    fn tool(self) -> Box<dyn Tool> {
        match self {
            Self::Image(tool) => Box::new(tool),
            Self::Video(tool) => Box::new(tool),
        }
    }
    async fn test(&self) -> Result<(), String> {
        match self {
            Self::Image(tool) => tool.validate_model_access().await,
            Self::Video(tool) => tool.validate_model_access().await,
        }
    }
}

/// Library metadata is the only authority after migration; credentials never
/// enter this JSON. Initialized kinds remain initialized after their last
/// profile is removed, so legacy import cannot silently restore a deleted one.
pub(crate) const LIBRARY: &str = "desktop.media.profiles";

#[derive(Clone, Serialize, Deserialize)]
struct SavedProfile {
    id: String,
    label: String,
    kind: MediaKind,
    config: MediaConfiguration,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Library {
    profiles: Vec<SavedProfile>,
    image: Option<String>,
    video: Option<String>,
    initialized: Vec<MediaKind>,
    /// Source identities survive edits and deletion, so repeated imports
    /// neither overwrite a native edit nor resurrect a removed profile.
    imported: Vec<(MediaKind, String)>,
}

pub(crate) struct MediaImport {
    pub kind: MediaKind,
    pub source_id: String,
    pub label: String,
    pub config: MediaConfiguration,
    pub api_key: Option<String>,
    pub assigned: bool,
}
impl Library {
    fn selected(&self, kind: MediaKind) -> Option<&str> {
        match kind {
            MediaKind::Image => self.image.as_deref(),
            MediaKind::Video => self.video.as_deref(),
        }
    }
    fn select(&mut self, kind: MediaKind, id: Option<String>) {
        match kind {
            MediaKind::Image => self.image = id,
            MediaKind::Video => self.video = id,
        }
        if !self.initialized.contains(&kind) {
            self.initialized.push(kind);
        }
    }
    fn find(&self, kind: MediaKind, id: &str) -> Result<&SavedProfile> {
        self.profiles
            .iter()
            .find(|p| p.kind == kind && p.id == id)
            .context("That media profile no longer exists")
    }
}

impl Server {
    /// Migrated profiles retain their original keyring address. This makes
    /// migration atomic in SQLite without copying, losing or reviving a key.
    async fn media_profile_key(&self, id: &str) -> Result<String> {
        let suffix = match id {
            "legacy-image" => "image".into(),
            "legacy-video" => "video".into(),
            _ => format!("profile.{id}"),
        };
        Ok(format!("desktop.media.{}.{}", self.key_id().await?, suffix))
    }
    async fn profile_secret(&self, id: &str) -> Result<String> {
        Ok(self
            .0
            .secrets
            .get(&self.media_profile_key(id).await?)
            .unwrap_or_default())
    }
    async fn media_library(&self) -> Result<Library> {
        if let Some(raw) = self.0.store.get_setting(LIBRARY).await? {
            return serde_json::from_str(&raw).context("Saved media profiles could not be read");
        }
        let mut library = Library::default();
        for kind in MediaKind::ALL {
            if let Some(raw) = self.0.store.get_setting(&setting(kind)).await? {
                let config: MediaConfiguration =
                    serde_json::from_str(&raw).context("Saved media settings could not be read")?;
                let id = format!("legacy-{}", kind.key());
                let label = if config.model.is_empty() {
                    kind.key().into()
                } else {
                    config.model.clone()
                };
                library.profiles.push(SavedProfile {
                    id: id.clone(),
                    label,
                    kind,
                    config,
                });
                library.select(kind, Some(id));
            }
        }
        // Empty, never-configured hosts need not write on a read. Existing
        // slots migrate once, preserving disabled configurations and keys.
        if !library.profiles.is_empty() {
            self.save_media_library(&library).await?;
        }
        Ok(library)
    }
    async fn save_media_library(&self, library: &Library) -> Result<()> {
        self.0
            .store
            .set_setting(LIBRARY, &serde_json::to_string(library)?)
            .await
    }
    async fn profile_view(&self, saved: &SavedProfile) -> Result<MediaProfile> {
        let has_api_key = !self.profile_secret(&saved.id).await?.is_empty();
        let problem = checked(saved.kind, saved.config.clone())
            .err()
            .map(|e| e.to_string())
            .or_else(|| {
                (saved.config.enabled && !has_api_key).then(|| "Enter a media API key".into())
            });
        Ok(MediaProfile {
            id: saved.id.clone(),
            label: saved.label.clone(),
            config: saved.config.clone(),
            has_api_key,
            problem,
        })
    }
    async fn library_view(&self, library: &Library) -> Result<MediaSettings> {
        let mut settings = MediaSettings::default();
        for saved in &library.profiles {
            let profile = self.profile_view(saved).await?;
            if library.selected(saved.kind) == Some(saved.id.as_str()) {
                match saved.kind {
                    MediaKind::Image => settings.image = profile.clone(),
                    MediaKind::Video => settings.video = profile.clone(),
                }
            }
            settings.profiles.push(MediaLibraryProfile {
                kind: saved.kind,
                profile,
            });
        }
        Ok(settings)
    }
    pub async fn media_settings(&self) -> Result<MediaSettings> {
        let _guard = self.0.media_settings.lock().await;
        self.library_view(&self.media_library().await?).await
    }
    pub(crate) async fn imported_media_profiles(&self) -> Result<Vec<(MediaKind, String)>> {
        let _guard = self.0.media_settings.lock().await;
        Ok(self.media_library().await?.imported)
    }
    async fn put_media_profile(
        &self,
        library: &mut Library,
        kind: MediaKind,
        id: Option<&str>,
        label: String,
        config: MediaConfiguration,
        api_key: Option<String>,
        select: bool,
    ) -> Result<MediaProfile> {
        let config = checked(kind, config)?;
        let label = label.trim().to_owned();
        ensure!(
            !label.is_empty()
                && label.chars().count() <= 120
                && !label.chars().any(char::is_control),
            "Enter a media profile name of 1 to 120 characters"
        );
        let id = match id {
            Some(id) => {
                library.find(kind, id)?;
                id.to_owned()
            }
            None => uuid::Uuid::new_v4().to_string(),
        };
        let key = match api_key.as_deref() {
            Some(key) => key.trim().to_owned(),
            None => self.profile_secret(&id).await?,
        };
        ensure!(
            !key.chars().any(char::is_control),
            "API key must be one line"
        );
        ensure!(!config.enabled || !key.is_empty(), "Enter a media API key");
        if api_key.is_some() {
            self.0
                .secrets
                .set(&self.media_profile_key(&id).await?, &key)
                .map_err(|_| anyhow::anyhow!("Could not store media API key"))?;
        }
        let saved = SavedProfile {
            id: id.clone(),
            label,
            kind,
            config,
        };
        if let Some(old) = library.profiles.iter_mut().find(|p| p.id == id) {
            *old = saved.clone();
        } else {
            library.profiles.push(saved.clone());
        }
        if select {
            library.select(kind, Some(id));
        } else if !library.initialized.contains(&kind) {
            library.initialized.push(kind);
        }
        self.save_media_library(library).await?;
        self.profile_view(&saved).await
    }
    /// A new profile is saved without selecting it. Editing the selected one
    /// changes future turns; None preserves its key and empty removes it.
    pub async fn save_media_profile(
        &self,
        kind: MediaKind,
        id: Option<String>,
        label: String,
        config: MediaConfiguration,
        api_key: Option<String>,
    ) -> Result<MediaProfile> {
        let _guard = self.0.media_settings.lock().await;
        ensure!(!config.model.trim().is_empty(), "Enter a media model ID");
        let mut library = self.media_library().await?;
        self.put_media_profile(
            &mut library,
            kind,
            id.as_deref(),
            label,
            config,
            api_key,
            false,
        )
        .await
    }
    /// Explicitly selecting a profile enables it. An absent key or a kind
    /// mismatch cannot replace the currently selected configuration.
    pub async fn select_media_profile(
        &self,
        kind: MediaKind,
        id: Option<String>,
    ) -> Result<MediaSettings> {
        let _guard = self.0.media_settings.lock().await;
        let mut library = self.media_library().await?;
        if let Some(id) = &id {
            let saved = library.find(kind, id)?;
            let mut config = saved.config.clone();
            config.enabled = true;
            let config = checked(kind, config)?;
            ensure!(
                !self.profile_secret(id).await?.is_empty(),
                "Enter a media API key"
            );
            library
                .profiles
                .iter_mut()
                .find(|p| p.id == *id)
                .unwrap()
                .config = config;
        }
        library.select(kind, id);
        self.save_media_library(&library).await?;
        self.library_view(&library).await
    }
    pub async fn delete_media_profile(&self, kind: MediaKind, id: &str) -> Result<MediaSettings> {
        let _guard = self.0.media_settings.lock().await;
        let mut library = self.media_library().await?;
        library.find(kind, id)?;
        self.0
            .secrets
            .set(&self.media_profile_key(id).await?, "")
            .map_err(|_| anyhow::anyhow!("Could not remove media API key"))?;
        library.profiles.retain(|p| p.id != id);
        if library.selected(kind) == Some(id) {
            library.select(kind, None);
        }
        self.save_media_library(&library).await?;
        self.library_view(&library).await
    }
    /// Compatibility entry point for clients using a single assigned slot.
    pub async fn save_media_model(
        &self,
        kind: MediaKind,
        config: MediaConfiguration,
        api_key: Option<String>,
    ) -> Result<MediaProfile> {
        let _guard = self.0.media_settings.lock().await;
        let mut library = self.media_library().await?;
        let id = library.selected(kind).map(str::to_owned);
        let label = id
            .as_deref()
            .and_then(|id| library.find(kind, id).ok())
            .map(|p| p.label.clone())
            .unwrap_or_else(|| {
                if config.model.trim().is_empty() {
                    kind.key().into()
                } else {
                    config.model.trim().into()
                }
            });
        self.put_media_profile(
            &mut library,
            kind,
            id.as_deref(),
            label,
            config,
            api_key,
            true,
        )
        .await
    }
    pub(crate) async fn adopt_media_profile(
        &self,
        import: MediaImport,
    ) -> Result<Option<MediaProfile>> {
        let _guard = self.0.media_settings.lock().await;
        let mut library = self.media_library().await?;
        let MediaImport {
            kind,
            source_id,
            label,
            mut config,
            api_key,
            assigned,
        } = import;
        ensure!(
            !source_id.trim().is_empty() && !source_id.chars().any(char::is_control),
            "Invalid source media profile ID"
        );
        let source = (kind, source_id);
        if library.imported.contains(&source) {
            return Ok(None);
        }
        // A native save or deselection wins even if it happened after preview.
        // Unassigned profiles are retained without supplying generation tools.
        let select = assigned && !library.initialized.contains(&kind);
        config.enabled = select && api_key.as_ref().is_some_and(|key| !key.trim().is_empty());
        library.imported.push(source);
        self.put_media_profile(
            &mut library,
            kind,
            None,
            label,
            config,
            Some(api_key.unwrap_or_default()),
            select,
        )
        .await
        .map(Some)
    }
    async fn configured_media(
        &self,
        kind: MediaKind,
        config: MediaConfiguration,
        key: String,
        session: &str,
    ) -> Configured {
        let mut proxy = crate::network::route(&config.proxy);
        crate::network::route_model(&mut proxy, &crate::network::load(&self.0.store).await);
        match kind {
            MediaKind::Image => Configured::Image(
                GenerateImageTool::new(config.api_url, key, config.model, proxy)
                    .with_options(config.image)
                    .with_session_id(session),
            ),
            MediaKind::Video => Configured::Video(
                GenerateVideoTool::new(config.api_url, key, config.model, proxy)
                    .with_options(config.video)
                    .with_session_id(session),
            ),
        }
    }
    pub async fn test_media_profile(
        &self,
        kind: MediaKind,
        id: Option<String>,
        config: MediaConfiguration,
        api_key: Option<String>,
    ) -> Result<()> {
        let config = checked(kind, config)?;
        ensure!(!config.model.is_empty(), "Enter a media model ID");
        let key = {
            let _guard = self.0.media_settings.lock().await;
            if let Some(id) = &id {
                self.media_library().await?.find(kind, id)?;
            }
            match api_key.filter(|key| !key.trim().is_empty()) {
                Some(key) => key,
                None => match id {
                    Some(id) => self.profile_secret(&id).await?,
                    None => String::new(),
                },
            }
        };
        ensure!(!key.is_empty(), "Enter a media API key");
        let tool = self
            .configured_media(kind, config, key.clone(), "media-settings-test")
            .await;
        tool.test()
            .await
            .map_err(|error| anyhow::anyhow!(error.replace(&key, "[redacted]")))
    }
    pub async fn test_media_model(
        &self,
        kind: MediaKind,
        config: MediaConfiguration,
        api_key: Option<String>,
    ) -> Result<()> {
        let id = {
            let _guard = self.0.media_settings.lock().await;
            self.media_library()
                .await?
                .selected(kind)
                .map(str::to_owned)
        };
        self.test_media_profile(kind, id, config, api_key).await
    }
    pub(crate) async fn media_tools(&self, session: &str) -> Vec<Box<dyn Tool>> {
        let _guard = self.0.media_settings.lock().await;
        let mut tools = Vec::new();
        let library = match self.media_library().await {
            Ok(library) => library,
            Err(error) => {
                tracing::warn!(%error, "Media profiles are unavailable");
                return tools;
            }
        };
        for kind in MediaKind::ALL {
            let loaded = async {
                let Some(id) = library.selected(kind) else {
                    return Ok(None);
                };
                let config = library.find(kind, id)?.config.clone();
                if !config.enabled {
                    return Ok(None);
                }
                let config = checked(kind, config)?;
                let key = self.profile_secret(id).await?;
                ensure!(!key.is_empty(), "Media API key is missing");
                Ok::<_, anyhow::Error>(Some(
                    self.configured_media(kind, config, key, session)
                        .await
                        .tool(),
                ))
            }
            .await;
            match loaded {
                Ok(Some(tool)) => tools.push(tool),
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(kind = kind.key(), %error, "Media generation is unavailable")
                }
            }
        }
        tools
    }
}
