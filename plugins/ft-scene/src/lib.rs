//! 按请求类别换模型。类别由主程序认。规则见 docs/plans/13-models.md 的「场景」。
//! O(1)，插件自己不分配。
use elaina_plugin::{Host, Live, Out, Plugin, RequestView, class, hook, plugin};
use serde_json::Value as Json;

const SCENES: [(u8, &str); 5] = [
    (class::MAIN, "main"),
    (class::SUBAGENT, "subagent"),
    (class::WORKFLOW, "workflow"),
    (class::COMPACTION, "compaction"),
    (class::AUXILIARY, "auxiliary"),
];

/// 和 `SCENES` 一一对应。空的是不换。
type Models = [String; SCENES.len()];

fn parse(settings: &str) -> Result<Models, String> {
    let all: Json = serde_json::from_str(settings).map_err(|e| elaina_plugin::said!("settings_bad", detail = e.to_string()).to_string())?;
    Ok(SCENES.map(|(_, key)| all[key].as_str().unwrap_or_default().trim().to_owned()))
}

struct Scene {
    models: Live<Models>,
}

impl Plugin for Scene {
    const HOOKS: u32 = hook::REQUEST;
    type Convert = ();

    fn create(_host: Host, settings: &str) -> Result<Self, String> {
        Ok(Scene { models: Live::new(parse(settings)?) })
    }

    fn configure(&self, settings: &str) -> Result<(), String> {
        self.models.set(parse(settings)?);
        Ok(())
    }

    fn request(&self, view: &RequestView<'_>, out: &Out) -> Result<(), String> {
        let models = self.models.get();
        if let Some(at) = SCENES.iter().position(|(class, _)| *class == view.class)
            && !models[at].is_empty()
            && view.model.text() != Some(&models[at])
        {
            out.model(&models[at]);
        }
        Ok(())
    }
}

plugin!(Scene);
