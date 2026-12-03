//! Quyền theo trường dữ liệu ở `auth` (bước 54 P8): email của người khác bị che khi thiếu `auth.read_personal`, email
//! của chính mình luôn thấy, tìm người dùng theo chữ (khớp cả email) đòi quyền đó. Câu trả lời dựng ở một chỗ dùng
//! chung cho REST và tool MCP. Chạy trên SQLite và Postgres.

use autoxide_kernel::access::Principal;
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_testkit::TestDatabase;

use crate::http::users::{describe, describe_page, require_search};
use crate::user::NewUser;

#[tokio::test]
async fn email_nguoi_khac_bi_che_khi_thieu_quyen() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let new = |email: &str| NewUser {
            email: email.to_owned(),
            name: "Someone".to_owned(),
            password: Some("correct horse battery staple".to_owned()),
        };
        let ada =
            services.users.create(tenant, Actor::system(), new("ada@example.com")).await.unwrap();
        services.users.create(tenant, Actor::system(), new("bob@example.com")).await.unwrap();
        let reader = Principal::new(ada.id, ["auth.users.read".to_owned()]).in_tenant(tenant.id());
        let personal =
            Principal::new(ada.id, ["auth.users.read".to_owned(), "auth.read_personal".to_owned()])
                .in_tenant(tenant.id());
        let page = PageRequest::first(50, Order::Asc);
        let emails = async |who: &Principal| -> Vec<String> {
            let found = services.users.list(tenant, None, None, &page).await.unwrap();
            let shown = describe_page(&services.users, &services.roles, tenant, who, found, false)
                .await
                .unwrap();
            serde_json::to_value(&shown).unwrap()["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|user| user["email"].as_str().unwrap().to_owned())
                .collect()
        };
        // Email của chính mình luôn thấy; của người khác bị che.
        assert_eq!(emails(&reader).await, ["ada@example.com", "b•••@example.com"]);
        assert_eq!(emails(&personal).await, ["ada@example.com", "bob@example.com"]);
        let bob =
            services.users.list(tenant, Some("bob"), None, &page).await.unwrap().data.remove(0);
        let one = describe(&services.users, tenant, &reader, bob).await.unwrap();
        assert_eq!(serde_json::to_value(&one).unwrap()["email"], "b•••@example.com");
        // Tìm xuyên phân hệ (`/find`): thiếu quyền thì chỉ tìm theo tên và email đã che.
        use autoxide_kernel::unstable::find::FinderSource as _;
        let target = autoxide_kernel::access::OrgTarget::new(
            autoxide_kernel::tenancy::root_of(tenant.id()),
            None,
        );
        let by_email = crate::find::Users.find(tenant, &reader, target, "bob@", 10).await.unwrap();
        assert!(by_email.is_empty(), "no search by email without `auth.read_personal`");
        let by_name =
            crate::find::Users.find(tenant, &reader, target, "Someone", 10).await.unwrap();
        let subtitles: Vec<Option<String>> =
            by_name.iter().map(|found| found.subtitle.clone()).collect();
        assert!(subtitles.contains(&Some("b•••@example.com".to_owned())), "{subtitles:?}");
        assert!(
            subtitles.contains(&Some("ada@example.com".to_owned())),
            "own email: {subtitles:?}"
        );
        let full = crate::find::Users.find(tenant, &personal, target, "bob@", 10).await.unwrap();
        assert_eq!(full[0].subtitle.as_deref(), Some("bob@example.com"));
        // Tìm theo chữ khớp cả email: thiếu quyền thì từ chối trước khi truy vấn.
        assert_eq!(require_search(&reader, Some("bob")).unwrap_err().code(), "permission_denied");
        assert!(require_search(&reader, None).is_ok());
        assert!(require_search(&personal, Some("bob")).is_ok());
    })
    .await
    .unwrap();
}
