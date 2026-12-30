mod text;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use elaina_plugin::{BodyState, BodyView, Host, Out, Plugin, RecordView, Str, agent, hook, op, plugin, said};
use regex_lite::Regex;
use serde::Deserialize;

use crate::text::{Document, Field};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    rules: String,
    edit_protected: bool,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Client {
    ClaudeCode,
    Codex,
    Other,
}

impl Client {
    fn matches(self, seen: u8) -> bool {
        match self {
            Self::ClaudeCode => seen == agent::CLAUDE_CODE,
            Self::Codex => seen == agent::CODEX,
            Self::Other => !matches!(seen, agent::CLAUDE_CODE | agent::CODEX),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    name: String,
    model: Option<String>,
    client_key: Option<String>,
    channel: Option<u32>,
    client: Option<Client>,
    path: String,
    action: Operation,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    Replace { text: String },
    Prepend { text: String },
    Append { text: String },
    Mask { pattern: String, replacement: String },
    Deny { pattern: String },
}

enum Action {
    Replace(String),
    Prepend(String),
    Append(String),
    Mask(Regex, String),
    Deny(Regex),
}

impl Action {
    const fn phase(&self) -> usize {
        match self {
            Self::Deny(_) => 0,
            Self::Replace(_) => 1,
            Self::Prepend(_) => 2,
            Self::Append(_) => 3,
            Self::Mask(..) => 4,
        }
    }
}

struct Rule {
    name: String,
    model: Option<String>,
    client_key: Option<String>,
    client: Option<Client>,
    field: Field,
    action: Action,
}

impl Rule {
    fn applies(&self, view: &BodyView<'_>) -> bool {
        self.model.as_deref().is_none_or(|model| view.request.model.text() == Some(model))
            && self.client_key.as_deref().is_none_or(|id| view.request.client.text() == Some(id))
            && self.client.is_none_or(|c| c.matches(view.agent))
    }
}

type Phases = [Vec<Rule>; 5];

struct PromptRules {
    all: Phases,
    channels: HashMap<u32, Phases>,
    edit_protected: bool,
}

fn settings_error(error: serde_json::Error) -> String {
    said!("invalid_rules", line = error.line(), column = error.column()).to_string()
}

fn body_error() -> String {
    said!("invalid_body").to_string()
}

#[derive(Default)]
struct Edit<'a> {
    replacement: Option<&'a str>,
    before: Vec<&'a str>,
    after: Vec<&'a str>,
    masks: Vec<(&'a Rule, &'a Regex, &'a str)>,
}

fn hit(out: &Out, name: &str) {
    out.put(op::RULE_HIT, 0, name.into(), Str::NONE);
}

impl Plugin for PromptRules {
    const HOOKS: u32 = hook::BODY | hook::RECORD;
    type Convert = ();

    fn create(_host: Host, settings: &str) -> Result<Self, String> {
        let settings: Settings = serde_json::from_str(settings).map_err(settings_error)?;
        let specs: Vec<Spec> = serde_json::from_str(&settings.rules).map_err(settings_error)?;
        let mut out = Self { all: Default::default(), channels: HashMap::new(), edit_protected: settings.edit_protected };
        let mut names = HashSet::with_capacity(specs.len());
        for (index, spec) in specs.into_iter().enumerate() {
            if spec.name.trim().is_empty() || spec.name.chars().any(char::is_control) || !names.insert(spec.name.clone()) {
                return Err(said!("invalid_name", index = index + 1).to_string());
            }
            let field = Field::parse(&spec.path).ok_or_else(|| said!("invalid_path", name = &spec.name).to_string())?;
            let regex = |pattern: &str| {
                let invalid = || said!("invalid_pattern", name = &spec.name).to_string();
                if pattern.is_empty() {
                    return Err(invalid());
                }
                Regex::new(pattern).map_err(|_| invalid())
            };
            let action = match spec.action {
                Operation::Replace { text } => Action::Replace(text),
                Operation::Prepend { text } => Action::Prepend(text),
                Operation::Append { text } => Action::Append(text),
                Operation::Mask { pattern, replacement } => Action::Mask(regex(&pattern)?, replacement),
                Operation::Deny { pattern } => Action::Deny(regex(&pattern)?),
            };
            let group = match spec.channel {
                Some(channel) => out.channels.entry(channel).or_default(),
                None => &mut out.all,
            };
            group[action.phase()].push(Rule { name: spec.name, model: spec.model, client_key: spec.client_key, client: spec.client, field, action });
        }
        Ok(out)
    }

    fn body(&self, view: &BodyView<'_>, state: &mut BodyState, out: &Out) -> Result<(), String> {
        let scoped = self.channels.get(&view.channel);
        let phases = self.all.iter().enumerate().flat_map(|(phase, global)| {
            global.iter().chain(scoped.into_iter().flat_map(move |channel| &channel[phase]))
        });
        let mut rules = phases.filter(|rule| rule.applies(view)).peekable();
        if rules.peek().is_none() {
            return Ok(());
        }
        let raw = view.body.bytes().ok_or_else(body_error)?;
        if state.is_none() {
            *state = Some(Box::new(Document::read(raw, view.request.protocol).map_err(|_| body_error())?));
        }
        let doc = state.as_ref().and_then(|doc| doc.downcast_ref::<Document>()).ok_or_else(body_error)?;
        let mut edits = HashMap::<Field, Edit<'_>>::new();
        for rule in rules {
            let Some(span) = doc.get(rule.field) else { continue };
            match &rule.action {
                Action::Deny(regex) => {
                    if regex.is_match(&span.text) {
                        out.put(op::DENY_BODY, 0, rule.name.as_str().into(), Str::NONE);
                        return Ok(());
                    }
                }
                Action::Mask(regex, replacement) => edits.entry(rule.field).or_default().masks.push((rule, regex, replacement)),
                action => {
                    if span.protected && !self.edit_protected {
                        return Err(said!("protected", name = &rule.name).to_string());
                    }
                    let edit = edits.entry(rule.field).or_default();
                    match action {
                        Action::Replace(value) => edit.replacement = Some(value),
                        Action::Prepend(value) => edit.before.push(value),
                        Action::Append(value) => edit.after.push(value),
                        _ => unreachable!(),
                    }
                    hit(out, &rule.name);
                }
            }
        }
        let mut patches = Vec::new();
        for (field, edit) in edits {
            let span = doc.get(field).ok_or_else(body_error)?;
            let plain = edit.replacement.unwrap_or(&span.text);
            let mut text = if edit.before.is_empty() && edit.after.is_empty() {
                Cow::Borrowed(plain)
            } else {
                Cow::Owned(edit.before.into_iter().chain([plain]).chain(edit.after).collect::<String>())
            };
            for (rule, regex, replacement) in edit.masks {
                let changed = regex.replace_all(&text, regex_lite::NoExpand(replacement));
                if let Cow::Owned(value) = changed {
                    if span.protected && !self.edit_protected {
                        return Err(said!("protected", name = &rule.name).to_string());
                    }
                    text = Cow::Owned(value);
                    hit(out, &rule.name);
                }
            }
            if text.as_ref() != span.text.as_str() {
                let encoded = serde_json::to_vec(text.as_ref()).map_err(|_| said!("output").to_string())?;
                patches.push((span.start, span.end, encoded));
            }
        }
        if !patches.is_empty() {
            patches.sort_unstable_by_key(|(start, _, _)| *start);
            let mut body = Vec::with_capacity(raw.len());
            let mut at = 0;
            for (start, end, replacement) in patches {
                body.extend_from_slice(&raw[at..start]);
                body.extend_from_slice(&replacement);
                at = end;
            }
            body.extend_from_slice(&raw[at..]);
            out.bytes(&body);
        }
        Ok(())
    }

    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        for rule in view.body_rules.items() {
            let Some(name) = rule.name.text() else { return Err(said!("output").to_string()) };
            out.row("", &[view.time_ms.into(), view.request.id.into(), rule.seq.into(), name.into()]);
        }
        Ok(())
    }
}

plugin!(PromptRules);
