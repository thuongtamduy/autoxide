//! Dữ liệu cá nhân trong audit và dấu vết đọc audit: phần của audit trong bản xuất dữ liệu cá nhân, event mỗi lần xuất
//! audit log, tool MCP "hoạt động gần đây". Cả SQLite và Postgres.

use autoxide_kernel::event::{Actor, Delivered, EventHandler};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

async fn setup(test: &TestDatabase) -> (TestApp, crate::recorder::Recorder) {
    let app = TestApp::builder(test)
        .user("auditor", 0xa0d, &["audit.read"])
        .user("ada", 0xada, &[])
        .module(crate::declared_events::Declared("notes", &["notes.note_updated"]))
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let keys = app.api::<autoxide_kernel::unstable::security::DataKeys>().unwrap();
    (app, crate::recorder::Recorder::new((*keys).clone()))
}

fn happened(app: &TestApp, name: &str, actor: Uuid, subject: &str, after: Value) -> Delivered {
    Delivered::new(app.default_tenant(), "auth", name.to_owned(), json!({"after": after}))
        .actor(Actor::user(actor))
        .subject(Some(subject.to_owned()))
        .occurred_at(Timestamp::now())
}

/// Bản xuất: việc chủ thể đã làm (không có trước / sau — dữ liệu bản ghi của người khác), thay đổi về tài khoản của họ
/// (có trước / sau, không có người làm). Dòng của người khác không lọt vào.
#[tokio::test]
async fn ban_xuat_du_lieu_ca_nhan_co_phan_audit() {
    TestDatabase::run(async |test| {
        let (app, recorder) = setup(test).await;
        let (ada, admin, bob) = (Uuid::from_u128(0xada), Uuid::now_v7(), Uuid::now_v7());
        // Nhiều hơn một lô (lô 3 dòng khi test): bản xuất đủ mọi dòng, không trùng.
        for note in 1..=7 {
            let subject = format!("notes.note:{note}");
            let edit =
                happened(&app, "notes.note_updated", ada, &subject, json!({"title": "Bob's"}))
                    .origin(Some(autoxide_kernel::event::RequestOrigin::new(
                        format!("req-{note}"),
                        Some("198.51.100.4".parse().unwrap()),
                        Some(6000),
                    )));
            recorder.handle(&edit).await.unwrap();
        }
        let about = format!("auth.user:{ada}");
        let renamed = happened(&app, "auth.user_updated", admin, &about, json!({"name": "Ada L."}));
        recorder.handle(&renamed).await.unwrap();
        let other =
            happened(&app, "auth.user_updated", bob, &format!("auth.user:{bob}"), json!({}));
        recorder.handle(&other).await.unwrap();

        let data = app.modules().personal_data().export(&app.default_tenant(), ada).await.unwrap();
        let part = &data["audit"];
        let actions = part["actions"].as_array().unwrap();
        assert_eq!(actions.len(), 7, "{part}");
        let mut subjects: Vec<&str> =
            actions.iter().map(|row| row["subject"].as_str().unwrap()).collect();
        subjects.sort_unstable();
        subjects.dedup();
        assert_eq!(subjects.len(), 7, "{part}");
        assert_eq!(part["actions"][0]["action"], "notes.note_updated");
        assert_eq!(part["actions"][0]["subject"], "notes.note:1");
        assert!(part["actions"][0].get("after").is_none());
        // Nguồn request của chính thao tác của Ada (IP, cổng nguồn): dữ liệu cá nhân của Ada.
        assert_eq!(
            part["actions"][0]["origin"],
            json!({"request_id": "req-1", "client_ip": "198.51.100.4", "client_port": 6000})
        );
        assert_eq!(part["about_you"].as_array().unwrap().len(), 1, "{part}");
        assert_eq!(part["about_you"][0]["after"], json!({"name": "Ada L."}));
        assert!(part["about_you"][0].get("actor_user_id").is_none());
    })
    .await
    .unwrap();
}

