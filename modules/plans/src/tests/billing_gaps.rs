//! Rà logic thuê bao 12/2026: các đường làm khách dùng mà không ai thu tiền, hay kẹt không có kỳ để trả, và job vòng
//! đời bị nghẽn / hỏng cả lượt vì một khách.

use autoxide_kernel::db::TenantKey;
use autoxide_kernel::time::{Duration, Timestamp};
use std::sync::Arc;

use autoxide_kernel::tenancy::TenantId;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::{Method, StatusCode};
use serde_json::{Value, json};
use uuid::Uuid;

use super::lifecycle::{Outbox, app, assign, assign_unpaid, call, ok, priced, sql, tick};
use crate::entity::subscription;

const PAST: &str = "'2000-01-01T00:00:00Z'";

async fn periods(app: &autoxide_testkit::TestApp) -> Vec<Value> {
    let body = ok(app, Method::GET, "/plans/billing-periods", "owner", None).await;
    body["data"].as_array().unwrap().clone()
}

async fn subscription(app: &autoxide_testkit::TestApp) -> Value {
    ok(app, Method::GET, "/plans/subscription", "owner", None).await["data"].clone()
}

fn of_kind<'a>(rows: &'a [Value], kind: &str, status: &str) -> Vec<&'a Value> {
    rows.iter().filter(|row| row["kind"] == kind && row["status"] == status).collect()
}

fn field_errors(body: &Value) -> Vec<String> {
    body["errors"]
        .as_array()
        .map(|items| items.iter().filter_map(|e| e["field"].as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}

/// Gói có giá mà lệnh bỏ trống `price_id`: trước đây khách tự "hạ" sang gói đắt nhất không giá (hẹn hết kỳ) rồi gia
/// hạn miễn phí mãi; nhà vận hành gán quên giá cũng vậy. Giờ: 422 `price_id` bắt buộc.
#[tokio::test]
async fn goi_co_gia_ma_bo_trong_gia_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let basic = priced(&app, "basic", 100_000, 0).await;
        let max = priced(&app, "max", 900_000, 0).await;
        let tenant = app.tenant("acme").await.unwrap().id();
        // Nhà vận hành gán gói có giá mà không chọn giá.
        let body = json!({"plan_id": basic.0, "trial": false});
        let (status, answer) = call(
            &app,
            Method::PUT,
            &format!("/plans/tenants/{tenant}/subscription"),
            "ops",
            Some(body),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        assert_eq!(field_errors(&answer), ["price_id"]);
        // Khách tự đổi sang gói đắt hơn mà không chọn giá.
        assign(&app, &basic, false).await;
        let (status, answer) = call(
            &app,
            Method::POST,
            "/plans/subscription/change",
            "owner",
            Some(json!({"plan_id": max.0})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        assert_eq!(field_errors(&answer), ["price_id"]);
        let sub = subscription(&app).await;
        assert_eq!(
            (sub["plan_id"].clone(), sub["scheduled_plan_id"].clone()),
            (json!(basic.0), Value::Null)
        );
    })
    .await
    .unwrap();
}

/// Gói thêm không được tính tiền: khách không tự gắn gói thêm (trước đây nhận `addons` ở `POST /subscription/change`,
/// gắn tới 1000 gói thêm không trả gì), và gói thêm không có giá (giá hiện trên trang bán mà không ai thu).
#[tokio::test]
async fn goi_them_khong_tu_gan_va_khong_co_gia() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let pro = priced(&app, "pro", 199_000, 14).await;
        assign(&app, &pro, true).await;
        let body = json!({"code": "seats", "name": "Seats", "kind": "addon", "status": "active"});
        let addon = ok(&app, Method::POST, "/plans/plans", "ops", Some(body)).await;
        let addon = addon["data"]["id"].as_str().unwrap().to_owned();
        let change = json!({"plan_id": pro.0, "price_id": pro.1, "addons": [{"plan_id": addon, "quantity": 1000}]});
        let (status, answer) =
            call(&app, Method::POST, "/plans/subscription/change", "owner", Some(change)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        assert_eq!(subscription(&app).await["addons"], json!([]));
        let price = json!({"kind": "recurring", "interval": "month", "amount": {"amount": "50000", "currency": "VND"}});
        let (status, answer) =
            call(&app, Method::POST, &format!("/plans/plans/{addon}/prices"), "ops", Some(price))
                .await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (StatusCode::CONFLICT, Some("plans.addon_not_priced")),
            "{answer}"
        );
    })
    .await
    .unwrap();
}

