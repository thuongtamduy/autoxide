//! Lệnh `autoxide config`: kiểm cấu hình và in mọi biến kèm giá trị đang có hiệu lực.

use std::process::ExitCode;

use autoxide_host::config::{render_config_manifest, render_env_example};
use autoxide_kernel::unstable::config::{Origin, SettingValue};

use super::report_invalid_configuration;
use crate::settings;

#[derive(Debug, clap::Args)]
pub struct Arguments {
    /// Print the contents of `.env.example` (every setting with its default)
    /// instead of the current values.
    #[arg(long)]
    env_example: bool,
    /// Print the contents of `docs/config.json` (every setting with its tier)
    /// as JSON instead of the current values.
    #[arg(long, conflicts_with = "env_example")]
    json: bool,
}

pub fn run(arguments: &Arguments) -> ExitCode {
    if arguments.env_example {
        // Không phụ thuộc cấu hình hiện tại: in được cả khi cấu hình đang sai.
        print!("{}", render_env_example(&settings::describe()));
        return ExitCode::SUCCESS;
    }
    if arguments.json {
        print!("{}", render_config_manifest(&settings::describe()));
        return ExitCode::SUCCESS;
    }
    match settings::load() {
        Ok(settings) => {
            print!("{}", render_values(&settings.values));
            // Biến lạ không làm cấu hình sai (chương trình bỏ qua chúng) nhưng gần như chắc là gõ nhầm tên.
            for (name, nearest) in settings::unknown_variables() {
                eprintln!("{}", unknown_variable_text(&name, nearest.as_deref()));
            }
            ExitCode::SUCCESS
        }
        Err(errors) => report_invalid_configuration(&errors),
    }
}

/// Cảnh báo một biến `AUTOXIDE_…` mà chương trình không đọc.
pub(crate) fn unknown_variable_text(name: &str, nearest: Option<&str>) -> String {
    match nearest {
        Some(nearest) => {
            format!("warning: {name} is not a setting and is ignored; did you mean {nearest}?")
        }
        None => format!(
            "warning: {name} is not a setting and is ignored (see `{program} config --env-example` for every name)",
            program = autoxide_kernel::program::name()
        ),
    }
}

/// Bảng các biến: tên, giá trị đang có hiệu lực, nguồn, mô tả.
fn render_values(values: &[SettingValue]) -> String {
    let mut output = String::from("Configuration is valid.\n");
    for value in values {
        let origin = match value.origin {
            Origin::Configured => "set",
            Origin::Default => "default",
            Origin::Unset => "not set",
        };
        output.push_str(&format!(
            "\n{} = {}  [{origin}]\n    {}\n",
            value.setting.name,
            value.display_value(),
            value.setting.description
        ));
        if let Some(warning) = value.rename_warning() {
            output.push_str(&format!("    warning: {warning}\n"));
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_kernel::unstable::config::ConfigSource;

    fn values(pairs: &[(&str, &str)]) -> Vec<SettingValue> {
        settings::read(&ConfigSource::from_pairs(pairs.iter().copied())).unwrap().values
    }

    #[test]
    fn in_gia_tri_mac_dinh_va_nguon() {
        let rendered = render_values(&values(&[]));
        assert!(rendered.starts_with("Configuration is valid.\n"));
        assert!(
            rendered.contains("\nDATABASE_URL = sqlite://data/autoxide.sqlite  [default]\n"),
            "{rendered}"
        );
    }

    #[test]
    fn secret_da_dat_thi_bi_che() {
        let rendered = render_values(&values(&[("DATABASE_URL", "postgres://app:s3cr3t@db/app")]));
        assert!(rendered.contains("\nDATABASE_URL = (set, hidden)  [set]\n"), "{rendered}");
        assert!(!rendered.contains("s3cr3t"), "{rendered}");
    }

    #[test]
    fn bien_dat_bang_ten_cu_co_dong_canh_bao() {
        const RENAMED: autoxide_kernel::config::Setting =
            autoxide_kernel::config::Setting::new("AUTOXIDE_NEW_NAME", "A renamed setting.")
                .with_default("1")
                .renamed_from(&["AUTOXIDE_OLD_NAME"]);
        let source = ConfigSource::from_pairs([("AUTOXIDE_OLD_NAME", "7")]);
        let mut reader = autoxide_kernel::config::ConfigReader::new(&source);
        let _: u32 = reader.get(&RENAMED).unwrap();
        let rendered = render_values(reader.values());
        assert!(
            rendered
                .contains("    warning: AUTOXIDE_OLD_NAME is the old name of AUTOXIDE_NEW_NAME"),
            "{rendered}"
        );
    }

    #[test]
    fn file_config_json_trong_repo_khop_voi_code() {
        let committed = include_str!("../../../../docs/config.json");
        assert_eq!(
            committed,
            render_config_manifest(&settings::describe()),
            "`docs/config.json` is out of date; regenerate it with `cargo xtask regen`"
        );
    }

    #[test]
    fn file_env_example_trong_repo_khop_voi_code() {
        // `.env.example` là tài liệu cấu hình cho người cài đặt; nó phải luôn khớp
        // các biến khai trong code. Lệch thì sinh lại:
        //   cargo xtask regen
        let committed = include_str!("../../../../.env.example");
        assert_eq!(
            committed,
            render_env_example(&settings::describe()),
            "`.env.example` is out of date; regenerate it with \
             `cargo xtask regen`"
        );
    }
}
