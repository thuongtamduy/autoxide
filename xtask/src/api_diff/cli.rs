//! So hợp đồng dòng lệnh (`docs/cli.json`, sinh bằng `autoxide cli-manifest`) hai bản.
//!
//! Phá vỡ là thứ làm script đang chạy hỏng: lệnh / tham số / bí danh mất, tham số thành bắt buộc, tham số bắt buộc
//! mới, kiểu tham số đổi (cờ ↔ nhận giá trị), vị trí đổi, giá trị nhận được mất, mặc định hay biến môi trường đổi, mã
//! thoát mất. Thêm mới chỉ là `note`.

use super::*;

/// So hai bản `docs/cli.json`. Lệnh ghép theo đường dẫn (`migrate up`), tham số theo tên (`--all`, `<directory>`).
pub fn diff_cli(old: &Value, new: &Value) -> Report {
    let mut report = Report::default();
    let commands = |manifest: &Value| -> BTreeMap<String, Value> {
        manifest
            .get("commands")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|command| {
                Some((command.get("path")?.as_str()?.to_owned(), command.clone()))
            })
            .collect()
    };
    let (old_commands, new_commands) = (commands(old), commands(new));
    for (path, old_command) in &old_commands {
        let shown = format!("autoxide {path}").trim_end().to_owned();
        let Some(new_command) = new_commands.get(path) else {
            report.breaking_at(
                "cli.command_removed",
                shown,
                "This command of the base version is gone; scripts that run it fail",
            );
            continue;
        };
        for alias in strings(old_command, "aliases") {
            if !strings(new_command, "aliases").contains(&alias) {
                report.breaking_at(
                    "cli.alias_removed",
                    shown.clone(),
                    format!("The command alias `{alias}` is gone"),
                );
            }
        }
        if old_command.get("subcommand_required") == Some(&Value::Bool(false))
            && new_command.get("subcommand_required") == Some(&Value::Bool(true))
        {
            report.breaking_at(
                "cli.subcommand_required",
                shown.clone(),
                "The command now needs a subcommand; running it alone used to work",
            );
        }
        compare_arguments(&mut report, &shown, old_command, new_command);
    }
    for path in new_commands.keys().filter(|path| !old_commands.contains_key(*path)) {
        report.push(Level::Note, "", format!("autoxide {path}"), "command added");
    }
    compare_exit_codes(&mut report, old, new);
    report
}

