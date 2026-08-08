// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Salesforce, Inc.

//! Format-aware extraction of the *retrieval query* from an LLM request
//! body.
//!
//! Unlike a semantic cache (which canonicalizes the whole prompt into a
//! hash key), RAG retrieval keys on the **latest user turn** — the
//! question the caller is actually asking right now. Each provider shape
//! keeps its own notion of "the last user message"; this module knows all
//! six wire formats and returns a single query string plus the model and
//! stream flag.
//!
//! The six formats mirror the sibling `ai-semantic-cache` family so an
//! operator who tuned `promptExtractor` there can reuse the same value.

use serde_json::Value;

#[derive(Debug, Clone)]
pub struct Extracted {
    /// The retrieval query — the latest user turn's text.
    pub query: String,
    pub model: String,
    pub stream: bool,
}

#[derive(Debug)]
pub enum ExtractOutcome {
    Ok(Extracted),
    /// Body is structurally valid but carries no extractable user turn —
    /// forward as-is, no retrieval.
    Skip(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptExtractor {
    Openai,
    Anthropic,
    Cohere,
    Mistral,
    Bedrock,
    Vertex,
}

impl PromptExtractor {
    pub fn parse(s: &str) -> Result<Self, String> {
        Ok(match s {
            "openai" => PromptExtractor::Openai,
            "anthropic" => PromptExtractor::Anthropic,
            "cohere" => PromptExtractor::Cohere,
            "mistral" => PromptExtractor::Mistral,
            "bedrock" => PromptExtractor::Bedrock,
            "vertex" => PromptExtractor::Vertex,
            other => {
                return Err(format!(
                    "unknown promptExtractor: {other} (expected one of: \
                     openai, anthropic, cohere, mistral, bedrock, vertex)"
                ))
            }
        })
    }

    pub fn extract(&self, body: &Value) -> ExtractOutcome {
        match self {
            PromptExtractor::Openai => extract_openai(body),
            PromptExtractor::Anthropic => extract_anthropic(body),
            PromptExtractor::Cohere => extract_cohere(body),
            PromptExtractor::Mistral => extract_mistral(body),
            PromptExtractor::Bedrock => extract_bedrock(body),
            PromptExtractor::Vertex => extract_vertex(body),
        }
    }
}

/// Pull the text of the last message whose role is `user` from an
/// OpenAI/Anthropic/Mistral-style `messages[]` array. Falls back to the
/// last message of any role if no explicit user turn exists.
fn last_user_from_messages(messages: &[Value]) -> Option<String> {
    let mut last_any: Option<String> = None;
    let mut last_user: Option<String> = None;
    for m in messages {
        let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("");
        // content may be a plain string or an array of typed parts
        // (`[{"type":"text","text":"…"}]`).
        let content = m
            .get("content")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| {
                m.get("content")
                    .and_then(|v| v.as_array())
                    .map(|parts| {
                        parts
                            .iter()
                            .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .filter(|s| !s.is_empty())
            });
        if let Some(c) = content {
            if role == "user" {
                last_user = Some(c.clone());
            }
            last_any = Some(c);
        }
    }
    last_user.or(last_any)
}

fn extract_openai(body: &Value) -> ExtractOutcome {
    let model = match body.get("model").and_then(|v| v.as_str()) {
        Some(m) => m.to_string(),
        None => return ExtractOutcome::Skip("openai: missing `model`"),
    };
    let stream = body.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);
    let messages = match body.get("messages").and_then(|v| v.as_array()) {
        Some(m) if !m.is_empty() => m,
        _ => return ExtractOutcome::Skip("openai: empty or missing `messages`"),
    };
    match last_user_from_messages(messages) {
        Some(query) => ExtractOutcome::Ok(Extracted { query, model, stream }),
        None => ExtractOutcome::Skip("openai: no string-content messages"),
    }
}

fn extract_anthropic(body: &Value) -> ExtractOutcome {
    let model = match body.get("model").and_then(|v| v.as_str()) {
        Some(m) => m.to_string(),
        None => return ExtractOutcome::Skip("anthropic: missing `model`"),
    };
    let stream = body.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);
    let messages = match body.get("messages").and_then(|v| v.as_array()) {
        Some(m) if !m.is_empty() => m,
        _ => return ExtractOutcome::Skip("anthropic: empty or missing `messages`"),
    };
    match last_user_from_messages(messages) {
        Some(query) => ExtractOutcome::Ok(Extracted { query, model, stream }),
        None => ExtractOutcome::Skip("anthropic: no string-content messages"),
    }
}

fn extract_cohere(body: &Value) -> ExtractOutcome {
    let model = match body.get("model").and_then(|v| v.as_str()) {
        Some(m) => m.to_string(),
        None => return ExtractOutcome::Skip("cohere: missing `model`"),
    };
    let stream = body.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);
    let message = match body.get("message").and_then(|v| v.as_str()) {
        Some(m) => m.to_string(),
        None => return ExtractOutcome::Skip("cohere: missing `message`"),
    };
    ExtractOutcome::Ok(Extracted { query: message, model, stream })
}

fn extract_mistral(body: &Value) -> ExtractOutcome {
    // Mistral chat is OpenAI-compatible.
    extract_openai(body)
}

