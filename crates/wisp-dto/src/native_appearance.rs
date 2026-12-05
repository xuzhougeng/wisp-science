//! Native appearance values shared by migration and the desktop. No renderer dependencies.
use serde::{Deserialize, Serialize};

pub const LIGHT_PALETTES: &[&str] = &["paper", "codex", "github", "catppuccin", "everforest"];
pub const DARK_PALETTES: &[&str] = &["charcoal", "codex", "github", "catppuccin", "gruvbox"];

/// None means the bundled font size. An explicit zero is different: legacy
/// appearance sliders allow it, while early native preferences used `0` for reset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Option<f32>", into = "Option<f32>")]
pub struct FontSize(Option<f32>);

impl TryFrom<Option<f32>> for FontSize {
    type Error = &'static str;
    fn try_from(value: Option<f32>) -> Result<Self, Self::Error> {
        match value {
            None => Ok(Self::default()),
            Some(value) => Self::pixels(value).ok_or("Font size must be between 0 and 30"),
        }
    }
}
impl From<FontSize> for Option<f32> {
    fn from(value: FontSize) -> Self {
        value.value()
    }
}

impl FontSize {
    pub fn pixels(value: f32) -> Option<Self> {
        (value.is_finite() && (0.0..=30.0).contains(&value)).then_some(Self(Some(value)))
    }
    pub fn value(self) -> Option<f32> {
        self.0
    }
    pub fn saved(self) -> String {
        match self.0 {
            Some(0.) => "px:0".into(),
            Some(value) => value.to_string(),
            None => "0".into(),
        }
    }
    pub fn from_saved(value: &str) -> Self {
        let value = value.trim();
        let (value, explicit) = value
            .strip_prefix("px:")
            .map_or((value, false), |v| (v, true));
        let Some(value) = value.parse::<f32>().ok().filter(|v| explicit || *v != 0.) else {
            return Self::default();
        };
        Self::pixels(value).unwrap_or_default()
    }
    pub fn step(self, by: f32) -> Self {
        if by == 0. {
            return Self::default();
        }
        Self::pixels((self.0.unwrap_or(14.) + by).clamp(0., 30.)).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_font_size_keeps_legacy_resets_and_explicit_zero_distinct() {
        for old in ["", "0", "0.0", "-1", "31", "NaN", "inf", "bad"] {
            assert_eq!(FontSize::from_saved(old), FontSize::default(), "{old}");
        }
        for value in [0., 1., 8., 14., 15.5, 24., 30.] {
            let size = FontSize::pixels(value).unwrap();
            assert_eq!(FontSize::from_saved(&size.saved()), size);
        }
        assert_eq!(FontSize::pixels(0.).unwrap().saved(), "px:0");
        assert_eq!(FontSize::default().saved(), "0");
    }
    #[test]
    fn native_font_size_json_rejects_invalid_values() {
        for raw in ["-1", "31", "1000000", "\"14\""] {
            assert!(serde_json::from_str::<FontSize>(raw).is_err(), "{raw}");
        }
        assert_eq!(
            serde_json::from_str::<FontSize>("null").unwrap(),
            FontSize::default()
        );
        assert_eq!(
            serde_json::from_str::<FontSize>("0").unwrap().value(),
            Some(0.)
        );
    }
    #[test]
    fn native_font_size_steps_cover_the_legacy_slider_and_reset() {
        assert_eq!(FontSize::default().step(1.).value(), Some(15.));
        assert_eq!(FontSize::pixels(0.).unwrap().step(-1.).value(), Some(0.));
        assert_eq!(FontSize::pixels(30.).unwrap().step(1.).value(), Some(30.));
        assert_eq!(FontSize::pixels(30.).unwrap().step(0.), FontSize::default());
    }
}
