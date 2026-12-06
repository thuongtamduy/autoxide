//! Mã đăng nhập bằng số (bước 47): `compliance` cắm bộ mã vào `auth` qua `AuthExtensions`; mã dùng
//! một lần, sai thì đếm, hai lần nhập cùng lúc chỉ một bên được; gắn số vào tài khoản theo quy tắc số
//! tài khoản mỗi số. Cả SQLite và Postgres.

use autoxide_kernel::unstable::db::SqlQueries as _;
use std::sync::{Arc, Mutex};

use autoxide_auth::api::{AuthExtensions, PhoneCodes};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::sms::SmsSender;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::{FakeSmsSender, TestApp, TestDatabase};
use uuid::Uuid;

use crate::api::AccountVerification;

type Challenge = crate::entity::phone_challenge::Model;
type Failure = crate::entity::phone_failure::Model;
type KnownClient = crate::entity::phone_known_client::Model;

/// `auth` giả: giữ bộ mã `compliance` cắm vào.
#[derive(Default)]
struct Capture(Mutex<Option<Arc<dyn PhoneCodes>>>);

impl AuthExtensions for Capture {
    fn set_phone_codes(&self, codes: Arc<dyn PhoneCodes>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(codes);
        Ok(())
    }
}

async fn app(test: &TestDatabase) -> (TestApp, Arc<dyn PhoneCodes>, Arc<FakeSmsSender>) {
    app_with(test, &[]).await
}

async fn app_with(
    test: &TestDatabase,
    settings: &[(&str, &str)],
) -> (TestApp, Arc<dyn PhoneCodes>, Arc<FakeSmsSender>) {
    let sms = Arc::new(FakeSmsSender::new());
    let capture = Arc::new(Capture::default());
    let sender: Arc<dyn SmsSender> = sms.clone();
    // `alice`: người đã đăng nhập, xác thực lại số để mở khoá.
    let mut builder = TestApp::builder(test).user("alice", 2, &[]).user("bob", 4, &[]).user(
        "admin",
        3,
        &["compliance.phone_locks.manage"],
    );
    for (name, value) in settings {
        builder = builder.setting(name, value);
    }
    let app = builder
        .provide::<dyn SmsSender>(sender)
        .provide::<dyn AuthExtensions>(capture.clone())
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let codes = capture.0.lock().unwrap().clone().expect("compliance plugged its codes in");
    (app, codes, sms)
}

fn code_in(sms: &FakeSmsSender, phone: &str) -> String {
    let text = sms.last_text(phone).unwrap();
    text.split(|c: char| !c.is_ascii_digit()).find(|part| part.len() == 6).unwrap().to_owned()
}

