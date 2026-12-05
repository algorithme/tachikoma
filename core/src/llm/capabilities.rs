//! Which input and output modalities each model has, from an explicit JSON allowlist.
//!
//! Every entry declares non-empty `input` and `output` sets of `text`, `image`,
//! `audio` and `video` (OpenAI's model-card vocabulary). The file may describe
//! any model; [`require_model_support`] rejects, before any network use, a model
//! core cannot use: one without text input and text output, or one without image
//! input when the history has images.
//!
//! Clients use [`ModelCapabilities::bundled`] unless given another file. A
//! model without an entry inherits its provider's `default`. See
//! `resources/models/capabilities.json` and ADR 0002.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use serde::Deserialize;

use super::{LLMError, LLMMessage};

const BUNDLED: &str = include_str!("../../resources/models/capabilities.json");

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ModelCapabilities {
    openai: ProviderCapabilities,
    anthropic: ProviderCapabilities,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProviderCapabilities {
    default: Capabilities,
    models: BTreeMap<String, Capabilities>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    input: BTreeSet<Modality>,
    output: BTreeSet<Modality>,
}

/// A content type a model accepts as input or produces as output.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Modality {
    Text,
    Image,
    Audio,
    Video,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelProvider {
    OpenAI,
    Anthropic,
}

impl ModelCapabilities {
    /// Load a capability file: a regular file (not a symbolic link) with no unknown fields.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, LLMError> {
        let path = path.as_ref();
        let metadata = fs::symlink_metadata(path)
            .map_err(|_| LLMError::Configuration("Could not read the model capability file."))?;
        if !metadata.is_file() {
            return Err(LLMError::Configuration(
                "The model capability file must be a regular file, not a symbolic link.",
            ));
        }
        let content = fs::read_to_string(path)
            .map_err(|_| LLMError::Configuration("Could not read the model capability file."))?;
        Self::parse(&content)
    }

    /// The capability file shipped with this crate.
    pub fn bundled() -> Self {
        Self::parse(BUNDLED).expect("the bundled model capability file is valid")
    }

    /// Whether the model accepts this input: its own entry when listed, otherwise the provider default.
    pub fn accepts(&self, provider: ModelProvider, model: &str, modality: Modality) -> bool {
        self.entry(provider, model).input.contains(&modality)
    }

    /// Whether the model produces this output, with the same lookup as [`Self::accepts`].
    pub fn produces(&self, provider: ModelProvider, model: &str, modality: Modality) -> bool {
        self.entry(provider, model).output.contains(&modality)
    }

    fn entry(&self, provider: ModelProvider, model: &str) -> &Capabilities {
        let provider = match provider {
            ModelProvider::OpenAI => &self.openai,
            ModelProvider::Anthropic => &self.anthropic,
        };
        provider.models.get(model).unwrap_or(&provider.default)
    }

    pub(crate) fn parse(content: &str) -> Result<Self, LLMError> {
        let capabilities: Self = serde_json::from_str(content).map_err(|_| {
            LLMError::Configuration(
                "The model capability file is not valid JSON with the required fields.",
            )
        })?;
        let incomplete = [&capabilities.openai, &capabilities.anthropic]
            .into_iter()
            .flat_map(|provider| std::iter::once(&provider.default).chain(provider.models.values()))
            .any(|entry| entry.input.is_empty() || entry.output.is_empty());
        if incomplete {
            return Err(LLMError::Configuration(
                "Every model capability entry must list at least one input and one output modality.",
            ));
        }
        Ok(capabilities)
    }
}

