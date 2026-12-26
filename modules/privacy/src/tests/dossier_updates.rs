//! Hạn cập nhật hồ sơ đánh giá tác động đã nộp (Nghị định 356/2025/NĐ-CP Điều 20): mục đích mới → mốc 06 tháng kế tiếp
//! từ lần nộp đầu; đổi liên lạc bảo vệ dữ liệu → 10 ngày; nhắc qua job — trên database gate đang chọn.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};

use super::dossiers::complete_content;
use super::{app, events, purpose, rest};

fn at(value: &Value) -> Timestamp {
    Timestamp::parse_rfc3339(value.as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn ho_so_da_nop_co_han_cap_nhat_khi_co_thay_doi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        // Hồ sơ đánh giá tác động đã lập, nộp ngày hôm nay; sổ hoạt động xử lý không phải nộp.
        let body = json!({"kind": "processing_impact", "title": "Toàn bộ hoạt động"});
        let (_, created) = rest(&app, "POST", "/dossiers", "dpo", Some(body)).await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let fill = json!({"content": complete_content(&app, "processing_impact").await});
        rest(&app, "PATCH", &format!("/dossiers/{id}"), "dpo", Some(fill)).await;
        let (status, _) =
            rest(&app, "POST", &format!("/dossiers/{id}/finalize"), "dpo", None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, submitted) =
            rest(&app, "POST", &format!("/dossiers/{id}/submission"), "dpo", Some(json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{submitted}");
        assert!(submitted["data"]["update_due_at"].is_null());
        let filed = at(&submitted["data"]["submitted_at"]);

        // Mục đích mới: hạn là mốc 06 tháng từ lần nộp đầu.
        purpose(&app, "marketing.email").await;
        let (_, got) = rest(&app, "GET", &format!("/dossiers/{id}"), "dpo", None).await;
        let due = at(&got["data"]["update_due_at"]);
        assert_eq!(got["data"]["update_reason"], "new_purpose");
        assert_eq!(due, crate::rules::add_months(filed, 6));
        assert!(due > Timestamp::now() + Duration::from_days(175), "{due}");

        // Đổi người phụ trách bảo vệ dữ liệu: 10 ngày — sớm hơn, nên thay.
        let profile = json!({"name": "Example Co.", "protection_unit": "DPO Team"});
        let (status, _) = rest(&app, "PUT", "/controller", "dpo", Some(profile)).await;
        assert_eq!(status, StatusCode::OK);
        let profile = json!({"name": "Example Co.", "protection_unit": "Legal Team"});
        rest(&app, "PUT", "/controller", "dpo", Some(profile)).await;
        let (_, got) = rest(&app, "GET", &format!("/dossiers/{id}"), "dpo", None).await;
        let short = at(&got["data"]["update_due_at"]);
        assert_eq!(got["data"]["update_reason"], "protection_contact");
        assert!(
            short < Timestamp::now() + Duration::from_days(11)
                && short > Timestamp::now() + Duration::from_days(9)
        );
        // Mục đích mới nữa: hạn 06 tháng muộn hơn, giữ hạn 10 ngày.
        purpose(&app, "marketing.sms").await;
        let (_, got) = rest(&app, "GET", &format!("/dossiers/{id}"), "dpo", None).await;
        assert_eq!(at(&got["data"]["update_due_at"]), short);

        // Lùi hạn về quá khứ để job nhắc (quá hạn): một lời nhắc, chạy lại không nhắc thêm.
        let sweep = autoxide_testkit::all_tenants(app.database());
        let transaction = sweep.begin_write().await.unwrap();
        let past = Timestamp::now() - Duration::from_hours(1);
        transaction
            .update::<crate::entity::Dossier>()
            .set(crate::entity::Dossier::UPDATE_DUE_AT, Some(past))
            .set(crate::entity::Dossier::REMIND_AT, Some(past))
            .filter(crate::entity::Dossier::ID.eq(id.parse::<uuid::Uuid>().unwrap()))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        while app.run_jobs().await.unwrap() > 0 {}
        let count = |names: Vec<String>| {
            names.iter().filter(|name| *name == "privacy.dossier_deadline").count()
        };
        assert_eq!(count(events(app.database()).await), 1);
        while app.run_jobs().await.unwrap() > 0 {}
        assert_eq!(count(events(app.database()).await), 1);
        // Hạn đã qua không chặn hạn của thay đổi mới: mục đích mới đặt lại mốc 06 tháng kế tiếp.
        purpose(&app, "marketing.push").await;
        let (_, got) = rest(&app, "GET", &format!("/dossiers/{id}"), "dpo", None).await;
        assert_eq!(at(&got["data"]["update_due_at"]), crate::rules::add_months(filed, 6));
    })
    .await
    .unwrap();
}

/// Mốc tháng theo lịch Việt Nam: tháng ngắn hơn thì ngày cuối tháng, giờ giữ nguyên.
#[test]
fn cong_thang_theo_lich() {
    let at = Timestamp::parse_rfc3339("2026-08-31T03:00:00Z").unwrap();
    assert_eq!(
        crate::rules::add_months(at, 6),
        Timestamp::parse_rfc3339("2027-02-28T03:00:00Z").unwrap()
    );
    let at = Timestamp::parse_rfc3339("2026-01-15T20:00:00Z").unwrap(); // 16/01 giờ Việt Nam
    assert_eq!(
        crate::rules::add_months(at, 12),
        Timestamp::parse_rfc3339("2027-01-15T20:00:00Z").unwrap()
    );
}
