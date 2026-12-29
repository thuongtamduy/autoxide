//! Số điện thoại đã xác minh: gửi mã qua SMS, xác nhận, hạn mức gửi / thử mã, mã hết hạn, xác nhận đồng thời, quản trị
//! viên đặt / xoá, khoá tài khoản và xoá tài khoản bỏ số, bản xuất dữ liệu cá nhân, trait cho module khác, REST + quyền.
//! Chạy trên SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::event::Actor;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::privacy::PersonalData as _;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::sms::SmsSender;
use autoxide_testkit::{FakeSmsSender, TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::api::VerifiedPhones as _;
use crate::phone::PhoneService;
use crate::testing::Services;
use crate::user::NewUser;

/// Không nêu đã thấy bản nào.
const MISSING: autoxide_kernel::unstable::version::Precondition =
    autoxide_kernel::unstable::version::Precondition::Missing;

const PASSWORD: &str = "correct horse battery staple";
const NUMBER: &str = "+84912345678";

fn phones(
    services: &Services,
    sms: Option<Arc<FakeSmsSender>>,
    country: Option<&str>,
) -> PhoneService {
    let sms: Option<Arc<dyn SmsSender>> = sms.map(|fake| fake as Arc<dyn SmsSender>);
    crate::testing::phone_service(services, sms, country)
}

async fn person(services: &Services, email: &str) -> Uuid {
    let input = NewUser {
        email: email.to_owned(),
        name: "Ada".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    services.users.create(&services.tenant, Actor::system(), input).await.unwrap().id
}

/// Mã trong SMS cuối cùng gửi tới `number`: 6 chữ số đầu của tin.
fn last_code(sms: &FakeSmsSender, number: &str) -> String {
    sms.last_text(number).unwrap().chars().take(6).collect()
}

#[tokio::test]
async fn them_so_gui_ma_roi_xac_nhan() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let sms = Arc::new(FakeSmsSender::new());
        let phones = phones(&services, Some(sms.clone()), Some("84"));
        let ada = person(&services, "ada@example.com").await;

        let started = phones.start(tenant, ada, "0912 345 678", Language::Vi).await.unwrap();
        assert_eq!(started.pending_number.as_deref(), Some(NUMBER));
        assert!(started.number.is_none());
        let text = sms.last_text(NUMBER).unwrap();
        assert!(text.contains("mã xác minh"), "{text}");
        let sent = sms.sent.lock().unwrap()[0].clone();
        assert_eq!(sent.purpose, autoxide_kernel::unstable::sms::SmsPurpose::Otp);
        // Mã không lưu thô.
        let code = last_code(&sms, NUMBER);
        let stored: Vec<(Option<String>,)> = autoxide_testkit::all_tenants(&services.database)
            .read()
            .sql("SELECT code_hash FROM auth_user_phone")
            .all()
            .await
            .unwrap();
        assert!(!stored[0].0.as_deref().unwrap().contains(&code));
        // Chưa xác nhận: module khác chưa thấy số.
        assert!(phones.verified_phone(tenant, ada).await.unwrap().is_none());

        let wrong = if code == "000000" { "111111" } else { "000000" };
        let refused = phones.confirm(tenant, Actor::user(ada), ada, wrong).await.unwrap_err();
        assert_eq!(refused.fields()[0].field, "code");

        let confirmed = phones.confirm(tenant, Actor::user(ada), ada, &code).await.unwrap();
        assert_eq!(confirmed.number.as_deref(), Some(NUMBER));
        assert!(confirmed.pending_number.is_none());
        let verified = phones.verified_phone(tenant, ada).await.unwrap().unwrap();
        assert_eq!(verified.as_str(), NUMBER);
        // Mã đã dùng không dùng lại được.
        let again = phones.confirm(tenant, Actor::user(ada), ada, &code).await.unwrap_err();
        assert_eq!(again.code(), "auth.phone_not_pending");
        let already = phones.start(tenant, ada, NUMBER, Language::En).await.unwrap_err();
        assert_eq!(already.code(), "auth.phone_already_verified");

        let events = crate::testing::recorded_events(&services.database).await;
        let verified_event =
            events.iter().find(|event| event.0 == "auth.phone_verified").expect("event");
        assert_eq!(verified_event.1, Some(ada));
        assert!(verified_event.3.contains("\"by_administrator\":false"), "{}", verified_event.3);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_so_giu_so_cu_toi_khi_xac_nhan_so_moi() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let sms = Arc::new(FakeSmsSender::new());
        let phones = phones(&services, Some(sms.clone()), None);
        let ada = person(&services, "ada@example.com").await;
        phones.start(tenant, ada, NUMBER, Language::En).await.unwrap();
        phones.confirm(tenant, Actor::user(ada), ada, &last_code(&sms, NUMBER)).await.unwrap();

        let other = "+84987654321";
        let started = phones.start(tenant, ada, other, Language::En).await.unwrap();
        assert_eq!(started.number.as_deref(), Some(NUMBER));
        assert_eq!(started.pending_number.as_deref(), Some(other));
        assert_eq!(phones.verified_phone(tenant, ada).await.unwrap().unwrap().as_str(), NUMBER);
        // Mã gửi tới số cũ không xác nhận được số mới.
        phones.confirm(tenant, Actor::user(ada), ada, &last_code(&sms, other)).await.unwrap();
        assert_eq!(phones.verified_phone(tenant, ada).await.unwrap().unwrap().as_str(), other);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn so_sai_dang_va_so_trong_nuoc_khi_khong_co_ma_nuoc() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let sms = Arc::new(FakeSmsSender::new());
        let ada = person(&services, "ada@example.com").await;
        let international = phones(&services, Some(sms.clone()), None);
        for raw in ["0912345678", "abc", "12"] {
            let refused = international.start(tenant, ada, raw, Language::En).await.unwrap_err();
            assert_eq!(refused.fields()[0].field, "phone", "{raw}");
        }
        assert!(sms.sent.lock().unwrap().is_empty());
        let national = phones(&services, Some(sms.clone()), Some("84"));
        national.start(tenant, ada, "0912345678", Language::En).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ma_het_han_khong_dung_duoc() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let sms = Arc::new(FakeSmsSender::new());
        let phones = phones(&services, Some(sms.clone()), None);
        let ada = person(&services, "ada@example.com").await;
        phones.start(tenant, ada, NUMBER, Language::En).await.unwrap();
        let past =
            autoxide_kernel::time::Timestamp::now() - autoxide_kernel::time::Duration::from_mins(1);
        let write = tenant.db().begin_write().await.unwrap();
        write
            .update::<crate::phone::PhoneRow>()
            .set(crate::phone::PhoneRow::CODE_EXPIRES_AT, Some(past))
            .filter(crate::phone::PhoneRow::USER_ID.eq(ada))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        assert!(phones.status(tenant, ada).await.unwrap().pending_number.is_none());
        let refused = phones
            .confirm(tenant, Actor::user(ada), ada, &last_code(&sms, NUMBER))
            .await
            .unwrap_err();
        assert_eq!(refused.fields()[0].field, "code");
        assert!(phones.verified_phone(tenant, ada).await.unwrap().is_none());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn han_muc_gui_ma_theo_tai_khoan_va_theo_so() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let sms = Arc::new(FakeSmsSender::new());
        let phones = phones(&services, Some(sms.clone()), None);
        let ada = person(&services, "ada@example.com").await;
        for _ in 0..crate::phone::SENDS_PER_HOUR {
            phones.start(tenant, ada, NUMBER, Language::En).await.unwrap();
        }
        let refused = phones.start(tenant, ada, NUMBER, Language::En).await.unwrap_err();
        assert_eq!(refused.code(), "auth.phone_code_throttled");
        assert!(refused.retry_after().is_some());
        assert_eq!(sms.sent.lock().unwrap().len(), crate::phone::SENDS_PER_HOUR as usize);

        // Số đã nhận đủ mã trong giờ: tài khoản khác cũng không gửi thêm được tới số đó.
        let bob = person(&services, "bob@example.com").await;
        let refused = phones.start(tenant, bob, NUMBER, Language::En).await.unwrap_err();
        assert_eq!(refused.code(), "auth.phone_code_throttled");
        phones.start(tenant, bob, "+84987654321", Language::En).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn han_muc_thu_ma() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let sms = Arc::new(FakeSmsSender::new());
        let phones = phones(&services, Some(sms.clone()), None);
        let ada = person(&services, "ada@example.com").await;
        phones.start(tenant, ada, NUMBER, Language::En).await.unwrap();
        let code = last_code(&sms, NUMBER);
        let wrong = if code == "000000" { "111111" } else { "000000" };
        for _ in 0..crate::phone::CONFIRMS_PER_HOUR {
            let refused = phones.confirm(tenant, Actor::user(ada), ada, wrong).await.unwrap_err();
            assert_eq!(refused.fields()[0].field, "code");
        }
        // Hết lượt thử: cả mã đúng cũng bị chặn tới hết giờ.
        let refused = phones.confirm(tenant, Actor::user(ada), ada, &code).await.unwrap_err();
        assert_eq!(refused.code(), "auth.phone_confirm_throttled");
        assert!(phones.verified_phone(tenant, ada).await.unwrap().is_none());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xac_nhan_dong_thoi_chi_mot_lan_thang() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let sms = Arc::new(FakeSmsSender::new());
        let phones = Arc::new(phones(&services, Some(sms.clone()), None));
        let ada = person(&services, "ada@example.com").await;
        phones.start(&services.tenant, ada, NUMBER, Language::En).await.unwrap();
        let code = last_code(&sms, NUMBER);
        let tasks: Vec<_> = (0..4)
            .map(|_| {
                let (phones, tenant, code) =
                    (phones.clone(), services.tenant.clone(), code.clone());
                tokio::spawn(
                    async move { phones.confirm(&tenant, Actor::user(ada), ada, &code).await },
                )
            })
            .collect();
        let mut won = 0;
        for task in tasks {
            match task.await.unwrap() {
                Ok(_) => won += 1,
                Err(error) => assert_eq!(error.code(), "auth.phone_not_pending"),
            }
        }
        assert_eq!(won, 1);
        let events = crate::testing::recorded_events(&services.database).await;
        assert_eq!(events.iter().filter(|event| event.0 == "auth.phone_verified").count(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_co_nha_cung_cap_sms_va_tai_khoan_dich_vu() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let ada = person(&services, "ada@example.com").await;
        let without = phones(&services, None, None);
        let refused = without.start(tenant, ada, NUMBER, Language::En).await.unwrap_err();
        assert_eq!(refused.code(), "auth.sms_unavailable");

        let admin = Principal::with_all_permissions(ada).in_tenant(tenant.id());
        let robot = crate::service_account::ServiceAccounts {
            users: &services.users,
            roles: &services.roles,
        }
        .create(tenant, &admin, "Robot".to_owned())
        .await
        .unwrap();
        let with = phones(&services, Some(Arc::new(FakeSmsSender::new())), None);
        let refused = with.start(tenant, robot.id, NUMBER, Language::En).await.unwrap_err();
        assert_eq!(refused.code(), "auth.not_a_person");
        let refused = with
            .set_verified(tenant, Actor::system(), robot.id, NUMBER, MISSING)
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "auth.not_a_person");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quan_tri_dat_va_xoa_so_khoa_va_xoa_tai_khoan_bo_so() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let phones = phones(&services, Some(Arc::new(FakeSmsSender::new())), None);
        let ada = person(&services, "ada@example.com").await;
        let admin = Uuid::now_v7();

        let set =
            phones.set_verified(tenant, Actor::user(admin), ada, NUMBER, MISSING).await.unwrap();
        assert_eq!(set.number.as_deref(), Some(NUMBER));
        assert_eq!(phones.verified_phone(tenant, ada).await.unwrap().unwrap().as_str(), NUMBER);
        // Đặt lại đúng số đó: không ghi event lần hai.
        phones.set_verified(tenant, Actor::user(admin), ada, NUMBER, MISSING).await.unwrap();

        // Bản xuất dữ liệu cá nhân có số.
        let data = crate::privacy::AuthPersonalData {
            users: services.users.clone(),
            roles: services.roles.clone(),
            sessions: services.sessions.clone(),
            api_keys: services.api_keys.clone(),
            passkeys: services.passkeys.clone(),
            mfa: services.mfa.clone(),
        };
        let export = data.export(tenant, ada).await.unwrap();
        assert_eq!(export["phone"]["number"], NUMBER, "{export}");
        assert!(!export.to_string().contains("code_hash"));

        phones.remove(tenant, Actor::user(admin), ada, "administrator", MISSING).await.unwrap();
        assert!(phones.verified_phone(tenant, ada).await.unwrap().is_none());
        // Không có số: xoá lần nữa vẫn được, không ghi event.
        phones.remove(tenant, Actor::user(admin), ada, "administrator", MISSING).await.unwrap();

        // Khoá tài khoản (người chiếm tài khoản bị đẩy ra) bỏ số.
        phones.set_verified(tenant, Actor::user(admin), ada, NUMBER, MISSING).await.unwrap();
        let write = tenant.db().begin_write().await.unwrap();
        services.users.lock_out_in(tenant, &write, Actor::system(), ada, false).await.unwrap();
        write.commit().await.unwrap();
        assert!(phones.verified_phone(tenant, ada).await.unwrap().is_none());

        let events = crate::testing::recorded_events(&services.database).await;
        let names: Vec<&str> = events
            .iter()
            .filter(|event| event.0.starts_with("auth.phone_"))
            .map(|event| event.0.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "auth.phone_verified",
                "auth.phone_removed",
                "auth.phone_verified",
                "auth.phone_removed"
            ]
        );
        assert!(events.iter().any(|event| event.3.contains("\"locked_out\"")));

        // Xoá tài khoản xoá luôn dòng số điện thoại.
        phones.set_verified(tenant, Actor::user(admin), ada, NUMBER, MISSING).await.unwrap();
        services.users.delete(tenant, Actor::system(), ada).await.unwrap();
        assert_eq!(crate::testing::count_rows(&services.database, "auth_user_phone").await, 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rest_so_cua_toi_va_quyen_cua_quan_tri() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let sms = Arc::new(FakeSmsSender::new());
        let sender: Arc<dyn SmsSender> = sms.clone();
        let mailer: Arc<dyn autoxide_kernel::mail::Mailer> = services.mails.clone();
        let app = TestApp::builder(test)
            .provide::<dyn autoxide_kernel::mail::Mailer>(mailer)
            .provide::<dyn SmsSender>(sender)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = &services.tenant;
        let ada = person(&services, "ada@example.com").await;
        let login = app
            .post("/api/v1/auth/login")
            .json(json!({"email": "ada@example.com", "password": PASSWORD}))
            .send()
            .await
            .unwrap();
        let token = login.json()["data"]["access_token"].as_str().unwrap().to_owned();

        let empty = app.get("/api/v1/auth/me/phone").token(&token).send().await.unwrap();
        assert_eq!(empty.status_code(), 200, "{}", empty.text());
        assert!(empty.json()["data"]["phone"].is_null());

        let bad = app
            .put("/api/v1/auth/me/phone")
            .token(&token)
            .json(json!({"phone": "abc"}))
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status_code(), 422, "{}", bad.text());

        let started = app
            .put("/api/v1/auth/me/phone")
            .token(&token)
            .json(json!({"phone": NUMBER}))
            .send()
            .await
            .unwrap();
        assert_eq!(started.status_code(), 200, "{}", started.text());
        assert_eq!(started.json()["data"]["pending_phone"], NUMBER);
        let code = last_code(&sms, NUMBER);
        let confirmed = app
            .post("/api/v1/auth/me/phone/confirm")
            .token(&token)
            .json(json!({"code": code}))
            .send()
            .await
            .unwrap();
        assert_eq!(confirmed.status_code(), 200, "{}", confirmed.text());
        assert_eq!(confirmed.json()["data"]["phone"], NUMBER);

        // Người thiếu `auth.read_personal` không xem được số của người khác.
        let bob = person(&services, "bob@example.com").await;
        let reader = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "reader".to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.read".to_owned()],
            grants: Vec::new(),
        };
        let role = services.roles.create(tenant, Actor::system(), reader).await.unwrap();
        services.roles.set_user_roles(tenant, Actor::system(), bob, vec![role.id]).await.unwrap();
        let login = app
            .post("/api/v1/auth/login")
            .json(json!({"email": "bob@example.com", "password": PASSWORD}))
            .send()
            .await
            .unwrap();
        let bob_token = login.json()["data"]["access_token"].as_str().unwrap().to_owned();
        let denied = app
            .get(&format!("/api/v1/auth/users/{ada}/phone"))
            .token(&bob_token)
            .send()
            .await
            .unwrap();
        // Thiếu `auth.read_personal`: số bị che, phiên bản vẫn có.
        assert_eq!(denied.status_code(), 200, "{}", denied.text());
        let shown = denied.json()["data"]["phone"].as_str().unwrap().to_owned();
        assert_eq!(shown, autoxide_kernel::privacy::mask_phone(NUMBER));
        assert!(denied.json()["data"]["version"].is_string(), "{}", denied.text());
        let denied = app
            .delete(&format!("/api/v1/auth/users/{ada}/phone"))
            .token(&bob_token)
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status_code(), 403, "{}", denied.text());

        // Có cả `auth.read_personal`: xem được số của nhân sự; tài khoản người dùng cuối thì không qua đường này.
        let carol = person(&services, "carol@example.com").await;
        let personal = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "personal".to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.read".to_owned(), "auth.read_personal".to_owned()],
            grants: Vec::new(),
        };
        let role = services.roles.create(tenant, Actor::system(), personal).await.unwrap();
        services.roles.set_user_roles(tenant, Actor::system(), carol, vec![role.id]).await.unwrap();
        let login = app
            .post("/api/v1/auth/login")
            .json(json!({"email": "carol@example.com", "password": PASSWORD}))
            .send()
            .await
            .unwrap();
        let carol_token = login.json()["data"]["access_token"].as_str().unwrap().to_owned();
        let seen = app
            .get(&format!("/api/v1/auth/users/{ada}/phone"))
            .token(&carol_token)
            .send()
            .await
            .unwrap();
        assert_eq!(seen.status_code(), 200, "{}", seen.text());
        assert_eq!(seen.json()["data"]["phone"], NUMBER);
        assert_eq!(seen.json()["data"]["verified_by"], "sms");
        let input = NewUser {
            email: "eve@example.com".to_owned(),
            name: "Eve".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let eve = services.users.create_end_user(tenant, Actor::system(), input).await.unwrap().id;
        let hidden = app
            .get(&format!("/api/v1/auth/users/{eve}/phone"))
            .token(&carol_token)
            .send()
            .await
            .unwrap();
        assert_eq!(hidden.status_code(), 404, "{}", hidden.text());

        let removed = app.delete("/api/v1/auth/me/phone").token(&token).send().await.unwrap();
        assert_eq!(removed.status_code(), 204, "{}", removed.text());
        let after = app.get("/api/v1/auth/me/phone").token(&token).send().await.unwrap();
        assert!(after.json()["data"]["phone"].is_null());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_hay_xoa_so_co_thu_bao_mat_chi_dang_che() {
    use autoxide_kernel::event::{Delivered, EventHandler as _};
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let ada = person(&services, "ada@example.com").await;
        let handler = crate::security_mail::SecurityMail {
            users: services.users.clone(),
            mailer: services.mails.clone(),
            translations: services.verifications.translations.clone(),
            orgs: None,
        };
        let event = |name: &'static str, payload: serde_json::Value| {
            Delivered::new(services.tenant.clone(), "auth", name, payload)
                .actor(Actor::user(ada))
                .subject(crate::events::user_subject(ada))
        };
        services.mails.clear();
        let verified = json!({"after": {"phone": NUMBER, "by_administrator": true}});
        handler.handle(&event("auth.phone_verified", verified)).await.unwrap();
        let removed = json!({"before": {"phone": NUMBER}, "after": {"reason": "user"}});
        handler.handle(&event("auth.phone_removed", removed)).await.unwrap();
        // Khoá tài khoản bỏ số: chủ không tự làm, không gửi thư.
        let locked = json!({"before": {"phone": NUMBER}, "after": {"reason": "locked_out"}});
        handler.handle(&event("auth.phone_removed", locked)).await.unwrap();
        // Chủ tự chứng minh đúng số quản trị viên đã đặt: số không đổi, không có thư.
        let proved = json!({"before": {"phone": NUMBER}, "after": {"phone": NUMBER, "by_administrator": false}});
        handler.handle(&event("auth.phone_verified", proved)).await.unwrap();
        let mails = services.mails.sent();
        assert_eq!(mails.len(), 2, "{mails:?}");
        assert_eq!(mails[0].subject, "The phone number of your account changed");
        assert_eq!(mails[1].subject, "The phone number of your account was removed");
        for mail in &mails {
            assert!(mail.text.contains("+8491****678"), "{}", mail.text);
            assert!(!mail.text.contains(NUMBER), "{}", mail.text);
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_don_bo_so_cho_het_han() {
    use autoxide_kernel::job::{JobContext, JobHandler as _};
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let sms = Arc::new(FakeSmsSender::new());
        let phones = phones(&services, Some(sms.clone()), None);
        let ada = person(&services, "ada@example.com").await;
        let bob = person(&services, "bob@example.com").await;
        // Ada chỉ có số chờ; Bob có số đã xác minh và số chờ; cả hai mã đã hết hạn.
        phones.start(tenant, ada, NUMBER, Language::En).await.unwrap();
        phones.set_verified(tenant, Actor::system(), bob, NUMBER, MISSING).await.unwrap();
        phones.start(tenant, bob, "+84987654321", Language::En).await.unwrap();
        let past =
            autoxide_kernel::time::Timestamp::now() - autoxide_kernel::time::Duration::from_mins(1);
        let write = tenant.db().begin_write().await.unwrap();
        write
            .update::<crate::phone::PhoneRow>()
            .set(crate::phone::PhoneRow::CODE_EXPIRES_AT, Some(past))
            .filter(crate::phone::PhoneRow::USER_ID.is_in(vec![ada, bob]))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();

        let context = JobContext::for_database(
            services.database.clone(),
            crate::cleanup::KIND,
            serde_json::Value::Null,
            1,
        )
        .declared_by(&crate::testing::manifest());
        crate::cleanup::Cleanup { signups: None }.run(&context).await.unwrap();

        let rows: Vec<(Option<String>, Option<String>, Option<String>)> =
            autoxide_testkit::all_tenants(&services.database)
                .read()
                .sql("SELECT number, pending_number, code_hash FROM auth_user_phone")
                .all()
                .await
                .unwrap();
        assert_eq!(rows, vec![(Some(NUMBER.to_owned()), None, None)]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tran_chung_toan_may_chu_theo_so() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let sms = Arc::new(FakeSmsSender::new());
        let mut phones = phones(&services, Some(sms.clone()), None);
        phones.server_per_number = 2;
        let ada = person(&services, "ada@example.com").await;
        let bob = person(&services, "bob@example.com").await;
        phones.start(tenant, ada, NUMBER, Language::En).await.unwrap();
        phones.start(tenant, bob, NUMBER, Language::En).await.unwrap();
        // Hạn mức của khách (5 mỗi số) còn, nhưng trần chung của máy chủ (2) đã hết.
        let refused = phones.start(tenant, ada, NUMBER, Language::En).await.unwrap_err();
        assert_eq!(refused.code(), "auth.phone_code_throttled");
        assert_eq!(sms.sent.lock().unwrap().len(), 2);
        phones.start(tenant, ada, "+84987654321", Language::En).await.unwrap();
    })
    .await
    .unwrap();
}

/// Bên gửi SMS luôn lỗi: `permanent` — nhà cung cấp từ chối số (`Validation`); không thì lỗi tạm.
struct BrokenSms {
    permanent: bool,
}

#[autoxide_kernel::async_trait]
impl SmsSender for BrokenSms {
    fn provider(&self) -> &'static str {
        "broken"
    }

    async fn send(
        &self,
        _: autoxide_kernel::unstable::sms::SmsMessage,
    ) -> Result<autoxide_kernel::unstable::sms::SmsReceipt, autoxide_kernel::error::Error> {
        if self.permanent {
            Err(autoxide_kernel::error::Error::validation(vec![
                autoxide_kernel::error::FieldError::new(
                    "phone",
                    "phone",
                    "must be an international phone number of 8 to 15 digits, like `+84912345678`",
                ),
            ]))
        } else {
            Err(autoxide_kernel::error::Error::internal("the SMS gateway timed out"))
        }
    }
}

