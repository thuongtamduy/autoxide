//! Lệnh `autoxide cli-manifest`: in hợp đồng dòng lệnh (tên lệnh, tham số, mã thoát) dạng JSON máy đọc được.
//!
//! `docs/cli.json` (sinh bằng lệnh này, `cargo xtask regen`) với CLI như `docs/openapi.json` với REST: script của
//! người vận hành gọi lệnh theo tên và tham số đã biết, đọc mã thoát. `cargo xtask api-diff` so file này với bản ở tag
//! phát hành trước (trước 1.0 chỉ báo, từ 1.0 chặn). Nguồn là chính khai báo clap — không có danh sách viết tay để
//! lệch: thêm tham số vào struct `Arguments` là file đổi theo.
//!
//! Chỉ phần người dùng thấy: lệnh và tham số `hide` bị bỏ, `--help` / `--version` (clap tự thêm) bị bỏ. Chữ mô tả
//! (`about`, `help`) KHÔNG vào file: chữ cho người đọc không thuộc hợp đồng, sửa câu không phải sinh lại.

use std::process::ExitCode;

use clap::{Arg, ArgAction, Command};
use serde_json::{Map, Value, json};

use super::EXIT_CODES;

/// In hợp đồng của `command` (đã là cây lệnh đầy đủ của chương trình).
pub fn run(command: Command) -> ExitCode {
    print!("{}", render(command));
    ExitCode::SUCCESS
}

/// JSON dễ đọc, kết thúc bằng một dòng trống. Tất định: lệnh theo đường dẫn, tham số theo tên, khoá object tự sắp
/// (`serde_json` của workspace không bật `preserve_order`). Tên chương trình luôn là `autoxide`: binary riêng đổi tên
/// bằng `Autoxide::name` vẫn cùng hợp đồng.
pub fn render(mut command: Command) -> String {
    // `build` gán chỉ số cho tham số vị trí và nạp tham số `global` xuống lệnh con.
    command.build();
    let mut commands = Vec::new();
    collect(&command, "", &mut commands);
    commands.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    let exit_codes: Vec<Value> = EXIT_CODES
        .iter()
        .map(|exit| {
            let mut entry = json!({ "code": exit.code, "meaning": exit.meaning });
            if !exit.commands.is_empty() {
                entry["commands"] = json!(exit.commands);
            }
            entry
        })
        .collect();
    let document = json!({
        "name": "autoxide",
        "commands": commands,
        "exit_codes": exit_codes,
    });
    // `to_string_pretty` của `Value` không lỗi được (khoá luôn là chuỗi).
    let mut text = serde_json::to_string_pretty(&document).unwrap_or_default();
    text.push('\n');
    text
}

/// Thêm `command` (đường dẫn `path`, rỗng là gốc) và mọi lệnh con không ẩn.
fn collect(command: &Command, path: &str, out: &mut Vec<Value>) {
    let mut entry = Map::new();
    entry.insert("path".to_owned(), Value::from(path));
    let aliases: Vec<&str> = command.get_all_aliases().collect();
    if !aliases.is_empty() {
        entry.insert("aliases".to_owned(), json!(aliases));
    }
    let mut arguments: Vec<Value> =
        command.get_arguments().filter(|arg| is_contract(arg)).map(argument).collect();
    arguments.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    entry.insert("arguments".to_owned(), Value::from(arguments));
    let children: Vec<&Command> = command
        .get_subcommands()
        .filter(|child| !child.is_hide_set() && child.get_name() != "help")
        .collect();
    if !children.is_empty() {
        entry.insert(
            "subcommand_required".to_owned(),
            Value::from(command.is_subcommand_required_set()),
        );
    }
    out.push(Value::Object(entry));
    for child in children {
        let child_path = if path.is_empty() {
            child.get_name().to_owned()
        } else {
            format!("{path} {}", child.get_name())
        };
        collect(child, &child_path, out);
    }
}

/// Tham số người dùng gõ được: không ẩn, không phải `--help` / `--version` do clap thêm.
fn is_contract(arg: &Arg) -> bool {
    !arg.is_hide_set()
        && !matches!(
            arg.get_action(),
            ArgAction::Help | ArgAction::HelpShort | ArgAction::HelpLong | ArgAction::Version
        )
}

