use elaina_plugin::{Host, Plugin, plugin};

struct Guardian;

impl Plugin for Guardian {
    const HOOKS: u32 = 0;
    type Convert = ();

    fn create(_host: Host, _settings: &str) -> Result<Self, String> {
        Ok(Self)
    }
}

plugin!(Guardian);
