//! Luật `osv-ignores`: `osv-scanner.toml` (OpenSSF Scorecard đọc file này) và `deny.toml` bỏ qua đúng cùng tập
//! advisory. Hai danh sách lệch nhau thì hoặc Scorecard báo lỗ hổng đã chấp nhận, hoặc ta lỡ giấu thêm một cái.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::boundaries::Violation;

/// Mã `id = "…"` ở các dòng của file TOML (cả dạng một dòng của `deny.toml` lẫn `[[IgnoredVulns]]`).
fn ignored_ids(text: &str) -> BTreeSet<String> {
    text.lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .filter_map(|line| {
            let rest = line.split("id = \"").nth(1)?;
            Some(rest.split('"').next()?.to_owned())
        })
        .collect()
}

fn compare(deny: &str, osv: &str) -> Vec<String> {
    let (deny, osv) = (ignored_ids(deny), ignored_ids(osv));
    let mut messages = Vec::new();
    for id in deny.difference(&osv) {
        messages.push(format!("{id} is ignored in deny.toml but missing from osv-scanner.toml"));
    }
    for id in osv.difference(&deny) {
        messages.push(format!("{id} is ignored in osv-scanner.toml but missing from deny.toml"));
    }
    messages
}

pub fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let read = |file: &str| {
        fs::read_to_string(root.join(file)).map_err(|error| format!("cannot read {file}: {error}"))
    };
    Ok(compare(&read("deny.toml")?, &read("osv-scanner.toml")?)
        .into_iter()
        .map(|message| Violation {
            rule: "osv-ignores",
            location: "osv-scanner.toml".to_owned(),
            message,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DENY: &str = "ignore = [\n  { id = \"RUSTSEC-1\", reason = \"a\" },\n  { id = \"RUSTSEC-2\", reason = \"b\" },\n]\n";

    #[test]
    fn hai_danh_sach_giong_nhau_thi_khong_loi() {
        let osv = "[[IgnoredVulns]]\nid = \"RUSTSEC-2\"\nreason = \"b\"\n\n[[IgnoredVulns]]\nid = \"RUSTSEC-1\"\n";
        assert!(compare(DENY, osv).is_empty());
    }

    #[test]
    fn bao_ca_hai_chieu_lech_va_bo_qua_comment() {
        let osv = "# id = \"RUSTSEC-2\"\n[[IgnoredVulns]]\nid = \"RUSTSEC-1\"\n\n[[IgnoredVulns]]\nid = \"RUSTSEC-3\"\n";
        assert_eq!(
            compare(DENY, osv),
            [
                "RUSTSEC-2 is ignored in deny.toml but missing from osv-scanner.toml",
                "RUSTSEC-3 is ignored in osv-scanner.toml but missing from deny.toml",
            ]
        );
    }
}
