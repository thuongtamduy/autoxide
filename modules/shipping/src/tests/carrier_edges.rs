//! Ca biên giữa vận đơn và hãng (rà soát logic 12/2026): huỷ trong lúc đang đặt hãng không để lại đơn mồ côi
//! bên hãng, đổi trạng thái tay không đi vòng qua đường huỷ, cập nhật cũ của hãng không kéo lùi trạng thái
//! "giao thất bại". Cả SQLite và Postgres.

use autoxide_kernel::event::Actor;
use autoxide_kernel::time::{Duration, Timestamp};

use super::shipments::{book, carrier_shop, create, request, status, webhook};
use super::*;
use crate::api::fake::FakeCarrier;
use crate::api::{
    CarrierAccount, CarrierCredentials, CarrierShipmentRequest, Environment, ShipmentStatus,
    ShippingCarrier,
};

fn any_account() -> CarrierAccount {
    CarrierAccount::new(
        Default::default(),
        "fake",
        Environment::Sandbox,
        json!({}),
        CarrierCredentials::default(),
    )
}

async fn carrier_status(fake: &FakeCarrier, reference: &str) -> Option<ShipmentStatus> {
    fake.find_by_reference(&any_account(), reference).await.unwrap().map(|found| found.status)
}

/// Hãng đã tạo đơn nhưng câu trả lời bị mất (vận đơn kẹt `booking`), rồi nhân viên huỷ: đơn bên hãng cũng bị
/// huỷ — không thì hãng vẫn tới lấy hàng và tính phí.
#[tokio::test]
async fn huy_khi_dang_dat_hang_huy_ca_ben_hang() {
    TestDatabase::run(async |test| {
        let (app, tree, fake, method, _) = carrier_shop(test, false).await;
        let id = create(&app, request(&tree, &method, Uuid::now_v7(), "k")).await["id"]
            .as_str()
            .unwrap()
            .to_owned();
        fake.lose_next_create_response();
        let (code, _) = call(&app, "POST", &format!("/shipments/{id}/book"), "boss", None).await;
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(carrier_status(&fake, &id).await, Some(ShipmentStatus::ReadyToShip));
        let (code, body) =
            call(&app, "POST", &format!("/shipments/{id}/cancel"), "boss", None).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["status"], "cancelled");
        assert_eq!(carrier_status(&fake, &id).await, Some(ShipmentStatus::Cancelled));
    })
    .await
    .unwrap();
}