fn compare_arguments(report: &mut Report, shown: &str, old: &Value, new: &Value) {
    let index = |command: &Value| -> BTreeMap<String, Value> {
        command
            .get("arguments")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|arg| Some((arg.get("name")?.as_str()?.to_owned(), arg.clone())))
            .collect()
    };
    let (old_args, new_args) = (index(old), index(new));
    // Tham số đổi tên mà giữ tên cũ làm bí danh vẫn gõ được: tìm theo tên hay bí danh.
    let find = |name: &str| -> Option<&Value> {
        new_args.get(name).or_else(|| {
            new_args.values().find(|arg| strings(arg, "aliases").iter().any(|alias| alias == name))
        })
    };
    for (name, old_arg) in &old_args {
        let at = format!("{shown} {name}");
        let Some(new_arg) = find(name) else {
            report.breaking_at(
                "cli.argument_removed",
                at,
                "This option or argument of the base version is gone",
            );
            continue;
        };
        let flag = |arg: &Value, key: &str| arg.get(key).and_then(Value::as_bool) == Some(true);
        if let Some(short) = old_arg.get("short").and_then(Value::as_str) {
            let kept = new_arg.get("short").and_then(Value::as_str) == Some(short)
                || strings(new_arg, "short_aliases").iter().any(|alias| alias == short);
            if !kept {
                report.breaking_at(
                    "cli.short_removed",
                    at.clone(),
                    format!("The short form `{short}` is gone"),
                );
            }
        }
        for key in ["aliases", "short_aliases"] {
            for alias in strings(old_arg, key) {
                let kept = strings(new_arg, key).contains(&alias)
                    || new_arg.get("name").and_then(Value::as_str) == Some(alias.as_str())
                    || new_arg.get("short").and_then(Value::as_str) == Some(alias.as_str());
                if !kept {
                    report.breaking_at(
                        "cli.alias_removed",
                        at.clone(),
                        format!("The alias `{alias}` is gone"),
                    );
                }
            }
        }
        if !flag(old_arg, "required") && flag(new_arg, "required") {
            report.breaking_at(
                "cli.argument_required",
                at.clone(),
                "The argument is now required; give it a default or keep it optional",
            );
        }
        if flag(old_arg, "takes_value") != flag(new_arg, "takes_value") {
            report.breaking_at(
                "cli.argument_kind_changed",
                at.clone(),
                "The argument switched between a flag and an option that takes a value",
            );
        }
        if flag(old_arg, "multiple") && !flag(new_arg, "multiple") {
            report.breaking_at(
                "cli.argument_no_longer_multiple",
                at.clone(),
                "The argument no longer accepts several values",
            );
        }
        if old_arg.get("index") != new_arg.get("index") {
            report.breaking_at(
                "cli.argument_moved",
                at.clone(),
                "The position of this argument changed",
            );
        }
        let new_values = strings(new_arg, "values");
        // Không có danh sách giá trị ở bản mới: nhận mọi giá trị, không mất gì.
        if !new_values.is_empty() {
            for value in strings(old_arg, "values") {
                if !new_values.contains(&value) {
                    report.breaking_at(
                        "cli.value_removed",
                        at.clone(),
                        format!("The value `{value}` is no longer accepted"),
                    );
                }
            }
        }
        if old_arg.get("default") != new_arg.get("default") {
            report.breaking_at(
                "cli.default_changed",
                at.clone(),
                "The default value changed, so scripts that omit the argument now behave differently",
            );
        }
        if old_arg.get("env").is_some() && old_arg.get("env") != new_arg.get("env") {
            report.breaking_at(
                "cli.env_changed",
                at.clone(),
                "The environment variable read for this argument changed",
            );
        }
    }
    for (name, new_arg) in &new_args {
        if old_args.contains_key(name) {
            continue;
        }
        let renamed = strings(new_arg, "aliases").iter().any(|alias| old_args.contains_key(alias));
        if new_arg.get("required").and_then(Value::as_bool) == Some(true) && !renamed {
            report.breaking_at(
                "cli.required_argument_added",
                format!("{shown} {name}"),
                "A new required argument: scripts written for the base version do not pass it",
            );
        } else {
            report.push(Level::Note, "", format!("{shown} {name}"), "argument added");
        }
    }
}

