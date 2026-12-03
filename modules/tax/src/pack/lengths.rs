//! Độ dài chuỗi của gói thuế so với cột database của nó.

use super::Pack;

/// Chuỗi đi vào cột `varchar(n)`: Postgres từ chối chuỗi dài hơn bằng lỗi database (`internal_error`), SQLite không
/// kiểm — báo ở đây để cả hai database cho cùng lỗi rõ. Postgres đếm ký tự, không đếm byte.
pub(super) fn problems(pack: &Pack, problems: &mut Vec<String>) {
    let mut check = |what: &str, field: &str, value: &str, limit: usize| {
        let length = value.chars().count();
        if length > limit {
            problems.push(format!("{what}: `{field}` has {length} characters, at most {limit}"));
        }
    };
    check("pack", "checked_on", &pack.checked_on, 10);
    for found in &pack.jurisdictions {
        let what = format!("jurisdiction {}", found.code);
        check(&what, "code", &found.code, 8);
        check(&what, "name", &found.name, 200);
    }
    for found in &pack.categories {
        let what = format!("category {}", found.code);
        check(&what, "code", &found.code, 64);
        check(&what, "name_en", &found.name_en, 200);
        check(&what, "name_vi", &found.name_vi, 200);
        check(&what, "tax_kind", &found.tax_kind, 16);
    }
    for (index, found) in pack.rates.iter().enumerate() {
        let what = format!("rate {index} ({})", found.category_code);
        check(&what, "tax_kind", &found.tax_kind, 16);
        check(&what, "rate_percent", &found.rate_percent, 32);
    }
    for (index, found) in pack.withholding_rates.iter().enumerate() {
        let what = format!("withholding rate {index}");
        check(&what, "payer_kind", &found.payer_kind, 32);
        check(&what, "payee_regime", &found.payee_regime, 32);
        check(&what, "business_line", &found.business_line, 32);
        check(&what, "tax_kind", &found.tax_kind, 16);
        check(&what, "rate_percent", &found.rate_percent, 32);
    }
    for (index, found) in pack.rules.iter().enumerate() {
        check(&format!("rule {index}"), "code", &found.code, 64);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{BUNDLED_VN, parse_pack};

    /// Chuỗi dài hơn cột bị báo trong cùng lỗi `validation_failed` với các chỗ sai khác; đúng giới hạn thì nhận.
    #[test]
    fn chuoi_qua_dai_bi_bao_truoc_khi_ghi() {
        let mut pack: serde_json::Value = serde_json::from_str(BUNDLED_VN).unwrap();
        // 200 ký tự có dấu vừa cột (Postgres đếm ký tự, không đếm byte).
        pack["categories"][0]["name_vi"] = "ệ".repeat(200).into();
        parse_pack(&pack.to_string()).unwrap();
        pack["categories"][0]["name_vi"] = "ệ".repeat(201).into();
        pack["jurisdictions"][0]["name"] = "x".repeat(201).into();
        pack["withholding_rates"][0]["business_line"] = "b".repeat(33).into();
        pack["rules"][0]["code"] = "r".repeat(65).into();
        let error = parse_pack(&pack.to_string()).unwrap_err();
        assert_eq!(error.code(), "validation_failed");
        let problems: Vec<String> =
            error.fields().iter().map(|field| field.message.clone()).collect();
        for text in [
            "`name_vi` has 201 characters, at most 200",
            "`name` has 201 characters, at most 200",
            "`business_line` has 33 characters, at most 32",
            "`code` has 65 characters, at most 64",
        ] {
            assert!(problems.iter().any(|problem| problem.contains(text)), "{text}: {problems:?}");
        }
    }
}