fn broken(services: &Services, permanent: bool) -> PhoneService {
    let sender: Arc<dyn SmsSender> = Arc::new(BrokenSms { permanent });
    crate::testing::phone_service(services, Some(sender), None)
}

#[tokio::test]
async fn sms_bi_tu_choi_khong_de_so_cho_va_hoan_moi_luot() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let ada = person(&services, "ada@example.com").await;
        let failing = broken(&services, true);
        for _ in 0..crate::phone::SENDS_PER_HOUR + 1 {
            let refused = failing.start(tenant, ada, NUMBER, Language::En).await.unwrap_err();
            assert_eq!(refused.kind(), autoxide_kernel::error::ErrorKind::Validation);
        }
        let status = failing.status(tenant, ada).await.unwrap();
        assert!(status.pending_number.is_none() && status.number.is_none());
        assert_eq!(crate::testing::count_rows(&services.database, "auth_user_phone").await, 0);

        // Tin chắc không đi: không tốn lượt nào, kể cả của số.
        let sms = Arc::new(FakeSmsSender::new());
        let working = phones(&services, Some(sms.clone()), None);
        for _ in 0..crate::phone::SENDS_PER_HOUR {
            working.start(tenant, ada, NUMBER, Language::En).await.unwrap();
        }
        // Số đã xác minh giữ nguyên khi lần đổi sau gửi lỗi.
        working.confirm(tenant, Actor::user(ada), ada, &last_code(&sms, NUMBER)).await.unwrap();
        failing.start(tenant, ada, "+84987654321", Language::En).await.unwrap_err();
        let status = failing.status(tenant, ada).await.unwrap();
        assert_eq!(status.number.as_deref(), Some(NUMBER));
        assert!(status.pending_number.is_none());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sms_loi_tam_chi_hoan_luot_tai_khoan() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let ada = person(&services, "ada@example.com").await;
        let failing = broken(&services, false);
        // Lỗi tạm: tin có thể đã tới, nên lượt của số vẫn tính — cổng chập chờn không mở đường gửi vô hạn.
        for _ in 0..crate::phone::SENDS_PER_NUMBER_PER_HOUR {
            let refused = failing.start(tenant, ada, NUMBER, Language::En).await.unwrap_err();
            assert_eq!(refused.kind(), autoxide_kernel::error::ErrorKind::Internal);
        }
        assert!(failing.status(tenant, ada).await.unwrap().pending_number.is_none());
        let refused = failing.start(tenant, ada, NUMBER, Language::En).await.unwrap_err();
        assert_eq!(refused.code(), "auth.phone_code_throttled");
        // Lượt của tài khoản được hoàn: gửi tới số khác vẫn được.
        let working = phones(&services, Some(Arc::new(FakeSmsSender::new())), None);
        working.start(tenant, ada, "+84987654321", Language::En).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tran_chung_dem_chung_giua_cac_khach_va_bo_qua_sandbox() {
    use autoxide_kernel::tenancy::{TenantContext, TenantId};
    use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let sms = Arc::new(FakeSmsSender::new());
        let mut phones = phones(&services, Some(sms.clone()), None);
        phones.server_per_number = 2;
        let other = |slug: &str| {
            TenantContext::new(
                TenantId::from_uuid(Uuid::now_v7()),
                slug,
                slug,
                TenantStatus::Active,
                MAIN_PLACEMENT,
                services.database.clone(),
            )
        };
        let (b, c) = (other("b"), other("c"));
        let in_tenant = async |tenant: &TenantContext, email: &str| {
            let input = NewUser {
                email: email.to_owned(),
                name: "Someone".to_owned(),
                password: Some(PASSWORD.to_owned()),
            };
            services.users.create(tenant, Actor::system(), input).await.unwrap().id
        };
        // Sandbox (kernel giả lập SMS): không đếm ở bậc toàn máy chủ, nên không khoá được số thật.
        let sandbox = other("sandbox").with_sandbox_of(services.tenant.id(), None);
        let tester = in_tenant(&sandbox, "tester@example.com").await;
        for _ in 0..3 {
            phones.start(&sandbox, tester, NUMBER, Language::En).await.unwrap();
        }
        let ada = in_tenant(&b, "ada@b.example").await;
        let bob = in_tenant(&c, "bob@c.example").await;
        phones.start(&b, ada, NUMBER, Language::En).await.unwrap();
        phones.start(&c, bob, NUMBER, Language::En).await.unwrap();
        // Mỗi khách mới gửi 1 (hạn mức khách là 5), nhưng trần chung (2) đếm cả hai khách.
        let refused = phones.start(&b, ada, NUMBER, Language::En).await.unwrap_err();
        assert_eq!(refused.code(), "auth.phone_code_throttled");
        // Bị trần chung từ chối thì lượt tài khoản / số của khách được trả lại: Ada vẫn đủ 4 lượt cho số khác.
        for round in 0..crate::phone::SENDS_PER_HOUR - 1 {
            let number = format!("+8498765432{round}");
            let sent = phones.start(&b, ada, &number, Language::En).await;
            assert!(sent.is_ok(), "lần {round}: {sent:?}");
        }
    })
    .await
    .unwrap();
}