/// Mỗi lần xuất audit log (REST hay tool MCP) ghi event `audit.log_exported`: ai xuất, bộ lọc, định dạng, số dòng.
#[tokio::test]
async fn xuat_audit_log_de_lai_dau_vet() {
    TestDatabase::run(async |test| {
        let (app, recorder) = setup(test).await;
        let ada = Uuid::from_u128(0xada);
        for subject in ["notes.note:1", "notes.note:2"] {
            recorder
                .handle(&happened(&app, "notes.note_updated", ada, subject, json!({})))
                .await
                .unwrap();
        }
        let answer = app
            .get(&format!("/api/v1/audit/export?format=csv&actor_user_id={ada}"))
            .token("auditor")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);

        let sql = "SELECT name, actor_user_id, payload FROM audit_events ORDER BY id";
        let rows: Vec<(String, Option<Uuid>, String)> =
            autoxide_testkit::all_tenants(app.database()).read().sql(sql).all().await.unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        let (name, actor, payload) = &rows[0];
        assert_eq!(name, "audit.log_exported");
        assert_eq!(*actor, Some(Uuid::from_u128(0xa0d)));
        let payload: Value = serde_json::from_str(payload).unwrap();
        assert_eq!(payload["entries"], 2);
        assert_eq!(payload["format"], "csv");
        assert_eq!(payload["filter"]["actor_user_id"], ada.to_string());
        assert_eq!(payload["filter"]["subject"], Value::Null);

        // Xuất bị từ chối (lọc sai) thì không ghi gì.
        let refused =
            app.get("/api/v1/audit/export?subject=bad").token("auditor").send().await.unwrap();
        assert_eq!(refused.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let rows: Vec<(String,)> = autoxide_testkit::all_tenants(app.database())
            .read()
            .sql("SELECT name FROM audit_events")
            .all()
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);

        // Tool MCP `audit.export_entries` ghi cùng event; vượt trần của tool (file đã dựng > 1 MiB) thì từ chối và
        // không ghi gì.
        let client = app.mcp("auditor").await.unwrap();
        let arguments = json!({"actor_user_id": ada, "format": "ndjson"});
        let answer = client.call_tool(tool("audit.export_entries", arguments)).await.unwrap();
        assert_eq!(answer.is_error, Some(false), "{answer:?}");
        let sql = "SELECT name, payload FROM audit_events ORDER BY id";
        let rows: Vec<(String, String)> =
            autoxide_testkit::all_tenants(app.database()).read().sql(sql).all().await.unwrap();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[1].0, "audit.log_exported");
        let payload: Value = serde_json::from_str(&rows[1].1).unwrap();
        assert_eq!(
            (payload["entries"].clone(), payload["format"].clone()),
            (json!(2), json!("ndjson"))
        );
        // Trước / sau nhỏ (dưới trần đọc sớm) nhưng nhiều dòng: file đã dựng vượt 1 MiB vì mọi cột.
        for n in 0..1500 {
            let subject = format!("notes.note:{n}");
            let event =
                happened(&app, "notes.note_updated", ada, &subject, json!({"t": "x".repeat(400)}));
            recorder.handle(&event).await.unwrap();
        }
        let answer = client.call_tool(tool("audit.export_entries", json!({}))).await.unwrap();
        let problem = answer.structured_content.unwrap_or(Value::Null);
        assert_eq!(problem["code"], "audit.export_too_large_for_tool", "{problem}");
        client.cancel().await.unwrap();
        let rows: Vec<(String,)> = autoxide_testkit::all_tenants(app.database())
            .read()
            .sql("SELECT name FROM audit_events")
            .all()
            .await
            .unwrap();
        assert_eq!(rows.len(), 2, "lần xuất bị từ chối không để lại event");
    })
    .await
    .unwrap();
}

/// Tool MCP `audit.list_activity` cùng service với `GET /audit/activity`: ai đăng nhập cũng gọi được, cùng trang; ngôn
/// ngữ lạ báo lỗi.
#[tokio::test]
async fn tool_hoat_dong_gan_day_nhu_rest() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ada", 0xada, &["branch.read"])
            .module(crate::activity_tests::Branch)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let keys = app.api::<autoxide_kernel::unstable::security::DataKeys>().unwrap();
        let recorder = crate::recorder::Recorder::new((*keys).clone());
        // Hai dòng hoạt động ada đọc được: trang không rỗng, so được nội dung.
        for name in ["first", "second"] {
            let payload = json!({"after": {"org_id": null, "name": name}});
            let line = Delivered::new(app.default_tenant(), "branch", "branch.note_added", payload)
                .actor(Actor::user(Uuid::now_v7()))
                .occurred_at(Timestamp::now());
            recorder.handle(&line).await.unwrap();
        }
        let rest = app.get("/api/v1/audit/activity").token("ada").send().await.unwrap();
        assert_eq!(rest.status_code(), StatusCode::OK);
        let rest: Value = rest.json();
        assert_eq!(rest["data"].as_array().unwrap().len(), 2, "{rest}");

        let ada = app.mcp("ada").await.unwrap();
        let answer = ada.call_tool(tool("audit.list_activity", json!({}))).await.unwrap();
        let page = answer.structured_content.unwrap();
        assert_eq!(page["data"], rest["data"]);
        assert!(page["pagination"].is_object(), "{page}");
        let bad =
            ada.call_tool(tool("audit.list_activity", json!({"language": "fr"}))).await.unwrap();
        assert_eq!(bad.structured_content.unwrap()["code"], "validation_failed");
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
