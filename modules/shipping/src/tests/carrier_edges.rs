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
        let request = CarrierShipmentRequest::new(
            id.clone(),
            ("An".to_owned(), "0912345678".to_owned()),
            serde_json::from_value(json!({"country": "VN", "province_code": "01", "province_name": "Ha Noi", "commune_code": "00004", "commune_name": "X", "line": "1"})).unwrap(),
            vec![crate::api::CarrierParcel::new(500)],
            autoxide_kernel::money::Money::new(0, autoxide_kernel::money::Currency::VND),
        );
        let created = fake.create_shipment(&any_account(), &request).await.unwrap();
        let service = service_of(&app);
        let tenant = app.default_tenant();
        let shipment = Uuid::parse_str(&id).unwrap();
        service.record_booking(&tenant, Actor::system(), shipment, "fake", &created).await.unwrap();
        assert_eq!(carrier_status(&fake, &id).await, Some(ShipmentStatus::Cancelled));
        let (_, detail) = call(&app, "GET", &format!("/shipments/{id}"), "boss", None).await;
        assert_eq!(detail["data"]["status"], "cancelled");
        assert!(detail["data"]["tracking_number"].is_null(), "{detail}");
    })
    .await
    .unwrap();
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