/// Gán gói có giá không dùng thử (và đăng ký lại sau khi huỷ): kỳ đầu phải trả. Trước đây không lập kỳ nào — kỳ đầu
/// miễn phí.
#[tokio::test]
async fn gan_goi_co_gia_khong_dung_thu_lap_ky_dau() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let pro = priced(&app, "pro", 199_000, 14).await;
        assign_unpaid(&app, &pro, false).await;
        let rows = periods(&app).await;
        let initial = of_kind(&rows, "initial", "open");
        assert_eq!(initial.len(), 1, "{rows:?}");
        assert_eq!(initial[0]["amount"]["amount"], "199000");
        // Chưa trả, tới hạn: quá hạn như mọi kỳ đầu.
        tick(&app).await;
        assert_eq!(subscription(&app).await["status"], "past_due");
        // Huỷ ngay rồi nhà vận hành gán lại: đăng ký lại, kỳ đầu mới phải trả.
        ok(
            &app,
            Method::POST,
            "/plans/subscription/cancel",
            "owner",
            Some(json!({"at_period_end": false})),
        )
        .await;
        assign_unpaid(&app, &pro, false).await;
        assert_eq!(subscription(&app).await["status"], "active");
        let rows = periods(&app).await;
        assert_eq!(of_kind(&rows, "initial", "open").len(), 1, "{rows:?}");
    })
    .await
    .unwrap();
}

/// Huỷ thuê bao huỷ luôn kỳ còn mở: không nhắc nợ mãi, link thanh toán thôi thu. Huỷ cuối kỳ huỷ kỳ gia hạn đã lập
/// sẵn (không gia hạn nữa); tiếp tục thì lập lại.
#[tokio::test]
async fn huy_thue_bao_huy_ky_con_mo() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let pro = priced(&app, "pro", 199_000, 14).await;
        assign(&app, &pro, true).await;
        // Còn 1 ngày dùng thử: job lập kỳ gia hạn.
        let soon = Timestamp::now() + Duration::from_hours(24);
        sql(
            &app,
            &format!("UPDATE plans_subscription SET current_period_end = '{}'", soon.to_rfc3339()),
        )
        .await;
        tick(&app).await;
        assert_eq!(of_kind(&periods(&app).await, "renewal", "open").len(), 1);
        // Huỷ cuối kỳ: kỳ gia hạn bị huỷ.
        ok(&app, Method::POST, "/plans/subscription/cancel", "owner", Some(json!({}))).await;
        let rows = periods(&app).await;
        assert!(of_kind(&rows, "renewal", "open").is_empty(), "{rows:?}");
        // Đổi ý: kỳ gia hạn lập lại.
        ok(&app, Method::POST, "/plans/subscription/resume", "owner", None).await;
        tick(&app).await;
        assert_eq!(of_kind(&periods(&app).await, "renewal", "open").len(), 1);
        // Huỷ ngay: không còn kỳ mở nào.
        ok(
            &app,
            Method::POST,
            "/plans/subscription/cancel",
            "owner",
            Some(json!({"at_period_end": false})),
        )
        .await;
        let rows = periods(&app).await;
        assert!(rows.iter().all(|row| row["status"] != "open"), "{rows:?}");
        // Thuê bao tạm khoá quá hạn thành huỷ (job): kỳ mở cũng bị huỷ.
        assign_unpaid(&app, &pro, false).await;
        assert_eq!(of_kind(&periods(&app).await, "initial", "open").len(), 1);
        sql(
            &app,
            &format!("UPDATE plans_subscription SET status = 'suspended', suspended_at = {PAST}"),
        )
        .await;
        tick(&app).await;
        assert_eq!(subscription(&app).await["status"], "canceled");
        let rows = periods(&app).await;
        assert!(rows.iter().all(|row| row["status"] != "open"), "{rows:?}");
    })
    .await
    .unwrap();
}

