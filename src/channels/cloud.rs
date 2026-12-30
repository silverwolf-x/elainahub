//! 云平台官方端点与探测范围。

use hyper::Uri;
use serde::Deserialize;
use serde_json::Value;

use crate::config::Channel;
use crate::said::Said;
use crate::types::{Availability, Protocol};

use super::discover;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cloud {
    Bedrock,
    Cloudflare,
    Vertex,
}

pub(crate) struct Address {
    pub(crate) prefix: String,
    pub(crate) base: String,
    pub(crate) host: String,
}

impl Cloud {
    pub(crate) fn of(preset: &str) -> Option<Self> {
        match preset {
            "bedrock" => Some(Self::Bedrock),
            "cloudflare" => Some(Self::Cloudflare),
            "vertex" => Some(Self::Vertex),
            _ => None,
        }
    }

    pub(crate) fn of_host(host: &str) -> Option<Self> {
        match host {
            "api.cloudflare.com" => Some(Self::Cloudflare),
            "aiplatform.googleapis.com" => Some(Self::Vertex),
            host if host.strip_suffix("-aiplatform.googleapis.com").is_some_and(slug) => Some(Self::Vertex),
            host if bedrock_region(host, "bedrock-mantle.", ".api.aws")
                || bedrock_region(host, "bedrock-runtime.", ".amazonaws.com") => Some(Self::Bedrock),
            _ => None,
        }
    }

    pub(crate) fn discovers(self, prefix: &str) -> bool {
        self == Self::Bedrock && discover::preset("bedrock").is_some_and(|p| p.prefix(Protocol::Chat) == prefix)
    }

    pub(crate) fn chat_prefix(self, value: &str) -> Result<(String, String), Said> {
        self.address(Protocol::Chat, value).map(|address| (address.base, address.host))
    }

    pub(crate) fn address(self, protocol: Protocol, value: &str) -> Result<Address, Said> {
        self.official_address(protocol, value).ok_or_else(|| Said::new(match (self, protocol) {
            (_, Protocol::Responses | Protocol::Messages | Protocol::Gemini) => "config.cloud_native_address",
            (Self::Bedrock, Protocol::Chat) => "config.cloud_bedrock_address",
            (Self::Cloudflare, Protocol::Chat) => "config.cloud_cloudflare_address",
            (Self::Vertex, Protocol::Chat) => "config.cloud_vertex_address",
        }))
    }

    pub(crate) fn supports(self, protocol: Protocol) -> bool {
        matches!((self, protocol), (_, Protocol::Chat)
            | (Self::Bedrock, Protocol::Messages | Protocol::Responses)
            | (Self::Cloudflare, Protocol::Responses)
            | (Self::Vertex, Protocol::Gemini))
    }

    fn official_address(self, protocol: Protocol, value: &str) -> Option<Address> {
        if !self.supports(protocol) {
            return None;
        }
        let value = value.trim();
        let uri: Uri = value.parse().ok()?;
        let authority = uri.authority()?.as_str();
        let hostname = uri.host()?;
        let https_port = authority == hostname || authority.strip_suffix(":443") == Some(hostname);
        if uri.scheme_str() != Some("https") || !https_port || value.contains(['?', '#']) || authority.contains('@') {
            return None;
        }
        let host = hostname.to_ascii_lowercase();
        if Self::of_host(&host) != Some(self) {
            return None;
        }
        let path = uri.path();
        let path = path.strip_suffix('/').unwrap_or(path);
        let completion = match protocol {
            Protocol::Chat => path.strip_suffix("/chat/completions"),
            Protocol::Messages => path.strip_suffix("/messages"),
            Protocol::Responses => path.strip_suffix("/responses"),
            Protocol::Gemini => None,
        };
        let path = completion.unwrap_or(path);
        let root = format!("https://{host}");
        let (prefix, base) = match self {
            Self::Bedrock => {
                let base = if host.starts_with("bedrock-mantle.") { "/v1" } else { "/openai/v1" };
                let prefix = if protocol == Protocol::Messages { "/anthropic/v1" } else { base };
                if path != prefix
                    && !(protocol == Protocol::Chat && base == "/v1" && path.is_empty() && completion.is_none())
                {
                    return None;
                }
                (format!("{root}{prefix}"), format!("{root}{base}"))
            }
            Self::Cloudflare => {
                let account = path.strip_prefix("/client/v4/accounts/")?.strip_suffix("/ai/v1")?;
                if account.len() != 32 || !account.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                let prefix = format!("{root}{path}");
                (prefix.clone(), prefix)
            }
            Self::Vertex => {
                let suffix = if protocol == Protocol::Gemini { "/publishers/google" } else { "/endpoints/openapi" };
                let scope = path.strip_suffix(suffix)?;
                if !vertex_scope(&host, scope) {
                    return None;
                }
                (format!("{root}{path}"), format!("{root}{scope}/endpoints/openapi"))
            }
        };
        Some(Address { prefix, base, host })
    }
}

