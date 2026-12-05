//! Ngân sách mã SMS chung (kiểm thử bảo mật vòng 2): sau proxy tin cậy, client xoay qua các khối /64 trong một
//! /48 không xin được mã cho hàng loạt số — hạn mức theo mạng (/48) tính chung mọi chỗ gửi mã (mã đăng nhập của
//! `auth` qua `compliance`, mã đặt lịch của `bookings`); và mỗi khách có trần mã SMS mỗi giờ, kể cả khi request tới
//! cùng lúc. Chạy trên cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::unstable::sms::SmsSender;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{FakeSmsSender, TestApp, TestAppBuilder, TestDatabase};
use serde_json::{Value, json};

async fn app(test: &TestDatabase, sms: Arc<FakeSmsSender>, settings: &[(&str, &str)]) -> TestApp {
    let mut builder: TestAppBuilder = TestApp::builder(test)
        // Sau proxy tin cậy: địa chỉ client lấy từ header.
        .setting("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For")
        .provide::<dyn SmsSender>(sms);
    for (name, value) in settings {
        builder = builder.setting(name, value);
    }
    // Bộ nối thật `esms` cũng công bố `dyn SmsSender` (một hợp đồng chỉ có một bên cung cấp): không nạp.
    for module in
        crate::modules::all().into_iter().filter(|module| module.manifest().name() != "esms")
    {
        builder = builder.boxed_module(module);
    }
    builder.build().await.unwrap()
}

