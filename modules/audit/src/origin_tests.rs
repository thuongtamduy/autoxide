//! Nguồn request của dòng audit (NĐ 333/2026 Điều 16 khoản 6 điểm b): request id, IP, cổng nguồn lưu cùng dòng; IP và
//! cổng chỉ hiện với `audit.read_origin`; lọc theo `request_id`; sửa nguồn trong database thì kiểm chuỗi báo hỏng; xoá
//! tài khoản bỏ dữ liệu của dòng mà giữ nguồn. Chạy trên SQLite và Postgres.

use autoxide_kernel::event::{Actor, Delivered, EventHandler as _, RequestOrigin};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::security::DataKeys;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use autoxide_kernel::db::Queries as _;

use crate::entity::AuditEntry;
use crate::recorder::Recorder;

async fn get(app: &TestApp, uri: &str, who: &str) -> Value {
    let answer = app.get(uri).token(who).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
    answer.json()
}

#[tokio::test]
async fn nguon_request_luu_che_loc_va_khong_sua_duoc() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("auditor", 9, &["audit.read", "audit.verify"])
            .user("security", 8, &["audit.read", "audit.read_origin"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let recorder = Recorder::new((*app.api::<DataKeys>().unwrap()).clone());
        let tenant = app.default_tenant();
        let user = Uuid::now_v7();
        let subject = Some(format!("auth.user:{user}"));
        let signed_in = Delivered::new(
            tenant.clone(),
            "auth",
            "auth.signed_in",
            json!({"after": {"method": "password"}}),
        )
        .actor(Actor::user(user))
        .subject(subject.clone())
        .occurred_at(Timestamp::now())
        .origin(Some(RequestOrigin::new(
            "req-sign-in-1",
            Some("203.0.113.7".parse().unwrap()),
            Some(51234),
        )));
        recorder.handle(&signed_in).await.unwrap();
        // Event của job: không có nguồn.
        let job = Delivered::new(tenant.clone(), "auth", "auth.session_expired", json!({}))
            .subject(subject.clone())
            .occurred_at(Timestamp::now());
        recorder.handle(&job).await.unwrap();

        // Người có `audit.read_origin` thấy đủ; người chỉ có `audit.read` thấy request id, không thấy IP / cổng.
        let full = get(&app, &format!("/api/v1/audit/{}", signed_in.id), "security").await;
        assert_eq!(
            full["data"]["origin"],
            json!({"request_id": "req-sign-in-1", "client_ip": "203.0.113.7", "client_port": 51234})
        );
        let masked = get(&app, &format!("/api/v1/audit/{}", signed_in.id), "auditor").await;
        assert_eq!(
            masked["data"]["origin"],
            json!({"request_id": "req-sign-in-1", "client_ip": null, "client_port": null})
        );
        assert!(!masked.to_string().contains("203.0.113.7"));
        let none = get(&app, &format!("/api/v1/audit/{}", job.id), "security").await;
        assert_eq!(none["data"]["origin"], Value::Null);
        // Lọc theo request id (REST và tool MCP).
        let page = get(&app, "/api/v1/audit?request_id=req-sign-in-1", "auditor").await;
        let ids: Vec<&Value> =
            page["data"].as_array().unwrap().iter().map(|entry| &entry["id"]).collect();
        assert_eq!(ids, [&json!(signed_in.id)]);
        let client = app.mcp("security").await.unwrap();
        let listed = client
            .call_tool(autoxide_testkit::tool(
                "audit.list_entries",
                json!({"request_id": "req-sign-in-1"}),
            ))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        client.cancel().await.unwrap();
        assert_eq!(listed["data"][0]["origin"]["client_port"], 51234, "{listed}");

        // Xoá tài khoản: bỏ dữ liệu của dòng, giữ nguồn (nhật ký đăng nhập theo luật); chuỗi vẫn nguyên.
        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED,
            json!({"before": {"id": user}}),
        )
        .subject(subject.clone())
        .occurred_at(Timestamp::now());
        recorder.handle(&deleted).await.unwrap();
        let read = |id: Uuid| {
            let tenant = tenant.clone();
            async move {
                tenant
                    .db()
                    .read()
                    .find::<AuditEntry>()
                    .filter(AuditEntry::ID.eq(id))
                    .one()
                    .await
                    .unwrap()
                    .unwrap()
            }
        };
        let row = read(signed_in.id).await;
        assert_eq!((row.after.as_deref(), row.client_ip.as_deref()), (None, Some("203.0.113.7")));
        let checked = crate::query_tests::verified(&app, "auditor").await;
        assert_eq!(checked["data"]["status"], "intact", "{checked}");

        // Ai đó sửa IP trong database: kiểm chuỗi chỉ ra dòng đó.
        let tx = tenant.db().begin_write().await.unwrap();
        tx.update::<AuditEntry>()
            .set(AuditEntry::CLIENT_IP, Some("198.51.100.1".to_owned()))
            .filter(AuditEntry::ID.eq(signed_in.id))
            .exec()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let broken = crate::query_tests::verified(&app, "auditor").await;
        assert_eq!(broken["data"]["status"], "broken", "{broken}");
        assert_eq!(broken["data"]["broken_entry_id"], json!(signed_in.id));
        assert_eq!(broken["data"]["reason"], "its request origin was changed");

        // Xoá hẳn nguồn (cả bốn cột, kể cả chữ ký): chữ ký nguồn nằm trong mã băm chuỗi, nên vẫn bị phát hiện.
        let tx = tenant.db().begin_write().await.unwrap();
        tx.update::<AuditEntry>()
            .set(AuditEntry::REQUEST_ID, None)
            .set(AuditEntry::CLIENT_IP, None)
            .set(AuditEntry::CLIENT_PORT, None)
            .set(AuditEntry::ORIGIN_MAC, None)
            .filter(AuditEntry::ID.eq(signed_in.id))
            .exec()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let stripped = crate::query_tests::verified(&app, "auditor").await;
        assert_eq!(stripped["data"]["status"], "broken", "{stripped}");
        assert_eq!(stripped["data"]["broken_entry_id"], json!(signed_in.id));
    })
    .await
    .unwrap();
}
