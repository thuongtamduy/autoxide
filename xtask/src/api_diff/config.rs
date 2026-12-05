//! So danh sách biến cấu hình (`docs/config.json`, sinh bằng `autoxide config --json`) hai bản.
//!
//! Chỉ biến **ổn định** là hợp đồng (`docs/COMPATIBILITY.md`). Phá vỡ: biến ổn định biến mất (tên cũ vẫn đọc được
//! dưới `old_names` của biến mới thì không phá), hạ xuống advanced, đổi giá trị mặc định, đổi từ tuỳ chọn sang bắt
//! buộc, đổi thành bí mật. Biến advanced đổi hay mất không phải phá vỡ; thêm biến mới chỉ là `note`.

use super::*;

/// So hai bản `docs/config.json`.
pub fn diff_config(old: &Value, new: &Value) -> Report {
    let mut report = Report::default();
    let index = |manifest: &Value| -> BTreeMap<String, Value> {
        manifest
            .get("settings")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|setting| {
                Some((setting.get("name")?.as_str()?.to_owned(), setting.clone()))
            })
            .collect()
    };
    let (old_settings, new_settings) = (index(old), index(new));
    // Tên cũ còn đọc được: `old_names` của biến mới.
    let renamed: BTreeMap<String, String> = new_settings
        .iter()
        .flat_map(|(name, setting)| {
            strings(setting, "old_names").into_iter().map(move |old| (old, name.clone()))
        })
        .collect();
    for (name, old_setting) in &old_settings {
        if old_setting.get("tier").and_then(Value::as_str) != Some("stable") {
            continue;
        }
        let at = format!("setting {name}");
        let current = match new_settings.get(name) {
            Some(setting) => setting,
            None => match renamed.get(name).and_then(|new_name| new_settings.get(new_name)) {
                Some(_) => continue,
                None => {
                    report.breaking_at(
                        "config.removed",
                        at,
                        "This stable setting of the base version is gone; keep it, or rename it \
                         with `Setting::renamed_from` so the old name still works",
                    );
                    continue;
                }
            },
        };
        if current.get("tier").and_then(Value::as_str) != Some("stable") {
            report.breaking_at(
                "config.demoted",
                at.clone(),
                "The setting is no longer stable; a stable setting stays stable until a major release",
            );
        }
        if old_setting.get("default") != current.get("default") {
            report.breaking_at(
                "config.default_changed",
                at.clone(),
                "The default value changed; a default changes only in a major release",
            );
        }
        let flag =
            |setting: &Value, key: &str| setting.get(key).and_then(Value::as_bool) == Some(true);
        if !flag(old_setting, "required") && flag(current, "required") {
            report.breaking_at(
                "config.required",
                at.clone(),
                "The setting is now required; an existing installation that did not set it stops working",
            );
        }
        if !flag(old_setting, "secret") && flag(current, "secret") {
            report.breaking_at(
                "config.secret",
                at,
                "The setting is now a secret; tools that print or compare it would change",
            );
        }
    }
    for name in new_settings.keys().filter(|name| !old_settings.contains_key(*name)) {
        report.push(Level::Note, "", format!("setting {name}"), "setting added");
    }
    report
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn setting(name: &str, tier: &str, default: Option<&str>) -> Value {
        json!({ "name": name, "tier": tier, "default": default, "required": false, "secret": false, "old_names": [] })
    }

    fn manifest(settings: Vec<Value>) -> Value {
        json!({ "settings": settings })
    }

    fn rules(report: &Report) -> Vec<&str> {
        report.breaking().map(|finding| finding.rule).collect()
    }

    #[test]
    fn bien_on_dinh_mat_la_pha_vo_nhung_bien_advanced_thi_khong() {
        let old = manifest(vec![
            setting("A_STABLE", "stable", Some("1")),
            setting("B_ADVANCED", "advanced", Some("1")),
        ]);
        let new = manifest(vec![]);
        assert_eq!(rules(&diff_config(&old, &new)), ["config.removed"]);
    }

    #[test]
    fn doi_ten_giu_ten_cu_khong_phai_pha_vo() {
        let old = manifest(vec![setting("OLD", "stable", Some("1"))]);
        let mut renamed = setting("NEW", "stable", Some("1"));
        renamed["old_names"] = json!(["OLD"]);
        assert!(rules(&diff_config(&old, &manifest(vec![renamed]))).is_empty());
    }

    #[test]
    fn ha_hang_va_doi_mac_dinh_la_pha_vo() {
        let old =
            manifest(vec![setting("A", "stable", Some("1")), setting("B", "stable", Some("1"))]);
        let new =
            manifest(vec![setting("A", "advanced", Some("1")), setting("B", "stable", Some("2"))]);
        assert_eq!(rules(&diff_config(&old, &new)), ["config.demoted", "config.default_changed"]);
    }

    #[test]
    fn bien_moi_chi_la_ghi_chu_va_advanced_doi_tu_do() {
        let old = manifest(vec![setting("B", "advanced", Some("1"))]);
        let new = manifest(vec![setting("B", "advanced", Some("2")), setting("C", "stable", None)]);
        let report = diff_config(&old, &new);
        assert!(rules(&report).is_empty());
        assert_eq!(report.findings.len(), 1);
    }
}
