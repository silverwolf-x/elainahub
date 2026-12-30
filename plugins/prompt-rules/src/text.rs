use std::collections::HashMap;

use elaina_plugin::protocol;
use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
pub enum Field {
    Instructions,
    Input,
    InputText(usize),
    InputPart(usize, usize),
    System,
    SystemPart(usize),
    MessageText(usize),
    MessagePart(usize, usize),
    GeminiSystem(usize),
    GeminiPart(usize, usize),
}

impl Field {
    pub fn parse(path: &str) -> Option<Self> {
        let mut parts = [""; 5];
        let mut len = 0;
        for segment in path.strip_prefix('/')?.split('/') {
            *parts.get_mut(len)? = segment;
            len += 1;
        }
        let index = |s: &str| {
            (s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0')))
                .then(|| s.parse::<usize>().ok()).flatten()
        };
        Some(match &parts[..len] {
            ["instructions"] => Self::Instructions,
            ["input"] => Self::Input,
            ["input", item, "content"] => Self::InputText(index(item)?),
            ["input", item, "content", part, "text"] => Self::InputPart(index(item)?, index(part)?),
            ["system"] => Self::System,
            ["system", part, "text"] => Self::SystemPart(index(part)?),
            ["messages", item, "content"] => Self::MessageText(index(item)?),
            ["messages", item, "content", part, "text"] => Self::MessagePart(index(item)?, index(part)?),
            ["systemInstruction" | "system_instruction", "parts", part, "text"] => Self::GeminiSystem(index(part)?),
            ["contents", item, "parts", part, "text"] => Self::GeminiPart(index(item)?, index(part)?),
            _ => return None,
        })
    }
}

type Raw<'a> = Option<&'a RawValue>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Wire<'a> {
    #[serde(borrow)]
    input: Raw<'a>,
    #[serde(borrow)]
    instructions: Raw<'a>,
    #[serde(borrow)]
    messages: Raw<'a>,
    #[serde(borrow)]
    system: Raw<'a>,
    #[serde(borrow, alias = "system_instruction")]
    system_instruction: Raw<'a>,
    #[serde(borrow)]
    contents: Raw<'a>,
    #[serde(borrow, rename = "cache_control")]
    cache: Raw<'a>,
}

#[derive(Deserialize)]
struct Item<'a> {
    #[serde(borrow)]
    role: Raw<'a>,
    #[serde(borrow, rename = "type")]
    kind: Raw<'a>,
    #[serde(borrow)]
    content: Raw<'a>,
    #[serde(borrow)]
    parts: Raw<'a>,
    #[serde(borrow, rename = "cache_control")]
    cache: Raw<'a>,
}

#[derive(Deserialize)]
struct Part<'a> {
    #[serde(borrow, rename = "type")]
    kind: Raw<'a>,
    #[serde(borrow)]
    text: Raw<'a>,
    #[serde(borrow)]
    thought: Raw<'a>,
    #[serde(borrow, rename = "thoughtSignature", alias = "thought_signature")]
    signature: Raw<'a>,
    #[serde(borrow, rename = "cache_control")]
    cache: Raw<'a>,
    #[serde(borrow)]
    content: Raw<'a>,
}

pub struct Span {
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub protected: bool,
    order: usize,
}

pub struct Document(HashMap<Field, Span>);

struct Reader<'a> {
    raw: &'a [u8],
    fields: HashMap<Field, Span>,
    cached: usize,
}

impl Document {
    pub fn read(raw: &[u8], protocol: u8) -> Result<Self, serde_json::Error> {
        let root: Wire<'_> = serde_json::from_slice(raw)?;
        let mut doc = Reader { raw, fields: HashMap::new(), cached: 0 };
        match protocol {
            protocol::RESPONSES => {
                doc.add(Field::Instructions, root.instructions)?;
                if !doc.add(Field::Input, root.input)? {
                    doc.items(root.input, protocol)?;
                }
            }
            protocol::CHAT => doc.items(root.messages, protocol)?,
            protocol::MESSAGES => {
                if !doc.add(Field::System, root.system)? {
                    doc.parts(root.system, Field::SystemPart, protocol, true)?;
                }
                doc.items(root.messages, protocol)?;
                if root.cache.is_some() {
                    doc.cached = doc.fields.len();
                }
            }
            protocol::GEMINI => {
                if let Some(raw) = root.system_instruction {
                    let system: Item<'_> = serde_json::from_str(raw.get())?;
                    doc.parts(system.parts, Field::GeminiSystem, protocol, true)?;
                }
                doc.items(root.contents, protocol)?;
            }
            _ => {}
        }
        for part in doc.fields.values_mut() {
            part.protected |= part.order < doc.cached;
        }
        Ok(Self(doc.fields))
    }

