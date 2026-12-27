//! The model providers the app offers, as in the Mac app
//! (`BrainLaunch.providers`), and what the brain's process gets of the keys.

use std::collections::BTreeMap;

/// The ChatGPT plan, through the Codex CLI the user installed and signed in
/// with (`providers/chatgpt.py`): Freefall never sees the sign-in.
pub const PLAN: &str = "chatgpt";

pub struct Provider {
    pub name: &'static str,
    /// The brain's spec prefix, and what the settings store.
    pub vendor: &'static str,
    /// The environment variable the brain reads the key from; the account in
    /// Credential Manager. None: no key needed.
    pub key: Option<&'static str>,
    pub model: &'static str,
    pub hint: &'static str,
    /// Where to make a key.
    pub url: Option<&'static str>,
}

pub const PROVIDERS: [Provider; 8] = [
    Provider {
        name: "Demo",
        vendor: "fake",
        key: None,
        model: "demo",
        hint: "A scripted model for a first look: no key, no network. It never acts.",
        url: None,
    },
    Provider {
        name: "ChatGPT plan (Codex)",
        vendor: PLAN,
        key: None,
        model: "default",
        hint: "Uses your own ChatGPT subscription through the Codex CLI, with no API key.",
        url: Some("https://developers.openai.com/codex/cli"),
    },
    Provider {
        name: "OpenRouter",
        vendor: "openrouter",
        key: Some("OPENROUTER_API_KEY"),
        model: "anthropic/claude-haiku-5.5",
        hint: "One key for many models.",
        url: Some("https://openrouter.ai/keys"),
    },
    Provider {
        name: "OpenAI",
        vendor: "openai",
        key: Some("OPENAI_API_KEY"),
        model: "gpt-6-luna",
        hint: "Uses your OpenAI API account.",
        url: Some("https://platform.openai.com/api-keys"),
    },
    Provider {
        name: "Anthropic",
        vendor: "anthropic",
        key: Some("ANTHROPIC_API_KEY"),
        model: "claude-haiku-5-5",
        hint: "Uses your Anthropic API account. Anthropic does not let other apps use a Claude plan.",
        url: Some("https://console.anthropic.com/settings/keys"),
    },
    Provider {
        name: "Gemini",
        vendor: "gemini",
        key: Some("GEMINI_API_KEY"),
        model: "gemini-3.1-flash-lite",
        hint: "Uses your Google AI Studio account.",
        url: Some("https://aistudio.google.com/apikey"),
    },
    Provider {
        name: "DeepSeek",
        vendor: "deepseek",
        key: Some("DEEPSEEK_API_KEY"),
        model: "deepseek-flash",
        hint: "Uses your DeepSeek API account.",
        url: Some("https://platform.deepseek.com/api_keys"),
    },
    Provider {
        name: "Local (Ollama)",
        vendor: "ollama",
        key: None,
        model: "qwen3-vl:4b-instruct",
        hint: "Runs on this PC with Ollama: no key, and the screen stays here.",
        url: Some("https://ollama.com/download"),
    },
];

/// The provider saved as `vendor`; an unknown one is the Demo.
pub fn by_vendor(vendor: &str) -> &'static Provider {
    PROVIDERS.iter().find(|p| p.vendor == vendor).unwrap_or(&PROVIDERS[0])
}

impl Provider {
    /// Replays a script without looking at the screen: it may never act.
    pub fn scripted(&self) -> bool {
        self.vendor == "fake"
    }

    pub fn spec(&self, model: Option<&str>) -> String {
        let model = model.map(str::trim).filter(|m| !m.is_empty() && !self.scripted());
        format!("{}:{}", self.vendor, model.unwrap_or(self.model))
    }
}

/// Whether an inherited variable may carry a model key. The app names only
/// the companies whose key is saved in it, so its brain gets no other.
pub fn is_key_variable(name: &str) -> bool {
    name.to_ascii_uppercase().ends_with("_API_KEY")
}

/// The accounts to hand to the brain: the chosen provider's, and OpenAI's
/// when the user picked it to transcribe. Other saved keys stay where they are.
pub fn accounts(provider: &Provider, voice: &str) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = provider.key.into_iter().collect();
    if voice == "openai" && !out.contains(&"OPENAI_API_KEY") {
        out.push("OPENAI_API_KEY");
    }
    out
}

/// The brain's speech-to-text spec for the Voice setting.
pub fn stt_spec(voice: &str) -> &str {
    match voice {
        "openai" => "openai:gpt-4o-mini-transcribe",
        "parakeet:v3" => "parakeet:v3",
        _ => "off",
    }
}

/// `FREEFALL_APP_KEYS`: which keys were given, names only.
pub fn key_names(keys: &BTreeMap<String, String>) -> String {
    keys.keys().cloned().collect::<Vec<_>>().join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_use_the_saved_model_or_the_default() {
        assert_eq!(by_vendor("openai").spec(None), "openai:gpt-6-luna");
        assert_eq!(by_vendor("openai").spec(Some("  ")), "openai:gpt-6-luna");
        assert_eq!(by_vendor("openrouter").spec(Some("a/b")), "openrouter:a/b");
        assert_eq!(
            by_vendor("fake").spec(Some("other")),
            "fake:demo",
            "the Demo has one script"
        );
        assert_eq!(by_vendor(PLAN).spec(None), "chatgpt:default");
        assert!(accounts(by_vendor(PLAN), "off").is_empty(), "no key goes along");
        assert_eq!(by_vendor("gone").vendor, "fake");
    }

    #[test]
    fn only_the_keys_in_use_reach_the_brain() {
        assert_eq!(accounts(by_vendor("anthropic"), "off"), ["ANTHROPIC_API_KEY"]);
        assert_eq!(
            accounts(by_vendor("anthropic"), "openai"),
            ["ANTHROPIC_API_KEY", "OPENAI_API_KEY"]
        );
        assert_eq!(accounts(by_vendor("openai"), "openai"), ["OPENAI_API_KEY"]);
        assert!(accounts(by_vendor("ollama"), "parakeet:v3").is_empty());
        assert!(is_key_variable("Some_Api_Key") && !is_key_variable("PATH"));
    }
}
