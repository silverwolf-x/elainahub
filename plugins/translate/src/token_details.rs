use crate::ir::Losses;
use crate::json::{Kind, Node, Object};

const MODALITIES: [(&str, &str); 3] = [("text_tokens", "TEXT"), ("image_tokens", "IMAGE"), ("audio_tokens", "AUDIO")];

#[derive(Clone, Copy, Default)]
pub struct TokenDetails([Option<u64>; 3]);

impl TokenDetails {
    pub fn chat(details: Option<&Node<'_>>, total: Option<u64>) -> Result<Self, String> {
        let mut counts = Self::default();
        if let Some(details) = details {
            if !details.is_object() {
                return Err("Chat token details must be an object".to_owned());
            }
            for ((key, _), count) in MODALITIES.iter().zip(&mut counts.0) {
                *count = details.get(key).map(read_count).transpose()?;
            }
        }
        counts.check(total)
    }

    pub fn gemini(usage: &Node<'_>, field: &str, total: Option<u64>, losses: &mut Losses) -> Result<Self, String> {
        let mut counts = Self::default();
        if let Some(details) = usage.get(field) {
            let Kind::List(entries) = &details.kind else {
                return Err(format!("Gemini {field} must be an array"));
            };
            for entry in entries {
                let kind = entry.str("modality").ok_or_else(|| format!("Gemini {field} entry lacks a modality"))?;
                let Some(index) = MODALITIES.iter().position(|(_, wire)| *wire == kind) else {
                    losses.add(&format!("response.usageMetadata.{field}"));
                    continue;
                };
                if let Some(count) = entry.get("tokenCount").map(read_count).transpose()?
                    && counts.0[index].replace(count).is_some()
                {
                    return Err(format!("Gemini {field} reports the same modality twice"));
                }
            }
        }
        counts.check(total)
    }

    fn check(self, total: Option<u64>) -> Result<Self, String> {
        let sum = self.0.iter().flatten().try_fold(0u64, |sum, count| sum.checked_add(*count));
        if sum.is_none_or(|sum| total.is_some_and(|total| sum > total)) {
            return Err("Classified tokens exceed the reported token total".to_owned());
        }
        Ok(self)
    }

    pub fn is_empty(&self) -> bool {
        self.0.iter().all(Option::is_none)
    }

    pub fn has_images(&self) -> bool {
        self.0[1].is_some()
    }

    pub fn write_chat(&self, o: &mut Object<'_>, output: bool) {
        for ((key, _), count) in MODALITIES.iter().zip(self.0) {
            if let Some(count) = count && !(output && *key == "image_tokens") {
                o.put(key, count);
            }
        }
    }

    pub fn write_gemini(&self, o: &mut Object<'_>, field: &str) {
        if !self.is_empty() {
            o.list(field, |list| {
                for ((_, name), count) in MODALITIES.iter().zip(self.0) {
                    if let Some(count) = count {
                        list.object(|o| {
                            o.str("modality", name);
                            o.put("tokenCount", count);
                        });
                    }
                }
            });
        }
    }
}

fn read_count(node: &Node<'_>) -> Result<u64, String> {
    node.raw.parse().map_err(|_| "A modality token count must be a non-negative integer".to_owned())
}