/// Reject a model core cannot use: one not declared for text input and text
/// output, or, when images appear anywhere in the history (earlier ones are
/// resent every turn), one not declared for image input. Call before any network use.
pub fn require_model_support(
    capabilities: &ModelCapabilities,
    provider: ModelProvider,
    model: &str,
    messages: &[LLMMessage],
) -> Result<(), LLMError> {
    if !capabilities.accepts(provider, model, Modality::Text)
        || !capabilities.produces(provider, model, Modality::Text)
    {
        return Err(LLMError::Configuration(
            "The selected model is not configured for text input and output, which core requires.",
        ));
    }
    let has_image = messages.iter().any(
        |message| matches!(message, LLMMessage::User(content) if content.images().next().is_some()),
    );
    if has_image && !capabilities.accepts(provider, model, Modality::Image) {
        return Err(LLMError::UnsupportedImageInput);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::llm::{ContentPart, ImageInput, UserContent};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .join(format!("tachikoma-capabilities-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const CUSTOM: &str = r#"{
        "anthropic": {"default": {"input": ["text"], "output": ["text"]},
                      "models": {"vision": {"input": ["text", "image"], "output": ["text"]},
                                 "eyes": {"input": ["image"], "output": ["text"]}}},
        "openai": {"default": {"input": ["text", "image"], "output": ["text"]},
                   "models": {"blind": {"input": ["text"], "output": ["text"]},
                              "painter": {"input": ["text"], "output": ["image"]}}}
    }"#;

    const TEXT_ERROR: LLMError = LLMError::Configuration(
        "The selected model is not configured for text input and output, which core requires.",
    );

    #[test]
    fn bundled_file_parses() {
        let bundled = ModelCapabilities::bundled();
        assert!(bundled.accepts(ModelProvider::Anthropic, "any-claude", Modality::Image));
        assert!(bundled.produces(ModelProvider::Anthropic, "any-claude", Modality::Text));
    }

    #[test]
    fn model_entries_override_the_provider_default() {
        let caps = ModelCapabilities::parse(CUSTOM).unwrap();
        assert!(caps.accepts(ModelProvider::Anthropic, "vision", Modality::Image));
        assert!(!caps.accepts(ModelProvider::Anthropic, "unknown", Modality::Image));
        assert!(!caps.accepts(ModelProvider::OpenAI, "blind", Modality::Image));
        assert!(caps.accepts(ModelProvider::OpenAI, "unknown", Modality::Image));
        assert!(caps.accepts(ModelProvider::OpenAI, "blind", Modality::Text));
        assert!(!caps.produces(ModelProvider::OpenAI, "painter", Modality::Text));
        assert!(caps.produces(ModelProvider::OpenAI, "unknown", Modality::Text));
    }

    #[test]
    fn entries_can_declare_any_listed_modality() {
        let caps = ModelCapabilities::parse(
            r#"{"anthropic": {"default": {"input": ["text"], "output": ["text"]}, "models": {}},
                "openai": {"default": {"input": ["text"], "output": ["text"]},
                           "models": {"studio": {"input": ["audio", "video"], "output": ["image"]}}}}"#,
        )
        .unwrap();
        assert!(caps.accepts(ModelProvider::OpenAI, "studio", Modality::Audio));
        assert!(caps.accepts(ModelProvider::OpenAI, "studio", Modality::Video));
        assert!(caps.produces(ModelProvider::OpenAI, "studio", Modality::Image));
    }

    #[test]
    fn invalid_files_are_configuration_errors() {
        let text = r#"{"input": ["text"], "output": ["text"]}"#;
        let document = |anthropic_default: &str, extra: &str| {
            format!(
                r#"{{"anthropic": {{"default": {anthropic_default}, "models": {{}}}}, "openai": {{"default": {text}, "models": {{}}}}{extra}}}"#
            )
        };
        // Positive control: each case below differs from this valid document in one way.
        assert!(ModelCapabilities::parse(&document(text, "")).is_ok());
        for invalid in [
            document(text, r#", "extra": 1"#),
            document(r#"{"input": ["text"]}"#, ""),
            document(r#"{"input": [], "output": ["text"]}"#, ""),
            document(r#"{"input": ["text"], "output": []}"#, ""),
            document(r#"{"input": ["text", "pdf"], "output": ["text"]}"#, ""),
            document(
                r#"{"input": ["text"], "output": ["text"], "tools": true}"#,
                "",
            ),
            format!(
                r#"{{"anthropic": {{"default": {text}}}, "openai": {{"default": {text}, "models": {{}}}}}}"#
            ),
        ] {
            assert!(
                matches!(
                    ModelCapabilities::parse(&invalid),
                    Err(LLMError::Configuration(_))
                ),
                "{invalid}"
            );
        }
    }

    #[test]
    fn file_loading_accepts_regular_files_only() {
        let dir = TempDir::new();
        let file = dir.0.join("capabilities.json");
        fs::write(&file, CUSTOM).unwrap();
        assert_eq!(
            ModelCapabilities::from_file(&file).unwrap(),
            ModelCapabilities::parse(CUSTOM).unwrap()
        );
        assert!(matches!(
            ModelCapabilities::from_file(&dir.0),
            Err(LLMError::Configuration(_))
        ));
        #[cfg(unix)]
        {
            let link = dir.0.join("link.json");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            assert!(matches!(
                ModelCapabilities::from_file(&link),
                Err(LLMError::Configuration(_))
            ));
        }
    }

    #[test]
    fn images_anywhere_in_history_need_a_capable_model() {
        let caps = ModelCapabilities::parse(CUSTOM).unwrap();
        let image = ImageInput::from_bytes(b"GIF89a....".to_vec()).unwrap();
        let history = [
            LLMMessage::User(UserContent::from(vec![ContentPart::Image(image)])),
            LLMMessage::User("Follow-up".into()),
        ];
        assert_eq!(
            require_model_support(&caps, ModelProvider::Anthropic, "unknown", &history),
            Err(LLMError::UnsupportedImageInput)
        );
        assert_eq!(
            require_model_support(&caps, ModelProvider::Anthropic, "vision", &history),
            Ok(())
        );
        assert_eq!(
            require_model_support(&caps, ModelProvider::Anthropic, "unknown", &history[1..]),
            Ok(())
        );
    }

    #[test]
    fn models_without_text_input_or_output_are_rejected_for_text_only_history() {
        let caps = ModelCapabilities::parse(CUSTOM).unwrap();
        let history = [LLMMessage::User("Draw a cat".into())];
        assert_eq!(
            require_model_support(&caps, ModelProvider::OpenAI, "painter", &history),
            Err(TEXT_ERROR)
        );
        assert_eq!(
            require_model_support(&caps, ModelProvider::Anthropic, "eyes", &history),
            Err(TEXT_ERROR)
        );
    }
}