/// Huỷ kỳ đang làm thuê bao quá hạn: không còn nợ thì đang dùng lại (trước đây vẫn quá hạn → tạm khoá → xoá khách);
/// huỷ kỳ gia hạn còn nợ thì có kỳ gia hạn mới để trả (trước đây kẹt quá hạn mà không có kỳ nào để trả).
#[tokio::test]
async fn huy_ky_qua_han_xet_lai_thue_bao() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let pro = priced(&app, "pro", 300_000, 14).await;
        let max = priced(&app, "max", 900_000, 0).await;
        assign(&app, &pro, true).await;
        sql(&app, "UPDATE plans_subscription SET status = 'active'").await;
        // Nâng gói, không trả kỳ tỉ lệ: quá hạn.
        let up = json!({"plan_id": max.0, "price_id": max.1});
        ok(&app, Method::POST, "/plans/subscription/change", "owner", Some(up)).await;
        tick(&app).await;
        assert_eq!(subscription(&app).await["status"], "past_due");
        let rows = periods(&app).await;
        let proration = of_kind(&rows, "proration", "open")[0]["id"].as_str().unwrap().to_owned();
        ok(&app, Method::POST, &format!("/plans/billing-periods/{proration}/void"), "ops", None)
            .await;
        assert_eq!(subscription(&app).await["status"], "active");
        // Hết kỳ, kỳ gia hạn chưa trả: quá hạn; huỷ kỳ đó thì có kỳ gia hạn mới (giá kỳ kế) để trả.
        sql(&app, &format!("UPDATE plans_subscription SET current_period_end = {PAST}")).await;
        tick(&app).await;
        assert_eq!(subscription(&app).await["status"], "past_due");
        let rows = periods(&app).await;
        let renewal = of_kind(&rows, "renewal", "open");
        assert_eq!(renewal.len(), 1, "{rows:?}");
        let id = renewal[0]["id"].as_str().unwrap().to_owned();
        ok(&app, Method::POST, &format!("/plans/billing-periods/{id}/void"), "ops", None).await;
        let rows = periods(&app).await;
        let reissued = of_kind(&rows, "renewal", "open");
        assert_eq!(reissued.len(), 1, "{rows:?}");
        assert_eq!(reissued[0]["amount"]["amount"], "900000");
        assert_eq!(subscription(&app).await["status"], "past_due");
    })
    .await
    .unwrap();
}

/// Thuê bao giả của khách `tenant` (không cần khách thật: job chỉ đọc bảng thuê bao).
fn fake(tenant: Uuid, plan: Uuid, status: &str, period_end: Timestamp) -> subscription::Model {
    let at = Timestamp::now();
    subscription::Model {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(TenantId::from_uuid(tenant)),
        plan_id: plan,
        price_id: None,
        status: status.to_owned(),
        current_period_start: period_end - Duration::from_hours(24 * 30),
        current_period_end: period_end,
        trial_ends_at: None,
        grace_ends_at: None,
        suspended_at: (status == "suspended").then_some(at),
        canceled_at: None,
        delete_after: None,
        cancel_at_period_end: false,
        scheduled_plan_id: None,
        scheduled_price_id: None,
        trial_used: false,
        billing_email: None,
        created_at: at,
        updated_at: at,
    }
}

async fn insert(app: &autoxide_testkit::TestApp, rows: Vec<subscription::Model>) {
    let transaction =
        autoxide_testkit::all_tenants(app.registry().control()).begin_write().await.unwrap();
    for row in rows {
        transaction.insert(row).exec().await.unwrap();
    }
    transaction.commit().await.unwrap();
}

/// Hơn một lô thuê bao tạm khoá chưa tới hạn huỷ (hết kỳ sớm hơn) từng chiếm cả lô của job: thuê bao tới hạn phía sau
/// không bao giờ tới lượt.
#[tokio::test]
async fn job_vong_doi_khong_nghen_boi_thue_bao_tam_khoa_chua_toi_han() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let free = priced(&app, "free", 0, 0).await;
        assign(&app, &free, false).await;
        let plan: Uuid = free.0.parse().unwrap();
        let earlier = Timestamp::parse_rfc3339("1999-01-01T00:00:00Z").unwrap();
        let blockers = (0..100).map(|_| fake(Uuid::now_v7(), plan, "suspended", earlier)).collect();
        insert(&app, blockers).await;
        sql(
            &app,
            &format!(
                "UPDATE plans_subscription SET current_period_end = {PAST} WHERE status = 'active'"
            ),
        )
        .await;
        tick(&app).await;
        let sub = subscription(&app).await;
        // Gói miễn phí hết kỳ: sang kỳ kế (bắt đầu ở mốc hết kỳ cũ).
        assert_eq!(sub["current_period_start"], "2000-01-01T00:00:00Z", "{sub}");
    })
    .await
    .unwrap();
}

/// Một khách lỗi (gói không còn) không làm hỏng cả lượt: khách khác vẫn được chuyển.
#[tokio::test]
async fn job_vong_doi_loi_mot_khach_khong_hong_ca_luot() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let free = priced(&app, "free", 0, 0).await;
        assign(&app, &free, false).await;
        // Khách id nhỏ nhất (chạy trước), thuê bao trỏ tới gói không có.
        let broken = fake(
            Uuid::nil(),
            Uuid::now_v7(),
            "active",
            Timestamp::parse_rfc3339("1999-01-01T00:00:00Z").unwrap(),
        );
        insert(&app, vec![broken]).await;
        sql(
            &app,
            &format!(
                "UPDATE plans_subscription SET current_period_end = {PAST} WHERE status = 'active'"
            ),
        )
        .await;
        tick(&app).await;
        let sub = subscription(&app).await;
        assert_eq!(sub["current_period_start"], "2000-01-01T00:00:00Z", "{sub}");
    })
    .await
    .unwrap();
}

