//! Generates `docs/config.json`, the machine-readable list of configuration variables and their tier.
//!
//! `cargo xtask api-diff` compares it with the last release: removing or renaming a stable variable, or changing
//! its default, breaks the compatibility promise (`docs/COMPATIBILITY.md`).

use serde_json::{Value, json};

use super::SettingValue;

/// The content of `docs/config.json` for the variables in `values`, sorted by name so a diff shows only real changes.
pub fn render_config_manifest(values: &[SettingValue]) -> String {
    let mut settings: Vec<&SettingValue> = values.iter().collect();
    settings.sort_by_key(|value| value.setting.name);
    let entries: Vec<Value> = settings
        .iter()
        .map(|value| {
            let setting = &value.setting;
            json!({
                "name": setting.name,
                "tier": if setting.stable { "stable" } else { "advanced" },
                "description": setting.description,
                "default": setting.default,
                "required": setting.default.is_none() && !value.optional,
                "secret": setting.secret,
                "old_names": setting.old_names,
            })
        })
        .collect();
    let mut text = serde_json::to_string_pretty(&json!({ "settings": entries }))
        .unwrap_or_else(|_| "{}".to_owned());
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ConfigReader, ConfigSource, Setting};

    const STABLE: Setting =
        Setting::new("B_STABLE", "A stable one.").with_default("1").stable().secret();
    const ADVANCED: Setting =
        Setting::new("A_ADVANCED", "An advanced one.").renamed_from(&["OLD_ADVANCED"]);

    #[test]
    fn manifest_co_hang_mac_dinh_va_sap_theo_ten() {
        let source = ConfigSource::default();
        let mut reader = ConfigReader::new(&source);
        let _ = reader.get::<u8>(&STABLE);
        let _ = reader.optional::<u8>(&ADVANCED);

        let manifest: Value =
            serde_json::from_str(&render_config_manifest(reader.values())).unwrap();

        let settings = manifest["settings"].as_array().unwrap();
        assert_eq!(settings[0]["name"], "A_ADVANCED");
        assert_eq!(settings[0]["tier"], "advanced");
        assert_eq!(settings[0]["required"], false);
        assert_eq!(settings[0]["old_names"][0], "OLD_ADVANCED");
        assert_eq!(settings[1]["name"], "B_STABLE");
        assert_eq!(settings[1]["tier"], "stable");
        assert_eq!(settings[1]["default"], "1");
        assert_eq!(settings[1]["secret"], true);
    }
}
