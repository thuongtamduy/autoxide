//! Phần của `mail` trong bản xuất dữ liệu cá nhân: địa chỉ hiện tại của người dùng (hỏi module tài khoản), dòng sổ dội
//! và nhật ký thư của địa chỉ đó — không lẫn địa chỉ người khác. Cả SQLite và Postgres.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_auth::api::{User, Users};
use autoxide_kernel::access::Realm;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::mail::{Mail, Mailer};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

/// Sổ tài khoản giả.
struct People(HashMap<Uuid, User>);

#[autoxide_kernel::async_trait]
impl Users for People {
    async fn find(&self, _: &TenantContext, id: Uuid) -> Result<Option<User>, Error> {
        Ok(self.0.get(&id).cloned())
    }
}

#[tokio::test]
async fn ban_xuat_co_so_doi_va_nhat_ky_thu_cua_chu_the() {
    TestDatabase::run(async |test| {
        let (ada, bob) = (Uuid::from_u128(0xada), Uuid::from_u128(0xb0b));
        let at = Timestamp::now();
        let people: Arc<dyn Users> = Arc::new(People(HashMap::from([
            (ada, User::new(ada, "Ada@Example.com", "Ada", Realm::Staff, at)),
            (bob, User::new(bob, "bob@example.com", "Bob", Realm::Staff, at)),
        ])));
        let app = TestApp::builder(test)
            .user("owner", 1, &["mail.bounces.read", "mail.bounces.manage"])
            .provide::<dyn Users>(people)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&tenant, Mail::new("ada@example.com", "Hi", "Hello")).await.unwrap();
        mailer.send(&tenant, Mail::new("bob@example.com", "Hi", "Hello")).await.unwrap();
        let suppress = app
            .post("/api/v1/mail/bounces/suppress")
            .token("owner")
            .json(json!({"email": "ada@example.com"}))
            .send()
            .await
            .unwrap();
        assert!(suppress.status_code().is_success(), "{}", suppress.status_code());

        let data = app.modules().personal_data().export(&tenant, ada).await.unwrap();
        let part = &data["mail"];
        assert_eq!(part["address"], "ada@example.com");
        assert_eq!(part["bounce"]["suppressed_reason"], "manual");
        let messages = part["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1, "{part}");
        assert_eq!(messages[0]["recipient"], crate::messages::mask("ada@example.com"));

        let data = app.modules().personal_data().export(&tenant, bob).await.unwrap();
        assert_eq!(data["mail"]["bounce"], Value::Null);
        assert_eq!(data["mail"]["messages"].as_array().unwrap().len(), 1);
        // Người không có tài khoản: không có gì để tra.
        let none = app.modules().personal_data().export(&tenant, Uuid::now_v7()).await.unwrap();
        assert_eq!(none["mail"], Value::Null);
    })
    .await
    .unwrap();
}
