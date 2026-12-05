//! Shared configuration for image and video generation; no host or renderer dependencies.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Image,
    Video,
}

impl MediaKind {
    pub const ALL: [Self; 2] = [Self::Image, Self::Video];
    pub fn key(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
        }
    }
}

/// Non-secret configuration. Each media kind has its own endpoint and key;
/// media models never enter the conversation model picker.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaConfiguration {
    pub enabled: bool,
    pub api_url: String,
    pub model: String,
    pub proxy: String,
    pub image: ImageGenerationOptions,
    pub video: VideoGenerationOptions,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaProfile {
    /// Stable saved identity; empty when no profile is selected.
    pub id: String,
    pub label: String,
    pub config: MediaConfiguration,
    pub has_api_key: bool,
    pub problem: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaLibraryProfile {
    pub kind: MediaKind,
    pub profile: MediaProfile,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaSettings {
    pub image: MediaProfile,
    pub video: MediaProfile,
    pub profiles: Vec<MediaLibraryProfile>,
}

impl MediaSettings {
    pub fn profile(&self, kind: MediaKind) -> &MediaProfile {
        match kind {
            MediaKind::Image => &self.image,
            MediaKind::Video => &self.video,
        }
    }
}

pub use crate::{
    is_gemini_image_model, is_gemini_provider, is_grok_imagine_model, is_image_generation_model,
    is_video_generation_model, GEMINI_IMAGE_ASPECT_RATIOS, GEMINI_IMAGE_RESOLUTIONS,
    VIDEO_ASPECT_RATIOS, VIDEO_DURATION_MAX_SECS, VIDEO_DURATION_MIN_SECS, VIDEO_RESOLUTIONS,
};
pub const VIDEO_GENERATION_UNSUPPORTED: &str = "Video generation currently supports xAI grok-imagine-video, grok-imagine-video-1.5, and grok-imagine-video-1.5-preview.";
pub fn model_id_tail(model: &str) -> &str {
    let model = model.trim();
    model.rsplit('/').next().unwrap_or(model)
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageGenerationOptions {
    pub provider: String,
    pub user_agent: String,
    pub send_user_agent: bool,
    pub send_session_id: Option<bool>,
    pub session_header_name: String,
    pub size: String,
    pub quality: String,
    pub aspect_ratio: String,
    pub resolution: String,
}

impl Default for ImageGenerationOptions {
    fn default() -> Self {
        Self {
            provider: String::new(),
            user_agent: String::new(),
            send_user_agent: true,
            send_session_id: None,
            session_header_name: String::new(),
            size: String::new(),
            quality: String::new(),
            aspect_ratio: String::new(),
            resolution: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoGenerationOptions {
    pub user_agent: String,
    pub send_user_agent: bool,
    pub send_session_id: Option<bool>,
    pub session_header_name: String,
    pub duration_secs: u32,
    pub aspect_ratio: String,
    pub resolution: String,
}

impl Default for VideoGenerationOptions {
    fn default() -> Self {
        Self {
            user_agent: String::new(),
            send_user_agent: true,
            send_session_id: None,
            session_header_name: String::new(),
            duration_secs: 5,
            aspect_ratio: "16:9".into(),
            resolution: "720p".into(),
        }
    }
}
