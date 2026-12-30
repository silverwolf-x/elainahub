//! 原生扩展接口只共用 Chat 前缀、选路和错误外壳，正文由对应接口处理。
use serde::Deserialize;
use serde_json::value::RawValue;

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
            _ => return None,
        })
    }

    pub(crate) fn validate(self, body: &[u8]) -> Result<(), &'static str> {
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
