//! Luật `setting-tier`, chạy trong `cargo xtask check` (chỉ đọc file): một nguồn sự thật cho biến cấu hình ổn định.
//!
//! - Biến đánh dấu `Setting::stable()` (hiện ở `docs/config.json`, sinh từ code) và bảng "Stable settings" của
//!   `docs/COMPATIBILITY.md` (cả bản `.vi.md`) phải là **cùng một tập**.
//! - Không quá [`MAX_STABLE`] biến ổn định (cam kết ổn định hẹp, chủ dự án 05/12/2026).
//! - Mỗi biến ổn định có mô tả đủ để người cài hiểu (một câu đầy đủ, kết thúc bằng dấu chấm).

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::boundaries::Violation;
use serde_json::Value;

/// Số biến ổn định tối đa.
pub const MAX_STABLE: usize = 60;

/// Mô tả ngắn hơn thế (ký tự) không đủ nói biến làm gì.
const MIN_DESCRIPTION: usize = 20;

const RULE: &str = "setting-tier";

pub fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let manifest = fs::read_to_string(root.join("docs/config.json"))
        .map_err(|error| format!("cannot read docs/config.json: {error}"))?;
    let mut violations = check_manifest(&manifest)?;
    let stable = stable_names(&manifest)?;
    for file in ["docs/COMPATIBILITY.md", "docs/COMPATIBILITY.vi.md"] {
        let page = fs::read_to_string(root.join(file))
            .map_err(|error| format!("cannot read {file}: {error}"))?;
        let listed = listed_names(&page);
        violations.extend(compare(file, &stable, &listed));
    }
    Ok(violations)
}

/// Luật về chính `docs/config.json`: số lượng và mô tả.
fn check_manifest(manifest: &str) -> Result<Vec<Violation>, String> {
    let value: Value = serde_json::from_str(manifest)
        .map_err(|error| format!("docs/config.json is not JSON: {error}"))?;
    let settings = value["settings"].as_array().ok_or("docs/config.json has no `settings`")?;
    let mut violations = Vec::new();
    let mut count = 0;
    for setting in settings {
        if setting["tier"] != "stable" {
            continue;
        }
        count += 1;
        let name = setting["name"].as_str().unwrap_or_default();
        let description = setting["description"].as_str().unwrap_or_default().trim();
        if description.chars().count() < MIN_DESCRIPTION || !description.ends_with('.') {
            violations.push(Violation {
                rule: RULE,
                location: name.to_owned(),
                message: format!(
                    "a stable setting needs a full description (a sentence of at least \
                     {MIN_DESCRIPTION} characters ending with a period)"
                ),
            });
        }
    }
    if count > MAX_STABLE {
        violations.push(Violation {
            rule: RULE,
            location: "docs/config.json".to_owned(),
            message: format!(
                "{count} stable settings; the stable promise allows at most {MAX_STABLE} — mark the \
                 less essential ones as advanced (drop `.stable()`)"
            ),
        });
    }
    Ok(violations)
}

fn stable_names(manifest: &str) -> Result<BTreeSet<String>, String> {
    let value: Value = serde_json::from_str(manifest)
        .map_err(|error| format!("docs/config.json is not JSON: {error}"))?;
    Ok(value["settings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|setting| setting["tier"] == "stable")
        .filter_map(|setting| setting["name"].as_str().map(str::to_owned))
        .collect())
}

/// Tên biến trong bảng cấu hình của trang tương thích: các dòng bảng sau dòng tiêu đề bảng có cột "Group"/"Nhóm".
fn listed_names(page: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut in_table = false;
    for line in page.lines() {
        if !in_table {
            in_table = line.starts_with("| Group | Stable settings")
                || line.starts_with("| Nhóm | Biến ổn định");
            continue;
        }
        if !line.starts_with('|') {
            break;
        }
        let mut rest = line;
        while let Some(start) = rest.find('`') {
            let Some(length) = rest[start + 1..].find('`') else { break };
            let token = &rest[start + 1..start + 1 + length];
            if !token.is_empty()
                && token.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
            {
                names.insert(token.to_owned());
            }
            rest = &rest[start + length + 2..];
        }
    }
    names
}

fn compare(file: &str, stable: &BTreeSet<String>, listed: &BTreeSet<String>) -> Vec<Violation> {
    let mut violations = Vec::new();
    for name in stable.difference(listed) {
        violations.push(Violation {
            rule: RULE,
            location: file.to_owned(),
            message: format!(
                "{name} is marked `.stable()` in code but is not in the stable settings table; add \
                 it there (a recorded decision) or drop `.stable()`"
            ),
        });
    }
    for name in listed.difference(stable) {
        violations.push(Violation {
            rule: RULE,
            location: file.to_owned(),
            message: format!(
                "{name} is in the stable settings table but is not marked `.stable()` in code (or \
                 is not a setting)"
            ),
        });
    }
    violations
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(entries: &[(&str, &str, &str)]) -> String {
        let settings: Vec<Value> = entries
            .iter()
            .map(|(name, tier, description)| {
                serde_json::json!({ "name": name, "tier": tier, "description": description })
            })
            .collect();
        serde_json::json!({ "settings": settings }).to_string()
    }

    #[test]
    fn mo_ta_ngan_hay_thieu_dau_cham_bi_chan() {
        let text = manifest(&[
            ("A", "stable", "Too short."),
            ("B", "stable", "A long enough description without a period"),
            ("C", "stable", "A long enough description with a period."),
            ("D", "advanced", "short"),
        ]);
        let violations = check_manifest(&text).unwrap();
        let places: Vec<&str> = violations.iter().map(|v| v.location.as_str()).collect();
        assert_eq!(places, ["A", "B"]);
    }

    #[test]
    fn qua_sau_muoi_bien_on_dinh_bi_chan() {
        let entries: Vec<(String, &str, &str)> = (0..=MAX_STABLE)
            .map(|index| (format!("S{index}"), "stable", "A long enough description."))
            .collect();
        let borrowed: Vec<(&str, &str, &str)> =
            entries.iter().map(|(n, t, d)| (n.as_str(), *t, *d)).collect();
        let violations = check_manifest(&manifest(&borrowed)).unwrap();
        assert_eq!(violations.len(), 1);
        assert!(violations[0].message.contains("at most 60"));
    }

    #[test]
    fn bang_tuong_thich_phai_khop_tap_bien_on_dinh() {
        let page = "intro\n\n| Group | Stable settings |\n| ----- | --- |\n\
                    | Database | `DATABASE_URL`, `AUTOXIDE_GONE` |\n\nafter `OTHER_NAME`\n";
        let listed = listed_names(page);
        assert_eq!(listed, BTreeSet::from(["DATABASE_URL".to_owned(), "AUTOXIDE_GONE".to_owned()]));
        let stable = BTreeSet::from(["DATABASE_URL".to_owned(), "AUTOXIDE_NEW".to_owned()]);
        let violations = compare("page.md", &stable, &listed);
        let messages: Vec<&str> = violations.iter().map(|v| v.message.as_str()).collect();
        assert_eq!(violations.len(), 2, "{messages:?}");
        assert!(messages[0].contains("AUTOXIDE_NEW is marked"));
        assert!(messages[1].contains("AUTOXIDE_GONE is in the stable"));
    }

    #[test]
    fn danh_sach_giong_nhau_khong_co_loi() {
        let set = BTreeSet::from(["A".to_owned()]);
        assert!(compare("page.md", &set, &set.clone()).is_empty());
    }
}
