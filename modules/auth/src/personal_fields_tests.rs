//! Quyền theo trường dữ liệu ở `auth`: email của người khác bị che khi thiếu `auth.read_personal`, email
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
        let target = autoxide_kernel::access::OrgTarget::unowned(
            autoxide_kernel::tenancy::root_of(tenant.id()),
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

/// Tìm xuyên phân hệ theo tên (thiếu `auth.read_personal`) không phân biệt hoa thường và dấu với chữ tiếng Việt, cùng
/// kết quả trên SQLite và Postgres (trước đây SQLite dùng `LOWER` chỉ hạ ASCII nên `ưu` không ra `Ưu Đãi`). Người dùng
/// có từ trước `m0012_user_name_search` được bước dữ liệu của nó điền `name_folded`.
#[tokio::test]
async fn tim_theo_ten_co_dau_cung_ket_qua_hai_database() {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    use autoxide_kernel::unstable::find::FinderSource as _;
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let new = |email: &str, name: &str| NewUser {
            email: email.to_owned(),
            name: name.to_owned(),
            password: Some("correct horse battery staple".to_owned()),
        };
        let ada = services
            .users
            .create(tenant, Actor::system(), new("ada@example.com", "Ưu Đãi"))
            .await
            .unwrap();
        services
            .users
            .create(tenant, Actor::system(), new("uu@example.com", "Khác"))
            .await
            .unwrap();
        // Như dữ liệu trước migration: cột trống; lùi `m0012_user_name_search` rồi chạy lại, bước dữ liệu điền lại.
        let write = autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
        write.sql("UPDATE auth_user SET name_folded = ''").execute().await.unwrap();
        write.commit().await.unwrap();
        let migrator = autoxide_kernel::unstable::migration::Migrator::new(vec![
            autoxide_kernel::migration::ModuleMigrations::new("auth", crate::migration::all()),
        ])
        .unwrap();
        let all = crate::migration::all();
        let at = all.iter().position(|step| step.name() == "m0012_user_name_search").unwrap();
        let steps = u32::try_from(all.len() - at).unwrap();
        migrator.down(&services.database, "auth", steps).await.unwrap();
        migrator.up(&services.database).await.unwrap();
        let reader = Principal::new(ada.id, ["auth.users.read".to_owned()]).in_tenant(tenant.id());
        let target = autoxide_kernel::access::OrgTarget::unowned(
            autoxide_kernel::tenancy::root_of(tenant.id()),
        );
        for typed in ["Ưu", "ưu", "ƯU", "uu", "đãi", "ĐÃI", "ưu đãi"] {
            let found = crate::find::Users.find(tenant, &reader, target, typed, 10).await.unwrap();
            let names: Vec<&str> = found.iter().map(|found| found.title.as_str()).collect();
            // Chỉ theo tên: `uu@example.com` không khớp qua email.
            assert_eq!(names, ["Ưu Đãi"], "typed {typed}");
        }
        let found = crate::find::Users.find(tenant, &reader, target, "%", 10).await.unwrap();
        assert!(found.is_empty(), "`%` is an ordinary character");
        // Chỉ có dấu ghép: rỗng sau `fold`, không tìm (không trả mọi người dùng).
        let found = crate::find::Users.find(tenant, &reader, target, "\u{301}", 10).await.unwrap();
        assert!(found.is_empty(), "only combining marks");
    })
    .await
    .unwrap();
}

/// Bước dữ liệu của `m0012_user_name_search` điền `name_folded` cho bảng nhiều lô (hơn 500 dòng: nhiều câu `UPDATE …
/// CASE`), mỗi dòng đúng giá trị của chính nó, trên SQLite và Postgres.
#[tokio::test]
async fn migration_dien_name_folded_theo_lo() {
    use autoxide_kernel::db::{Queries as _, TenantKey};
    use autoxide_kernel::unstable::db::SqlQueries as _;
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let mut random = autoxide_testkit::bench_seed::Pseudo::new(7);
        let now = autoxide_kernel::time::Timestamp::now();
        autoxide_testkit::bench_seed::insert_generated(&tenant.db(), 1_203, |index| {
            let mut row =
                crate::bench_seed::user(TenantKey::new(tenant.id()), index, "x", now, &mut random);
            row.name = format!("Đặng Ưu {index}");
            row
        })
        .await
        .unwrap();
        let write = autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
        write.sql("UPDATE auth_user SET name_folded = ''").execute().await.unwrap();
        write.commit().await.unwrap();
        let migrator = autoxide_kernel::unstable::migration::Migrator::new(vec![
            autoxide_kernel::migration::ModuleMigrations::new("auth", crate::migration::all()),
        ])
        .unwrap();
        let all = crate::migration::all();
        let at = all.iter().position(|step| step.name() == "m0012_user_name_search").unwrap();
        migrator
            .down(&services.database, "auth", u32::try_from(all.len() - at).unwrap())
            .await
            .unwrap();
        migrator.up(&services.database).await.unwrap();

        let rows = tenant.db().read().find::<crate::user::entity::UserRow>().all().await.unwrap();
        assert!(rows.len() >= 1_203, "{}", rows.len());
        for row in rows.into_iter().filter(|row| row.email.starts_with("bench-user-")) {
            assert_eq!(
                row.name_folded,
                autoxide_kernel::unstable::search::fold(&row.name),
                "{}",
                row.name
            );
            assert!(row.name_folded.starts_with("dang uu "), "{}", row.name_folded);
        }
    })
    .await
    .unwrap();
}
