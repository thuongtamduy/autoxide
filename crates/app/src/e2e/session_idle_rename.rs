//! Nâng cấp đổi tên cài đặt `auth.session_days` (ngày) thành `auth.session_idle_minutes` (phút): khách đã đặt khoá cũ
//! trước nâng cấp giữ đúng hạn phiên, không rơi về mặc định — cả trước lẫn sau khi job
//! `organizations.move_renamed_settings` chuyển hẳn dòng. Chạy với module `organizations` thật.

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, Query};
use serde_json::{Value, json};

const EMAIL: &str = "member@example.com";
const PASSWORD: &str = "correct horse battery staple";

/// Đăng nhập bằng mật khẩu; trả số phút từ giờ tới hạn của refresh token.
async fn refresh_minutes(app: &TestApp) -> i64 {
    let slug = app.default_tenant().slug().to_owned();
    let answer = app
        .post("/api/v1/auth/login")
        .header("autoxide-tenant", &slug)
        .json(json!({"email": EMAIL, "password": PASSWORD}))
        .send()
        .await
        .unwrap();
    let body: Value = answer.json();
    let expires =
        body["data"]["refresh_token_expires_at"].as_str().unwrap_or_else(|| panic!("{body}"));
    let expires: Timestamp = expires.parse().unwrap();
    (expires.as_unix_seconds() - Timestamp::now().as_unix_seconds()) / 60
}

#[tokio::test]
async fn khach_dat_session_days_truoc_nang_cap_giu_1440_phut() {
    TestDatabase::run(async |test| {
        let app = super::usable::kit::app(test).await;
        let tenant = app.default_tenant();
        // Dòng như bản cũ đã lưu (chèn trước mọi lần đọc cài đặt: kho cài đặt cache theo khách, còn nâng cấp thật thì
        // dòng có sẵn trước khi app chạy): `auth.session_days` = 1 ở nút gốc của khách (ID nút gốc = ID khách).
        let insert = Query::insert()
            .into_table(Alias::new("organizations_setting"))
            .columns(["tenant_id", "org_id", "key", "value", "updated_at"].map(Alias::new))
            .values_panic([
                Expr::val(tenant.id().as_uuid()),
                Expr::val(tenant.id().as_uuid()),
                Expr::val("auth.session_days"),
                Expr::val("1"),
                Expr::val(sea_orm::Value::from(Timestamp::now())),
            ])
            .to_owned();
        tenant.database().write().execute(&insert).await.unwrap();
        let account = NewAccount::new(EMAIL.to_owned(), "Member".to_owned())
            .password(Some(PASSWORD.to_owned()));
        app.api::<dyn Accounts>().unwrap().create(&tenant, account).await.unwrap();
        // Ngay sau nâng cấp (job chưa chạy): đọc qua khoá mới đã chuyển 1 ngày → 1440 phút.
        let minutes = refresh_minutes(&app).await;
        assert!((1435..=1440).contains(&minutes), "trước job: {minutes} phút");
        // Job chuyển hẳn dòng sang khoá mới; hạn phiên không đổi.
        super::usable::kit::drain(&app).await;
        let keys = Query::select()
            .column(Alias::new("key"))
            .from(Alias::new("organizations_setting"))
            .to_owned();
        let keys: Vec<String> = tenant
            .database()
            .write()
            .query_all(&keys)
            .await
            .unwrap()
            .iter()
            .map(|row| row.try_get::<String>("", "key").unwrap())
            .collect();
        assert_eq!(keys, ["auth.session_idle_minutes"], "job chưa chuyển dòng");
        let minutes = refresh_minutes(&app).await;
        assert!((1435..=1440).contains(&minutes), "sau job: {minutes} phút");
    })
    .await
    .unwrap();
}
