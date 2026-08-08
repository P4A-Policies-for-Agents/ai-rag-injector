// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Salesforce, Inc.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FailureMode {
    FailOpen,
    FailClosed,
}

impl Default for FailureMode {
    fn default() -> Self {
        FailureMode::FailOpen
    }
}

/// How the retrieved context is woven into the outbound LLM request body.
///
/// The request leg is the only leg touched — the response (and therefore
/// streaming) is never rewritten.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InjectionMode {
    /// Prepend the context block to the existing system prompt (or create
    /// one if absent). Default; least disruptive to the user's turn.
    SystemPrepend,
    /// Insert a NEW dedicated system message carrying the context, ahead
    /// of the conversation.
    SystemMessage,
    /// Prepend the context block to the last user turn's content.
    UserPrepend,
    /// Retrieve + score but do NOT mutate the body. Diagnostic mode —
    /// emits `X-RAG-*` headers only, so operators can dry-run retrieval
    /// quality before enabling injection.
    Off,
}

impl Default for InjectionMode {
    fn default() -> Self {
        InjectionMode::SystemPrepend
    }
}

impl InjectionMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "system_prepend" => Ok(InjectionMode::SystemPrepend),
            "system_message" => Ok(InjectionMode::SystemMessage),
            "user_prepend" => Ok(InjectionMode::UserPrepend),
            "off" => Ok(InjectionMode::Off),
            other => Err(format!(
                "unknown injectionMode: {other} (expected one of: \
                 system_prepend, system_message, user_prepend, off)"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum DistanceMetric {
    Cosine,
    L2,
    Ip,
}

impl Default for DistanceMetric {
    fn default() -> Self {
        DistanceMetric::Cosine
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PromptExtractorKind {
    Openai,
    Anthropic,
    Cohere,
    Mistral,
    Bedrock,
    Vertex,
}

/// A cosine-similarity threshold in `[0.0, 1.5]`.
///
/// Cosine scores live in `[-1, 1]`; a value `> 1.0` makes every
/// comparison fail, which operators use as the documented "never match"
/// convention. The upper bound matches the policy's `gcl.yaml` schema cap.
#[derive(Debug, Clone, Copy)]
pub struct Threshold(f32);

impl Threshold {
    pub fn new(v: f32) -> Result<Self, String> {
        if !(0.0..=1.5).contains(&v) || v.is_nan() {
            return Err(format!("threshold must be in [0.0, 1.5], got {v}"));
        }
        Ok(Self(v))
    }
    pub fn value(&self) -> f32 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threshold_accepts_valid_range() {
        assert!(Threshold::new(0.0).is_ok());
        assert!(Threshold::new(0.75).is_ok());
        assert!(Threshold::new(1.0).is_ok());
        assert!(Threshold::new(1.5).is_ok());
    }

    #[test]
    fn threshold_rejects_out_of_range() {
        assert!(Threshold::new(-0.1).is_err());
        assert!(Threshold::new(1.51).is_err());
        assert!(Threshold::new(f32::NAN).is_err());
    }

    #[test]
    fn injection_mode_parse_roundtrip() {
        assert_eq!(
            InjectionMode::parse("system_prepend").unwrap(),
            InjectionMode::SystemPrepend
        );
        assert_eq!(
            InjectionMode::parse("system_message").unwrap(),
            InjectionMode::SystemMessage
        );
        assert_eq!(
            InjectionMode::parse("user_prepend").unwrap(),
            InjectionMode::UserPrepend
        );
        assert_eq!(InjectionMode::parse("off").unwrap(), InjectionMode::Off);
        assert!(InjectionMode::parse("bogus").is_err());
    }

    #[test]
    fn failure_mode_defaults_to_fail_open() {
        assert_eq!(FailureMode::default(), FailureMode::FailOpen);
    }

    #[test]
    fn distance_metric_defaults_to_cosine() {
        assert_eq!(DistanceMetric::default(), DistanceMetric::Cosine);
    }
}
