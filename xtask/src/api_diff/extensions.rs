//! So phần mở rộng `x-*` của operation OpenAPI: những dấu mà client và agent dựa vào ngoài schema.
//!
//! Hợp đồng:
//! - `x-public: true` (gọi không cần đăng nhập), `x-end-users: true` (người dùng cuối gọi được): mất là phá vỡ.
//! - `x-approval` (agent phải chờ người duyệt): thêm là phá vỡ (agent chạy một mình nhận `approval_required`).
//! - `x-approval-unless` (thân nào chạy ngay, đi cùng `x-approval`): bỏ hay đổi là phá vỡ (thân đó nay phải chờ).
//! - `x-idempotency: "required"`: thêm là phá vỡ (client cũ không gửi `Idempotency-Key`).
//! - `x-stability: "experimental"`: operation ổn định chuyển sang thử nghiệm là phá vỡ; operation vốn thử nghiệm thì
//!   mọi thay đổi chỉ là cảnh báo ([`relax_experimental`]) — ngoài cam kết (`docs/COMPATIBILITY.md`).
//! - `x-permissions` đổi: cảnh báo, như tool MCP (khoá cũ có thể mất quyền gọi).
//!
//! Không so: `x-sunset` (đọc ở
//! [`super::sunset_of`]), `x-data-class` và `x-autoxide-untrusted` (nhãn phân loại dữ liệu, không đổi cách gọi).

use super::*;

/// Giá trị `x-stability` của operation / tool thử nghiệm.
pub(super) const EXPERIMENTAL: &str = "experimental";

/// Operation `old` (bản cũ) được đánh dấu thử nghiệm.
pub(super) fn is_experimental(operation: &Value) -> bool {
    operation.get("x-stability").and_then(Value::as_str) == Some(EXPERIMENTAL)
}

/// Thay đổi `x-*` của một operation có ở cả hai bản.
pub(super) fn diff_extensions(report: &mut Report, label: &str, old: &Value, new: &Value) {
    let flag =
        |operation: &Value, key: &str| operation.get(key).and_then(Value::as_bool) == Some(true);
    if flag(old, "x-public") && !flag(new, "x-public") {
        report.breaking_at(
            "operation.sign_in_required",
            label,
            "The operation was public (`x-public`) and now needs a signed-in caller",
        );
    }
    if flag(old, "x-end-users") && !flag(new, "x-end-users") {
        report.breaking_at(
            "operation.end_users_removed",
            label,
            "End users could call the operation (`x-end-users`) and no longer can",
        );
    }
    match (old.get("x-approval"), new.get("x-approval")) {
        (None, Some(approval)) => report.breaking_at(
            "operation.approval_added",
            label,
            format!("Agents now need an approval to call it (`x-approval: {approval}`)"),
        ),
        (Some(before), Some(after)) if before != after => report.push(
            Level::Warning,
            "operation.approval_changed",
            label,
            format!("`x-approval` changed from {before} to {after}; review before releasing"),
        ),
        _ => {}
    }
    if let (Some(before), Some(_)) = (old.get("x-approval-unless"), new.get("x-approval"))
        && new.get("x-approval-unless") != Some(before)
    {
        report.breaking_at(
            "operation.approval_widened",
            label,
            format!(
                "Agents' calls with {before} ran at once (`x-approval-unless`) and may now wait"
            ),
        );
    }
    let required = |operation: &Value| {
        operation.get("x-idempotency").and_then(Value::as_str) == Some("required")
    };
    if required(new) && !required(old) {
        report.breaking_at(
            "operation.idempotency_required",
            label,
            "The operation now requires an `Idempotency-Key` header",
        );
    }
    if !is_experimental(old) && is_experimental(new) {
        report.breaking_at(
            "operation.became_experimental",
            label,
            "A stable operation is now marked `x-stability: experimental`",
        );
    }
    if old.get("x-permissions") != new.get("x-permissions") {
        report.push(
            Level::Warning,
            "operation.permissions_changed",
            label,
            "keys with the old permissions may no longer call it; review before releasing",
        );
    }
}