/// Hãng trả mã vận đơn khi vận đơn đã thôi chờ đặt (bị huỷ, hay bị coi là thất lạc trong lúc lời gọi còn
/// chạy): đơn bên hãng bị huỷ thay vì bị bỏ quên.
#[tokio::test]
async fn ma_van_don_toi_muon_thi_huy_ben_hang() {
    TestDatabase::run(async |test| {
        let (app, tree, fake, method, _) = carrier_shop(test, false).await;
        let id = create(&app, request(&tree, &method, Uuid::now_v7(), "k")).await["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let (code, body) =
            call(&app, "POST", &format!("/shipments/{id}/cancel"), "boss", None).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        // Lời gọi đặt hãng bắt đầu trước khi huỷ, xong sau khi huỷ.
        let created = fake.create_shipment(&any_account(), &request_for(&id)).await.unwrap();
        let service = service_of(&app);
        let tenant = app.default_tenant();
        let shipment = Uuid::parse_str(&id).unwrap();
        service.record_booking(&tenant, Actor::system(), shipment, "fake", &created).await.unwrap();
        assert_eq!(carrier_status(&fake, &id).await, Some(ShipmentStatus::Cancelled));
        let (_, detail) = call(&app, "GET", &format!("/shipments/{id}"), "boss", None).await;
        assert_eq!(detail["data"]["status"], "cancelled");
        assert!(detail["data"]["tracking_number"].is_null(), "{detail}");

        // Vận đơn bị coi là thất lạc rồi về `pending` trong lúc lời gọi còn chạy: đơn hãng trả về là của nó — ghi
        // lại, không huỷ (hãng trả lại đúng đơn này cho lần đặt sau cùng mã tham chiếu).
        let lost = create(&app, request(&tree, &method, Uuid::now_v7(), "lost")).await["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let created = fake.create_shipment(&any_account(), &request_for(&lost)).await.unwrap();
        let shipment = Uuid::parse_str(&lost).unwrap();
        service.record_booking(&tenant, Actor::system(), shipment, "fake", &created).await.unwrap();
        assert_eq!(carrier_status(&fake, &lost).await, Some(ShipmentStatus::ReadyToShip));
        let (_, detail) = call(&app, "GET", &format!("/shipments/{lost}"), "boss", None).await;
        assert_eq!(detail["data"]["status"], "ready_to_ship", "{detail}");
        assert_eq!(detail["data"]["tracking_number"], created.tracking_number.as_str());
    })
    .await
    .unwrap();
}

/// Yêu cầu tạo đơn bên hãng giả cho vận đơn `id` (lời gọi đặt hãng đang chạy).
fn request_for(id: &str) -> CarrierShipmentRequest {
    CarrierShipmentRequest::new(
        id.to_owned(),
        ("An".to_owned(), "0912345678".to_owned()),
        serde_json::from_value(json!({"country": "VN", "province_code": "01", "province_name": "Ha Noi", "commune_code": "00004", "commune_name": "X", "line": "1"})).unwrap(),
        vec![crate::api::CarrierParcel::new(500)],
        autoxide_kernel::money::Money::new(0, autoxide_kernel::money::Currency::VND),
    )
}

/// Đổi trạng thái tay không thay được lệnh huỷ (lệnh huỷ gọi hãng, đòi duyệt khi agent gọi), và không đưa
/// vận đơn của hãng chưa đặt sang trạng thái mà nó không bao giờ được đặt nữa.
#[tokio::test]
async fn doi_trang_thai_tay_khong_di_vong_qua_huy() {
    TestDatabase::run(async |test| {
        let (app, tree, fake, method, _) = carrier_shop(test, false).await;
        let id = create(&app, request(&tree, &method, Uuid::now_v7(), "a")).await["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let (code, problem) = status(&app, &id, "ready_to_ship").await;
        assert_eq!(code, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "shipping.carrier_managed_status");
        book(&app, &id).await;
        let (code, problem) = status(&app, &id, "cancelled").await;
        assert_eq!(code, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "shipping.use_cancel");
        assert_eq!(carrier_status(&fake, &id).await, Some(ShipmentStatus::ReadyToShip));
        let (_, detail) = call(&app, "GET", &format!("/shipments/{id}"), "boss", None).await;
        assert_eq!(detail["data"]["status"], "ready_to_ship");
        // Đi tiếp bằng tay (hãng không có webhook) vẫn được.
        let (code, body) = status(&app, &id, "picked_up").await;
        assert_eq!(code, StatusCode::OK, "{body}");
    })
    .await
    .unwrap();
}

/// `out_for_delivery` (t2) tới sau `delivery_failed` (t3): trạng thái giữ `delivery_failed`. Lần giao lại
/// thật (mới hơn) vẫn đưa vận đơn đi tiếp.
#[tokio::test]
async fn cap_nhat_cu_khong_keo_lui_giao_that_bai() {
    TestDatabase::run(async |test| {
        let (app, tree, _fake, method, token) = carrier_shop(test, false).await;
        let id = create(&app, request(&tree, &method, Uuid::now_v7(), "k")).await["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let tracking = book(&app, &id).await["tracking_number"].as_str().unwrap().to_owned();
        let at = Timestamp::now();
        let line = |event: &str, status: &str, minutes: i64| {
            json!({"event_id": event, "tracking_number": tracking, "status": status,
                   "occurred_at": at + Duration::from_mins(minutes)})
        };
        let state = async || {
            drain(&app).await;
            let (_, detail) = call(&app, "GET", &format!("/shipments/{id}"), "boss", None).await;
            detail["data"]["status"].as_str().unwrap().to_owned()
        };
        assert_eq!(
            webhook(&app, &token, "hook-secret", json!([line("e3", "delivery_failed", 30)])).await,
            StatusCode::ACCEPTED
        );
        assert_eq!(state().await, "delivery_failed");
        assert_eq!(
            webhook(&app, &token, "hook-secret", json!([line("e2", "out_for_delivery", 20)])).await,
            StatusCode::ACCEPTED
        );
        assert_eq!(state().await, "delivery_failed", "an older update does not move it back");
        assert_eq!(
            webhook(&app, &token, "hook-secret", json!([line("e4", "out_for_delivery", 40)])).await,
            StatusCode::ACCEPTED
        );
        assert_eq!(state().await, "out_for_delivery", "the second attempt moves on");
    })
    .await
    .unwrap();
}

/// Hãng chỉ hỏi định kỳ (không webhook): bọc hãng giả, đếm số lần bị hỏi hành trình.
struct PollOnly {
    inner: FakeCarrier,
    tracked: std::sync::atomic::AtomicU64,
}

#[autoxide_kernel::async_trait]
impl ShippingCarrier for PollOnly {
    fn code(&self) -> &'static str {
        "poll"
    }
    fn capabilities(&self) -> crate::api::CarrierCapabilities {
        let mut capabilities = crate::api::CarrierCapabilities::all();
        capabilities.webhooks = false;
        capabilities
    }
    async fn check(&self, account: &CarrierAccount) -> Result<(), autoxide_kernel::error::Error> {
        self.inner.check(account).await
    }
    async fn quote(
        &self,
        account: &CarrierAccount,
        request: &crate::api::CarrierQuoteRequest,
    ) -> Result<Vec<crate::api::CarrierRate>, autoxide_kernel::error::Error> {
        self.inner.quote(account, request).await
    }
    async fn create_shipment(
        &self,
        account: &CarrierAccount,
        request: &CarrierShipmentRequest,
    ) -> Result<crate::api::CarrierShipment, autoxide_kernel::error::Error> {
        self.inner.create_shipment(account, request).await
    }
    async fn find_by_reference(
        &self,
        account: &CarrierAccount,
        reference: &str,
    ) -> Result<Option<crate::api::CarrierShipment>, autoxide_kernel::error::Error> {
        self.inner.find_by_reference(account, reference).await
    }
    async fn cancel(
        &self,
        account: &CarrierAccount,
        tracking: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        self.inner.cancel(account, tracking).await
    }
    async fn label(
        &self,
        account: &CarrierAccount,
        tracking: &str,
    ) -> Result<crate::api::Label, autoxide_kernel::error::Error> {
        self.inner.label(account, tracking).await
    }
    async fn track(
        &self,
        account: &CarrierAccount,
        tracking: &str,
    ) -> Result<Vec<crate::api::CarrierUpdate>, autoxide_kernel::error::Error> {
        self.tracked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.track(account, tracking).await
    }
    fn parse_webhook(
        &self,
        account: &CarrierAccount,
        headers: &autoxide_kernel::http::Headers,
        body: &[u8],
    ) -> Result<Vec<crate::api::CarrierUpdate>, autoxide_kernel::error::Error> {
        self.inner.parse_webhook(account, headers, body)
    }
}

/// Hơn 200 vận đơn đang đi của hãng có webhook (không cần hỏi) không chiếm hết lượt của lịch hỏi hành trình: vận
/// đơn của hãng chỉ hỏi định kỳ vẫn được hỏi.
#[tokio::test]
async fn lich_hoi_hanh_trinh_khong_bi_hang_co_webhook_chiem_cho() {
    use crate::entity::ShipmentRow;
    use autoxide_kernel::job::{JobContext, JobHandler as _};
    TestDatabase::run(async |test| {
        let (app, tree, _fake, method, _) = carrier_shop(test, false).await;
        let poll = Arc::new(PollOnly { inner: FakeCarrier::new(), tracked: Default::default() });
        app.api::<dyn crate::api::CarrierRegistry>().unwrap().register(poll.clone()).unwrap();
        let body = json!({"org_id": tree.chain.as_uuid(), "carrier_code": "poll", "name": "Poll",
                          "credentials": {"token": "t", "webhook_secret": "s"}});
        let (code, account) = call(&app, "POST", "/carrier-accounts", "boss", Some(body)).await;
        assert_eq!(code, StatusCode::CREATED, "{account}");
        let polled = super::rates::method(
            &app,
            "boss",
            tree.chain,
            "slow",
            json!({"kind": "carrier", "carrier_account_id": account["data"]["id"], "service_code": "standard"}),
        )
        .await;
        let webhook_one = create(&app, request(&tree, &method, Uuid::now_v7(), "w")).await["id"]
            .as_str()
            .unwrap()
            .to_owned();
        book(&app, &webhook_one).await;
        // 200 bản sao của vận đơn hãng có webhook, cùng quá hạn hỏi; vận đơn hãng hỏi định kỳ cũng quá hạn.
        let tenant = app.default_tenant();
        let read = tenant.db().read();
        let template = crate::shipments::find_shipment(&read, Uuid::parse_str(&webhook_one).unwrap())
            .await
            .unwrap();
        let old = Timestamp::now() - Duration::from_hours(2);
        let transaction = tenant.db().begin_write().await.unwrap();
        for number in 0..200 {
            let mut copy: ShipmentRow = template.clone();
            copy.id = Uuid::now_v7();
            copy.order_id = Uuid::now_v7();
            copy.tracking_number = Some(format!("COPY{number:05}"));
            copy.status_at = old - Duration::from_hours(1);
            transaction.insert(copy).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();
        // Vận đơn của hãng hỏi định kỳ tạo sau cùng, quá hạn ít hơn: cuối mọi thứ tự quét.
        let polled_one = create(&app, request(&tree, &polled, Uuid::now_v7(), "p")).await["id"]
            .as_str()
            .unwrap()
            .to_owned();
        book(&app, &polled_one).await;
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<ShipmentRow>()
            .set(ShipmentRow::STATUS_AT, old)
            .filter(ShipmentRow::ID.is_in([
                Uuid::parse_str(&webhook_one).unwrap(),
                Uuid::parse_str(&polled_one).unwrap(),
            ]))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        let job = JobContext::for_database(
            app.database().clone(),
            crate::jobs::POLL_TRACKING,
            json!({}),
            1,
        );
        crate::jobs::Poll(service_of(&app)).run(&job).await.unwrap();
        assert_eq!(poll.tracked.load(std::sync::atomic::Ordering::SeqCst), 1);
    })
    .await
    .unwrap();
}

/// Webhook của hãng đã xử lý (thân thô có thể mang tên, số điện thoại người nhận) bị xoá sau hạn giữ; webhook
/// chưa xử lý giữ lại.
#[tokio::test]
async fn webhook_cua_hang_qua_han_giu_bi_xoa() {
    use crate::entity::WebhookInboxRow;
    use autoxide_kernel::db::Queries as _;
    use autoxide_kernel::job::{JobContext, JobHandler as _};
    TestDatabase::run(async |test| {
        let (app, tree, _fake, method, token) = carrier_shop(test, false).await;
        let id = create(&app, request(&tree, &method, Uuid::now_v7(), "k")).await["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let tracking = book(&app, &id).await["tracking_number"].as_str().unwrap().to_owned();
        let line = |event: &str| {
            json!([{"event_id": event, "tracking_number": tracking, "status": "picked_up",
                    "occurred_at": Timestamp::now()}])
        };
        assert_eq!(webhook(&app, &token, "hook-secret", line("e1")).await, StatusCode::ACCEPTED);
        drain(&app).await;
        assert_eq!(webhook(&app, &token, "hook-secret", line("e2")).await, StatusCode::ACCEPTED);
        let all = autoxide_testkit::all_tenants(app.database());
        let old = Timestamp::now() - Duration::from_hours(24 * (crate::jobs::KEEP_INBOX_DAYS + 1));
        let transaction = all.begin_write().await.unwrap();
        transaction
            .update::<WebhookInboxRow>()
            .set(WebhookInboxRow::RECEIVED_AT, old)
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let job = JobContext::for_database(
            app.database().clone(),
            crate::jobs::CLEANUP_INBOX,
            json!({}),
            1,
        );
        crate::jobs::InboxCleanup.run(&job).await.unwrap();
        let left: Vec<String> = all
            .read()
            .find::<WebhookInboxRow>()
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.status)
            .collect();
        assert_eq!(left, vec!["received".to_owned()], "only the unprocessed webhook stays");
    })
    .await
    .unwrap();
}

/// Tách vận đơn: cân của kiện gốc giảm đúng phần hàng chuyển đi, khai giá chia theo số lượng (tổng giữ nguyên) —
/// không để hãng tính cước và bảo hiểm hai lần cho cùng món hàng.
#[tokio::test]
async fn tach_van_don_khong_tinh_can_va_khai_gia_hai_lan() {
    TestDatabase::run(async |test| {
        let (app, tree, _fake, method, _) = carrier_shop(test, false).await;
        let created = create(&app, request(&tree, &method, Uuid::now_v7(), "all")).await;
        let id = created["id"].as_str().unwrap();
        assert_eq!(created["parcels"][0]["weight_grams"], 1100, "{created}");
        let (code, split) = call(
            &app,
            "POST",
            &format!("/shipments/{id}/split"),
            "boss",
            Some(json!({"lines": {"l2": 1}})),
        )
        .await;
        assert_eq!(code, StatusCode::CREATED, "{split}");
        let (_, original) = call(&app, "GET", &format!("/shipments/{id}"), "boss", None).await;
        assert_eq!(split["data"]["parcels"][0]["weight_grams"], 500);
        assert_eq!(original["data"]["parcels"][0]["weight_grams"], 600, "{original}");
        let declared = |body: &Value| {
            body["declared_value"]["amount"].as_str().unwrap().parse::<i64>().unwrap()
        };
        assert_eq!(declared(&original["data"]) + declared(&split["data"]), 500_000);
        assert_eq!(declared(&split["data"]), 166_667, "one item of three");
    })
    .await
    .unwrap();
}