    pub fn get(&self, field: Field) -> Option<&Span> {
        self.0.get(&field)
    }
}

impl<'a> Reader<'a> {
    fn add(&mut self, field: Field, value: Raw<'a>) -> Result<bool, serde_json::Error> {
        let Some(raw) = value.filter(|raw| raw.get().starts_with('"')) else { return Ok(false) };
        let text: String = serde_json::from_str(raw.get())?;
        let protected = text.lines().any(|line| {
            let line = line.trim_start();
            let begins = |prefix: &str| line.get(..prefix.len()).is_some_and(|s| s.eq_ignore_ascii_case(prefix));
            begins("x-anthropic-billing-header:") || begins("You are Claude Code, Anthropic's official CLI")
                || begins("You are Codex,") || begins("You are Codex.")
        });
        let start = raw.get().as_ptr() as usize - self.raw.as_ptr() as usize;
        let end = start + raw.get().len();
        self.fields.insert(field, Span { start, end, text, protected, order: self.fields.len() });
        Ok(true)
    }

    fn items(&mut self, raw: Raw<'a>, protocol: u8) -> Result<(), serde_json::Error> {
        for (index, item) in array(raw)?.into_iter().enumerate() {
            let item: Item<'a> = serde_json::from_str(item.get())?;
            let role = string(item.role)?;
            let writable = match protocol {
                protocol::RESPONSES => matches!(role.as_deref(), None | Some("user" | "system" | "developer"))
                    && matches!(string(item.kind)?.as_deref(), None | Some("message")),
                protocol::GEMINI => matches!(role.as_deref(), None | Some("user")),
                protocol::CHAT => matches!(role.as_deref(), Some("user" | "system" | "developer")),
                protocol::MESSAGES => role.as_deref() == Some("user"),
                _ => false,
            };
            if protocol == protocol::GEMINI {
                self.parts(item.parts, |part| Field::GeminiPart(index, part), protocol, writable)?;
            } else {
                let (field, part): (Field, fn(usize, usize) -> Field) = match protocol {
                    protocol::RESPONSES => (Field::InputText(index), Field::InputPart),
                    _ => (Field::MessageText(index), Field::MessagePart),
                };
                if !writable || !self.add(field, item.content)? {
                    self.parts(item.content, |i| part(index, i), protocol, writable)?;
                }
            }
            if protocol == protocol::MESSAGES && item.cache.is_some() {
                self.cached = self.fields.len();
            }
        }
        Ok(())
    }

    fn parts(
        &mut self,
        raw: Raw<'a>,
        at: impl Fn(usize) -> Field,
        protocol: u8,
        writable: bool,
    ) -> Result<(), serde_json::Error> {
        for (index, raw) in array(raw)?.into_iter().enumerate() {
            let part: Part<'a> = serde_json::from_str(raw.get())?;
            let kind = if protocol == protocol::GEMINI { None } else { string(part.kind)? };
            let plain = match protocol {
                protocol::GEMINI => part.signature.is_none() && part.thought.is_none_or(|value| value.get() != "true"),
                protocol::RESPONSES => kind.as_deref() == Some("input_text"),
                _ => kind.as_deref() == Some("text"),
            };
            if writable && plain {
                self.add(at(index), part.text)?;
            }
            if protocol == protocol::MESSAGES
                && (part.cache.is_some()
                    || kind.as_deref() == Some("tool_result") && has_cache(part.content)?)
            {
                self.cached = self.fields.len();
            }
        }
        Ok(())
    }
}

fn has_cache(raw: Raw<'_>) -> Result<bool, serde_json::Error> {
    for value in array(raw)? {
        let part: Part<'_> = serde_json::from_str(value.get())?;
        if part.cache.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn array<'a>(raw: Raw<'a>) -> Result<Vec<&'a RawValue>, serde_json::Error> {
    raw.filter(|raw| raw.get().starts_with('[')).map_or_else(|| Ok(Vec::new()), |v| serde_json::from_str(v.get()))
}

fn string(raw: Raw<'_>) -> Result<Option<String>, serde_json::Error> {
    raw.map(|value| serde_json::from_str(value.get())).transpose()
}