fn extract_bedrock(body: &Value) -> ExtractOutcome {
    let model = body
        .get("modelId")
        .and_then(|v| v.as_str())
        .or_else(|| body.get("model").and_then(|v| v.as_str()))
        .map(|s| s.to_string());
    let model = match model {
        Some(m) => m,
        None => return ExtractOutcome::Skip("bedrock: missing `modelId`"),
    };
    let stream = false; // Bedrock streaming is endpoint-selected, not a body field.
    if let Some(messages) = body.get("messages").and_then(|v| v.as_array()) {
        if let Some(query) = last_user_from_messages(messages) {
            return ExtractOutcome::Ok(Extracted { query, model, stream });
        }
    }
    if let Some(prompt) = body.get("inputText").and_then(|v| v.as_str()) {
        return ExtractOutcome::Ok(Extracted { query: prompt.to_string(), model, stream });
    }
    if let Some(prompt) = body.get("prompt").and_then(|v| v.as_str()) {
        return ExtractOutcome::Ok(Extracted { query: prompt.to_string(), model, stream });
    }
    ExtractOutcome::Skip("bedrock: no extractable prompt field")
}

fn extract_vertex(body: &Value) -> ExtractOutcome {
    let model = match body.get("model").and_then(|v| v.as_str()) {
        Some(m) => m.to_string(),
        None => return ExtractOutcome::Skip("vertex: missing `model`"),
    };
    let stream = false;
    let contents = match body.get("contents").and_then(|v| v.as_array()) {
        Some(c) if !c.is_empty() => c,
        _ => return ExtractOutcome::Skip("vertex: missing `contents`"),
    };
    // Prefer the last `user`-role content; fall back to the last content
    // of any role.
    let mut last_any: Option<String> = None;
    let mut last_user: Option<String> = None;
    for c in contents {
        let role = c.get("role").and_then(|v| v.as_str()).unwrap_or("user");
        let text = c
            .get("parts")
            .and_then(|v| v.as_array())
            .map(|parts| {
                parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .filter(|s| !s.is_empty());
        if let Some(t) = text {
            if role == "user" {
                last_user = Some(t.clone());
            }
            last_any = Some(t);
        }
    }
    match last_user.or(last_any) {
        Some(query) => ExtractOutcome::Ok(Extracted { query, model, stream }),
        None => ExtractOutcome::Skip("vertex: no text parts"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ok(o: ExtractOutcome) -> Extracted {
        match o {
            ExtractOutcome::Ok(e) => e,
            _ => panic!("expected Ok"),
        }
    }

    fn is_skip(o: &ExtractOutcome) -> bool {
        matches!(o, ExtractOutcome::Skip(_))
    }

    #[test]
    fn openai_uses_last_user_turn() {
        let body = json!({
            "model": "gpt-4o",
            "messages": [
                {"role": "system", "content": "be nice"},
                {"role": "user", "content": "first"},
                {"role": "assistant", "content": "ok"},
                {"role": "user", "content": "what is RAG?"}
            ]
        });
        let e = ok(PromptExtractor::Openai.extract(&body));
        assert_eq!(e.model, "gpt-4o");
        assert_eq!(e.query, "what is RAG?");
        assert!(!e.stream);
    }

    #[test]
    fn openai_content_parts_array() {
        let body = json!({
            "model": "gpt-4o",
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": "hello parts"}]}
            ]
        });
        let e = ok(PromptExtractor::Openai.extract(&body));
        assert_eq!(e.query, "hello parts");
    }

    #[test]
    fn openai_stream_flag() {
        let body =
            json!({"model":"gpt-4o","messages":[{"role":"user","content":"hi"}],"stream":true});
        let e = ok(PromptExtractor::Openai.extract(&body));
        assert!(e.stream);
    }

    #[test]
    fn openai_missing_messages_skipped() {
        let body = json!({"model":"gpt-4o"});
        assert!(is_skip(&PromptExtractor::Openai.extract(&body)));
    }

    #[test]
    fn anthropic_last_user_turn() {
        let body = json!({
            "model":"claude-3-5",
            "messages":[{"role":"user","content":"a"},{"role":"user","content":"b"}]
        });
        let e = ok(PromptExtractor::Anthropic.extract(&body));
        assert_eq!(e.query, "b");
    }

    #[test]
    fn cohere_message_field() {
        let body = json!({"model":"command-r","message":"the question"});
        let e = ok(PromptExtractor::Cohere.extract(&body));
        assert_eq!(e.query, "the question");
    }

    #[test]
    fn mistral_uses_openai_shape() {
        let body = json!({"model":"mistral-large","messages":[{"role":"user","content":"q"}]});
        let e = ok(PromptExtractor::Mistral.extract(&body));
        assert_eq!(e.query, "q");
    }

    #[test]
    fn bedrock_inputtext() {
        let body = json!({"modelId":"amazon.titan-text","inputText":"q"});
        let e = ok(PromptExtractor::Bedrock.extract(&body));
        assert_eq!(e.model, "amazon.titan-text");
        assert_eq!(e.query, "q");
    }

    #[test]
    fn bedrock_converse_messages() {
        let body = json!({
            "modelId":"anthropic.claude-3-5",
            "messages":[{"role":"user","content":[{"text":"converse q"}]}]
        });
        let e = ok(PromptExtractor::Bedrock.extract(&body));
        assert_eq!(e.query, "converse q");
    }

    #[test]
    fn vertex_last_user_text_part() {
        let body = json!({
            "model":"gemini-1.5",
            "contents":[{"role":"user","parts":[{"text":"gemini q"}]}]
        });
        let e = ok(PromptExtractor::Vertex.extract(&body));
        assert_eq!(e.query, "gemini q");
    }

    #[test]
    fn vertex_missing_contents_skipped() {
        let body = json!({"model":"gemini-1.5"});
        assert!(is_skip(&PromptExtractor::Vertex.extract(&body)));
    }
}