/// Huỷ một kỳ và nhận tiền kỳ kia của cùng thuê bao cùng lúc: cùng thứ tự khoá (thuê bao trước kỳ) nên không deadlock
/// trên Postgres, và kết quả như chạy lần lượt — không còn nợ thì đang dùng.
#[tokio::test]
async fn huy_ky_va_nhan_tien_dong_thoi() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = Arc::new(app(test, &mails).await);
        let pro = priced(&app, "pro", 300_000, 14).await;
        let max = priced(&app, "max", 900_000, 0).await;
        assign(&app, &pro, true).await;
        sql(&app, "UPDATE plans_subscription SET status = 'active'").await;
        let up = json!({"plan_id": max.0, "price_id": max.1});
        ok(&app, Method::POST, "/plans/subscription/change", "owner", Some(up)).await;
        // Hết kỳ: nợ cả kỳ tỉ lệ lẫn kỳ gia hạn.
        sql(&app, &format!("UPDATE plans_subscription SET current_period_end = {PAST}")).await;
        tick(&app).await;
        assert_eq!(subscription(&app).await["status"], "past_due");
        let rows = periods(&app).await;
        let proration = of_kind(&rows, "proration", "open")[0]["id"].as_str().unwrap().to_owned();
        let renewal = of_kind(&rows, "renewal", "open")[0]["id"].as_str().unwrap().to_owned();
        let void = {
            let app = app.clone();
            tokio::spawn(async move {
                let uri = format!("/plans/billing-periods/{proration}/void");
                call(&app, Method::POST, &uri, "ops", None).await
            })
        };
        let pay = {
            let app = app.clone();
            tokio::spawn(async move {
                let uri = format!("/plans/billing-periods/{renewal}/mark-paid");
                call(&app, Method::POST, &uri, "ops", Some(json!({"provider_reference": "VCB-1"})))
                    .await
            })
        };
        let (voided, paid) = tokio::join!(void, pay);
        assert!(voided.unwrap().0.is_success());
        assert!(paid.unwrap().0.is_success());
        assert_eq!(subscription(&app).await["status"], "active");
    })
    .await
    .unwrap();
}

/// Huỷ ngay (kỳ nợ bị huỷ) rồi tiếp tục gói có giá: chỉ đọc tới khi trả kỳ đầu — không có ân hạn mới (trước đây
/// `active` ngay, lặp lại mỗi `grace_days` là dùng đủ quyền mãi không trả).
#[tokio::test]
async fn tiep_tuc_sau_huy_goi_co_gia_chi_doc_toi_khi_tra_ky_dau() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let pro = priced(&app, "pro", 199_000, 0).await;
        assign_unpaid(&app, &pro, false).await;
        tick(&app).await;
        assert_eq!(subscription(&app).await["status"], "past_due");
        let now = json!({"at_period_end": false});
        ok(&app, Method::POST, "/plans/subscription/cancel", "owner", Some(now)).await;
        ok(&app, Method::POST, "/plans/subscription/resume", "owner", None).await;
        assert_eq!(subscription(&app).await["status"], "suspended");
        let rights = ok(&app, Method::GET, "/plans/entitlements", "owner", None).await;
        assert_eq!(rights["data"]["access"], "read_only");
        let rows = periods(&app).await;
        let initial = of_kind(&rows, "initial", "open");
        assert_eq!(initial.len(), 1, "{rows:?}");
        let id = initial[0]["id"].as_str().unwrap().to_owned();
        let body = json!({"provider_reference": "VCB-2"});
        ok(
            &app,
            Method::POST,
            &format!("/plans/billing-periods/{id}/mark-paid"),
            "ops",
            Some(body),
        )
        .await;
        assert_eq!(subscription(&app).await["status"], "active");
    })
    .await
    .unwrap();
}

