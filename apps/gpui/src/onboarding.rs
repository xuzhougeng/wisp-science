//! The first-run guide: what it shows on each step, what its main button
//! says, and the providers its model step sets up with one key.
use crate::i18n::{fill, tr};
use wisp_server::desktop::{ModelFields, ModelInput, ModelSettings};

/// Welcome, what Wisp can do, a model, the tools on this computer.
pub const STEPS: usize = 4;
/// The step that sets up a model.
pub const MODEL: usize = 2;
/// Where a DeepSeek key is made.
pub const DEEPSEEK_KEYS: &str = "https://platform.deepseek.com/api_keys";

/// The providers the model step sets up from one pasted key, named as in
/// `settings::PRESETS`, and the page where each one's keys are made.
/// DeepSeek comes first and is chosen at the start, as in the WebView's
/// guide; its key sets up two models. Any other provider, or a model the
/// presets do not name, is added in Settings, Models.
pub const PROVIDERS: [(&str, &str); 3] = [
    ("DeepSeek", DEEPSEEK_KEYS),
    ("Kimi", "https://platform.kimi.com/console/api-keys"),
    ("GLM", "https://bigmodel.cn/usercenter/proj-mgmt/apikeys"),
];

/// Whether provider `index` is DeepSeek, whose key the host sets up
/// itself.
pub fn is_deepseek(index: usize) -> bool {
    index == 0
}

/// The preset of provider `index`: its name, address and model.
fn preset(index: usize) -> Option<(&'static str, &'static str, &'static str)> {
    let (name, _) = PROVIDERS.get(index)?;
    crate::settings::PRESETS
        .iter()
        .find(|(label, _, model)| label == name && !model.is_empty())
        .copied()
}

/// What the model step says about provider `index`: where its key comes
/// from and which model it becomes.
pub fn provider_note(index: usize) -> String {
    let name = PROVIDERS.get(index).map_or("", |(name, _)| name);
    if is_deepseek(index) {
        return tr(
            "Open the DeepSeek console, sign in, create a key and copy it. Paste it \
             here: deepseek-v4-flash becomes the default, with deepseek-v4-pro for \
             heavier work. The key is kept in the system keychain, not in the project.",
        )
        .into();
    }
    let model = preset(index).map_or("", |(_, _, model)| model);
    fill(
        tr(
            "Open the {0} console, sign in, create a key and copy it. Paste it here: \
            {1} becomes the default. The key is kept in the system keychain, not in \
            the project.",
        ),
        &[&name, &model],
    )
}

/// The model a key for provider `index` saves, for any provider but
/// DeepSeek: the preset's address and model, its limits from the model
/// catalog.
pub fn model_input(index: usize, key: &str) -> Option<ModelInput> {
    if is_deepseek(index) {
        return None;
    }
    let (name, url, model) = preset(index)?;
    Some(ModelInput {
        id: None,
        name: name.into(),
        fields: ModelFields {
            provider: "openai".into(),
            api_url: url.into(),
            model: model.into(),
            ..ModelFields::default()
        },
        api_key: Some(key.trim().to_owned()),
    })
}

/// The model just saved for provider `index`, to make it the default: the
/// last saved one with its address and model.
pub fn saved_model(settings: &ModelSettings, index: usize) -> Option<String> {
    let (_, url, model) = preset(index)?;
    settings
        .profiles
        .iter()
        .rev()
        .find(|profile| profile.fields.api_url == url && profile.fields.model == model)
        .map(|profile| profile.id.clone())
}

pub fn title(step: usize) -> &'static str {
    match step {
        0 => tr("Welcome to Wisp Science"),
        1 => tr("What Wisp can do"),
        MODEL => tr("Set up your model"),
        _ => tr("Tools on this computer"),
    }
}

/// The main button: on through the steps, "later" when the model step is
/// left empty, and a start on the last.
pub fn next_label(step: usize, key_typed: bool, model_settable: bool) -> &'static str {
    if step + 1 >= STEPS {
        tr("Get started")
    } else if step == MODEL && model_settable && !key_typed {
        tr("Set up later")
    } else {
        tr("Next")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_main_button_says_what_pressing_it_does() {
        assert_eq!(next_label(0, false, true), "Next");
        assert_eq!(next_label(MODEL, false, true), "Set up later");
        assert_eq!(next_label(MODEL, true, true), "Next");
        // With the model set by the environment there is nothing to put off.
        assert_eq!(next_label(MODEL, false, false), "Next");
        assert_eq!(next_label(STEPS - 1, false, true), "Get started");
        assert_eq!(title(MODEL), "Set up your model");
        assert_eq!(title(STEPS - 1), "Tools on this computer");
    }

    #[test]
    fn the_model_step_sets_up_each_provider_it_offers_from_its_preset() {
        // DeepSeek is set up by the host, with two models.
        assert!(is_deepseek(0));
        assert!(model_input(0, "sk-1").is_none());
        assert!(provider_note(0).contains("deepseek-v4-pro"));
        for index in 1..PROVIDERS.len() {
            let (name, keys) = PROVIDERS[index];
            assert!(keys.starts_with("https://"), "{name}");
            let input = model_input(index, " sk-2 ").unwrap();
            let (_, url, model) = crate::settings::PRESETS
                .iter()
                .find(|(label, _, _)| *label == name)
                .copied()
                .unwrap();
            assert_eq!(input.id, None);
            assert_eq!(input.name, name);
            assert_eq!(input.fields.provider, "openai");
            assert_eq!(input.fields.api_url, url);
            assert_eq!(input.fields.model, model);
            assert!(!model.is_empty(), "{name} has no model to set up");
            // Limits come from the model catalog.
            assert_eq!(input.fields.max_context, "");
            assert_eq!(input.fields.max_tokens, "");
            assert_eq!(input.api_key.as_deref(), Some("sk-2"));
            let note = provider_note(index);
            assert!(note.contains(name) && note.contains(model), "{note}");
        }
        assert!(model_input(PROVIDERS.len(), "sk").is_none());
    }

    #[test]
    fn settings_open_by_themselves_only_when_the_guide_does_not_show() {
        // The guide covered the Models page that opened behind it.
        let view = include_str!("workspace/onboarding_view.rs");
        let check = &view[view.find("fn check_onboarding").unwrap()..];
        let check = &check[..check.find("\n    }\n").unwrap()];
        assert!(check.contains("this.load_model_settings(done, window, cx)"));
        assert!(!include_str!("workspace.rs").contains("load_model_settings(true"));
    }

    #[test]
    fn the_model_the_guide_saved_becomes_the_default() {
        use wisp_server::desktop::{ModelProfile, ModelSource};
        let profile = |id: &str, url: &str, model: &str| ModelProfile {
            id: id.into(),
            name: model.into(),
            fields: ModelFields {
                api_url: url.into(),
                model: model.into(),
                ..ModelFields::default()
            },
            has_api_key: true,
            is_default: false,
            problem: None,
            sees: false,
        };
        let (_, url, model) = preset(1).unwrap();
        let settings = ModelSettings {
            profiles: vec![
                profile("old", url, model),
                profile("other", "https://example.org/v1", model),
                profile("new", url, model),
            ],
            source: ModelSource::Saved,
            magpie: None,
        };
        assert_eq!(saved_model(&settings, 1).as_deref(), Some("new"));
        assert_eq!(saved_model(&settings, 2), None);
    }
}
