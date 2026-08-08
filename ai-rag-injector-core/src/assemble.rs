// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Salesforce, Inc.

//! Assembly stage: gated chunks → a single context string ready to inject.
//!
//! Owns the two knobs that shape the injected block:
//! - `maxContextTokens` — a budget cap. We estimate tokens with the common
//!   ~4-chars-per-token heuristic (no tokenizer dependency in wasm) and
//!   include whole chunks until the next one would overflow, so we never
//!   split a chunk mid-sentence.
//! - `contextTemplate` — an operator string with `{context}` and
//!   `{citations}` placeholders. Defaults to a compact instruction block.

use crate::store::Chunk;

/// ~4 characters per token is the standard rough heuristic for English
/// GPT-style BPE. Good enough for a budget guardrail; we never need exact
/// token counts, only "stop before we blow the budget".
const CHARS_PER_TOKEN: usize = 4;

pub const DEFAULT_TEMPLATE: &str = "Use the following retrieved context to answer the user. \
If the context is insufficient, say so.\n\n{context}";

#[derive(Debug, Clone)]
pub struct AssembleConfig {
    /// 0 = unlimited.
    pub max_context_tokens: usize,
    pub template: String,
    /// Emit a `Sources:` citation list built from each chunk's metadata.
    pub citations: bool,
    /// Metadata field to use as a citation label (e.g. `source`, `title`,
    /// `url`). Falls back to the chunk id when absent.
    pub citation_field: String,
}

impl Default for AssembleConfig {
    fn default() -> Self {
        Self {
            max_context_tokens: 0,
            template: DEFAULT_TEMPLATE.to_string(),
            citations: false,
            citation_field: "source".to_string(),
        }
    }
}

/// The rendered result. `text` is empty when no chunks survived the token
/// budget — the caller injects nothing in that case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assembled {
    pub text: String,
    pub used_chunks: usize,
}

fn est_tokens(s: &str) -> usize {
    s.len().div_ceil(CHARS_PER_TOKEN)
}

/// Select chunks that fit the token budget (whole chunks only, in rank
/// order), render the `{context}` and `{citations}` placeholders.
pub fn assemble(chunks: &[Chunk], cfg: &AssembleConfig) -> Assembled {
    if chunks.is_empty() {
        return Assembled { text: String::new(), used_chunks: 0 };
    }

    let budget = cfg.max_context_tokens;
    let mut selected: Vec<&Chunk> = Vec::new();
    let mut used = 0usize;
    for c in chunks {
        let cost = est_tokens(&c.text);
        if budget != 0 && used + cost > budget {
            break;
        }
        used += cost;
        selected.push(c);
    }

    if selected.is_empty() {
        return Assembled { text: String::new(), used_chunks: 0 };
    }

    let context = selected
        .iter()
        .enumerate()
        .map(|(i, c)| format!("[{}] {}", i + 1, c.text.trim()))
        .collect::<Vec<_>>()
        .join("\n\n");

    let citations = if cfg.citations {
        let list = selected
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let label = c
                    .metadata
                    .get(&cfg.citation_field)
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| c.id.clone());
                format!("[{}] {}", i + 1, label)
            })
            .collect::<Vec<_>>()
            .join("\n");
        format!("\n\nSources:\n{list}")
    } else {
        String::new()
    };

    let text = cfg
        .template
        .replace("{context}", &context)
        .replace("{citations}", &citations);

    Assembled { text, used_chunks: selected.len() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chunk(id: &str, text: &str, source: &str) -> Chunk {
        Chunk {
            id: id.into(),
            score: 0.9,
            text: text.into(),
            metadata: json!({ "source": source }),
        }
    }

    #[test]
    fn empty_chunks_yield_empty() {
        let a = assemble(&[], &AssembleConfig::default());
        assert!(a.text.is_empty());
        assert_eq!(a.used_chunks, 0);
    }

    #[test]
    fn default_template_wraps_context() {
        let a = assemble(&[chunk("1", "the sky is blue", "s1")], &AssembleConfig::default());
        assert!(a.text.contains("[1] the sky is blue"));
        assert!(a.text.contains("retrieved context"));
        assert_eq!(a.used_chunks, 1);
    }

    #[test]
    fn token_budget_includes_whole_chunks_only() {
        // Each text ~ 40 chars => ~10 tokens. Budget 12 => only the first fits.
        let chunks = vec![
            chunk("1", &"a".repeat(40), "s1"),
            chunk("2", &"b".repeat(40), "s2"),
        ];
        let cfg = AssembleConfig { max_context_tokens: 12, ..Default::default() };
        let a = assemble(&chunks, &cfg);
        assert_eq!(a.used_chunks, 1);
        assert!(a.text.contains(&"a".repeat(40)));
        assert!(!a.text.contains(&"b".repeat(40)));
    }

    #[test]
    fn zero_budget_means_unlimited() {
        let chunks = vec![
            chunk("1", &"a".repeat(400), "s1"),
            chunk("2", &"b".repeat(400), "s2"),
        ];
        let a = assemble(&chunks, &AssembleConfig::default());
        assert_eq!(a.used_chunks, 2);
    }

    #[test]
    fn citations_render_from_metadata() {
        let cfg = AssembleConfig {
            citations: true,
            template: "{context}{citations}".into(),
            ..Default::default()
        };
        let a = assemble(&[chunk("c1", "text", "doc-A.pdf")], &cfg);
        assert!(a.text.contains("Sources:"));
        assert!(a.text.contains("[1] doc-A.pdf"));
    }

    #[test]
    fn citations_fall_back_to_id() {
        let cfg = AssembleConfig {
            citations: true,
            citation_field: "missing".into(),
            template: "{context}{citations}".into(),
            ..Default::default()
        };
        let a = assemble(&[chunk("point-42", "text", "doc-A.pdf")], &cfg);
        assert!(a.text.contains("[1] point-42"));
    }
}
