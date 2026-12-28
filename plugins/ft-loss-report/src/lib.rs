//! 丢失报告：转换插件每次报告丢了哪些字段，这里存下来，给请求详情看。
use elaina_plugin::{Host, Out, Plugin, RecordView, hook, plugin};

struct LossReport;

impl Plugin for LossReport {
    const HOOKS: u32 = hook::RECORD;
    type Convert = ();

    fn create(_host: Host, _settings: &str) -> Result<Self, String> {
        Ok(LossReport)
    }

    /// 每次尝试至多 32 行。没有转换的请求不分配内存。
    fn record(&self, view: &RecordView<'_>, out: &Out) -> Result<(), String> {
        for t in view.tries.items() {
            let Some(losses) = t.losses.text().filter(|l| !matches!(*l, "" | "[]")) else { continue };
            let paths: Vec<String> = serde_json::from_str(losses).map_err(|e| elaina_plugin::said!("losses_bad", detail = e.to_string()).to_string())?;
            for path in &paths {
                out.row(
                    "",
                    &[
                        view.time_ms.into(),
                        view.request.id.into(),
                        t.seq.into(),
                        path.as_str().into(),
                        t.channel.into(),
                        t.model_sent.into(),
                    ],
                );
            }
        }
        Ok(())
    }
}

plugin!(LossReport);