/// Xin mã đăng nhập (`auth`) hay mã đặt lịch (`bookings`) cho số thứ `number` từ địa chỉ `client`.
async fn ask(app: &TestApp, bookings: bool, client: &str, number: u32) -> (StatusCode, Value) {
    let path =
        if bookings { "/api/v1/bookings/public/phone-codes" } else { "/api/v1/auth/phone/codes" };
    let answer = app
        .post(path)
        .header("x-forwarded-for", client)
        .json(json!({"phone": format!("09123{number:05}")}))
        .send()
        .await
        .unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

fn sent(status: StatusCode) -> bool {
    status == StatusCode::ACCEPTED || status == StatusCode::OK
}

#[tokio::test]
async fn xoay_khoi_64_trong_mot_48_khong_xin_ma_cho_hang_loat_so() {
    TestDatabase::run(async |test| {
        let sms = Arc::new(FakeSmsSender::new());
        let app = app(test, sms.clone(), &[]).await;
        // Mặc định 60 mã một giờ cho một mạng: 60 số từ 60 khối /64 khác nhau của cùng một /48 đều nhận mã.
        for number in 0..60 {
            let (status, body) =
                ask(&app, number % 2 == 1, &format!("2001:db8:7:{number:x}::1"), number).await;
            assert!(sent(status), "{number}: {status} {body}");
        }
        // Khối /64 thứ 61 trong cùng /48, cả hai đường: bị chặn — ngân sách tính chung.
        let (status, problem) = ask(&app, false, "2001:db8:7:ff::1", 60).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{problem}");
        assert_eq!(problem["code"], "compliance.otp_throttled");
        let (status, problem) = ask(&app, true, "2001:db8:7:fe::1", 61).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{problem}");
        assert_eq!(problem["code"], "bookings.too_many_codes");
        // /48 khác vẫn xin được.
        let (status, body) = ask(&app, false, "2001:db8:8::1", 62).await;
        assert!(sent(status), "{status} {body}");
        assert_eq!(sms.sent.lock().unwrap().len(), 61);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn mot_khoi_24_ipv4_la_mot_mang() {
    TestDatabase::run(async |test| {
        let sms = Arc::new(FakeSmsSender::new());
        let settings = [("AUTOXIDE_SMS_CODES_PER_NETWORK_PER_HOUR", "3")];
        let app = app(test, sms.clone(), &settings).await;
        for number in 0..3 {
            let (status, body) =
                ask(&app, false, &format!("203.0.113.{}", number + 1), number).await;
            assert!(sent(status), "{status} {body}");
        }
        let (status, problem) = ask(&app, true, "203.0.113.200", 3).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{problem}");
        let (status, body) = ask(&app, true, "203.0.114.1", 4).await;
        assert!(sent(status), "{status} {body}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tran_ma_sms_cua_ca_khach_moi_gio_theo_muc_dich() {
    TestDatabase::run(async |test| {
        let sms = Arc::new(FakeSmsSender::new());
        let settings = [("AUTOXIDE_SMS_CODES_PER_TENANT_PER_HOUR", "5")];
        let app = app(test, sms.clone(), &settings).await;
        // Mỗi lượt một /48 khác: hạn mức theo client và theo mạng không chạm tới, trần của khách thì có.
        for number in 0..5 {
            let (status, body) =
                ask(&app, true, &format!("2001:db8:{:x}::1", number + 1), number).await;
            assert!(sent(status), "{status} {body}");
        }
        let (status, problem) = ask(&app, true, "2001:db8:aa::1", 5).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{problem}");
        // Trần tính riêng theo mục đích: dội mã đặt lịch không chặn mã đăng nhập.
        let (status, body) = ask(&app, false, "2001:db8:ab::1", 6).await;
        assert!(sent(status), "{status} {body}");
        assert_eq!(sms.sent.lock().unwrap().len(), 6);
    })
    .await
    .unwrap();
}

/// Đăng nhập bằng mã SMS cho số thứ `number` từ `client`: từ đây `client` là client quen của số.
async fn sign_in(app: &TestApp, sms: &FakeSmsSender, client: &str, number: u32) {
    let (status, sent_code) = ask(app, false, client, number).await;
    assert!(sent(status), "{status} {sent_code}");
    let text = sms.last_text(&format!("+8491230{number:04}")).unwrap();
    let code = text.split(|c: char| !c.is_ascii_digit()).find(|part| part.len() == 6).unwrap();
    let body = json!({"challenge_id": sent_code["data"]["challenge_id"], "code": code});
    let answer = app
        .post("/api/v1/auth/phone/login")
        .header("x-forwarded-for", client)
        .json(body)
        .send()
        .await
        .unwrap();
    assert!(answer.status_code().is_success(), "{}", answer.text());
}

/// Người lạ dùng hết trần mã đăng nhập thì chủ số (client quen) vẫn nhận mã — từ ngăn riêng, cũng có trần: kẻ tấn
/// công tự làm "quen" số của chính nó qua nhiều khối không bơm SMS vô hạn được.
#[tokio::test]
async fn client_quen_tieu_ngan_rieng_co_tran() {
    TestDatabase::run(async |test| {
        let sms = Arc::new(FakeSmsSender::new());
        let settings = [("AUTOXIDE_SMS_CODES_PER_TENANT_PER_HOUR", "2")];
        let app = app(test, sms.clone(), &settings).await;
        // Số 7 đăng nhập từ hai khối: hai mã đăng nhập của client lạ, hết trần của ngăn đó.
        let (first, second) = ("2001:db8:1::1", "2001:db8:2::1");
        sign_in(&app, &sms, first, 7).await;
        sign_in(&app, &sms, second, 7).await;
        let (status, problem) = ask(&app, false, "2001:db8:3::1", 9).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{problem}");
        // Hai khối quen vẫn xin được mã, tới trần của ngăn client quen.
        for client in [first, second] {
            let (status, body) = ask(&app, false, client, 7).await;
            assert!(sent(status), "{status} {body}");
        }
        // Khối thứ hai mới dùng 2 trong 3 mã mỗi giờ của cặp (số, khối): lần này bị chặn chỉ vì ngăn đã đầy.
        let (status, problem) = ask(&app, false, second, 7).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{problem}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xin_ma_dong_thoi_khong_vuot_tran_cua_khach() {
    TestDatabase::run(async |test| {
        let sms = Arc::new(FakeSmsSender::new());
        let settings = [("AUTOXIDE_SMS_CODES_PER_TENANT_PER_HOUR", "5")];
        let app = Arc::new(app(test, sms.clone(), &settings).await);
        let requests: Vec<_> = (0..20u32)
            .map(|number| {
                let app = app.clone();
                tokio::spawn(async move {
                    let client = format!("2001:db8:{:x}::1", number + 1);
                    ask(&app, false, &client, number).await
                })
            })
            .collect();
        let mut accepted = 0;
        for request in requests {
            let (status, body) = request.await.unwrap();
            if sent(status) {
                accepted += 1;
            } else {
                assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
            }
        }
        assert_eq!(accepted, 5);
        assert_eq!(sms.sent.lock().unwrap().len(), 5);
    })
    .await
    .unwrap();
}
