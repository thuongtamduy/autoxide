//! Test đồng thời của job nhắc hạn báo cáo sự cố, trên cả SQLite và Postgres: nhiều lượt quét
//! `compliance.incident_deadlines` chạy cùng lúc, và người xử lý sửa sự cố trong lúc đó, vẫn nhắc mỗi mốc đúng một
//! lần.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::job::{EnqueueOptions, Job, JobQueue};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde::Serialize;
use serde_json::json;
use uuid::Uuid;

use crate::cases_tests::events;
use crate::entity::incident;
use crate::privacy_tests::app;
use crate::tests::{call, run_jobs};

/// Số lượt quét chạy song song mỗi vòng (không quá số chỗ của worker trong `run_jobs`).
const SWEEPS: usize = 6;
/// Số sự cố.
const INCIDENTS: usize = 16;

#[derive(Serialize)]
struct IncidentDeadlines;

impl Job for IncidentDeadlines {
    const KIND: &'static str = "compliance.incident_deadlines";
}

/// Xếp `SWEEPS` lượt quét rồi chạy chúng cùng lúc trong một vòng worker.
async fn sweep_together(app: &TestApp) {
    let write_tx = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    for _ in 0..SWEEPS {
        JobQueue::new("compliance")
            .enqueue_database(&write_tx, &IncidentDeadlines, EnqueueOptions::default())
            .await
            .unwrap();
    }
    write_tx.commit().await.unwrap();
    run_jobs(app).await;
}

/// Sự cố phát hiện 50 giờ trước (qua mốc nhắc 48 giờ); lượt quét song song trên runtime nhiều thread, cùng lúc
/// người xử lý sửa từng sự cố (lưu cả dòng): mỗi sự cố đúng một event mốc 48, kể cả sau các vòng quét tiếp theo.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nhieu_luot_quet_va_sua_cung_luc_chi_nhac_mot_lan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mut ids = Vec::new();
        for index in 0..INCIDENTS {
            let input = json!({
                "title": format!("Leak {index}"), "severity": "critical",
                "detected_at": (Timestamp::now() - Duration::from_hours(50)).to_rfc3339(),
            });
            let (status, opened) = call(&app, "POST", "/incidents", "admin", Some(input)).await;
            assert_eq!(status, StatusCode::CREATED, "{opened}");
            ids.push(opened["data"]["id"].as_str().unwrap().to_owned());
        }

        // Mỗi sự cố một lần sửa, mọi lần sửa chạy song song với nhau và với các lượt quét.
        let edits = futures_util::future::join_all(ids.iter().map(|id| {
            let app = &app;
            async move {
                let change = json!({"title": format!("Leak {id} (checked)")});
                let (status, body) =
                    call(app, "PATCH", &format!("/incidents/{id}"), "admin", Some(change)).await;
                // Job nhắc không đổi `updated_at`: sửa của người xử lý không bị 412 vì job.
                assert_eq!(status, StatusCode::OK, "{body}");
            }
        }));
        tokio::join!(sweep_together(&app), edits);
        for _ in 0..2 {
            sweep_together(&app).await;
        }

        let near = events(app.database(), "compliance.incident_deadline_near").await;
        for id in &ids {
            let mine: Vec<_> = near.iter().filter(|event| event["incident_id"] == *id).collect();
            assert_eq!(mine.len(), 1, "{id}: {near:?}");
            assert_eq!(mine[0]["hours_since_detection"], 48, "{near:?}");
        }
        assert_eq!(near.len(), ids.len(), "{near:?}");
    })
    .await
    .unwrap();
}

/// Tất định, cùng thứ tự với sửa sự cố chạy chen giữa một lượt quét: người xử lý đọc sự cố trước khi job ghi mốc đã
/// nhắc, rồi lưu cả dòng sau khi job commit (guard `updated_at` vẫn khớp vì job không đổi nó). Mốc không bị lùi, job
/// sau không nhắc lại.
#[tokio::test]
async fn luu_ban_doc_cu_sau_khi_nhac_khong_lui_moc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let input = json!({
            "title": "Leak", "severity": "critical",
            "detected_at": (Timestamp::now() - Duration::from_hours(50)).to_rfc3339(),
        });
        let (_, opened) = call(&app, "POST", "/incidents", "admin", Some(input)).await;
        let id: Uuid = opened["data"]["id"].as_str().unwrap().parse().unwrap();
        let tenant = app.default_tenant();
        let stale = tenant
            .db()
            .read_latest()
            .find::<incident::Model>()
            .filter(incident::Model::ID.eq(id))
            .one()
            .await
            .unwrap()
            .unwrap();

        sweep_together(&app).await;
        let mut after = stale.clone();
        after.title = "Leak (edited)".to_owned();
        after.updated_at = Timestamp::now();
        let transaction = tenant.db().begin_write().await.unwrap();
        let saved =
            incident::save(&transaction, &after, incident::Model::UPDATED_AT.eq(stale.updated_at))
                .await;
        assert_eq!(saved.unwrap(), 1);
        transaction.commit().await.unwrap();
        sweep_together(&app).await;

        let near = events(app.database(), "compliance.incident_deadline_near").await;
        assert_eq!(near.len(), 1, "{near:?}");
    })
    .await
    .unwrap();
}

/// Bản sao đọc trễ (`DATABASE_READ_URL`): sửa sự cố với `If-Match` của bản mới nhất dựng bản ghi từ bản mới nhất, không
/// từ bản sao — bản sao cũ từng làm lần sửa thứ hai ghi đè lại mức độ vừa sửa ở lần đầu (mất cập nhật).
#[tokio::test]
async fn sua_su_co_khi_ban_sao_doc_tre_khong_mat_cap_nhat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let input = json!({
            "title": "Leak", "severity": "critical",
            "detected_at": (Timestamp::now() - Duration::from_hours(2)).to_rfc3339(),
        });
        let (_, opened) = call(&app, "POST", "/incidents", "admin", Some(input)).await;
        let id: Uuid = opened["data"]["id"].as_str().unwrap().parse().unwrap();
        test.freeze_reads(app.database()).await.unwrap();
        let path = format!("/api/v1/compliance/incidents/{id}");

        let first = app
            .request(autoxide_testkit::http::Method::PATCH, &path)
            .token("admin")
            .json(json!({ "severity": "low" }))
            .send()
            .await
            .unwrap();
        assert_eq!(first.status_code(), StatusCode::OK, "{}", first.json());
        let version = first.header("etag").to_owned();
        let second = app
            .request(autoxide_testkit::http::Method::PATCH, &path)
            .token("admin")
            .header("if-match", &version)
            .json(json!({ "title": "Leak (scoped)" }))
            .send()
            .await
            .unwrap();
        assert_eq!(second.status_code(), StatusCode::OK, "{}", second.json());

        let row = app
            .default_tenant()
            .db()
            .read_latest()
            .find::<incident::Model>()
            .filter(incident::Model::ID.eq(id))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!((row.title.as_str(), row.severity.as_str()), ("Leak (scoped)", "low"));
    })
    .await
    .unwrap();
}