pub(crate) fn can_probe(channel: &Channel) -> bool {
    Cloud::of(&channel.preset).is_none_or(|cloud| {
        cloud.discovers(&channel.base_url)
            && !channel.discovery.endpoints.iter()
                .any(|e| e.protocol == Protocol::Chat && e.manual && e.status == Availability::No)
    })
}

pub(crate) fn cloudflare_response_model(model: &str) -> bool {
    matches!(model, "@cf/openai/gpt-oss-120b" | "@cf/openai/gpt-oss-20b")
}

pub(crate) struct NativeRequest {
    stream: Option<bool>,
    store: Option<bool>,
    referenced: bool,
}

#[derive(Deserialize)]
struct NativeFields {
    stream: Option<bool>,
    store: Option<bool>,
    background: Option<bool>,
    conversation: Option<Value>,
    previous_response_id: Option<Value>,
    #[serde(rename = "cachedContent", alias = "cached_content")]
    cached_content: Option<Value>,
    container: Option<Value>,
    input: Option<Value>,
    tools: Option<Value>,
}

impl NativeRequest {
    pub(crate) fn read(protocol: Protocol, bytes: &[u8]) -> Result<Self, &'static str> {
        if !bytes.trim_ascii_start().starts_with(b"{") {
            return Err("attempt.cloud_native_body");
        }
        let fields: NativeFields = serde_json::from_slice(bytes).map_err(|_| "attempt.cloud_native_body")?;
        let referenced = match protocol {
            Protocol::Responses => fields.background == Some(true) || fields.conversation.is_some()
                || fields.previous_response_id.is_some() || fields.input.as_ref().is_some_and(reference_in)
                || fields.tools.as_ref().is_some_and(reference_in),
            Protocol::Gemini => fields.cached_content.is_some(),
            Protocol::Messages => fields.container.is_some(),
            Protocol::Chat => false,
        };
        Ok(Self { stream: fields.stream, store: fields.store, referenced })
    }

    pub(crate) fn check(&self, cloud: Cloud, protocol: Protocol) -> Result<(), &'static str> {
        if self.referenced {
            return Err("attempt.cloud_reference");
        }
        if protocol == Protocol::Responses {
            if cloud == Cloud::Cloudflare && self.stream == Some(true) {
                return Err("attempt.cloudflare_responses");
            }
            if (cloud == Cloud::Bedrock && self.store != Some(false)) || self.store == Some(true) {
                return Err("attempt.cloud_store");
            }
        }
        Ok(())
    }
}

fn reference_in(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(reference_in),
        Value::Object(fields) => fields.get("type").and_then(Value::as_str) == Some("item_reference")
            || ["file_id", "file_ids", "vector_store_ids", "encrypted_content", "container"].iter()
                .any(|key| fields.get(*key).is_some_and(|v| !v.is_null()))
            || fields.values().any(reference_in),
        _ => false,
    }
}

fn bedrock_region(host: &str, prefix: &str, suffix: &str) -> bool {
    let Some(region) = host.strip_prefix(prefix).and_then(|host| host.strip_suffix(suffix)) else { return false };
    let Some((name, number)) = region.rsplit_once('-') else { return false };
    let mut words = name.split('-');
    let country = words.next().unwrap_or_default();
    country.len() == 2 && country.bytes().all(|b| b.is_ascii_lowercase())
        && words.clone().next().is_some()
        && words.all(|word| !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase()))
        && !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
}

fn vertex_scope(host: &str, path: &str) -> bool {
    let Some(path) = path.strip_prefix('/') else { return false };
    let mut parts = path.split('/');
    let (Some("v1" | "v1beta1"), Some("projects"), Some(project), Some("locations"), Some(location), None) =
        (parts.next(), parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    slug(project) && slug(location)
        && (host == "aiplatform.googleapis.com"
            || host.strip_suffix("-aiplatform.googleapis.com") == Some(location) && location != "global")
}

fn slug(s: &str) -> bool {
    !s.is_empty() && !s.starts_with('-') && !s.ends_with('-')
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
