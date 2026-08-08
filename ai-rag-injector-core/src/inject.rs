// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Salesforce, Inc.

//! Injection stage: weave an assembled context block into the outbound LLM
//! request JSON.
//!
//! Pure `serde_json::Value` transforms — no PDK, fully unit-testable. The
//! driver parses the request body once, calls [`inject`], and re-serializes
//! for `set_body`. Only the request leg is ever touched, so the response
//! (and streaming) is untouched by design.
//!
//! Provider shape is inferred from the same `PromptExtractor` the retriever
//! used, so injection lands in the right field for each of the six wire
//! formats.

use crate::config::InjectionMode;
use crate::extract::PromptExtractor;
use serde_json::{json, Value};

/// Mutate `body` in place, weaving `context` in per `mode`. Returns `true`
/// if the body was changed. `Off` mode and empty context are no-ops.
pub fn inject(
    body: &mut Value,
    context: &str,
    mode: InjectionMode,
    fmt: PromptExtractor,
) -> bool {
    if context.is_empty() || mode == InjectionMode::Off {
        return false;
    }
    match fmt {
        PromptExtractor::Openai | PromptExtractor::Mistral | PromptExtractor::Anthropic => {
            inject_messages(body, context, mode, fmt)
        }
        PromptExtractor::Cohere => inject_cohere(body, context, mode),
        PromptExtractor::Bedrock => inject_bedrock(body, context, mode),
        PromptExtractor::Vertex => inject_vertex(body, context, mode),
    }
}

