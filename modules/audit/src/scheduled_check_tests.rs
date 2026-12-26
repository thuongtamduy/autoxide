//! Test của lịch kiểm chuỗi băm và event `audit.chain_broken`: chuỗi hỏng thì báo một lần, không lặp ở mỗi lần kiểm,
//! không bị bịt bằng cách sửa kết quả lưu trong database. Chạy trên SQLite và Postgres.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::{Actor, Delivered, EventHandler as _};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::security::DataKeys;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::Verification;

async fn setup(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .user("checker", 9, &["audit.verify"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Ghi `count` dòng vào chuỗi của khách mặc định; trả ID theo thứ tự ghi.
async fn record(app: &TestApp, count: usize) -> Vec<Uuid> {
    let recorder = crate::recorder::Recorder::new((*app.api::<DataKeys>().unwrap()).clone());
    let mut ids = Vec::new();
    for index in 0..count {
        let event = Delivered::new(
            app.default_tenant(),
            "auth",
            "auth.user_updated".to_owned(),
            json!({"after": {"n": index}}),
        )
        .actor(Actor::user(Uuid::now_v7()))
        .occurred_at(Timestamp::now());
        recorder.handle(&event).await.unwrap();
        ids.push(event.id);
    }
    ids
}

/// Sửa thẳng `action` của dòng `id` — như người có quyền ghi database.
async fn set_action(app: &TestApp, id: Uuid, action: &str) {
    let tx = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    tx.sql("UPDATE audit_entry SET action = :action WHERE id = :id")
        .bind("action", action.to_owned())
        .bind("id", id)
        .execute()
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// `broken_sequence` của mọi event `audit.chain_broken` đã ghi. Payload chỉ có hai trường, người làm là hệ thống.
async fn told(app: &TestApp) -> Vec<Value> {
    let rows: Vec<(String, Option<Uuid>)> = autoxide_testkit::all_tenants(app.database())
        .read()
        .sql("SELECT payload, actor_user_id FROM audit_events WHERE name = 'audit.chain_broken' ORDER BY id")
        .all()
        .await
        .unwrap();
    rows.into_iter()
        .map(|(payload, actor)| {
            assert_eq!(actor, None);
            let payload: Value = serde_json::from_str(&payload).unwrap();
            let fields: Vec<&String> = payload.as_object().unwrap().keys().collect();
            assert_eq!(fields, ["broken_sequence", "checked_at"], "{payload}");
            payload["broken_sequence"].clone()
        })
        .collect()
}

async fn check(app: &TestApp) -> Value {
    crate::query_tests::verified(app, "checker").await["data"]["status"].clone()
}

async fn result(app: &TestApp) -> Option<Verification> {
    app.default_tenant().db().read_latest().find::<Verification>().one().await.unwrap()
}

#[tokio::test]
async fn chuoi_hong_bao_mot_lan() {
    TestDatabase::run(async |test| {
        let app = setup(test).await;
        let ids = record(&app, 4).await;
        assert_eq!(check(&app).await, "intact");
        assert_eq!(told(&app).await, Vec::<Value>::new());

        set_action(&app, ids[2], "auth.forged").await;
        for _ in 0..3 {
            assert_eq!(check(&app).await, "broken");
        }
        assert_eq!(told(&app).await, [json!(3)], "kiểm lại không báo lại");

        // Thêm một chỗ hỏng phía sau: vẫn là lần hỏng đã báo. Hỏng ở chỗ sớm hơn: lần sửa khác, báo thêm.
        set_action(&app, ids[3], "auth.forged").await;
        check(&app).await;
        assert_eq!(told(&app).await, [json!(3)]);
        set_action(&app, ids[0], "auth.forged").await;
        check(&app).await;
        assert_eq!(told(&app).await, [json!(3), json!(1)]);

        // Khôi phục đúng dữ liệu (nguyên vẹn trở lại) rồi hỏng lần nữa: báo.
        for id in [ids[0], ids[2], ids[3]] {
            set_action(&app, id, "auth.user_updated").await;
        }
        assert_eq!(check(&app).await, "intact");
        set_action(&app, ids[2], "auth.forged").await;
        check(&app).await;
        assert_eq!(told(&app).await, [json!(3), json!(1), json!(3)]);
    })
    .await
    .unwrap();
}

/// Người sửa database ghi sẵn "đã hỏng" vào kết quả lưu (không ký được) để lần kiểm sau tưởng đã báo: vẫn báo.
#[tokio::test]
async fn ket_qua_gia_khong_bit_duoc_event() {
    TestDatabase::run(async |test| {
        let app = setup(test).await;
        let ids = record(&app, 2).await;
        assert_eq!(check(&app).await, "intact");
        for signed in [true, false] {
            set_action(&app, ids[1], "auth.forged").await;
            let tx = app.default_tenant().db().begin_write().await.unwrap();
            let mut forged = tx
                .update::<Verification>()
                .set(Verification::STATUS, Some("broken".to_owned()))
                .set(Verification::BROKEN_SEQUENCE, Some(1));
            if !signed {
                forged = forged
                    .set(Verification::REASON, Some(crate::chain::KEY_TAMPERED.to_owned()))
                    .set(Verification::KEY_ID, None)
                    .set(Verification::MAC, None);
            }
            forged.exec().await.unwrap();
            tx.commit().await.unwrap();
            let before = told(&app).await.len();
            assert_eq!(check(&app).await, "broken");
            assert_eq!(told(&app).await.len(), before + 1, "signed: {signed}");
            set_action(&app, ids[1], "auth.user_updated").await;
            assert_eq!(check(&app).await, "intact");
        }
    })
    .await
    .unwrap();
}

/// Không ai bấm kiểm: lịch tự kiểm mỗi khách một lần mỗi tuần, và tự báo khi chuỗi hỏng.
#[tokio::test]
async fn lich_tu_kiem_va_bao() {
    TestDatabase::run(async |test| {
        let app = setup(test).await;
        let ids = record(&app, 2).await;
        set_action(&app, ids[1], "auth.forged").await;
        assert!(result(&app).await.is_none());
        let mut checked = Vec::new();
        for _ in 0..15 {
            // Lịch xếp job rải trong bốn giờ đầu đêm: chạy lúc xếp, rồi chạy lại khi mọi chỗ trong khoảng đã tới.
            for hours in [4, 20] {
                app.clock().advance(Duration::from_hours(hours));
                for _ in 0..10 {
                    if app.run_jobs().await.unwrap() == 0 {
                        break;
                    }
                }
            }
            if let Some(at) = result(&app).await.and_then(|row| row.checked_at)
                && checked.last() != Some(&at)
            {
                checked.push(at);
            }
        }
        assert_eq!(checked.len(), 2, "mỗi tuần một lần: {checked:?}");
        assert_eq!(result(&app).await.unwrap().status.as_deref(), Some("broken"));
        assert_eq!(told(&app).await, [json!(2)]);
    })
    .await
    .unwrap();
}

/// Người sửa database ghi một giờ kiểm mới (hay ở tương lai) vào dòng kết quả để lịch bỏ qua: lịch vẫn kiểm.
///
/// Bắt đầu ở bốn giờ cách đều trong ngày: lượt đêm mới có thể bắt đầu ở bất kỳ chỗ nào giữa hai lần chạy job, test không được phụ thuộc giờ
/// máy đang chạy nó.
#[tokio::test]
async fn gio_kiem_gia_khong_tat_duoc_lich() {
    for start in [0, 6, 12, 18] {
        TestDatabase::run(async |test| {
            test.clock().advance(Duration::from_hours(start));
            let app = setup(test).await;
            let ids = record(&app, 2).await;
            assert_eq!(check(&app).await, "intact");
            for ahead in [0, 24 * 3650] {
                let forged = Timestamp::now() + Duration::from_hours(ahead);
                set_action(&app, ids[1], "auth.forged").await;
                let tx = app.default_tenant().db().begin_write().await.unwrap();
                tx.update::<Verification>()
                    .set(Verification::CHECKED_AT, Some(forged))
                    .exec()
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
                let before = told(&app).await.len();
                // Lượt đêm kế tiếp bắt đầu trong 24 giờ; job của nó rải trong bốn giờ kể từ lần chạy job đầu tiên sau đó. Mỗi bước dài
                // hơn bốn giờ thì bước sau chạy nó, trước khi lượt sau nữa bắt đầu và thay nó.
                for _ in 0..6 {
                    app.clock().advance(Duration::from_hours(5));
                    while app.run_jobs().await.unwrap() > 0 {}
                }
                assert_eq!(told(&app).await.len(), before + 1, "{forged:?}, start +{start}h");
                set_action(&app, ids[1], "auth.user_updated").await;
                assert_eq!(check(&app).await, "intact");
            }
        })
        .await
        .unwrap();
    }
}

/// Khoá chuỗi đã nghỉ bị sửa tay trong khi khoá đang dùng còn tốt: báo một lần, không lặp ở mỗi lần kiểm.
#[tokio::test]
async fn khoa_da_nghi_bi_sua_chi_bao_mot_lan() {
    TestDatabase::run(async |test| {
        let app = setup(test).await;
        record(&app, 1).await;
        assert_eq!(check(&app).await, "intact");
        crate::chain::tests::tenant_keys(app.database())
            .rotate(
                crate::chain::KEY_PURPOSE,
                autoxide_kernel::unstable::security::KeyKind::Chain,
                Some(1),
            )
            .await
            .unwrap();
        let tx = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql(
            "UPDATE kernel_data_keys SET sealed_key = sealed_key || 'AAAA' \
             WHERE kind = 'chain' AND retired_at IS NOT NULL",
        )
        .execute()
        .await
        .unwrap();
        tx.commit().await.unwrap();
        for _ in 0..3 {
            assert_eq!(check(&app).await, "broken");
        }
        assert_eq!(told(&app).await.len(), 1);
    })
    .await
    .unwrap();
}
