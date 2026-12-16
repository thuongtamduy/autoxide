//! Giới hạn "tối đa một thư mỗi giờ" của cảnh báo bị kẻ gian kích hoạt lặp lại (token dùng lại): tính từ thư gần nhất,
//! không theo khung giờ đồng hồ — hai event hai bên mốc xx:00 chỉ một thư; nhiều event giao đồng thời chỉ một thư; gửi
//! lỗi thì lần giao lại vẫn gửi được. SQLite và Postgres.

use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_kernel::time::Duration;
use autoxide_testkit::FakeMailer;

use super::*;

const REUSED: &str = "A session of your account was ended for safety";

/// Bên nhận thư cảnh báo với bên gửi `mailer`.
fn handler(services: &Services, mailer: Arc<dyn Mailer>) -> crate::security_mail::SecurityMail {
    crate::security_mail::SecurityMail {
        users: services.users.clone(),
        mailer,
        translations: services.verifications.translations.clone(),
    }
}

/// Event `auth.refresh_token_reused` mới (ID mới) của `user`, xảy ra lúc `at`.
fn reused(services: &Services, user: Uuid, at: Timestamp) -> Delivered {
    let mut event = Delivered::new(
        services.tenant.clone(),
        "auth",
        "auth.refresh_token_reused",
        json!({"after": {"session_id": Uuid::now_v7()}}),
    )
    .subject(crate::events::user_subject(user));
    event.occurred_at = at;
    event
}

/// Mốc xx:59:59 của giờ trước và xx:00:01 của giờ này: hai khung giờ đồng hồ khác nhau, cách nhau hai giây.
fn around_the_hour() -> (Timestamp, Timestamp) {
    let now = Timestamp::now().as_unix_seconds();
    let hour = now - now.rem_euclid(3600);
    let at = |seconds: i64| Timestamp::from_unix_seconds(seconds).unwrap();
    (at(hour - 1), at(hour + 1))
}

#[tokio::test]
async fn hai_event_hai_ben_moc_gio_chi_mot_thu() {
    TestDatabase::run(async |test| {
        let (_app, services) = app(test).await;
        let user = ada(&services).await;
        let mail = handler(&services, services.mails.clone());
        let (before, after) = around_the_hour();
        services.mails.clear();
        mail.handle(&reused(&services, user, before)).await.unwrap();
        mail.handle(&reused(&services, user, after)).await.unwrap();
        one(&take(&services), REUSED);
        // Loại khác (phiên đã kết thúc) có giới hạn riêng: vẫn một thư.
        let mut ended = reused(&services, user, after);
        ended.name = "auth.revoked_refresh_token_used".to_owned();
        mail.handle(&ended).await.unwrap();
        one(&take(&services), "An ended session of your account tried to continue");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhieu_event_giao_dong_thoi_chi_mot_thu() {
    TestDatabase::run(async |test| {
        let (_app, services) = app(test).await;
        let user = ada(&services).await;
        let mail = handler(&services, services.mails.clone());
        let now = Timestamp::now();
        let events: Vec<Delivered> = (0..4).map(|_| reused(&services, user, now)).collect();
        services.mails.clear();
        let (a, b, c, d) = tokio::join!(
            mail.handle(&events[0]),
            mail.handle(&events[1]),
            mail.handle(&events[2]),
            mail.handle(&events[3]),
        );
        for result in [a, b, c, d] {
            result.unwrap();
        }
        one(&take(&services), REUSED);
    })
    .await
    .unwrap();
}

/// Bên gửi lỗi đúng một lần rồi chuyển tiếp tới `inner`.
struct FailsOnce {
    failed: AtomicBool,
    inner: Arc<FakeMailer>,
}

#[autoxide_kernel::async_trait]
impl Mailer for FailsOnce {
    async fn send(&self, tenant: &TenantContext, mail: Mail) -> Result<(), Error> {
        if !self.failed.swap(true, Ordering::SeqCst) {
            return Err(Error::internal("the mail server is down"));
        }
        self.inner.send(tenant, mail).await
    }
}

#[tokio::test]
async fn gui_loi_thi_lan_giao_lai_van_gui_duoc() {
    TestDatabase::run(async |test| {
        let (_app, services) = app(test).await;
        let user = ada(&services).await;
        let flaky =
            Arc::new(FailsOnce { failed: AtomicBool::new(false), inner: services.mails.clone() });
        let mail = handler(&services, flaky);
        let event = reused(&services, user, Timestamp::now());
        services.mails.clear();
        assert!(mail.handle(&event).await.is_err(), "lỗi để bộ phát event giao lại");
        // Giao lại đúng event đó: gửi được; giao lại lần nữa (đã gửi): `mail` bỏ thư cùng khoá, giới hạn chặn event mới.
        mail.handle(&event).await.unwrap();
        mail.handle(&event).await.unwrap();
        mail.handle(&reused(&services, user, Timestamp::now() + Duration::from_secs(1)))
            .await
            .unwrap();
        one(&take(&services), REUSED);
    })
    .await
    .unwrap();
}

/// Hết một giờ kể từ thư gần nhất thì thư mới gửi được (dựng bằng cách lùi mốc bắt đầu cửa sổ trong `auth_throttle`).
#[tokio::test]
async fn qua_mot_gio_tu_thu_gan_nhat_gui_lai_duoc() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let (_app, services) = app(test).await;
        let user = ada(&services).await;
        let mail = handler(&services, services.mails.clone());
        services.mails.clear();
        mail.handle(&reused(&services, user, Timestamp::now())).await.unwrap();
        mail.handle(&reused(&services, user, Timestamp::now())).await.unwrap();
        one(&take(&services), REUSED);
        let write = services.tenant.db().begin_write().await.unwrap();
        write
            .sql("UPDATE auth_throttle SET window_started_at = :at WHERE tenant_id = :tenant")
            .bind("at", Timestamp::now() - Duration::from_secs(3601))
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        mail.handle(&reused(&services, user, Timestamp::now())).await.unwrap();
        one(&take(&services), REUSED);
    })
    .await
    .unwrap();
}
