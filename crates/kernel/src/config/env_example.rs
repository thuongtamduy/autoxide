//! Generates the content of the `.env.example` file from the list of variables declared in code.

use super::SettingValue;

const HEADER: &str = "\
# Autoxide configuration.
#
# Copy this file to `.env` and uncomment the lines you want to change. Real
# environment variables take precedence over `.env`. Never commit `.env`.
# A value with spaces or special characters goes in double quotes: NAME=\"my value\".
# A secret (a database URL, a key, a password) can also be read from a file, such as a Docker
# or Kubernetes secret: set NAME_FILE=/run/secrets/name instead of NAME (not both).
#
# This file is generated from the settings declared in the code: run
# `config --env-example` (the program's own command). A test fails when it is out of date.
";

/// Maximum width of a comment line.
const WIDTH: usize = 80;

const STABLE_HEADING: &str = "\
# ---------------------------------------------------------------------------
# Stable settings
#
# Enough for a minimal production install. Their names, meaning and defaults
# are covered by the compatibility policy (docs/COMPATIBILITY.md).
# ---------------------------------------------------------------------------
";

const ADVANCED_HEADING: &str = "\
# ---------------------------------------------------------------------------
# Advanced settings
#
# Tuning limits and timeouts, optional features, the settings of each module.
# They may be renamed, removed or get another default in a minor release; the
# changelog lists every such change.
# ---------------------------------------------------------------------------
";

/// The `.env.example` content for the variables in `values`: the stable settings first, then the advanced ones
/// (each group in the order the variables were read).
pub fn render_env_example(values: &[SettingValue]) -> String {
    let mut output = String::from(HEADER);
    for (heading, stable) in [(STABLE_HEADING, true), (ADVANCED_HEADING, false)] {
        output.push('\n');
        output.push_str(heading);
        for value in values.iter().filter(|value| value.setting.stable == stable) {
            render_setting(&mut output, value);
        }
    }
    output
}

fn render_setting(output: &mut String, value: &SettingValue) {
    let setting = &value.setting;
    output.push('\n');
    for line in wrap(setting.description, WIDTH - 2) {
        output.push_str("# ");
        output.push_str(&line);
        output.push('\n');
    }
    for old in setting.old_names {
        output.push_str(&format!("# Formerly {old} (still read, with a warning).\n"));
    }
    match (setting.default, value.optional) {
        (Some(default), _) => {
            output.push_str(&format!("# Default: {default}\n#{}={default}\n", setting.name));
        }
        (None, true) => {
            let example = setting.example.unwrap_or_default();
            output.push_str(&format!("# Optional.\n#{}={example}\n", setting.name));
        }
        // Bắt buộc: để dòng KHÔNG bị chú thích, người cài đặt thấy ngay phải điền.
        (None, false) => {
            let example = setting.example.unwrap_or_default();
            output.push_str(&format!("# Required.\n{}={example}\n", setting.name));
        }
    }
}

/// Breaks `text` into lines of at most `width` characters, breaking at whitespace.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut() {
            Some(line) if line.chars().count() + 1 + word.chars().count() <= width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_owned()),
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ConfigReader, ConfigSource, Setting};

    const WITH_DEFAULT: Setting = Setting::new("PORT", "Port to listen on.").with_default("8080");
    const REQUIRED: Setting =
        Setting::new("SECRET_KEY", "Key used to sign tokens.").secret().with_example("change-me");
    const OPTIONAL: Setting = Setting::new("LIMIT", "Optional limit.");

    // Phần sau tiêu đề "Advanced" (các test cũ chỉ dùng biến advanced).
    fn advanced_body(rendered: &str) -> &str {
        rendered.split_once(ADVANCED_HEADING).unwrap().1
    }

    #[test]
    fn bien_on_dinh_dung_truoc_phan_advanced() {
        const STABLE: Setting = Setting::new("STABLE_ONE", "Stable.").with_default("1").stable();
        const ADVANCED: Setting = Setting::new("ADVANCED_ONE", "Advanced.").with_default("2");
        let source = ConfigSource::default();
        let mut reader = ConfigReader::new(&source);
        // Đọc biến advanced trước: thứ tự đọc không quyết định phần.
        let _ = reader.get::<u8>(&ADVANCED);
        let _ = reader.get::<u8>(&STABLE);

        let rendered = render_env_example(reader.values());

        let stable_at = rendered.find("#STABLE_ONE=1").unwrap();
        let heading_at = rendered.find(ADVANCED_HEADING).unwrap();
        let advanced_at = rendered.find("#ADVANCED_ONE=2").unwrap();
        assert!(stable_at < heading_at && heading_at < advanced_at, "{rendered}");
    }

    #[test]
    fn moi_loai_bien_co_mot_dang_dong() {
        let source = ConfigSource::from_pairs([("SECRET_KEY", "real-secret"), ("PORT", "9999")]);
        let mut reader = ConfigReader::new(&source);
        let _ = reader.get::<u16>(&WITH_DEFAULT);
        let _ = reader.get::<String>(&REQUIRED);
        let _ = reader.optional::<u32>(&OPTIONAL);

        let rendered = render_env_example(reader.values());

        let body = advanced_body(&rendered);
        assert_eq!(
            body,
            "\n# Port to listen on.\n# Default: 8080\n#PORT=8080\n\
             \n# Key used to sign tokens.\n# Required.\nSECRET_KEY=change-me\n\
             \n# Optional limit.\n# Optional.\n#LIMIT=\n"
        );
        // File mẫu chỉ chứa mặc định và ví dụ, không bao giờ chứa giá trị đang đặt.
        assert!(!rendered.contains("real-secret"));
        assert!(!rendered.contains("=9999"));
    }

    #[test]
    fn bien_doi_ten_neu_ten_cu() {
        const RENAMED: Setting = Setting::new("NEW_PORT", "Port.")
            .with_default("8080")
            .renamed_from(&["MID_PORT", "OLD_PORT"]);
        let source = ConfigSource::default();
        let mut reader = ConfigReader::new(&source);
        let _ = reader.get::<u16>(&RENAMED);

        let body = advanced_body(&render_env_example(reader.values())).to_owned();

        assert_eq!(
            body,
            "\n# Port.\n# Formerly MID_PORT (still read, with a warning).\n\
             # Formerly OLD_PORT (still read, with a warning).\n# Default: 8080\n#NEW_PORT=8080\n"
        );
    }

    #[test]
    fn mo_ta_dai_duoc_ngat_dong() {
        let lines = wrap("one two three four five six seven", 13);
        assert_eq!(lines, ["one two three", "four five six", "seven"]);
        assert!(wrap("", 10).is_empty());
        // Một từ dài hơn độ rộng thì đứng riêng một dòng, không bị cắt.
        assert_eq!(wrap("a verylongword b", 5), ["a", "verylongword", "b"]);
    }
}
