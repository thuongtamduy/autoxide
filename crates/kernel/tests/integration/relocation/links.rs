//! Link trong thư đã gửi trước khi tách / gộp (`TenantDirectory::link_tenants`): vẫn tới đúng khách đang giữ dữ liệu, mà
//! không khách nào dùng được link của khách khác. `resolve_link_token` (đăng nhập, đặt lại mật khẩu) không đi theo.

use super::*;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::Manifest;
use autoxide_kernel::tenancy::{CrossTenant, TenantDirectory, link_token};
use autoxide_kernel::time::{Duration, Timestamp};

const LINK: CrossTenant = CrossTenant::new("shop.link", "Open the tenant a link names.");

fn directory(app: &TestApp) -> TenantDirectory {
    app.tenant_directory(&Manifest::new("shop", "").cross_tenant([LINK]))
}

/// Các khách mà token dẫn tới, theo thứ tự.
async fn followed(
    app: &TestApp,
    request: Option<&TenantContext>,
    token: &str,
    issued: Option<Timestamp>,
) -> Vec<String> {
    let directory = directory(app);
    let mut link = directory.link_tenants(&LINK, request, token).unwrap().unwrap();
    if let Some(issued) = issued {
        link = link.issued_at(issued);
    }
    let mut found = Vec::new();
    while let Some(tenant) = link.next().await.unwrap() {
        found.push(tenant.slug().to_owned());
    }
    found
}

#[tokio::test]
async fn an_old_link_reaches_the_tenant_that_has_the_data() {
    TestDatabase::run(async |test| {
        let start = Timestamp::from_utc(2030, 1, 1, 8, 0, 0).unwrap();
        test.clock().set(start);
        let app = app(test).await;
        let seeded = seed(&app).await;
        let (a, b) = (tenant(&app, "a").await, tenant(&app, "b").await);
        let old = link_token(&a, "raw");
        assert_eq!(followed(&app, None, &old, None).await, ["a"]);

        test.clock().advance(Duration::from_hours(1));
        let north = app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
        let new = link_token(&north, "raw");
        test.clock().advance(Duration::from_hours(1));
        // Tách: khách cấp link trước, rồi khách mới; token cấp sau lúc tách thì chỉ khách cấp.
        assert_eq!(followed(&app, None, &old, None).await, ["a", "a-north"]);
        assert_eq!(followed(&app, None, &old, Some(start)).await, ["a", "a-north"]);
        assert_eq!(followed(&app, None, &old, Some(Timestamp::now())).await, ["a"]);
        // Không đi ngược: link của khách mới không bao giờ mở khách cũ; khách khác không liên quan.
        assert_eq!(followed(&app, None, &new, None).await, ["a-north"]);
        assert_eq!(followed(&app, None, &link_token(&b, "raw"), None).await, ["b"]);
        assert_eq!(followed(&app, Some(&b), &old, None).await, ["a", "a-north"]);
        // Khách tạm không phục vụ bị bỏ qua, bên gọi biết là còn sót.
        for (status, code) in [
            ("maintenance", Some("tenant_maintenance")),
            ("suspended", Some("tenant_suspended")),
            ("active", None),
        ] {
            let update = Query::update()
                .table(Alias::new("kernel_tenants"))
                .value(Alias::new("status"), status)
                .and_where(Expr::col(Alias::new("id")).eq(north.id().as_uuid()))
                .to_owned();
            app.database().write().execute(&update).await.unwrap();
            app.registry().invalidate(north.id());
            let directory = directory(&app);
            let mut link = directory.link_tenants(&LINK, None, &old).unwrap().unwrap();
            while link.next().await.unwrap().is_some() {}
            let missed = link.ensure_complete().err();
            assert_eq!(missed.as_ref().map(Error::code), code, "{status}");
        }
        // Token đăng nhập, đặt lại mật khẩu: chỉ khách cấp.
        let strict = directory(&app);
        let (only, _) = strict.resolve_link_token(&LINK, None, &old).await.unwrap().unwrap();
        assert_eq!(only.id(), a.id());

        app.merge_tenant("a-north", "a", OrgId::from_uuid(a.id().as_uuid())).await.unwrap();
        app.registry().invalidate(north.id());
        // Gộp: link của khách đã gộp mở khách nhận, ai cấp vẫn nói rõ (kiểm chữ ký bằng khoá của khách cấp).
        assert_eq!(followed(&app, None, &new, None).await, ["a"]);
        assert_eq!(followed(&app, None, &new, Some(Timestamp::now())).await, ["a"]);
        assert_eq!(followed(&app, None, &old, None).await, ["a"]);
        let link = strict.link_tenants(&LINK, None, &new).unwrap().unwrap();
        assert_eq!((link.issued_by(), link.raw()), (north.id(), "raw"));
        assert!(strict.resolve_link_token(&LINK, None, &new).await.unwrap().is_none());

        // Token sai dạng, khách không có, lý do chưa khai.
        for bad in ["", "x.raw", "t123.raw"] {
            assert!(strict.link_tenants(&LINK, None, bad).unwrap().is_none(), "{bad}");
        }
        let nobody = format!("t{}.raw", Uuid::now_v7().simple());
        assert_eq!(followed(&app, None, &nobody, None).await, Vec::<String>::new());
        let undeclared = CrossTenant::new("shop.other", "Not declared.");
        let refused = strict.link_tenants(&undeclared, None, &old).unwrap_err();
        assert_eq!(refused.code(), "internal_error");
        // Không tiền tố: khách của request, không có thì khách mặc định; không theo ai.
        assert_eq!(followed(&app, Some(&b), "raw", None).await, ["b"]);
        assert_eq!(followed(&app, None, "raw", None).await.len(), 1);
    })
    .await
    .unwrap();
}