fn compare_exit_codes(report: &mut Report, old: &Value, new: &Value) {
    let index = |manifest: &Value| -> BTreeMap<u64, Value> {
        manifest
            .get("exit_codes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|exit| Some((exit.get("code")?.as_u64()?, exit.clone())))
            .collect()
    };
    let (old_codes, new_codes) = (index(old), index(new));
    for (code, old_exit) in &old_codes {
        let at = format!("exit code {code}");
        match new_codes.get(code) {
            None => report.breaking_at(
                "cli.exit_code_removed",
                at,
                "This exit code of the base version is no longer used; scripts that test for it break",
            ),
            Some(new_exit) => {
                if old_exit.get("meaning") != new_exit.get("meaning")
                    || old_exit.get("commands") != new_exit.get("commands")
                {
                    report.push(
                        Level::Warning,
                        "cli.exit_code_changed",
                        at,
                        "its meaning or its commands changed; make sure it still means the same thing",
                    );
                }
            }
        }
    }
    for code in new_codes.keys().filter(|code| !old_codes.contains_key(*code)) {
        report.push(Level::Note, "", format!("exit code {code}"), "exit code added");
    }
}

/// Mảng chuỗi `key` của `value` (không có: rỗng).
pub(super) fn strings(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn manifest(arguments: Value) -> Value {
        json!({
            "name": "autoxide",
            "commands": [
                {"path": "", "arguments": [], "subcommand_required": true},
                {"path": "backup", "arguments": arguments},
            ],
            "exit_codes": [{"code": 0, "meaning": "ok"}, {"code": 2, "meaning": "bad config"}],
        })
    }

    fn base() -> Value {
        manifest(json!([
            {"name": "--all", "short": "-a", "required": false, "takes_value": false, "multiple": false},
            {"name": "--mode", "required": false, "takes_value": true, "multiple": false,
             "values": ["fast", "safe"], "default": ["safe"]},
            {"name": "<directory>", "index": 1, "required": true, "takes_value": true, "multiple": false},
        ]))
    }

    fn rules(old: &Value, new: &Value) -> Vec<&'static str> {
        diff_cli(old, new).breaking().map(|finding| finding.rule).collect()
    }

    /// Sửa tham số `name` của `backup` trong bản gốc bằng `change`.
    fn changed(name: &str, change: impl Fn(&mut Value)) -> Value {
        let mut manifest = base();
        let args = manifest["commands"][1]["arguments"].as_array_mut().unwrap();
        let arg = args.iter_mut().find(|arg| arg["name"] == name).unwrap();
        change(arg);
        manifest
    }

    #[test]
    fn giong_nhau_khong_co_gi() {
        assert!(diff_cli(&base(), &base()).findings.is_empty());
    }

    #[test]
    fn mat_lenh_mat_tham_so_mat_ma_thoat_la_pha_vo() {
        let mut gone = base();
        gone["commands"].as_array_mut().unwrap().pop();
        assert_eq!(rules(&base(), &gone), ["cli.command_removed"]);
        let mut no_arg = base();
        no_arg["commands"][1]["arguments"].as_array_mut().unwrap().remove(0);
        assert_eq!(rules(&base(), &no_arg), ["cli.argument_removed"]);
        let mut no_code = base();
        no_code["exit_codes"].as_array_mut().unwrap().pop();
        assert_eq!(rules(&base(), &no_code), ["cli.exit_code_removed"]);
    }

    /// (tham số, cách sửa, luật mong đợi).
    type Case = (&'static str, fn(&mut Value), &'static str);

    #[test]
    fn doi_hinh_dang_tham_so_la_pha_vo() {
        let cases: [Case; 8] = [
            ("--all", |arg| arg["required"] = json!(true), "cli.argument_required"),
            ("--all", |arg| arg["takes_value"] = json!(true), "cli.argument_kind_changed"),
            ("--all", |arg| arg["short"] = json!("-b"), "cli.short_removed"),
            ("--mode", |arg| arg["values"] = json!(["fast"]), "cli.value_removed"),
            ("--mode", |arg| arg["default"] = json!(["fast"]), "cli.default_changed"),
            ("<directory>", |arg| arg["index"] = json!(2), "cli.argument_moved"),
            ("--mode", |arg| arg["env"] = json!("AUTOXIDE_MODE"), "cli.env_changed"),
            ("--all", |arg| arg["name"] = json!("--every"), "cli.argument_removed"),
        ];
        for (name, change, rule) in cases {
            let mut old = base();
            if rule == "cli.env_changed" {
                old = changed(name, |arg| arg["env"] = json!("AUTOXIDE_BACKUP_MODE"));
            }
            assert_eq!(rules(&old, &changed(name, change)), [rule], "{name} {rule}");
        }
    }

    #[test]
    fn doi_ten_giu_ten_cu_lam_bi_danh_khong_pha_vo() {
        let renamed = changed("--all", |arg| {
            arg["name"] = json!("--every");
            arg["aliases"] = json!(["--all"]);
        });
        assert!(rules(&base(), &renamed).is_empty(), "{:?}", diff_cli(&base(), &renamed));
    }

    #[test]
    fn them_moi_chi_la_ghi_chu_tru_tham_so_bat_buoc() {
        let mut added = base();
        added["commands"].as_array_mut().unwrap().push(json!({"path": "restore", "arguments": []}));
        added["commands"][1]["arguments"].as_array_mut().unwrap().push(
            json!({"name": "--quiet", "required": false, "takes_value": false, "multiple": false}),
        );
        added["commands"][1]["values"] = json!(null);
        added["exit_codes"].as_array_mut().unwrap().push(json!({"code": 3, "meaning": "partial"}));
        let report = diff_cli(&base(), &added);
        assert_eq!(report.breaking().count(), 0, "{:?}", report.findings);
        assert_eq!(report.findings.len(), 3);
        let mut required = base();
        required["commands"][1]["arguments"].as_array_mut().unwrap().push(
            json!({"name": "--to", "required": true, "takes_value": true, "multiple": false}),
        );
        assert_eq!(rules(&base(), &required), ["cli.required_argument_added"]);
    }

    #[test]
    fn doi_nghia_ma_thoat_la_canh_bao() {
        let mut changed = base();
        changed["exit_codes"][1]["meaning"] = json!("something else");
        let report = diff_cli(&base(), &changed);
        assert_eq!(report.breaking().count(), 0);
        assert_eq!(report.findings[0].rule, "cli.exit_code_changed");
    }
}
