//! 原生扩展接口只共用 Chat 前缀、选路和错误外壳，正文由对应接口处理。
use std::ops::Range;

use elaina_plugin::operation;
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Deserialize)]
pub(crate) struct SearchReply<'a> {
    #[serde(default, borrow)]
    pub(crate) error: Option<&'a RawValue>,
}

impl<'a> SearchReply<'a> {
    pub(crate) fn read(bytes: &'a [u8]) -> Result<Self, &'static str> {
        if !bytes.trim_ascii_start().starts_with(b"{") {
            return Err("error.alpha_search_reply");
        }
        serde_json::from_slice(bytes).map_err(|_| "error.alpha_search_reply")
    }
}

pub(crate) fn query_model(query: &str) -> Result<Option<(String, Range<usize>)>, &'static str> {
    let mut start = 0;
    let mut found = None;
    for part in query.split('&') {
        let at = start;
        start += part.len() + 1;
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        if !percent_decode_str(key).eq(b"model".iter().copied()) {
            continue;
        }
        if found.is_some() {
            return Err("attempt.model_twice");
        }
        let value_at = at + part.len() - value.len();
        let model = value.replace('+', " ");
        let model = percent_decode_str(&model).decode_utf8().map_err(|_| "error.model_field")?;
        if model.trim().is_empty() {
            return Err("error.model_field");
        }
        found = Some((model.into_owned(), value_at..at + part.len()));
    }
    Ok(found)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Api {
    Completion,
    Moderation,
    Rerank,
    AlphaSearch,
    Decisions,
    SystemOne,
    Speech,
    ImageEdit,
    Transcription,
    AudioTranslation,
    AiSdk,
}

impl Api {
    pub(crate) fn of(path: &str) -> Option<Self> {
        Some(match path {
            "/completions" => Self::Completion,
            "/moderations" => Self::Moderation,
            "/rerank" => Self::Rerank,
            "/alpha/search" => Self::AlphaSearch,
            "/decisions" => Self::Decisions,
            "/systemone" => Self::SystemOne,
            "/audio/speech" => Self::Speech,
            "/images/edits" => Self::ImageEdit,
            "/audio/transcriptions" => Self::Transcription,
            "/audio/translations" => Self::AudioTranslation,
            "/ai-sdk" => Self::AiSdk,
            _ => return None,
        })
    }

    pub(crate) fn nonstream(self) -> bool {
        matches!(self, Self::Moderation | Self::Rerank | Self::AlphaSearch | Self::Decisions | Self::SystemOne | Self::AudioTranslation)
    }

    pub(crate) fn validate(self, body: &[u8]) -> Result<(), &'static str> {
        if !body.trim_ascii_start().starts_with(b"{") {
            return Err("error.native_json");
        }

        #[derive(Deserialize)]
        struct Edit<'a> {
            #[serde(default, borrow)]
            previous_request_id: Option<&'a RawValue>,
        }

        #[derive(Deserialize)]
        struct Decision<'a> {
            #[serde(borrow)]
            input: &'a RawValue,
            #[serde(borrow)]
            questions: &'a RawValue,
            #[serde(default)]
            stream: bool,
        }

        #[derive(Deserialize)]
        struct SystemOne<'a> {
            #[serde(borrow)]
            state: &'a RawValue,
            #[serde(borrow)]
            questions: &'a RawValue,
            #[serde(default)]
            stream: bool,
        }

        let (input, questions, stream) = match self {
            Self::ImageEdit => {
                let edit: Edit<'_> = serde_json::from_slice(body).map_err(|_| "error.native_json")?;
                return if edit.previous_request_id.is_some() { Err("error.image_edit_continuation") } else { Ok(()) };
            }
            Self::Decisions => {
                let request: Decision<'_> = serde_json::from_slice(body).map_err(|_| "error.decisions_body")?;
                (request.input, request.questions, request.stream)
            }
            Self::SystemOne => {
                let request: SystemOne<'_> = serde_json::from_slice(body).map_err(|_| "error.systemone_body")?;
                (request.state, request.questions, request.stream)
            }
            _ => return Ok(()),
        };
        if stream {
            return Err("error.native_stream");
        }
        let nonempty = |value: &RawValue, open| {
            value.get().strip_prefix(open).is_some_and(|inner| !inner.trim_start().starts_with(['}', ']']))
        };
        match self {
            Self::Decisions if input.get() != "null" && nonempty(questions, '[') => Ok(()),
            Self::SystemOne if input.get().starts_with(['"', '{', '[']) && nonempty(questions, '{') => Ok(()),
            Self::Decisions => Err("error.decisions_body"),
            _ => Err("error.systemone_body"),
        }
    }
}

/// 有会话的原生接口：实时、交互和视频。
pub(crate) fn is_native(path: &str) -> bool {
    matches!(path, "/realtime" | "/interactions" | "/videos")
        || path.starts_with("/interactions/") || path.starts_with("/videos/")
}

pub(crate) fn operation(path: &str) -> u8 {
    if path == "/alpha/search" {
        operation::ALPHA_SEARCH
    } else if path == "/moderations" {
        operation::MODERATION
    } else if path.ends_with("/count_tokens") || path.ends_with(":countTokens") {
        operation::COUNT_TOKENS
    } else if path.ends_with("/compact") {
        operation::COMPACT
    } else {
        operation::GENERATE
    }
}

/// 回复里应该有内容的路径。向量、图片和子资源没有“空回复”这回事。
pub(crate) fn generates(path: &str) -> bool {
    matches!(path, "/chat/completions" | "/responses" | "/messages")
        || path.ends_with(":generateContent")
        || path.ends_with(":streamGenerateContent")
}
