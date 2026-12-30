//! 云平台 Chat 地址与探测范围。

use hyper::Uri;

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
        self.official_prefix(value).ok_or_else(|| Said::new(match self {
            Self::Bedrock => "config.cloud_bedrock_address",
            Self::Cloudflare => "config.cloud_cloudflare_address",
            Self::Vertex => "config.cloud_vertex_address",
        }))
    }

    fn official_prefix(self, value: &str) -> Option<(String, String)> {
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
        let completion = path.strip_suffix("/chat/completions");
        let path = completion.unwrap_or(path);
        let prefix = match self {
            Self::Bedrock if host.starts_with("bedrock-mantle.")
                && (path == "/v1" || path.is_empty() && completion.is_none()) => "/v1",
            Self::Bedrock if host.starts_with("bedrock-runtime.") && path == "/openai/v1" => "/openai/v1",
            Self::Cloudflare => {
                let account = path.strip_prefix("/client/v4/accounts/")?.strip_suffix("/ai/v1")?;
                if account.len() != 32 || !account.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                path
            }
            Self::Vertex if vertex_prefix(&host, path) => path,
            _ => return None,
        };
        Some((format!("https://{host}{prefix}"), host))
    }
}

pub(crate) fn can_probe(channel: &Channel) -> bool {
    Cloud::of(&channel.preset).is_none_or(|cloud| {
        cloud.discovers(&channel.base_url)
            && !channel.discovery.endpoints.iter()
                .any(|e| e.protocol == Protocol::Chat && e.manual && e.status == Availability::No)
    })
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

fn vertex_prefix(host: &str, path: &str) -> bool {
    let Some(path) = path.strip_prefix('/') else { return false };
    let mut parts = path.split('/');
    let (Some("v1" | "v1beta1"), Some("projects"), Some(project), Some("locations"), Some(location),
        Some("endpoints"), Some("openapi"), None) =
        (parts.next(), parts.next(), parts.next(), parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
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
