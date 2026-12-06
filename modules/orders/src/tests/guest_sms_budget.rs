//! Pentest PT2-M3: mã một lần của khách vãng lai (tra đơn, đổi địa chỉ giao) tiêu ngân sách mã SMS chung
//! của kernel — xoay địa chỉ trong một mạng (/48) hay dội nhiều đơn không vượt trần mạng.

use std::sync::Arc;

use autoxide_kernel::unstable::sms::SmsSender;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{FakeSmsSender, TestDatabase};
use serde_json::{Value, json};

use super::guests::{guest_order, last_code};
use super::{Shop, shop_with};

/// Cửa hàng đọc địa chỉ client từ `X-Forwarded-For`, mỗi mạng chỉ được `per_network` mã một giờ.
async fn shop(test: &TestDatabase, per_network: u32) -> (Shop, Arc<FakeSmsSender>) {
    let sms = Arc::new(FakeSmsSender::new());
    let sms_in = sms.clone();
    let shop = shop_with(test, move |builder, _| {
        builder
            .setting("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For")
            .setting("AUTOXIDE_SMS_CODES_PER_NETWORK_PER_HOUR", &per_network.to_string())
            .provide::<dyn SmsSender>(sms_in)
    })
    .await;
    (shop, sms)
}

/// Gọi `POST /api/v1/orders{uri}` từ địa chỉ `client`, kèm `Order-Token` nếu có.
async fn post(
    shop: &Shop,
    client: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = shop
        .request(Method::POST, &format!("/api/v1/orders{uri}"))
        .header("x-forwarded-for", client);
    if let Some(token) = token {
        request = request.header("Order-Token", token);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    (status, if answer.body().is_empty() { Value::Null } else { answer.json() })
}

async fn lookup(shop: &Shop, client: &str, number: &str) -> (StatusCode, Value) {
    let body = json!({"number": number, "phone": "0901234567"});
    post(shop, client, "/public/orders/lookup", None, Some(body)).await
}

fn sent(sms: &FakeSmsSender) -> usize {
    sms.sent.lock().unwrap().len()
}

#[tokio::test]
async fn ma_cua_khach_vang_lai_tieu_ngan_sach_sms_theo_mang() {
    TestDatabase::run(async |test| {
        let (shop, sms) = shop(test, 2).await;
        let mut numbers = Vec::new();
        for _ in 0..4 {
            numbers.push(guest_order(&shop).await);
        }
        // Token xem đơn thứ nhất, lấy từ mạng khác (2001:db8:2::/48).
        let (order, first) = &numbers[0];
        let (status, started) = lookup(&shop, "2001:db8:2::1", first).await;
        assert_eq!(status, StatusCode::OK, "{started}");
        let confirm = format!(
            "/public/orders/lookup/{}/confirm",
            started["data"]["lookup_id"].as_str().unwrap()
        );
        let code = json!({"code": last_code(&sms)});
        let (status, access) = post(&shop, "2001:db8:2::1", &confirm, None, Some(code)).await;
        assert_eq!(status, StatusCode::OK, "{access}");
        let token = access["data"]["access_token"].as_str().unwrap().to_owned();

        // Mạng 2001:db8:1::/48: mỗi lượt một khối /64 khác (qua hạn mức theo client của module),
        // hết 2 mã của mạng thì bị chặn, không gửi SMS.
        for (index, (_, number)) in numbers[1..3].iter().enumerate() {
            let (status, answer) = lookup(&shop, &format!("2001:db8:1:{index}::1"), number).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
        }
        let before = sent(&sms);
        let (status, problem) = lookup(&shop, "2001:db8:1:9::1", &numbers[3].1).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{problem}");
        assert_eq!(problem["code"], "orders.too_many_codes");
        let address_otp = format!("/public/orders/{order}/address/otp");
        let (status, problem) =
            post(&shop, "2001:db8:1:a::1", &address_otp, Some(&token), None).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{problem}");
        assert_eq!(problem["code"], "orders.too_many_codes");
        assert_eq!(sent(&sms), before, "bị chặn thì không gửi SMS");

        // Khách ở mạng khác vẫn xin được cả hai loại mã.
        let (status, answer) = lookup(&shop, "198.51.100.7", &numbers[3].1).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let (status, answer) = post(&shop, "203.0.113.9", &address_otp, Some(&token), None).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(sent(&sms), before + 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xin_ma_dong_thoi_tu_mot_mang_khong_vuot_tran() {
    TestDatabase::run(async |test| {
        let (shop, sms) = shop(test, 3).await;
        let mut numbers = Vec::new();
        for _ in 0..8 {
            numbers.push(guest_order(&shop).await.1);
        }
        let clients: Vec<String> =
            (0..8).map(|index| format!("198.51.100.{}", index + 1)).collect();
        let asks =
            numbers.iter().zip(&clients).map(|(number, client)| lookup(&shop, client, number));
        let answers = futures_util::future::join_all(asks).await;
        let allowed = answers.iter().filter(|(status, _)| *status == StatusCode::OK).count();
        assert_eq!(allowed, 3, "{answers:?}");
        assert!(answers.iter().all(|(status, answer)| *status == StatusCode::OK
            || answer["code"] == "orders.too_many_codes"));
        assert_eq!(sent(&sms), 3);
    })
    .await
    .unwrap();
}
