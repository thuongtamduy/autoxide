use super::*;
use autoxide_testkit::TestDatabase;

use crate::testing::Services;
use crate::user::NewUser;

const PASSWORD: &str = "correct horse battery staple";

async fn setup(test: &TestDatabase) -> (Services, User) {
    let services = crate::testing::services(test).await;
    let tenant = services.tenant.clone();
    let ada = NewUser {
        email: "ada@example.com".to_owned(),
        name: "Ada".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    let ada = services.users.create(&tenant, Actor::system(), ada).await.unwrap();
    (services, ada)
}

/// Người nhận và token của mail cuối cùng.
fn last_mail(services: &Services) -> (String, String) {
    let sent = services.mails.sent();
    let mail = sent.last().unwrap();
    let token = mail
        .text
        .split_whitespace()
        .find(|word| {
            word.len() == 43
                && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
        .unwrap()
        .to_owned();
    (mail.to.clone(), token)
}

fn sent(services: &Services) -> usize {
    services.mails.sent().len()
}

/// Cho thời gian trôi qua: lượt chặn gửi dồn hết, token gần hết hạn hơn.
async fn time_passes(services: &Services, hours: i64) {
    crate::testing::set_token_times(
        &services.database,
        Timestamp::now() - Duration::from_mins(2),
        Some(Timestamp::now() + Duration::from_hours(24 - hours)),
    )
    .await;
}

#[tokio::test]
async fn tai_khoan_moi_xac_minh_bang_token_trong_mail() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        let verifications = &services.verifications;
        assert!(ada.email_verified_at.is_none());

        verifications.after_signup(&tenant, Actor::system(), &ada, Language::Vi).await;
        let (to, token) = last_mail(&services);
        assert_eq!(to, "ada@example.com");
        assert_eq!(services.mails.sent()[0].subject, "Xác nhận địa chỉ email");
        // Xin gửi lại ngay: không thêm mail.
        verifications.send_current(&tenant, ada.id, Language::En).await.unwrap();
        assert_eq!(sent(&services), 1);

        let (_, verified) =
            verifications.confirm(Some(&tenant), &token, Language::En, None).await.unwrap();
        assert_eq!(verified.email, "ada@example.com");
        assert!(verified.email_verified_at.is_some());
        let again =
            verifications.confirm(Some(&tenant), &token, Language::En, None).await.unwrap_err();
        assert_eq!(again.code(), "auth.invalid_verification_token");
        // Giao diện nói được "link đã dùng rồi" thay vì "link sai".
        assert_eq!(again.reason(), Some("used"));
        let done = verifications.send_current(&tenant, ada.id, Language::En).await.unwrap_err();
        assert_eq!(done.code(), "auth.email_already_verified");
        let unknown =
            verifications.confirm(Some(&tenant), "nope", Language::En, None).await.unwrap_err();
        assert_eq!(unknown.code(), "auth.invalid_verification_token");
        assert_eq!(unknown.reason(), Some("unknown"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn token_het_han_khong_dung_duoc() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        services.verifications.send_current(&tenant, ada.id, Language::En).await.unwrap();
        let (_, token) = last_mail(&services);

        time_passes(&services, 25).await;

        let expired = services
            .verifications
            .confirm(Some(&tenant), &token, Language::En, None)
            .await
            .unwrap_err();
        assert_eq!(expired.code(), "auth.invalid_verification_token");
        assert_eq!(expired.reason(), Some("expired"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_email_chi_xay_ra_khi_dia_chi_moi_duoc_xac_nhan() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        let bob =
            NewUser { email: "bob@example.com".to_owned(), name: "Bob".to_owned(), password: None };
        services.users.create(&tenant, Actor::system(), bob).await.unwrap();
        let verifications = &services.verifications;
        verifications.send_current(&tenant, ada.id, Language::En).await.unwrap();
        let (_, old_token) = last_mail(&services);

        let change = |password: &'static str, email: &'static str| {
            verifications.change_email(&tenant, ada.id, password, email, Language::En)
        };
        assert_eq!(
            change("wrong", "ada@new.example").await.unwrap_err().code(),
            "auth.wrong_password"
        );
        assert_eq!(change(PASSWORD, "not an email").await.unwrap_err().code(), "validation_failed");
        // Địa chỉ đã có tài khoản: trả lời như địa chỉ trống (không lộ), chủ địa chỉ nhận mail báo không token.
        let sent = services.mails.sent().len();
        change(PASSWORD, "BOB@example.com").await.unwrap();
        let mails = services.mails.sent();
        assert_eq!(mails.len(), sent + 1);
        let notice = mails.last().unwrap();
        assert_eq!(notice.to, "bob@example.com");
        assert!(notice.text.contains("another account"), "{}", notice.text);
        assert!(!notice.text.contains("ada@"), "{}", notice.text);
        // Trạng thái sau đó như với địa chỉ trống: có thay đổi đang chờ.
        let waiting = services.users.get(&tenant, ada.id).await.unwrap().unwrap();
        let pending = verifications.pending_change(&tenant, &waiting).await.unwrap();
        assert_eq!(pending.map(|(email, _)| email).as_deref(), Some("bob@example.com"));
        change(PASSWORD, " Ada@New.example ").await.unwrap();
        let (to, token) = last_mail(&services);
        assert_eq!(to, "ada@new.example");
        // Chưa xác nhận: email cũ vẫn dùng.
        let before = services.users.get(&tenant, ada.id).await.unwrap().unwrap();
        assert_eq!(before.email, "ada@example.com");

        let holder = crate::testing::signed_in(&services, ada.id).await;
        let (_, changed) = verifications
            .confirm(Some(&tenant), &token, Language::En, Some(&holder))
            .await
            .unwrap();
        assert_eq!(changed.email, "ada@new.example");
        assert!(changed.email_verified_at.is_some());
        services.sessions.login(&tenant, "ada@new.example", PASSWORD, None).await.unwrap();
        assert!(services.sessions.login(&tenant, "ada@example.com", PASSWORD, None).await.is_err());
        // Token cũ (cho địa chỉ cũ) hết dùng được: không quay email về được.
        let stale =
            verifications.confirm(Some(&tenant), &old_token, Language::En, None).await.unwrap_err();
        assert_eq!(stale.code(), "auth.invalid_verification_token");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_email_gioi_han_theo_nguoi_dung() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        let verifications = &services.verifications;
        // Mỗi lần một địa chỉ khác (giãn cách theo địa chỉ không chặn): tới trần thì 429.
        for index in 0..CHANGES_PER_WINDOW {
            let email = format!("ada{index}@new.example");
            verifications
                .change_email(&tenant, ada.id, PASSWORD, &email, Language::En)
                .await
                .unwrap();
        }
        let refused = verifications
            .change_email(&tenant, ada.id, PASSWORD, "ada-last@new.example", Language::En)
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "auth.email_change_throttled");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn email_bi_nguoi_khac_lay_trong_luc_cho_thi_khong_doi() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        let verifications = &services.verifications;
        verifications
            .change_email(&tenant, ada.id, PASSWORD, "shared@example.com", Language::En)
            .await
            .unwrap();
        let (_, token) = last_mail(&services);
        let carol = NewUser {
            email: "shared@example.com".to_owned(),
            name: "Carol".to_owned(),
            password: None,
        };
        services.users.create(&tenant, Actor::system(), carol).await.unwrap();

        let holder = crate::testing::signed_in(&services, ada.id).await;
        let taken = verifications
            .confirm(Some(&tenant), &token, Language::En, Some(&holder))
            .await
            .unwrap_err();

        assert_eq!(taken.code(), "auth.email_taken");
        let ada = services.users.get(&tenant, ada.id).await.unwrap().unwrap();
        assert_eq!((ada.email.as_str(), ada.email_verified_at), ("ada@example.com", None));
    })
    .await
    .unwrap();
}

/// Nhiều request cùng xác nhận một token: đúng một bên được — trên cả hai database.
#[tokio::test]
async fn xac_nhan_dong_thoi_chi_mot_ben_duoc() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        services.verifications.send_current(&tenant, ada.id, Language::En).await.unwrap();
        let (_, token) = last_mail(&services);

        let attempts: Vec<_> = (0..5)
            .map(|_| {
                let verifications = services.verifications.clone();
                let token = token.clone();
                let tenant = tenant.clone();
                tokio::spawn(async move {
                    verifications.confirm(Some(&tenant), &token, Language::En, None).await
                })
            })
            .collect();
        let mut succeeded = 0;
        for attempt in attempts {
            if attempt.await.unwrap().is_ok() {
                succeeded += 1;
            }
        }

        assert_eq!(succeeded, 1);
    })
    .await
    .unwrap();
}