/// OpenAI / Mistral / Anthropic `messages[]` shape.
///
/// Anthropic differs in one way: the system prompt is a top-level
/// `system` string, not a `system`-role message. We handle both.
fn inject_messages(
    body: &mut Value,
    context: &str,
    mode: InjectionMode,
    fmt: PromptExtractor,
) -> bool {
    let anthropic = fmt == PromptExtractor::Anthropic;

    match mode {
        InjectionMode::SystemPrepend if anthropic => {
            // Prepend into the top-level `system` string.
            let existing = body.get("system").and_then(|v| v.as_str()).unwrap_or("");
            let merged = if existing.is_empty() {
                context.to_string()
            } else {
                format!("{context}\n\n{existing}")
            };
            body["system"] = Value::String(merged);
            true
        }
        InjectionMode::SystemPrepend => {
            let arr = match body.get_mut("messages").and_then(|v| v.as_array_mut()) {
                Some(a) => a,
                None => return false,
            };
            // Find an existing system message to prepend into.
            if let Some(sys) = arr
                .iter_mut()
                .find(|m| m.get("role").and_then(|r| r.as_str()) == Some("system"))
            {
                let existing = sys.get("content").and_then(|c| c.as_str()).unwrap_or("");
                let merged = if existing.is_empty() {
                    context.to_string()
                } else {
                    format!("{context}\n\n{existing}")
                };
                sys["content"] = Value::String(merged);
            } else {
                // No system message — insert one at the front.
                arr.insert(0, json!({"role": "system", "content": context}));
            }
            true
        }
        InjectionMode::SystemMessage => {
            if anthropic {
                // Anthropic has no system role; a new system message would be
                // rejected. Route to the top-level system string instead.
                return inject_messages(body, context, InjectionMode::SystemPrepend, fmt);
            }
            let arr = match body.get_mut("messages").and_then(|v| v.as_array_mut()) {
                Some(a) => a,
                None => return false,
            };
            arr.insert(0, json!({"role": "system", "content": context}));
            true
        }
        InjectionMode::UserPrepend => {
            let arr = match body.get_mut("messages").and_then(|v| v.as_array_mut()) {
                Some(a) => a,
                None => return false,
            };
            // Prepend into the LAST user message's content.
            let last_user = arr
                .iter_mut()
                .rev()
                .find(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"));
            match last_user {
                Some(u) => {
                    let existing = u.get("content").and_then(|c| c.as_str());
                    match existing {
                        Some(e) => {
                            u["content"] = Value::String(format!("{context}\n\n{e}"));
                            true
                        }
                        // Non-string content (typed parts) — leave untouched
                        // rather than clobber a multimodal turn.
                        None => false,
                    }
                }
                None => false,
            }
        }
        InjectionMode::Off => false,
    }
}

/// Cohere: single `message` string + optional `preamble` (system-ish).
fn inject_cohere(body: &mut Value, context: &str, mode: InjectionMode) -> bool {
    match mode {
        InjectionMode::UserPrepend => {
            let existing = body.get("message").and_then(|v| v.as_str());
            match existing {
                Some(e) => {
                    body["message"] = Value::String(format!("{context}\n\n{e}"));
                    true
                }
                None => false,
            }
        }
        // system_prepend / system_message → the preamble field.
        _ => {
            let existing = body.get("preamble").and_then(|v| v.as_str()).unwrap_or("");
            let merged = if existing.is_empty() {
                context.to_string()
            } else {
                format!("{context}\n\n{existing}")
            };
            body["preamble"] = Value::String(merged);
            true
        }
    }
}

/// Bedrock: Converse `messages[]` (+ optional `system[]`) or the legacy
/// `inputText` / `prompt` single-string InvokeModel shape.
fn inject_bedrock(body: &mut Value, context: &str, mode: InjectionMode) -> bool {
    if body.get("messages").and_then(|v| v.as_array()).is_some() {
        // Converse-style. `system` is an array of {text} blocks.
        match mode {
            InjectionMode::UserPrepend => {
                let arr = body.get_mut("messages").and_then(|v| v.as_array_mut());
                if let Some(arr) = arr {
                    if let Some(u) = arr
                        .iter_mut()
                        .rev()
                        .find(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"))
                    {
                        // content may be [{text}] blocks; prepend a text block.
                        if let Some(content) = u.get_mut("content").and_then(|c| c.as_array_mut()) {
                            content.insert(0, json!({"text": context}));
                            return true;
                        }
                        if let Some(s) = u.get("content").and_then(|c| c.as_str()) {
                            u["content"] = Value::String(format!("{context}\n\n{s}"));
                            return true;
                        }
                    }
                }
                false
            }
            _ => {
                let sys = body
                    .get_mut("system")
                    .and_then(|v| v.as_array_mut());
                match sys {
                    Some(arr) => {
                        arr.insert(0, json!({"text": context}));
                        true
                    }
                    None => {
                        body["system"] = json!([{"text": context}]);
                        true
                    }
                }
            }
        }
    } else if let Some(s) = body.get("inputText").and_then(|v| v.as_str()) {
        body["inputText"] = Value::String(format!("{context}\n\n{s}"));
        true
    } else if let Some(s) = body.get("prompt").and_then(|v| v.as_str()) {
        body["prompt"] = Value::String(format!("{context}\n\n{s}"));
        true
    } else {
        false
    }
}

/// Vertex/Gemini: `contents[]` of {role, parts:[{text}]} + optional
/// top-level `systemInstruction`.
fn inject_vertex(body: &mut Value, context: &str, mode: InjectionMode) -> bool {
    match mode {
        InjectionMode::UserPrepend => {
            let arr = body.get_mut("contents").and_then(|v| v.as_array_mut());
            if let Some(arr) = arr {
                if let Some(u) = arr.iter_mut().rev().find(|c| {
                    c.get("role").and_then(|r| r.as_str()).unwrap_or("user") == "user"
                }) {
                    if let Some(parts) = u.get_mut("parts").and_then(|p| p.as_array_mut()) {
                        parts.insert(0, json!({"text": context}));
                        return true;
                    }
                }
            }
            false
        }
        _ => {
            // systemInstruction is {role:"system", parts:[{text}]}.
            body["systemInstruction"] = json!({
                "role": "system",
                "parts": [{"text": context}]
            });
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTX: &str = "CONTEXT-BLOCK";

    #[test]
    fn off_mode_is_noop() {
        let mut b = json!({"model":"x","messages":[{"role":"user","content":"hi"}]});
        let before = b.clone();
        assert!(!inject(&mut b, CTX, InjectionMode::Off, PromptExtractor::Openai));
        assert_eq!(b, before);
    }

    #[test]
    fn empty_context_is_noop() {
        let mut b = json!({"model":"x","messages":[{"role":"user","content":"hi"}]});
        assert!(!inject(&mut b, "", InjectionMode::SystemPrepend, PromptExtractor::Openai));
    }

    #[test]
    fn openai_system_prepend_creates_system_message() {
        let mut b = json!({"model":"x","messages":[{"role":"user","content":"hi"}]});
        assert!(inject(&mut b, CTX, InjectionMode::SystemPrepend, PromptExtractor::Openai));
        let msgs = b["messages"].as_array().unwrap();
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[0]["content"], CTX);
        assert_eq!(msgs[1]["role"], "user");
    }

    #[test]
    fn openai_system_prepend_merges_existing_system() {
        let mut b = json!({"model":"x","messages":[
            {"role":"system","content":"orig"},
            {"role":"user","content":"hi"}
        ]});
        assert!(inject(&mut b, CTX, InjectionMode::SystemPrepend, PromptExtractor::Openai));
        let content = b["messages"][0]["content"].as_str().unwrap();
        assert!(content.starts_with(CTX));
        assert!(content.contains("orig"));
        assert_eq!(b["messages"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn openai_system_message_always_inserts() {
        let mut b = json!({"model":"x","messages":[
            {"role":"system","content":"orig"},
            {"role":"user","content":"hi"}
        ]});
        assert!(inject(&mut b, CTX, InjectionMode::SystemMessage, PromptExtractor::Openai));
        let msgs = b["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0]["content"], CTX);
        assert_eq!(msgs[1]["content"], "orig");
    }

    #[test]
    fn openai_user_prepend_targets_last_user() {
        let mut b = json!({"model":"x","messages":[
            {"role":"user","content":"first"},
            {"role":"assistant","content":"ok"},
            {"role":"user","content":"second"}
        ]});
        assert!(inject(&mut b, CTX, InjectionMode::UserPrepend, PromptExtractor::Openai));
        let msgs = b["messages"].as_array().unwrap();
        assert_eq!(msgs[0]["content"], "first");
        let last = msgs[2]["content"].as_str().unwrap();
        assert!(last.starts_with(CTX));
        assert!(last.contains("second"));
    }

    #[test]
    fn anthropic_system_prepend_uses_top_level_system() {
        let mut b = json!({"model":"claude","system":"orig","messages":[{"role":"user","content":"hi"}]});
        assert!(inject(&mut b, CTX, InjectionMode::SystemPrepend, PromptExtractor::Anthropic));
        let sys = b["system"].as_str().unwrap();
        assert!(sys.starts_with(CTX));
        assert!(sys.contains("orig"));
        // messages untouched
        assert_eq!(b["messages"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn anthropic_system_message_routes_to_system_string() {
        let mut b = json!({"model":"claude","messages":[{"role":"user","content":"hi"}]});
        assert!(inject(&mut b, CTX, InjectionMode::SystemMessage, PromptExtractor::Anthropic));
        assert_eq!(b["system"], CTX);
    }

    #[test]
    fn cohere_system_uses_preamble() {
        let mut b = json!({"model":"command-r","message":"q"});
        assert!(inject(&mut b, CTX, InjectionMode::SystemPrepend, PromptExtractor::Cohere));
        assert_eq!(b["preamble"], CTX);
        assert_eq!(b["message"], "q");
    }

    #[test]
    fn cohere_user_prepend_targets_message() {
        let mut b = json!({"model":"command-r","message":"q"});
        assert!(inject(&mut b, CTX, InjectionMode::UserPrepend, PromptExtractor::Cohere));
        let m = b["message"].as_str().unwrap();
        assert!(m.starts_with(CTX));
        assert!(m.contains("q"));
    }

    #[test]
    fn bedrock_inputtext_prepend() {
        let mut b = json!({"modelId":"amazon.titan","inputText":"q"});
        assert!(inject(&mut b, CTX, InjectionMode::SystemPrepend, PromptExtractor::Bedrock));
        let t = b["inputText"].as_str().unwrap();
        assert!(t.starts_with(CTX));
    }

    #[test]
    fn bedrock_converse_system_block() {
        let mut b = json!({"modelId":"anthropic.claude","messages":[{"role":"user","content":[{"text":"q"}]}]});
        assert!(inject(&mut b, CTX, InjectionMode::SystemMessage, PromptExtractor::Bedrock));
        assert_eq!(b["system"][0]["text"], CTX);
    }

    #[test]
    fn bedrock_converse_user_prepend_text_block() {
        let mut b = json!({"modelId":"anthropic.claude","messages":[{"role":"user","content":[{"text":"q"}]}]});
        assert!(inject(&mut b, CTX, InjectionMode::UserPrepend, PromptExtractor::Bedrock));
        assert_eq!(b["messages"][0]["content"][0]["text"], CTX);
    }

    #[test]
    fn vertex_system_instruction() {
        let mut b = json!({"model":"gemini","contents":[{"role":"user","parts":[{"text":"q"}]}]});
        assert!(inject(&mut b, CTX, InjectionMode::SystemPrepend, PromptExtractor::Vertex));
        assert_eq!(b["systemInstruction"]["parts"][0]["text"], CTX);
    }

    #[test]
    fn vertex_user_prepend_adds_part() {
        let mut b = json!({"model":"gemini","contents":[{"role":"user","parts":[{"text":"q"}]}]});
        assert!(inject(&mut b, CTX, InjectionMode::UserPrepend, PromptExtractor::Vertex));
        assert_eq!(b["contents"][0]["parts"][0]["text"], CTX);
    }
}
