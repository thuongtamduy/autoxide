//! Ca biên của đối soát COD (rà soát logic 12/2026): phí hãng lớn hơn tiền thu hộ, bảng kê tới trước khi
//! giao xong, bảng kê nhập dưới tài khoản hãng khác, lịch quá hạn chạy cùng lúc bảng kê chốt. Cả SQLite và
//! Postgres.

use autoxide_kernel::money::Currency;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_ledger::api::{AccountKey, Counterparty};

use super::cod::{
    balance, booked_with, carrier_balance, cod_shop, deliver, import, service_with_ledger,
};
use super::*;
use crate::entity::ShipmentRow;

/// Phí hãng lớn hơn tiền thu hộ (đơn COD nhỏ, hay đơn không COD mà hãng kê phí): bút toán đối soát vẫn cân
/// — phần phí vượt thành khoản người bán nợ lại hãng (bên Có của tiền đang chuyển về), không bị sổ cái từ chối.
#[tokio::test]
async fn phi_lon_hon_tien_thu_ho_van_ghi_so() {
    TestDatabase::run(async |test| {
        let (app, store, account, method) = cod_shop(test, &[]).await;
        let (id, tracking) = booked_with(&app, store, &method, "a", 10_000).await;
        deliver(&app, &id).await;
        assert_eq!(carrier_balance(&app, store, &account).await, 10_000);
        let csv = format!("tracking_number,cod_amount,fee\n{tracking},10000,15000\n");
        let (status, statement) = import(&app, &account, "BK-FEE", &csv).await;
        assert_eq!(status, StatusCode::CREATED, "{statement}");
        assert_eq!(statement["data"]["status"], "reconciled");
        drain(&app).await;
        let fee = AccountKey::new(store, "shipping.carrier_fee", Currency::VND);
        assert_eq!(balance(&app, fee).await, 15_000, "the settlement was posted");
        assert_eq!(carrier_balance(&app, store, &account).await, 0);
        let in_transit = AccountKey::new(store, "shipping.settlement_in_transit", Currency::VND)
            .with_counterparty(Counterparty::new("shipping.carrier_account", account.clone()));
        assert_eq!(balance(&app, in_transit).await, -5_000, "the seller owes the carrier 5 000");
    })
    .await
    .unwrap();
}

/// Bảng kê nêu vận đơn chưa giao (webhook "đã giao" tới sau): chênh lệch `not_delivered` được mở, nhưng
/// giao xong sau đó vẫn ghi "đã thu tiền" và phải thu hãng — không thì bảng kê kế tiếp ghi Có một khoản chưa
/// từng ghi Nợ.
#[tokio::test]
async fn bang_ke_toi_truoc_khi_giao_khong_chan_thu_tien() {
    TestDatabase::run(async |test| {
        let (app, store, account, method) = cod_shop(test, &[]).await;
        let (id, tracking) = booked_with(&app, store, &method, "a", 520_000).await;
        let csv = format!("tracking_number,cod_amount,fee\n{tracking},520000,20000\n");
        let (status, statement) = import(&app, &account, "BK-EARLY", &csv).await;
        assert_eq!(status, StatusCode::CREATED, "{statement}");
        assert_eq!(statement["data"]["status"], "has_mismatch");
        deliver(&app, &id).await;
        let (_, detail) = call(&app, "GET", &format!("/shipments/{id}"), "boss", None).await;
        assert_eq!(detail["data"]["cod_status"], "collected", "{detail}");
        assert_eq!(carrier_balance(&app, store, &account).await, 520_000);
        let (status, _) = import(&app, &account, "BK-LATER", &csv).await;
        assert_eq!(status, StatusCode::CREATED);
        drain(&app).await;
        assert_eq!(carrier_balance(&app, store, &account).await, 0);
    })
    .await
    .unwrap();
}

