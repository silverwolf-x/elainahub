//! 入站各自提供完整的身份；出站头只根据这次判定和最终模型生成。
use hyper::header::{HeaderMap, HeaderValue};
use serde::{Deserialize, Deserializer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Reviewer,
    Classifier,
    Housekeeper,
}

impl Role {
    fn header(self) -> Option<&'static str> {
        match self {
            Self::Reviewer => Some("reviewer"),
            Self::Classifier => Some("classifier"),
            Self::Housekeeper => None,
        }
    }
}

// 缺失可以接受。显式 null、字段类型错误或重复则整份身份无效。
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Default, Deserialize)]
struct Turn {
    #[serde(default, deserialize_with = "present")]
    thread_source: Option<String>,
    #[serde(default, deserialize_with = "present")]
    turn_trigger: Option<String>,
}

#[derive(Default, Deserialize)]
struct Source {
    #[serde(rename = "x-openai-subagent", default, deserialize_with = "present")]
    agent: Option<String>,
    #[serde(rename = "x-codex-turn-metadata", default, deserialize_with = "present")]
    turn: Option<String>,
    #[serde(rename = "x-codex-guardian", default, deserialize_with = "present")]
    claim: Option<String>,
}

#[derive(Deserialize)]
struct Body<'a> {
    #[serde(borrow, default, deserialize_with = "present")]
    client_metadata: Option<&'a serde_json::value::RawValue>,
}

fn object<'a, T: Deserialize<'a>>(raw: &'a [u8]) -> Option<T> {
    raw.trim_ascii_start().starts_with(b"{").then(|| serde_json::from_slice(raw).ok()).flatten()
}

fn unique(headers: &HeaderMap, name: &'static str) -> Option<Option<String>> {
    let values = headers.get_all(name);
    let mut values = values.iter();
    let first = values.next().map(HeaderValue::to_str).transpose().ok()?.map(str::to_owned);
    values.next().is_none().then_some(first)
}

impl Source {
    fn turn(&self) -> Option<Turn> {
        match &self.turn {
            Some(raw) => object(raw.as_bytes()),
            None => Some(Turn::default()),
        }
    }

    fn role(&self, turn: &Turn) -> Option<Role> {
        if self.agent.as_deref() != Some("guardian") {
            return None;
        }
        match (turn.thread_source.as_deref(), turn.turn_trigger.as_deref()) {
            (Some("guardian_review"), Some("guardian_classifier" | "guardian_housekeeper"))
            | (Some("guardian_classifier"), Some("guardian_review" | "guardian_housekeeper")) => None,
            (Some("guardian_review"), _) => Some(Role::Reviewer),
            (Some("guardian_classifier"), _) => Some(Role::Classifier),
            (None, Some("guardian_housekeeper")) => Some(Role::Housekeeper),
            _ => None,
        }
    }
}

pub(crate) fn parent_response(raw: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Parent { parent_response_id: String }

    let body: Body<'_> = object(raw)?;
    let parent: Parent = object(body.client_metadata?.get().as_bytes())?;
    Some(parent.parent_response_id)
}

pub(crate) fn classify(headers: Option<&HeaderMap>, raw: &[u8]) -> Option<Role> {
    let body: Body<'_> = object(raw)?;
    let body: Source = match body.client_metadata {
        Some(metadata) => object(metadata.get().as_bytes())?,
        None => Source::default(),
    };
    let head = match headers {
        Some(h) => Source {
            agent: unique(h, "x-openai-subagent")?,
            claim: unique(h, "x-codex-guardian")?,
            turn: unique(h, "x-codex-turn-metadata")?,
        },
        None => Source::default(),
    };
    let ht = head.turn()?;
    let bt = body.turn()?;
    let agrees = |a: &Option<String>, b: &Option<String>| a.is_none() || b.is_none() || a == b;
    if !agrees(&body.agent, &head.agent) || !agrees(&bt.thread_source, &ht.thread_source)
        || !agrees(&bt.turn_trigger, &ht.turn_trigger) || !agrees(&body.claim, &head.claim)
    {
        return None;
    }
    let role = head.role(&ht).or_else(|| body.role(&bt))?;
    // 不拼接不完整凭据；另一来源即便只给了部分字段，也不能和完整凭据抵触。
    let turn = Turn { thread_source: ht.thread_source.or(bt.thread_source), turn_trigger: ht.turn_trigger.or(bt.turn_trigger) };
    let combined = Source { agent: head.agent.or(body.agent), ..Default::default() };
    let claim = head.claim.as_deref().or(body.claim.as_deref());
    (combined.role(&turn) == Some(role) && (claim.is_none() || claim == role.header())).then_some(role)
}

pub(crate) fn headers(out: &mut HeaderMap, role: Option<Role>, model: &str, tier: Option<&str>) {
    out.remove("x-codex-routing-hint");
    out.remove("x-codex-guardian");
    if let Some(role) = role {
        if let Some(value) = role.header() {
            out.insert("x-codex-guardian", HeaderValue::from_static(value));
        }
    } else if !model.is_empty() && !model.contains(';') {
        let mut hint = format!("model={model}");
        if let Some(tier) = tier.filter(|t| !t.is_empty() && !t.contains(';')) {
            hint.push_str(";tier=");
            hint.push_str(tier);
        }
        if let Ok(value) = HeaderValue::from_str(&hint) {
            out.insert("x-codex-routing-hint", value);
        }
    }
}
