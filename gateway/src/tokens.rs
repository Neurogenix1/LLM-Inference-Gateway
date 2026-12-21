use std::fmt;
use std::path::Path;

use tokenizers::Tokenizer;

/// Counts tokens in a piece of text.
///
/// Implementations must be cheap to share across requests and safe to call from
/// Tokio's blocking thread pool (`spawn_blocking`).
pub trait TokenCounter: Send + Sync {
    fn count(&self, text: &str) -> usize;
}

/// Fallback counter used when `TOKENIZER_PATH` is unset: characters divided by
/// four, rounded up. It is intentionally model-agnostic and cheap; the gateway
/// reports estimation error so operators can see how far off it is.
#[derive(Debug, Default, Clone, Copy)]
pub struct ApproxCounter;

impl TokenCounter for ApproxCounter {
    fn count(&self, text: &str) -> usize {
        approx_count(text)
    }
}

/// Exact counter backed by a Hugging Face `tokenizer.json` loaded from
/// `TOKENIZER_PATH`.
pub struct HfTokenCounter {
    tokenizer: Tokenizer,
}

impl HfTokenCounter {
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, TokenCounterError> {
        let path = path.as_ref();
        let tokenizer = Tokenizer::from_file(path).map_err(|error| {
            TokenCounterError(format!(
                "failed to load TOKENIZER_PATH {:?}: {error}",
                path.display().to_string()
            ))
        })?;
        Ok(Self { tokenizer })
    }
}

impl TokenCounter for HfTokenCounter {
    fn count(&self, text: &str) -> usize {
        // We add message overhead explicitly in the prompt-token formula, so
        // the tokenizer must not add its own special tokens per message.
        match self.tokenizer.encode(text, false) {
            Ok(encoding) => encoding.get_ids().len(),
            Err(error) => {
                // The trait returns a plain usize and request handling must not
                // fail because of an encoding hiccup; fall back to the estimate
                // and make the failure visible in logs.
                tracing::warn!(%error, "tokenizer encode failed; using approximate token count");
                approx_count(text)
            }
        }
    }
}

fn approx_count(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenCounterError(String);

impl fmt::Display for TokenCounterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TokenCounterError {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn approx_counter_rounds_up_characters_divided_by_four() {
        let counter = ApproxCounter;
        assert_eq!(counter.count(""), 0);
        assert_eq!(counter.count("a"), 1);
        assert_eq!(counter.count("abcd"), 1);
        assert_eq!(counter.count("abcde"), 2);
        // Characters, not UTF-8 bytes: "é" is two bytes but one char.
        assert_eq!(counter.count("ééééé"), 2);
    }

    #[test]
    fn hf_counter_loads_tokenizer_file_and_counts_tokens() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "gateway-test-tokenizer-{}-{unique}.json",
            std::process::id()
        ));

        // Minimal WordLevel tokenizer: whitespace pre-tokenization, two known
        // words, and an unknown token fallback.
        let tokenizer_json = r#"{
            "version": "1.0",
            "truncation": null,
            "padding": null,
            "added_tokens": [],
            "normalizer": null,
            "pre_tokenizer": {"type": "Whitespace"},
            "post_processor": null,
            "decoder": null,
            "model": {
                "type": "WordLevel",
                "vocab": {"hello": 0, "world": 1, "[UNK]": 2},
                "unk_token": "[UNK]"
            }
        }"#;
        fs::write(&path, tokenizer_json).expect("write temporary tokenizer");

        let counter = HfTokenCounter::from_file(&path).expect("load temporary tokenizer");
        let result = (counter.count("hello world"), counter.count("hello unknown"));
        let _ = fs::remove_file(&path);

        assert_eq!(result, (2, 2));
    }
}