/// Một tham số. Tên: `--long` của tùy chọn, `<id>` của tham số vị trí (tên vị trí không gõ ra, nên chỉ `index` là
/// hợp đồng; tên chỉ để ghép hai bản).
fn argument(arg: &Arg) -> Value {
    let mut entry = Map::new();
    let name = match (arg.get_long(), arg.get_short()) {
        (Some(long), _) => format!("--{long}"),
        (None, Some(short)) => format!("-{short}"),
        (None, None) => format!("<{}>", arg.get_id()),
    };
    entry.insert("name".to_owned(), Value::from(name));
    if let Some(short) = arg.get_short() {
        entry.insert("short".to_owned(), Value::from(format!("-{short}")));
    }
    if let Some(aliases) = arg.get_all_aliases() {
        let aliases: Vec<String> = aliases.into_iter().map(|alias| format!("--{alias}")).collect();
        entry.insert("aliases".to_owned(), json!(aliases));
    }
    if let Some(aliases) = arg.get_all_short_aliases() {
        let aliases: Vec<String> = aliases.into_iter().map(|alias| format!("-{alias}")).collect();
        entry.insert("short_aliases".to_owned(), json!(aliases));
    }
    if arg.is_positional() {
        entry.insert("index".to_owned(), json!(arg.get_index()));
    }
    entry.insert("required".to_owned(), Value::from(arg.is_required_set()));
    let takes_value = arg.get_num_args().is_some_and(|range| range.takes_values());
    entry.insert("takes_value".to_owned(), Value::from(takes_value));
    let multiple = matches!(arg.get_action(), ArgAction::Append | ArgAction::Count)
        || arg.get_num_args().is_some_and(|range| range.max_values() > 1);
    entry.insert("multiple".to_owned(), Value::from(multiple));
    let values: Vec<String> = arg
        .get_possible_values()
        .iter()
        .filter(|value| !value.is_hide_set())
        .map(|value| value.get_name().to_owned())
        .collect();
    // Cờ bật / tắt (`SetTrue`) có hai giá trị ngầm `true` / `false`: không phải lựa chọn người dùng gõ.
    if takes_value && !values.is_empty() {
        entry.insert("values".to_owned(), json!(values));
    }
    let defaults: Vec<String> =
        arg.get_default_values().iter().map(|value| value.to_string_lossy().into_owned()).collect();
    if takes_value && !defaults.is_empty() {
        entry.insert("default".to_owned(), json!(defaults));
    }
    if let Some(env) = arg.get_env() {
        entry.insert("env".to_owned(), Value::from(env.to_string_lossy().into_owned()));
    }
    Value::Object(entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Command {
        Command::new("autoxide")
            .version("1.0.0")
            .subcommand_required(true)
            .subcommand(
                Command::new("backup")
                    .arg(Arg::new("directory").required(true))
                    .arg(Arg::new("all").long("all").action(ArgAction::SetTrue))
                    .arg(
                        Arg::new("mode")
                            .long("mode")
                            .value_parser(["fast", "safe"])
                            .default_value("safe"),
                    )
                    .arg(Arg::new("secret").long("secret").hide(true)),
            )
            .subcommand(Command::new("internal").hide(true))
    }

    #[test]
    fn hop_dong_bo_phan_an_va_help_version() {
        let document: Value = serde_json::from_str(&render(sample())).unwrap();
        let paths: Vec<&str> = document["commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|command| command["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths, ["", "backup"]);
        let root = &document["commands"][0];
        assert_eq!(root["arguments"], json!([]), "{root}");
        assert_eq!(root["subcommand_required"], true);
        let backup = &document["commands"][1];
        assert_eq!(
            backup["arguments"],
            json!([
                {"name": "--all", "required": false, "takes_value": false, "multiple": false},
                {"name": "--mode", "required": false, "takes_value": true, "multiple": false,
                 "values": ["fast", "safe"], "default": ["safe"]},
                {"name": "<directory>", "index": 1, "required": true, "takes_value": true, "multiple": false},
            ]),
            "{backup}"
        );
        assert_eq!(document["exit_codes"][0]["code"], 0);
    }

    #[test]
    fn hop_dong_cua_chuong_trinh_that_tat_dinh_va_co_lenh_chinh() {
        let first = render(crate::cli_command());
        assert_eq!(first, render(crate::cli_command()));
        let document: Value = serde_json::from_str(&first).unwrap();
        let paths: Vec<&str> = document["commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|command| command["path"].as_str().unwrap())
            .collect();
        for path in ["serve", "migrate up", "backup", "restore", "cli-manifest"] {
            assert!(paths.contains(&path), "{path} missing: {paths:?}");
        }
        // Mỗi mã thoát một lần.
        let codes: Vec<u64> = document["exit_codes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|exit| exit["code"].as_u64().unwrap())
            .collect();
        let mut unique = codes.clone();
        unique.dedup();
        assert_eq!(codes, unique);
    }
}
