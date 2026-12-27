//! 指纹排名在网关外面测。结果经 `POST /api/findings` 进来，主程序查格式，这里只有清单里的视图。
use elaina_plugin::{Host, Plugin, plugin};

struct Fingerprint;

impl Plugin for Fingerprint {
    const HOOKS: u32 = 0;
    type Convert = ();

    fn create(_host: Host, _settings: &str) -> Result<Self, String> {
        Ok(Fingerprint)
    }
}

plugin!(Fingerprint);
