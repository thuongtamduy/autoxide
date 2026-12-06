//! Test đồng thời của lịch nhắc hạn vụ việc, trên cả SQLite và Postgres: nhiều lượt quét
//! `compliance.case_deadlines` chạy cùng lúc (nhiều worker / nhiều tiến trình) vẫn nhắc mỗi mốc đúng một lần.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::job::{EnqueueOptions, JobQueue};
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::Value;
use uuid::Uuid;

use crate::cases_tests::{
    CaseDeadlines, app, copyright_case, events, set_optional, set_time, staff_case,
};
use crate::entity::case;
use crate::tests::{call, run_jobs};

/// Số lượt quét chạy song song mỗi vòng (không quá số chỗ của worker trong `run_jobs`).
const SWEEPS: usize = 6;
/// Số vụ mỗi loại hạn.
const PER_STEP: usize = 8;

/// Xếp `SWEEPS` lượt quét rồi chạy chúng cùng lúc trong một vòng worker.
async fn sweep_together(app: &autoxide_testkit::TestApp) {
    let write_tx = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    for _ in 0..SWEEPS {
        JobQueue::new("compliance")
            .enqueue_database(&write_tx, &CaseDeadlines, EnqueueOptions::default())
            .await
            .unwrap();
    }
    write_tx.commit().await.unwrap();
    run_jobs(app).await;
}

/// Số event `compliance.case_overdue` của vụ `id` ở mốc `step`.
fn count(overdue: &[Value], id: &str, step: &str) -> usize {
    overdue.iter().filter(|event| event["case_id"] == id && event["step"] == step).count()
}

/// Vụ quá ba loại hạn (tạm gỡ, xác nhận, quyết định), mỗi loại `PER_STEP` vụ; nhiều lượt quét song song trên
/// runtime nhiều thread, nhiều vòng: mỗi vụ một event đúng mốc của nó. Nhiều vụ để các lượt quét chồng nhau: lượt
/// này đọc danh sách trước khi lượt kia đánh dấu, rồi xử lý vụ sau khi lượt kia đã commit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nhieu_luot_quet_cung_luc_chi_nhac_mot_lan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mut cases = Vec::new();
        for _ in 0..PER_STEP {
            for (step, body) in [
                ("restrict", copyright_case("shop.item:1")),
                ("ack", staff_case("other", "shop.item:1")),
                ("decide", staff_case("other", "shop.item:2")),
            ] {
                let (status, opened) = call(&app, "POST", "/cases", "admin", Some(body)).await;
                assert_eq!(status, StatusCode::CREATED, "{opened}");
                let id = opened["data"]["id"].as_str().unwrap().to_owned();
                let past = "2020-01-01T00:00:00Z";
                match step {
                    "restrict" => set_optional(&app, &id, case::Model::RESTRICT_DUE_AT, past).await,
                    "ack" => set_time(&app, &id, case::Model::ACK_DUE_AT, past).await,
                    _ => set_time(&app, &id, case::Model::DECIDE_BY, past).await,
                }
                cases.push((step, id));
            }
        }

        for _ in 0..3 {
            sweep_together(&app).await;
        }

        let overdue = events(app.database(), "compliance.case_overdue").await;
        for (step, id) in &cases {
            assert_eq!(count(&overdue, id, step), 1, "{step} {id}: {overdue:?}");
        }
        assert_eq!(overdue.len(), cases.len(), "{overdue:?}");
    })
    .await
    .unwrap();
}

/// Người xử lý ghi vào vụ (lưu cả dòng vụ) đúng lúc nhiều lượt quét đang nhắc hạn quyết định: dấu "đã nhắc" không bị
/// bản đọc cũ ghi đè, nên các vòng quét sau không nhắc lại.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn luu_vu_trong_luc_quet_khong_nhac_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mut ids = Vec::new();
        for _ in 0..PER_STEP * 2 {
            let (status, opened) =
                call(&app, "POST", "/cases", "admin", Some(staff_case("other", "shop.item:2")))
                    .await;
            assert_eq!(status, StatusCode::CREATED, "{opened}");
            let id = opened["data"]["id"].as_str().unwrap().to_owned();
            set_time(&app, &id, case::Model::DECIDE_BY, "2020-01-01T00:00:00Z").await;
            ids.push(id);
        }

        // Mỗi vụ một lần ghi, mọi lần ghi chạy song song với nhau và với các lượt quét.
        let notes = futures_util::future::join_all(ids.iter().map(|id| {
            let app = &app;
            async move {
                let note = serde_json::json!({"kind": "note", "body": "checked the evidence"});
                let (status, body) =
                    call(app, "POST", &format!("/cases/{id}/entries"), "admin", Some(note)).await;
                // Lượt quét không đổi `updated_at`: ghi của người xử lý không bị 412 vì job nhắc.
                assert_eq!(status, StatusCode::CREATED, "{body}");
            }
        }));
        tokio::join!(sweep_together(&app), notes);
        for _ in 0..2 {
            sweep_together(&app).await;
        }

        let overdue = events(app.database(), "compliance.case_overdue").await;
        for id in &ids {
            assert_eq!(count(&overdue, id, "decide"), 1, "{id}: {overdue:?}");
        }
        assert_eq!(overdue.len(), ids.len(), "{overdue:?}");
    })
    .await
    .unwrap();
}

/// Tất định, cùng thứ tự với `save_case` chạy chen giữa một lượt quét: người xử lý đọc vụ trước khi lượt quét đánh dấu
/// "đã nhắc", rồi lưu cả dòng sau khi lượt quét commit (guard `updated_at` vẫn khớp vì job không đổi nó). Dấu không
/// bị xoá, lượt quét sau không nhắc lại.
#[tokio::test]
async fn luu_ban_doc_cu_sau_khi_nhac_khong_xoa_dau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, opened) =
            call(&app, "POST", "/cases", "admin", Some(staff_case("other", "shop.item:2"))).await;
        let id: Uuid = opened["data"]["id"].as_str().unwrap().parse().unwrap();
        set_time(&app, &id.to_string(), case::Model::DECIDE_BY, "2020-01-01T00:00:00Z").await;
        let tenant = app.default_tenant();
        let stale = tenant
            .db()
            .read_latest()
            .find::<case::Model>()
            .filter(case::Model::ID.eq(id))
            .one()
            .await
            .unwrap()
            .unwrap();

        sweep_together(&app).await;
        let mut after = stale.clone();
        after.claim = format!("{} (edited)", stale.claim);
        after.updated_at = Timestamp::now();
        let transaction = tenant.db().begin_write().await.unwrap();
        let saved =
            case::save(&transaction, &after, case::Model::UPDATED_AT.eq(stale.updated_at)).await;
        assert_eq!(saved.unwrap(), 1);
        transaction.commit().await.unwrap();
        sweep_together(&app).await;

        let overdue = events(app.database(), "compliance.case_overdue").await;
        assert_eq!(count(&overdue, &id.to_string(), "decide"), 1, "{overdue:?}");
        assert_eq!(overdue.len(), 1, "{overdue:?}");
    })
    .await
    .unwrap();
}