/// Bảng kê nhập dưới tài khoản hãng B không chốt vận đơn đặt qua tài khoản A cùng hãng (cùng lý do với
/// webhook: một người bán không chạm vận đơn của người bán khác).
#[tokio::test]
async fn bang_ke_cua_tai_khoan_khac_khong_chot_van_don() {
    TestDatabase::run(async |test| {
        let (app, store, account, method) = cod_shop(test, &[]).await;
        let body = json!({"org_id": store.as_uuid(), "carrier_code": "fake", "name": "Fake B",
                          "credentials": {"token": "t2", "webhook_secret": "s2"}});
        let (status, other) = call(&app, "POST", "/carrier-accounts", "boss", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{other}");
        let other = other["data"]["id"].as_str().unwrap().to_owned();
        let (id, tracking) = booked_with(&app, store, &method, "a", 520_000).await;
        deliver(&app, &id).await;
        let csv = format!("tracking_number,cod_amount,fee\n{tracking},520000,20000\n");
        let (status, statement) = import(&app, &other, "BK-OTHER", &csv).await;
        assert_eq!(status, StatusCode::CREATED, "{statement}");
        assert_eq!(statement["data"]["status"], "has_mismatch");
        let (_, detail) = call(&app, "GET", &format!("/shipments/{id}"), "boss", None).await;
        assert_eq!(detail["data"]["cod_status"], "collected", "{detail}");
        drain(&app).await;
        assert_eq!(carrier_balance(&app, store, &account).await, 520_000);
    })
    .await
    .unwrap();
}

/// Lịch quá hạn đọc danh sách trước, mở chênh lệch sau: vận đơn được bảng kê chốt ở giữa không bị đánh
/// `mismatch` / `overdue` từ bản đọc cũ.
#[tokio::test]
async fn qua_han_khong_ghi_de_van_don_vua_chot() {
    TestDatabase::run(async |test| {
        let (app, store, account, method) = cod_shop(test, &[]).await;
        let (id, tracking) = booked_with(&app, store, &method, "a", 520_000).await;
        deliver(&app, &id).await;
        let shipment = Uuid::parse_str(&id).unwrap();
        let tenant = app.default_tenant();
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<ShipmentRow>()
            .set(ShipmentRow::DELIVERED_AT, Some(Timestamp::now() - Duration::from_hours(24 * 20)))
            .filter(ShipmentRow::ID.eq(shipment))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        // Bản đọc của lịch: còn `collected`.
        let stale = crate::shipments::find_shipment(&tenant.db().read(), shipment).await.unwrap();
        let csv = format!("tracking_number,cod_amount,fee\n{tracking},520000,20000\n");
        let (status, _) = import(&app, &account, "BK-RACE", &csv).await;
        assert_eq!(status, StatusCode::CREATED);
        let service = service_with_ledger(&app);
        assert!(!service.open_overdue(&tenant, &stale).await.unwrap(), "already settled");
        let (_, detail) = call(&app, "GET", &format!("/shipments/{id}"), "boss", None).await;
        assert_eq!(detail["data"]["cod_status"], "settled");
        let (_, list) = call(&app, "GET", "/cod/discrepancies", "boss", None).await;
        assert_eq!(list["data"].as_array().unwrap().len(), 0, "{list}");
    })
    .await
    .unwrap();
}

/// Cùng một bảng kê nhập hai lần cùng lúc: một lần tạo (201), lần kia trả bảng kê đó (200) — không lỗi máy chủ.
/// Mã bảng kê dài hơn cột thì bị từ chối rõ ràng (422), không bị cắt rồi nhập lại thành lỗi.
#[tokio::test]
async fn nhap_dong_thoi_va_ma_bang_ke_qua_dai() {
    TestDatabase::run(async |test| {
        let (app, store, account, method) = cod_shop(test, &[]).await;
        let (id, tracking) = booked_with(&app, store, &method, "a", 520_000).await;
        deliver(&app, &id).await;
        let csv = format!("tracking_number,cod_amount,fee\n{tracking},520000,20000\n");
        let (first, second) = tokio::join!(
            import(&app, &account, "BK-SAME", &csv),
            import(&app, &account, "BK-SAME", &csv)
        );
        let mut statuses = [first.0, second.0];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::OK, StatusCode::CREATED], "{first:?} {second:?}");
        let long = "R".repeat(120);
        let (status, problem) = import(&app, &account, &long, &csv).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "reference", "{problem}");
        // Khoảng trắng đầu / cuối bị bỏ trước khi đo và lưu (Postgres từ chối 101 ký tự vào cột 100).
        let padded = format!(" {}", "R".repeat(100));
        let (status, saved) = import(&app, &account, &padded, &csv).await;
        assert_eq!(status, StatusCode::CREATED, "{saved}");
        assert_eq!(saved["data"]["reference"], "R".repeat(100));
        // Bảng kê lấy qua API của hãng không qua bộ đọc CSV: số âm bị từ chối như ở CSV.
        let statement = crate::api::CodStatement::new(
            "API-1".to_owned(),
            autoxide_kernel::time::Date::new(2026, 11, 1).unwrap(),
            autoxide_kernel::time::Date::new(2026, 11, 30).unwrap(),
            vec![crate::api::CodStatementLine::new(
                tracking.clone(),
                autoxide_kernel::money::Money::new(520_000, Currency::VND),
                autoxide_kernel::money::Money::new(-20_000, Currency::VND),
            )],
        );
        let owner = autoxide_kernel::access::Principal::with_all_permissions(Uuid::from_u128(1));
        let account_id = Uuid::parse_str(&account).unwrap();
        let error = service_with_ledger(&app)
            .import_statement(&app.default_tenant(), &owner, account_id, statement)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "validation_failed", "{error:?}");
    })
    .await
    .unwrap();
}

/// Số tiền trong CSV là số nguyên đơn vị nhỏ nhất. Dấu nhóm nghìn (`15.000`, `1,500,000`) được nhận; số có phần
/// thập phân (`15000.00`) bị từ chối — bỏ dấu chấm từng biến nó thành 1 500 000.
#[test]
fn so_tien_csv_khong_bi_doc_sai() {
    let read = |amount: &str| {
        let csv = format!("tracking_number,cod_amount,fee\nX1,\"{amount}\",0\n");
        crate::cod::parse_csv(&csv, Currency::VND).map(|lines| lines[0].cod.minor())
    };
    assert!(read("15000.00").is_err(), "{:?}", read("15000.00"));
    assert!(read("15,5").is_err());
    assert!(read("1.5000").is_err());
    assert!(read("-15000").is_err());
    assert!(read("0.500").is_err(), "a decimal, not 500");
    assert!(read("12 3456").is_err());
    assert!(read("99999999999999999999").is_err(), "overflow");
    assert!(read("").is_err());
    assert_eq!(read("15000").unwrap(), 15_000);
    assert_eq!(read("15.000").unwrap(), 15_000);
    assert_eq!(read("1,500,000").unwrap(), 1_500_000);
    assert_eq!(read(" 520 000 ").unwrap(), 520_000);
}