#[tokio::test]
async fn ma_dang_nhap_dung_mot_lan_va_gan_so_theo_quy_tac() {
    TestDatabase::run(async |test| {
        let (app, codes, sms) = app(test).await;
        let tenant = app.default_tenant();
        let sent = codes.send(&tenant, "0912 345 678", None).await.unwrap();
        let code = code_in(&sms, "+84912345678");
        let wrong = if code == "000000" { "111111" } else { "000000" };
        let error = codes.verify(&tenant, sent.id, wrong).await.unwrap_err();
        assert_eq!(error.code(), "compliance.otp_invalid");
        let phone = codes.verify(&tenant, sent.id, &code).await.unwrap();
        assert_eq!(phone.as_str(), "+84912345678");
        // Dùng một lần.
        let error = codes.verify(&tenant, sent.id, &code).await.unwrap_err();
        assert_eq!(error.code(), "compliance.otp_invalid");
        // Mã lạ.
        let error = codes.verify(&tenant, Uuid::now_v7(), &code).await.unwrap_err();
        assert_eq!(error.code(), "compliance.challenge_not_found");

        // Gắn số vào tài khoản: module khác thấy qua `AccountVerification`.
        let accounts = app.api::<dyn AccountVerification>().unwrap();
        let (lan, minh) = (Uuid::from_u128(21), Uuid::from_u128(22));
        codes.record(&tenant, lan, &phone).await.unwrap();
        let verified = accounts.verified_phone(DEFAULT_TENANT, lan).await.unwrap();
        assert_eq!(
            verified.map(|phone| phone.as_str().to_owned()).as_deref(),
            Some("+84912345678")
        );
        // Quy tắc mặc định một tài khoản mỗi số: tài khoản thứ hai không được gắn, không lỗi.
        codes.record(&tenant, minh, &phone).await.unwrap();
        assert!(accounts.verified_phone(DEFAULT_TENANT, minh).await.unwrap().is_none());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_lan_nhap_ma_cung_luc_chi_mot_ben_duoc() {
    TestDatabase::run(async |test| {
        let (app, codes, sms) = app(test).await;
        let tenant = app.default_tenant();
        let sent = codes.send(&tenant, "0987654321", None).await.unwrap();
        let code = code_in(&sms, "+84987654321");
        let (left, right) = tokio::join!(
            codes.verify(&tenant, sent.id, &code),
            codes.verify(&tenant, sent.id, &code),
        );
        assert_eq!(usize::from(left.is_ok()) + usize::from(right.is_ok()), 1, "{left:?} {right:?}");
    })
    .await
    .unwrap();
}

/// Hạn mức sai mỗi ngày của một số: cộng mọi mã của số trong 24 giờ — xin mã mới không mở thêm
/// lượt đoán; đủ hạn mức thì không kiểm, không gửi mã nữa, tới khi lần sai cũ ra khỏi 24 giờ.
#[tokio::test]
async fn sai_qua_han_muc_moi_ngay_thi_khoa_so() {
    TestDatabase::run(async |test| {
        let settings = [
            ("AUTOXIDE_COMPLIANCE_OTP_WRONG_PER_PHONE_PER_DAY", "4"),
            ("AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_PER_HOUR", "100"),
        ];
        let (app, codes, sms) = app_with(test, &settings).await;
        let tenant = app.default_tenant();
        let wrong_for = |code: &str| if code == "000000" { "111111" } else { "000000" }.to_owned();

        let first = codes.send(&tenant, "0912 000 111", None).await.unwrap();
        let wrong = wrong_for(&code_in(&sms, "+84912000111"));
        for _ in 0..3 {
            let error = codes.verify(&tenant, first.id, &wrong).await.unwrap_err();
            assert_eq!(error.code(), "compliance.otp_invalid");
        }
        // Mã mới: chỉ còn một lượt sai trong ngày.
        let second = codes.send(&tenant, "0912000111", None).await.unwrap();
        let code = code_in(&sms, "+84912000111");
        let error = codes.verify(&tenant, second.id, &wrong_for(&code)).await.unwrap_err();
        assert_eq!(error.code(), "compliance.otp_invalid");
        // Đủ 4 lần sai: mã đúng cũng không được kiểm, không gửi thêm mã.
        let error = codes.verify(&tenant, second.id, &code).await.unwrap_err();
        assert_eq!(error.code(), "compliance.otp_daily_limit");
        assert!(error.retry_after().is_some_and(|seconds| seconds > 0));
        let sent_before = sms.sent.lock().unwrap().len();
        let error = codes.send(&tenant, "0912000111", None).await.unwrap_err();
        assert_eq!(error.code(), "compliance.otp_daily_limit");
        assert_eq!(
            sms.sent.lock().unwrap().len(),
            sent_before,
            "không gửi SMS khi số đang bị khoá"
        );
        // Số khác không bị ảnh hưởng.
        codes.send(&tenant, "0912000222", None).await.unwrap();

        // Qua 24 giờ (dời mốc tạo của các mã): gửi và kiểm lại được.
        {
            let past = autoxide_kernel::time::Timestamp::now()
                - autoxide_kernel::time::Duration::from_hours(25);
            let write = tenant.db().begin_write().await.unwrap();
            write
                .update::<Challenge>()
                .set(Challenge::CREATED_AT, past)
                .filter(Challenge::PHONE.eq("+84912000111".to_owned()))
                .exec()
                .await
                .unwrap();
            write.commit().await.unwrap();
        }
        let third = codes.send(&tenant, "0912000111", None).await.unwrap();
        let code = code_in(&sms, "+84912000111");
        codes.verify(&tenant, third.id, &code).await.unwrap();
    })
    .await
    .unwrap();
}

fn ip(text: &str) -> Option<std::net::IpAddr> {
    Some(text.parse().unwrap())
}

/// PT-4: giới hạn gửi mã theo địa chỉ đếm theo khối /64 với IPv6, theo đúng địa chỉ với IPv4 — xoay địa chỉ trong khối của
/// mình không gửi thêm được mã tới hàng loạt số (mỗi tin tốn tiền SMS của cửa hàng).
#[tokio::test]
async fn xoay_dia_chi_trong_khoi_khong_gui_them_ma() {
    TestDatabase::run(async |test| {
        let settings = [("AUTOXIDE_COMPLIANCE_OTP_PER_IP_PER_HOUR", "5")];
        let (app, codes, _sms) = app_with(test, &settings).await;
        let tenant = app.default_tenant();
        for number in 0..5u32 {
            let client = ip(&format!("2001:db8:5:2::{:x}", number + 1));
            codes.send(&tenant, &format!("09120{number:05}"), client).await.unwrap();
        }
        let error = codes.send(&tenant, "0912000099", ip("2001:db8:5:2::abcd")).await.unwrap_err();
        assert_eq!(error.code(), "compliance.otp_throttled");
        // IPv4: theo đúng địa chỉ; địa chỉ bên cạnh trong cùng /24 (NAT của nhà mạng) không bị chặn oan.
        for number in 0..5u32 {
            codes.send(&tenant, &format!("09130{number:05}"), ip("198.51.100.7")).await.unwrap();
        }
        let error = codes.send(&tenant, "0913000099", ip("198.51.100.7")).await.unwrap_err();
        assert_eq!(error.code(), "compliance.otp_throttled");
        codes.send(&tenant, "0913000098", ip("198.51.100.8")).await.unwrap();
        // Khối khác vẫn gửi được.
        codes.send(&tenant, "0914000001", ip("2001:db8:5:3::1")).await.unwrap();
    })
    .await
    .unwrap();
}

/// PT-7: người lạ xin mã cho số của người khác rồi nhập sai cho đủ hạn mức ngày không khoá được
/// chủ số ở địa chỉ khác; chính khối của họ thì bị khoá. Lần đúng xoá các lần sai trước (NIST SP 800-63B-4 §3.2.2). Đoán
/// sai từ nhiều khối chạm trần chung → số bị khoá với mọi client lạ, nhưng client đã đăng nhập đúng bằng số (client quen)
/// vẫn xin và dùng mã được.
#[tokio::test]
async fn doan_sai_tu_khoi_khac_khong_khoa_chu_so() {
    TestDatabase::run(async |test| {
        let settings = [
            ("AUTOXIDE_COMPLIANCE_OTP_WRONG_PER_PHONE_PER_DAY", "2"),
            ("AUTOXIDE_COMPLIANCE_OTP_WRONG_PER_PHONE_ALL_CLIENTS_PER_DAY", "4"),
            ("AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_PER_HOUR", "100"),
        ];
        let (app, codes, sms) = app_with(test, &settings).await;
        let tenant = app.default_tenant();
        let wrong_for = |code: &str| if code == "000000" { "111111" } else { "000000" }.to_owned();
        let burn = async |client: &str| {
            let sent = codes.send(&tenant, "0912000333", ip(client)).await.unwrap();
            let wrong = wrong_for(&code_in(&sms, "+84912000333"));
            for _ in 0..2 {
                let error = codes.verify(&tenant, sent.id, &wrong).await.unwrap_err();
                assert_eq!(error.code(), "compliance.otp_invalid");
            }
        };
        burn("203.0.113.10").await;
        // Khối của kẻ nhập sai: bị khoá.
        let error = codes.send(&tenant, "0912000333", ip("203.0.113.10")).await.unwrap_err();
        assert_eq!(error.code(), "compliance.otp_daily_limit");
        // Chủ số ở khối khác: vẫn xin và dùng mã được; khối của họ thành client quen.
        let own = codes.send(&tenant, "0912000333", ip("2001:db8:9:1::1")).await.unwrap();
        codes.verify(&tenant, own.id, &code_in(&sms, "+84912000333")).await.unwrap();

        // Sau lần đúng: 2 khối × 2 lần sai = 4 = trần chung → client lạ bị khoá ở mọi nơi.
        for block in 1..3 {
            burn(&format!("198.51.{block}.1")).await;
        }
        let error = codes.send(&tenant, "0912000333", ip("2001:db8:9:2::1")).await.unwrap_err();
        assert_eq!(error.code(), "compliance.otp_daily_limit");
        // Client quen của chủ số (cùng khối /64): không bị trần chung chặn.
        let again = codes.send(&tenant, "0912000333", ip("2001:db8:9:1::2")).await.unwrap();
        codes.verify(&tenant, again.id, &code_in(&sms, "+84912000333")).await.unwrap();
    })
    .await
    .unwrap();
}

/// NIST SP 800-63B-4 §3.1.3.2: mã chỉ có hiệu lực tối đa 10 phút — cấu hình dài hơn bị từ chối khi khởi động.
#[test]
fn ma_khong_song_qua_muoi_phut() {
    use autoxide_kernel::config::ConfigReader;
    use autoxide_kernel::unstable::config::ConfigSource;
    let read = |ttl: &str| {
        let source = ConfigSource::from_pairs([("AUTOXIDE_COMPLIANCE_OTP_TTL_SECONDS", ttl)]);
        crate::config::read(&mut ConfigReader::new(&source)).map(|config| config.otp.ttl_seconds)
    };
    assert_eq!(read("600").ok(), Some(600));
    assert!(read("601").is_err());
}

/// Số mã mỗi giờ theo cặp (số, client) — người lạ tiêu hết lượt của họ không làm chủ số hết lượt; trần chung của số
/// chặn người lạ từ nhiều nơi nhưng không chặn client quen của chủ số.
#[tokio::test]
async fn nguoi_la_het_luot_gui_ma_chu_so_van_nhan_duoc() {
    TestDatabase::run(async |test| {
        let settings = [
            ("AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_PER_HOUR", "2"),
            ("AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_ALL_CLIENTS_PER_HOUR", "3"),
        ];
        let (app, codes, sms) = app_with(test, &settings).await;
        let tenant = app.default_tenant();
        // Chủ số đăng nhập đúng từ mạng của họ: thành client quen.
        let own = codes.send(&tenant, "0912000444", ip("2001:db8:7:1::1")).await.unwrap();
        codes.verify(&tenant, own.id, &code_in(&sms, "+84912000444")).await.unwrap();
        // Người lạ ở X: 2 mã rồi hết lượt của cặp (số, X).
        for _ in 0..2 {
            codes.send(&tenant, "0912000444", ip("203.0.113.20")).await.unwrap();
        }
        let error = codes.send(&tenant, "0912000444", ip("203.0.113.20")).await.unwrap_err();
        assert_eq!(error.code(), "compliance.otp_throttled");
        // Người lạ ở Y: trần chung của số (3: chủ số lúc còn lạ + 2 của X) đã đủ.
        let error = codes.send(&tenant, "0912000444", ip("198.51.100.30")).await.unwrap_err();
        assert_eq!(error.code(), "compliance.otp_throttled");
        // Chủ số ở mạng quen: vẫn nhận mã và đăng nhập được.
        let again = codes.send(&tenant, "0912000444", ip("2001:db8:7:1::2")).await.unwrap();
        codes.verify(&tenant, again.id, &code_in(&sms, "+84912000444")).await.unwrap();
    })
    .await
    .unwrap();
}

/// Đặt bộ đếm lần sai liên tiếp của mọi số trong khách thành `failures` (như sau nhiều ngày đoán từ nhiều nơi).
async fn set_failures(tenant: &autoxide_kernel::tenancy::TenantContext, failures: i32) {
    let write = tenant.db().begin_write().await.unwrap();
    write.update::<Failure>().set(Failure::FAILURES, failures).exec().await.unwrap();
    write.commit().await.unwrap();
}

/// NIST SP 800-63B-4 §3.2.2: lần sai liên tiếp đếm bền, không theo cửa sổ thời gian. Từ 90 lần,
/// client lạ bị khoá (403 `compliance.otp_locked` cả khi xin lẫn khi kiểm mã) nhưng client quen của chủ số vẫn đăng nhập
/// được; tới 100 thì khoá cả client quen. Đăng nhập đúng cho hết hạn mọi mã đăng nhập còn mở khác của số. Quản trị viên
/// (`compliance.phone_locks.manage`) mở khoá; chủ số xác thực lại số từ tài khoản cũng mở khoá.
#[tokio::test]
async fn sai_lien_tiep_toi_tran_cung_thi_khoa_den_khi_mo_khoa() {
    TestDatabase::run(async |test| {
        let settings = [
            ("AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_PER_HOUR", "100"),
            ("AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_ALL_CLIENTS_PER_HOUR", "100"),
            ("AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_PER_DAY", "1000"),
        ];
        let (app, codes, sms) = app_with(test, &settings).await;
        let tenant = app.default_tenant();
        let wrong_for = |code: &str| if code == "000000" { "111111" } else { "000000" }.to_owned();
        let home = ip("2001:db8:8:1::1");

        // Mã của người lạ tạo trước lần đúng của chủ số: hết hạn khi chủ số đăng nhập đúng.
        let stale = codes.send(&tenant, "0912000555", ip("203.0.113.40")).await.unwrap();
        let stale_code = code_in(&sms, "+84912000555");
        let own = codes.send(&tenant, "0912000555", home).await.unwrap();
        codes.verify(&tenant, own.id, &code_in(&sms, "+84912000555")).await.unwrap();
        let error = codes.verify(&tenant, stale.id, &stale_code).await.unwrap_err();
        assert_eq!(
            error.code(),
            "compliance.otp_invalid",
            "codes asked before the right one are closed"
        );

        // Người lạ: một lần sai thật, bộ đếm lên 89, rồi một lần sai nữa → 90: client lạ bị khoá, cả khi kiểm mã.
        let stranger = ip("203.0.113.41");
        let first = codes.send(&tenant, "0912000555", stranger).await.unwrap();
        let wrong = wrong_for(&code_in(&sms, "+84912000555"));
        codes.verify(&tenant, first.id, &wrong).await.unwrap_err();
        set_failures(&tenant, 89).await;
        codes.verify(&tenant, first.id, &wrong).await.unwrap_err();
        let error = codes.verify(&tenant, first.id, &wrong).await.unwrap_err();
        assert_eq!(error.code(), "compliance.otp_locked", "the check path is locked too");
        let error = codes.send(&tenant, "0912000555", ip("198.51.100.50")).await.unwrap_err();
        assert_eq!(error.code(), "compliance.otp_locked");
        // Chủ số ở mạng quen: vẫn đăng nhập được (phần dự trữ 90 → 100).
        let again = codes.send(&tenant, "0912000555", home).await.unwrap();
        let right = code_in(&sms, "+84912000555");
        codes.verify(&tenant, again.id, &right).await.unwrap();

        // Tới 100: khoá cả mạng quen.
        let mine = codes.send(&tenant, "0912000555", home).await.unwrap();
        let wrong = wrong_for(&code_in(&sms, "+84912000555"));
        codes.verify(&tenant, mine.id, &wrong).await.unwrap_err();
        set_failures(&tenant, 100).await;
        let error = codes.send(&tenant, "0912000555", home).await.unwrap_err();
        assert_eq!(error.code(), "compliance.otp_locked");

        // Quản trị viên mở khoá (REST); người không có quyền thì 403.
        let unlock = serde_json::json!({"phone": "0912000555"});
        let (status, _) =
            crate::tests::call(&app, "POST", "/phone-locks/unlock", "alice", Some(unlock.clone()))
                .await;
        assert_eq!(status, autoxide_testkit::http::StatusCode::FORBIDDEN);
        let (status, done) =
            crate::tests::call(&app, "POST", "/phone-locks/unlock", "admin", Some(unlock.clone()))
                .await;
        assert_eq!(status, autoxide_testkit::http::StatusCode::OK, "{done}");
        assert_eq!(done["data"]["unlocked"], true);
        assert_eq!(unlock_events(&app).await, 1, "the unlock is in the audit log");
        let (_, again) =
            crate::tests::call(&app, "POST", "/phone-locks/unlock", "admin", Some(unlock)).await;
        assert_eq!(again["data"]["unlocked"], false, "nothing left to unlock");
        assert_eq!(unlock_events(&app).await, 1, "no audit entry when nothing was locked");
        let back = codes.send(&tenant, "0912000555", home).await.unwrap();
        codes.verify(&tenant, back.id, &code_in(&sms, "+84912000555")).await.unwrap();

        // Tool MCP `unlock_phone`: cùng service, cùng permission; số đang bị khoá thì mở được.
        let locked = codes.send(&tenant, "0912000555", home).await.unwrap();
        let wrong = wrong_for(&code_in(&sms, "+84912000555"));
        codes.verify(&tenant, locked.id, &wrong).await.unwrap_err();
        set_failures(&tenant, 100).await;
        let mcp = app.mcp("admin").await.unwrap();
        let result = mcp
            .call_tool(autoxide_testkit::tool(
                "compliance.unlock_phone",
                serde_json::json!({"phone": "0912000555"}),
            ))
            .await
            .unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        assert_eq!(unlock_events(&app).await, 2, "the MCP unlock is in the audit log too");

        // Chủ số xác thực lại số từ tài khoản cũng mở khoá — và, như mọi lần đúng, cho hết hạn mã đăng nhập còn mở của số.
        let pending = codes.send(&tenant, "0912000555", ip("198.51.100.60")).await.unwrap();
        let pending_code = code_in(&sms, "+84912000555");
        let wrong = wrong_for(&pending_code);
        codes.verify(&tenant, pending.id, &wrong).await.unwrap_err();
        set_failures(&tenant, 100).await;
        let (status, sent) = crate::tests::call(
            &app,
            "POST",
            "/me/phone-verifications",
            "alice",
            Some(serde_json::json!({"phone": "0912000555"})),
        )
        .await;
        assert_eq!(status, autoxide_testkit::http::StatusCode::CREATED, "{sent}");
        let id = sent["data"]["id"].as_str().unwrap();
        let body = serde_json::json!({"code": code_in(&sms, "+84912000555")});
        let uri = format!("/me/phone-verifications/{id}/confirm");
        let (status, confirmed) = crate::tests::call(&app, "POST", &uri, "alice", Some(body)).await;
        assert_eq!(status, autoxide_testkit::http::StatusCode::OK, "{confirmed}");
        codes.send(&tenant, "0912000555", home).await.unwrap();
    })
    .await
    .unwrap();
}

/// Lần sai cùng lúc trên nhiều mã của một số đều được đếm (bộ đếm là upsert trong transaction, mã của số bị khoá dòng).
#[tokio::test]
async fn lan_sai_dong_thoi_deu_duoc_dem() {
    TestDatabase::run(async |test| {
        let settings = [("AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_PER_HOUR", "100")];
        let (app, codes, sms) = app_with(test, &settings).await;
        let tenant = app.default_tenant();
        let mut tries = Vec::new();
        for block in 1..=4 {
            let sent =
                codes.send(&tenant, "0912000666", ip(&format!("198.51.{block}.9"))).await.unwrap();
            let code = code_in(&sms, "+84912000666");
            tries.push((sent.id, if code == "000000" { "111111" } else { "000000" }.to_owned()));
        }
        let verify = |at: usize| codes.verify(&tenant, tries[at].0, &tries[at].1);
        let (a, b, c, d) = tokio::join!(verify(0), verify(1), verify(2), verify(3));
        let answers = [a, b, c, d];
        assert!(answers.iter().all(Result::is_err));
        let rows = tenant.db().read().find::<Failure>().all().await.unwrap();
        assert_eq!(rows.iter().map(|row| row.failures).collect::<Vec<_>>(), [4]);
    })
    .await
    .unwrap();
}

/// Job dọn hằng ngày: client quen quá 90 ngày bị xoá; bộ đếm chỉ bị xoá khi không đổi quá một năm (100 ngày: còn).
#[tokio::test]
async fn job_don_client_quen_cu_va_bo_dem_cu() {
    TestDatabase::run(async |test| {
        let (app, codes, sms) = app(test).await;
        let tenant = app.default_tenant();
        let sent = codes.send(&tenant, "0912000777", ip("198.51.100.70")).await.unwrap();
        codes.verify(&tenant, sent.id, &code_in(&sms, "+84912000777")).await.unwrap();
        // Hai số, mỗi số một lần sai: hai bộ đếm.
        for (phone, e164) in [("0912000777", "+84912000777"), ("0912000778", "+84912000778")] {
            let sent = codes.send(&tenant, phone, ip("198.51.100.71")).await.unwrap();
            let code = code_in(&sms, e164);
            codes
                .verify(&tenant, sent.id, if code == "000000" { "111111" } else { "000000" })
                .await
                .unwrap_err();
        }
        let days_ago = |days: i64| {
            autoxide_kernel::time::Timestamp::now()
                - autoxide_kernel::time::Duration::from_hours(days * 24)
        };
        let write = tenant.db().begin_write().await.unwrap();
        write
            .update::<KnownClient>()
            .set(KnownClient::LAST_SUCCESS_AT, days_ago(100))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        // Một bộ đếm không đổi 100 ngày (còn), một bộ đếm không đổi 400 ngày (bị xoá).
        let counts =
            tenant.db().read().find::<Failure>().order_asc(Failure::ID).all().await.unwrap();
        assert_eq!(counts.len(), 2);
        let write = tenant.db().begin_write().await.unwrap();
        for (row, days) in counts.iter().zip([100, 400]) {
            write
                .update::<Failure>()
                .set(Failure::UPDATED_AT, days_ago(days))
                .filter(Failure::ID.eq(row.id))
                .exec()
                .await
                .unwrap();
        }
        write.commit().await.unwrap();
        crate::tests::run_jobs(&app).await;
        let read = tenant.db().read();
        assert!(
            read.find::<KnownClient>().all().await.unwrap().is_empty(),
            "a known client unseen for 100 days is removed"
        );
        let left = read.find::<Failure>().all().await.unwrap();
        assert_eq!(
            left.iter().map(|row| row.id).collect::<Vec<_>>(),
            [counts[0].id],
            "the count unchanged for 100 days is kept, the one unchanged for 400 days is removed"
        );
    })
    .await
    .unwrap();
}

/// Số event `compliance.phone_unlocked` đã ghi (audit).
async fn unlock_events(app: &TestApp) -> i64 {
    let rows: Vec<(i64,)> = autoxide_testkit::all_tenants(app.database())
        .read()
        .sql("SELECT COUNT(*) FROM compliance_events WHERE name = :name")
        .bind("name", "compliance.phone_unlocked".to_owned())
        .all()
        .await
        .unwrap();
    rows.first().map_or(0, |(count,)| *count)
}

/// Hạn mức gửi mã mỗi ngày của mã đăng nhập và của mã xác minh số tách riêng: người lạ dùng hết lượt gửi mã đăng nhập
/// của một số không chặn chủ số xác minh lại số từ tài khoản (cách tự mở khoá).
#[tokio::test]
async fn het_luot_gui_ma_dang_nhap_van_xac_minh_duoc_so() {
    TestDatabase::run(async |test| {
        let settings = [
            ("AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_PER_HOUR", "100"),
            ("AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_ALL_CLIENTS_PER_HOUR", "100"),
            ("AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_PER_DAY", "3"),
        ];
        let (app, codes, _) = app_with(test, &settings).await;
        let tenant = app.default_tenant();
        for n in 1..=3 {
            codes.send(&tenant, "0912000888", ip(&format!("203.0.113.{n}"))).await.unwrap();
        }
        let error = codes.send(&tenant, "0912000888", ip("203.0.113.9")).await.unwrap_err();
        assert_eq!(error.code(), "compliance.otp_throttled");
        let (status, sent) = crate::tests::call(
            &app,
            "POST",
            "/me/phone-verifications",
            "alice",
            Some(serde_json::json!({"phone": "0912000888"})),
        )
        .await;
        assert_eq!(status, autoxide_testkit::http::StatusCode::CREATED, "{sent}");
    })
    .await
    .unwrap();
}

/// Đăng nhập đúng bằng mã chỉ cho hết hạn mã đăng nhập còn mở của số, không đụng mã xác minh số đang mở của người đã
/// đăng nhập (mã đó thuộc tài khoản của họ).
#[tokio::test]
async fn dang_nhap_dung_khong_lam_het_han_ma_xac_minh() {
    TestDatabase::run(async |test| {
        let (app, codes, sms) = app(test).await;
        let tenant = app.default_tenant();
        let (status, sent) = crate::tests::call(
            &app,
            "POST",
            "/me/phone-verifications",
            "alice",
            Some(serde_json::json!({"phone": "0912000999"})),
        )
        .await;
        assert_eq!(status, autoxide_testkit::http::StatusCode::CREATED, "{sent}");
        let id = sent["data"]["id"].as_str().unwrap().to_owned();
        let verification_code = code_in(&sms, "+84912000999");
        let signin = codes.send(&tenant, "0912000999", ip("198.51.100.90")).await.unwrap();
        codes.verify(&tenant, signin.id, &code_in(&sms, "+84912000999")).await.unwrap();
        let uri = format!("/me/phone-verifications/{id}/confirm");
        let body = serde_json::json!({"code": verification_code});
        let (status, confirmed) = crate::tests::call(&app, "POST", &uri, "alice", Some(body)).await;
        assert_eq!(status, autoxide_testkit::http::StatusCode::OK, "{confirmed}");
    })
    .await
    .unwrap();
}

/// Mở khoá của quản trị viên: chỉ khi số thật sự đang khoá (bộ đếm dưới ngưỡng thì không đổi gì, không ghi audit); khi
/// mở khoá thì hạn mức mã sai mỗi ngày cũng tính lại như sau một lần đúng.
#[tokio::test]
async fn mo_khoa_chi_khi_dang_khoa_va_tinh_lai_han_muc_ngay() {
    TestDatabase::run(async |test| {
        let settings = [
            ("AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_PER_HOUR", "100"),
            ("AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_ALL_CLIENTS_PER_HOUR", "100"),
            ("AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_PER_DAY", "1000"),
            ("AUTOXIDE_COMPLIANCE_OTP_WRONG_PER_PHONE_PER_DAY", "2"),
        ];
        let (app, codes, sms) = app_with(test, &settings).await;
        let tenant = app.default_tenant();
        let home = ip("198.51.100.95");
        let unlock = serde_json::json!({"phone": "0912000444"});
        for _ in 0..2 {
            let sent = codes.send(&tenant, "0912000444", home).await.unwrap();
            let code = code_in(&sms, "+84912000444");
            codes
                .verify(&tenant, sent.id, if code == "000000" { "111111" } else { "000000" })
                .await
                .unwrap_err();
        }
        let error = codes.send(&tenant, "0912000444", home).await.unwrap_err();
        assert_eq!(error.code(), "compliance.otp_daily_limit");
        // Hai lần sai: chưa khoá — không có gì để mở.
        let (_, done) =
            crate::tests::call(&app, "POST", "/phone-locks/unlock", "admin", Some(unlock.clone()))
                .await;
        assert_eq!(done["data"]["unlocked"], false, "{done}");
        assert_eq!(unlock_events(&app).await, 0);
        // Mã đăng nhập còn mở từ nơi khác trước khi mở khoá: hết hạn khi mở khoá, như sau một lần đúng.
        let open = codes.send(&tenant, "0912000444", ip("203.0.113.96")).await.unwrap();
        let open_code = code_in(&sms, "+84912000444");
        // Đang khoá: mở được, và hạn mức sai trong ngày tính lại.
        set_failures(&tenant, 95).await;
        let (_, done) =
            crate::tests::call(&app, "POST", "/phone-locks/unlock", "admin", Some(unlock)).await;
        assert_eq!(done["data"]["unlocked"], true, "{done}");
        assert_eq!(unlock_events(&app).await, 1);
        let error = codes.verify(&tenant, open.id, &open_code).await.unwrap_err();
        assert_eq!(error.code(), "compliance.otp_invalid", "open codes close on unlock");
        let sent = codes.send(&tenant, "0912000444", home).await.unwrap();
        codes.verify(&tenant, sent.id, &code_in(&sms, "+84912000444")).await.unwrap();
    })
    .await
    .unwrap();
}

/// Xác minh số (`/me/phone-verifications`) chịu hạn mức mã sai mỗi ngày, đếm trên mã của chính người dùng với số đó:
/// chạm hạn mức thì cả mã đúng lẫn xin mã mới đều 429 `compliance.otp_daily_limit`; người khác cùng số và lần sai mã đăng
/// nhập của client lạ không bị kéo theo; quản trị viên mở khoá thì tính lại.
#[tokio::test]
async fn xac_minh_so_co_han_muc_ma_sai_moi_ngay() {
    TestDatabase::run(async |test| {
        let settings = [
            ("AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_PER_HOUR", "100"),
            ("AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_ALL_CLIENTS_PER_HOUR", "100"),
            ("AUTOXIDE_COMPLIANCE_OTP_PER_PHONE_PER_DAY", "1000"),
            ("AUTOXIDE_COMPLIANCE_OTP_WRONG_PER_PHONE_PER_DAY", "2"),
        ];
        let (app, codes, sms) = app_with(test, &settings).await;
        let tenant = app.default_tenant();
        let phone = serde_json::json!({"phone": "0912000321"});
        let wrong_for = |code: &str| if code == "000000" { "111111" } else { "000000" }.to_owned();
        let start = async |user: &str| {
            crate::tests::call(&app, "POST", "/me/phone-verifications", user, Some(phone.clone()))
                .await
        };
        let confirm = async |user: &str, id: &str, code: &str| {
            let uri = format!("/me/phone-verifications/{id}/confirm");
            let body = serde_json::json!({"code": code});
            crate::tests::call(&app, "POST", &uri, user, Some(body)).await
        };

        // Client lạ nhập sai mã đăng nhập của số: không đụng tới hạn mức xác minh của alice.
        for _ in 0..2 {
            let sent = codes.send(&tenant, "0912000321", ip("203.0.113.77")).await.unwrap();
            let wrong = wrong_for(&code_in(&sms, "+84912000321"));
            codes.verify(&tenant, sent.id, &wrong).await.unwrap_err();
        }

        // alice nhập sai hai lần: mã đúng sau đó, và xin mã mới, đều 429.
        let (status, sent) = start("alice").await;
        assert_eq!(status, autoxide_testkit::http::StatusCode::CREATED, "{sent}");
        let id = sent["data"]["id"].as_str().unwrap().to_owned();
        let right = code_in(&sms, "+84912000321");
        for _ in 0..2 {
            let (status, _) = confirm("alice", &id, &wrong_for(&right)).await;
            assert_eq!(status, autoxide_testkit::http::StatusCode::UNPROCESSABLE_ENTITY);
        }
        let (status, problem) = confirm("alice", &id, &right).await;
        assert_eq!(status, autoxide_testkit::http::StatusCode::TOO_MANY_REQUESTS, "{problem}");
        assert_eq!(problem["code"], "compliance.otp_daily_limit");
        let (status, problem) = start("alice").await;
        assert_eq!(status, autoxide_testkit::http::StatusCode::TOO_MANY_REQUESTS, "{problem}");
        assert_eq!(problem["code"], "compliance.otp_daily_limit");

        // bob cùng số: không bị chặn.
        let (status, sent) = start("bob").await;
        assert_eq!(status, autoxide_testkit::http::StatusCode::CREATED, "{sent}");

        // Quản trị viên mở khoá số đang khoá: hạn mức ngày của alice tính lại.
        set_failures(&tenant, 95).await;
        let unlock = serde_json::json!({"phone": "0912000321"});
        let (_, done) =
            crate::tests::call(&app, "POST", "/phone-locks/unlock", "admin", Some(unlock)).await;
        assert_eq!(done["data"]["unlocked"], true, "{done}");
        let (status, sent) = start("alice").await;
        assert_eq!(status, autoxide_testkit::http::StatusCode::CREATED, "{sent}");
        let id = sent["data"]["id"].as_str().unwrap().to_owned();
        let (status, done) = confirm("alice", &id, &code_in(&sms, "+84912000321")).await;
        assert_eq!(status, autoxide_testkit::http::StatusCode::OK, "{done}");
    })
    .await
    .unwrap();
}

// Cùng một số ở hai khách (kiểm của K2 #696): khoá unique của bộ đếm là (`tenant_id`, `phone_key`), nên mỗi khách đếm
// riêng và lần sai ở khách này không bao giờ thành `unique_violation` (không suy ra được số có ở khách kia).
#[tokio::test]
async fn cung_so_o_hai_khach_dem_rieng() {
    use autoxide_kernel::tenancy::{TenantContext, TenantId};
    use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
    TestDatabase::run(async |test| {
        let (app, _, _) = app(test).await;
        let a = app.default_tenant();
        let b = TenantContext::new(
            TenantId::from_uuid(uuid::Uuid::now_v7()),
            "second".to_owned(),
            "Second".to_owned(),
            TenantStatus::Active,
            MAIN_PLACEMENT,
            app.database().clone(),
        );
        // Cùng một giá trị khoá ở hai khách (trường hợp xấu nhất: khoá HMAC theo khách vốn đã khác nhau).
        let key = "same-phone-key";
        let at = autoxide_kernel::time::Timestamp::now();
        for (tenant, times) in [(&a, 3), (&b, 2)] {
            for _ in 0..times {
                let tx = tenant.db().begin_write().await.unwrap();
                crate::phone_lock::record_failure(&tx, tenant, key, at).await.unwrap();
                tx.commit().await.unwrap();
            }
        }
        let count = async |tenant: &TenantContext| {
            crate::phone_lock::failures(&tenant.db().read(), key).await.unwrap()
        };
        assert_eq!((count(&a).await, count(&b).await), (3, 2));
    })
    .await
    .unwrap();
}
