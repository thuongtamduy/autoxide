//! Lịch quét mọi khách (G20): mỗi lịch tìm được ở khách nào thì xử lý trong đúng khách đó (không phải khách nền tảng),
//! và lượt quét đọc bản vừa commit, không đọc bản sao trễ.

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::job::{EnqueueOptions, Job, JobQueue};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_notifications::api::Notifier;
use autoxide_notifications::api::testing::FakeNotifier;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use super::bookings::drain;
use super::{Shop, admin, app_with, call, service, set_setting};
use crate::entity::booking;

struct Setup {
    shop: Shop,
    notifier: Arc<FakeNotifier>,
    service: String,
}

/// Cửa hàng ở khách mặc định (nhân viên trực cả tuần, dịch vụ 30 phút không cọc) và một khách `other` trống.
async fn setup(test: &TestDatabase) -> Setup {
    let notifier = Arc::new(FakeNotifier::default());
    let shop = app_with(test, |builder| {
        builder.tenant("other").user("ann", 0xa1, &[]).provide::<dyn Notifier>(notifier.clone())
    })
    .await;
    set_setting(&shop, "organizations.timezone", json!("Asia/Ho_Chi_Minh"));
    let made = admin(
        &shop,
        "POST",
        "/bookings/resources",
        Some(json!({"kind": "staff", "name": "Night"})),
        StatusCode::CREATED,
    )
    .await;
    let night = made["data"]["id"].as_str().unwrap().to_owned();
    let always = json!({"ranges": (1..=7).map(|day| json!({"weekday": day, "start_minute": 0, "end_minute": 1440})).collect::<Vec<_>>()});
    let uri = format!("/bookings/resources/{night}/schedule");
    admin(&shop, "PUT", &uri, Some(always), StatusCode::OK).await;
    let service = service(&shop, 30, 0, json!({}), &[&night]).await;
    Setup { shop, notifier, service }
}

/// Giờ trên lưới 5 phút, sau bây giờ `minutes` phút.
fn in_minutes(minutes: i64) -> Timestamp {
    let at = Timestamp::now() + Duration::from_mins(minutes);
    Timestamp::from_unix_seconds(at.as_unix_seconds().div_euclid(300) * 300).unwrap()
}

async fn book(setup: &Setup, starts_at: Timestamp) -> Uuid {
    let body =
        json!({"service_id": setup.service, "starts_at": starts_at, "customer": {"name": "Ann"}});
    let (status, booked) =
        call(&setup.shop, "POST", "/bookings/public/bookings", Some("ann"), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{booked}");
    booked["data"]["booking"]["id"].as_str().unwrap().parse().unwrap()
}

/// Lịch `id` thành lịch giữ tạm đã quá hạn giữ.
async fn hold_expired(shop: &Shop, id: Uuid) {
    let write = autoxide_testkit::all_tenants(shop.database()).begin_write().await.unwrap();
    write
        .update::<booking::Model>()
        .set(booking::Model::STATUS, crate::booking::HELD.to_owned())
        .set(booking::Model::HOLD_EXPIRES_AT, Some(Timestamp::now() - Duration::from_mins(5)))
        .filter(booking::Model::ID.eq(id))
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// Chuyển mọi dòng của `bookings` sang khách `other`: lịch, dịch vụ, nhân viên… chỉ còn ở khách đó.
async fn move_to(shop: &Shop, other: TenantKey) {
    let write = autoxide_testkit::all_tenants(shop.database()).begin_write().await.unwrap();
    for record in crate::entity::records().into_iter().filter(|record| record.tenant) {
        let statement = format!("UPDATE {} SET tenant_id = :moved_to", record.table);
        write.sql(&statement).bind("moved_to", other).execute().await.unwrap();
    }
    write.commit().await.unwrap();
}

/// (khách, trạng thái) của lịch `id`, đọc bản vừa commit trên mọi khách.
async fn where_is(shop: &Shop, id: Uuid) -> (TenantKey, String) {
    autoxide_testkit::all_tenants(shop.database())
        .read_latest()
        .find::<booking::Model>()
        .filter(booking::Model::ID.eq(id))
        .one()
        .await
        .unwrap()
        .map(|row| (row.tenant_id, row.status))
        .unwrap()
}

#[derive(Debug, Serialize, Deserialize)]
struct ExpireNow {}

impl Job for ExpireNow {
    const KIND: &'static str = crate::jobs::EXPIRE_HOLDS;
}

#[derive(Debug, Serialize, Deserialize)]
struct RemindNow {}

impl Job for RemindNow {
    const KIND: &'static str = crate::reminders::SEND_REMINDERS;
}

/// Đưa job `job` của cả database vào hàng đợi rồi chạy.
async fn run_now(shop: &Shop, job: &impl Job) {
    let write = autoxide_testkit::all_tenants(shop.database()).begin_write().await.unwrap();
    JobQueue::new("bookings")
        .enqueue_database(&write, job, EnqueueOptions::default())
        .await
        .unwrap();
    write.commit().await.unwrap();
    drain(shop).await;
}

#[tokio::test]
async fn luot_quet_xu_ly_lich_trong_dung_khach_cua_no() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let shop = &setup.shop;
        let soon = book(&setup, in_minutes(60)).await;
        let held = book(&setup, in_minutes(3 * 24 * 60)).await;
        hold_expired(shop, held).await;
        let other = TenantKey::new(shop.tenant("other").await.unwrap().id());
        move_to(shop, other).await;

        run_now(shop, &RemindNow {}).await;
        let sent = setup.notifier.calls();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(sent[0].dedupe_key.starts_with(&format!("bookings.reminder:{soon}:")), "{sent:?}");
        run_now(shop, &ExpireNow {}).await;
        assert_eq!(where_is(shop, held).await, (other, crate::booking::EXPIRED.to_owned()));
        assert_eq!(where_is(shop, soon).await.0, other);
    })
    .await
    .unwrap();
}

/// Lịch thành lịch giữ quá hạn sau khi bản sao dừng: lượt trả chỗ đọc bản vừa commit nên vẫn trả.
#[tokio::test]
async fn tra_cho_giu_doc_ban_moi_nhat_khong_doc_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let shop = &setup.shop;
        let held = book(&setup, in_minutes(3 * 24 * 60)).await;
        test.freeze_reads(shop.database()).await.unwrap();
        hold_expired(shop, held).await;
        run_now(shop, &ExpireNow {}).await;
        assert_eq!(where_is(shop, held).await.1, crate::booking::EXPIRED);
    })
    .await
    .unwrap();
}