/// Huỷ cuối kỳ khi đang quá hạn vì kỳ tỉ lệ (kỳ đang chạy chưa hết): kỳ gia hạn của kỳ sau đã lập sẵn bị huỷ như mọi
/// lần huỷ cuối kỳ — không để khách trả kỳ đó rồi bị huỷ.
#[tokio::test]
async fn huy_cuoi_ky_khi_qua_han_vi_ky_ti_le_huy_ky_gia_han() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let pro = priced(&app, "pro", 300_000, 14).await;
        let max = priced(&app, "max", 900_000, 0).await;
        assign(&app, &pro, true).await;
        sql(&app, "UPDATE plans_subscription SET status = 'active'").await;
        let soon = Timestamp::now() + Duration::from_hours(24);
        sql(
            &app,
            &format!("UPDATE plans_subscription SET current_period_end = '{}'", soon.to_rfc3339()),
        )
        .await;
        tick(&app).await;
        assert_eq!(of_kind(&periods(&app).await, "renewal", "open").len(), 1);
        let up = json!({"plan_id": max.0, "price_id": max.1});
        ok(&app, Method::POST, "/plans/subscription/change", "owner", Some(up)).await;
        tick(&app).await;
        assert_eq!(subscription(&app).await["status"], "past_due");
        ok(&app, Method::POST, "/plans/subscription/cancel", "owner", Some(json!({}))).await;
        let rows = periods(&app).await;
        assert!(of_kind(&rows, "renewal", "open").is_empty(), "{rows:?}");
        assert_eq!(of_kind(&rows, "proration", "open").len(), 1, "nợ kỳ tỉ lệ vẫn còn");
    })
    .await
    .unwrap();
}

/// Thuê bao không giá trên gói về sau mới có giá (hay từ trước khi giá bắt buộc): gia hạn tính theo giá đang bán của
/// gói, không gia hạn miễn phí mãi.
#[tokio::test]
async fn thue_bao_khong_gia_tren_goi_co_gia_gia_han_co_tinh_tien() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let pro = priced(&app, "pro", 0, 0).await;
        assign(&app, &pro, false).await;
        let price = json!({"kind": "recurring", "interval": "month", "amount": {"amount": "199000", "currency": "VND"}});
        let plan =
            ok(&app, Method::POST, &format!("/plans/plans/{}/prices", pro.0), "ops", Some(price)).await;
        let price_id = plan["data"]["prices"][0]["id"].clone();
        sql(&app, &format!("UPDATE plans_subscription SET current_period_end = {PAST}")).await;
        tick(&app).await;
        let sub = subscription(&app).await;
        assert_eq!((sub["status"].clone(), sub["price_id"].clone()), (json!("past_due"), price_id), "{sub}");
        let rows = periods(&app).await;
        let renewal = of_kind(&rows, "renewal", "open");
        assert_eq!(renewal.len(), 1, "{rows:?}");
        assert_eq!(renewal[0]["amount"]["amount"], "199000");
    })
    .await
    .unwrap();
}

/// Giá theo lượng dùng chưa được tính tiền: không thêm được (409), không nằm trên trang bán mà không ai thu.
#[tokio::test]
async fn gia_theo_luong_dung_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let pro = priced(&app, "pro", 0, 0).await;
        let price = json!({"kind": "metered", "interval": "month", "amount": {"amount": "100", "currency": "VND"}, "limit_key": "kernel.api_requests"});
        let (status, refused) =
            call(&app, Method::POST, &format!("/plans/plans/{}/prices", pro.0), "ops", Some(price)).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::CONFLICT, Some("plans.metered_not_billed")),
            "{refused}"
        );
    })
    .await
    .unwrap();
}

/// Thuê bao không giá trên gói có giá: kỳ gia hạn được lập trước hạn như mọi thuê bao có giá (nhắc trả, hoá đơn trước).
#[tokio::test]
async fn thue_bao_khong_gia_tren_goi_co_gia_lap_ky_gia_han_truoc_han() {
    TestDatabase::run(async |test| {
        let mails = Arc::new(Outbox::default());
        let app = app(test, &mails).await;
        let pro = priced(&app, "pro", 0, 0).await;
        assign(&app, &pro, false).await;
        let price = json!({"kind": "recurring", "interval": "month", "amount": {"amount": "199000", "currency": "VND"}});
        ok(&app, Method::POST, &format!("/plans/plans/{}/prices", pro.0), "ops", Some(price)).await;
        let soon = Timestamp::now() + Duration::from_hours(24);
        sql(&app, &format!("UPDATE plans_subscription SET current_period_end = '{}'", soon.to_rfc3339()))
            .await;
        tick(&app).await;
        let rows = periods(&app).await;
        let renewal = of_kind(&rows, "renewal", "open");
        assert_eq!(renewal.len(), 1, "{rows:?}");
        assert_eq!(renewal[0]["amount"]["amount"], "199000");
    })
    .await
    .unwrap();
}