/// Trần tổng của khách (`AUTOXIDE_AUTH_PHONE_CODES_PER_TENANT`): nhiều tài khoản xin mã cho nhiều số khác nhau (không
/// chạm trần tài khoản, trần số) vẫn dừng ở trần của khách; khách khác không bị ảnh hưởng.
#[tokio::test]
async fn tran_tong_cua_khach_chan_nhieu_tai_khoan_nhieu_so() {
    use autoxide_kernel::tenancy::{TenantContext, TenantId};
    use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let sms = Arc::new(FakeSmsSender::new());
        let mut phones = phones(&services, Some(sms.clone()), None);
        phones.tenant_per_hour = 3;
        let tenant = &services.tenant;
        for round in 0..3 {
            let user = person(&services, &format!("user{round}@example.com")).await;
            phones.start(tenant, user, &format!("+8498765432{round}"), Language::En).await.unwrap();
        }
        let late = person(&services, "late@example.com").await;
        let refused = phones.start(tenant, late, "+84987654329", Language::En).await.unwrap_err();
        assert_eq!(refused.code(), "auth.phone_code_throttled");
        assert_eq!(sms.sent.lock().unwrap().len(), 3);
        // Khách khác đếm riêng.
        let other = TenantContext::new(
            TenantId::from_uuid(Uuid::now_v7()),
            "other",
            "Other",
            TenantStatus::Active,
            MAIN_PLACEMENT,
            services.database.clone(),
        );
        let input = NewUser {
            email: "bob@other.example".to_owned(),
            name: "Bob".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let bob = services.users.create(&other, Actor::system(), input).await.unwrap().id;
        phones.start(&other, bob, "+84987654329", Language::En).await.unwrap();
    })
    .await
    .unwrap();
}