/// Phá vỡ trên hợp đồng thử nghiệm (operation, tool, event của module thử nghiệm) chỉ là cảnh báo: thứ thử nghiệm
/// được đổi giữa các bản minor, nên không chặn, nhưng vẫn in ra để người đọc changelog biết.
pub(super) fn relax_experimental(findings: Vec<Finding>) -> impl Iterator<Item = Finding> {
    findings.into_iter().map(|finding| match finding.level {
        Level::Breaking => Finding {
            level: Level::Warning,
            message: format!(
                "{} (experimental, not covered by the compatibility policy)",
                finding.message
            ),
            ..finding
        },
        _ => finding,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn rules(old: Value, new: Value) -> Vec<&'static str> {
        let mut report = Report::default();
        diff_extensions(&mut report, "GET /api/v1/x", &old, &new);
        report.breaking().map(|finding| finding.rule).collect()
    }

    #[test]
    fn mat_public_hay_end_users_la_pha_vo() {
        assert_eq!(rules(json!({"x-public": true}), json!({})), ["operation.sign_in_required"]);
        assert_eq!(rules(json!({"x-end-users": true}), json!({})), ["operation.end_users_removed"]);
        assert!(rules(json!({}), json!({"x-public": true, "x-end-users": true})).is_empty());
    }

    #[test]
    fn them_duyet_hay_bat_buoc_idempotency_la_pha_vo() {
        assert_eq!(rules(json!({}), json!({"x-approval": "agent"})), ["operation.approval_added"]);
        assert!(rules(json!({"x-approval": "agent"}), json!({})).is_empty());
        let spared = json!({"x-approval": "agent", "x-approval-unless": {"granted": false}});
        assert_eq!(
            rules(spared.clone(), json!({"x-approval": "agent"})),
            ["operation.approval_widened"]
        );
        assert!(rules(json!({"x-approval": "agent"}), spared.clone()).is_empty());
        assert!(rules(spared, json!({})).is_empty());
        assert_eq!(
            rules(json!({}), json!({"x-idempotency": "required"})),
            ["operation.idempotency_required"]
        );
        assert!(rules(json!({"x-idempotency": "required"}), json!({})).is_empty());
    }

    #[test]
    fn on_dinh_thanh_thu_nghiem_la_pha_vo_nguoc_lai_thi_khong() {
        assert_eq!(
            rules(json!({}), json!({"x-stability": "experimental"})),
            ["operation.became_experimental"]
        );
        assert!(rules(json!({"x-stability": "experimental"}), json!({})).is_empty());
    }

    #[test]
    fn doi_permission_chi_canh_bao() {
        let mut report = Report::default();
        diff_extensions(
            &mut report,
            "GET /api/v1/x",
            &json!({"x-permissions": ["notes.read"]}),
            &json!({"x-permissions": ["notes.manage"]}),
        );
        assert_eq!(report.breaking().count(), 0);
        assert_eq!(report.findings[0].rule, "operation.permissions_changed");
    }

    #[test]
    fn pha_vo_tren_operation_thu_nghiem_chi_canh_bao() {
        let old = json!({"openapi": "3.1.0", "paths": {"/api/v1/x": {
            "get": {"x-stability": "experimental", "responses": {"200": {"description": "ok"}}},
            "post": {"x-stability": "experimental", "responses": {"200": {"description": "ok"}}}
        }}});
        let new = json!({"openapi": "3.1.0", "paths": {"/api/v1/x": {
            "get": {"x-stability": "experimental", "x-public": true, "responses": {"201": {"description": "ok"}}}
        }}});
        let report = diff(&old, &new, Date::new(2026, 11, 15).unwrap());
        assert_eq!(report.breaking().count(), 0, "{:?}", report.findings);
        let warned: Vec<&str> = report
            .findings
            .iter()
            .filter(|finding| finding.level == Level::Warning)
            .map(|finding| finding.rule)
            .collect();
        assert_eq!(warned, ["response.status_removed", "operation.removed"]);
    }
}
