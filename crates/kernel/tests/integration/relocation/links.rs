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

/// Lượt đã xong ghi thẳng vào sổ: `hour` là lúc khách nguồn ngừng phục vụ (xong sau đó nửa giờ). `frozen: false`: dòng
/// không ghi lúc đó, chỉ có `created_at`.
async fn ran(app: &TestApp, kind: &str, from: Uuid, to: Uuid, hour: i64, frozen: bool) {
    let start = Timestamp::from_utc(2030, 1, 1, 0, 0, 0).unwrap();
    let at = start + Duration::from_hours(hour);
    // Lập kế hoạch theo thứ tự NGƯỢC với lúc chạy: chỉ lúc ngừng phục vụ mới nói đúng thứ tự.
    let created = if frozen { start - Duration::from_hours(hour) } else { at };
    let options = if frozen { json!({"frozen_at": at}) } else { json!({}) };
    insert(
        app.database(),
        "kernel_relocations",
        &[
            "id",
            "kind",
            "state",
            "source_tenant_id",
            "target_tenant_id",
            "options",
            "tables",
            "created_at",
            "updated_at",
            "finished_at",
        ],
        vec![
            Uuid::now_v7().into(),
            kind.into(),
            "done".into(),
            from.into(),
            to.into(),
            options.to_string().into(),
            "[]".into(),
            created.into(),
            at.into(),
            (at + Duration::from_mins(30)).into(),
        ],
    )
    .await;
}

// Khách nhận đã tách một nhánh TRƯỚC khi dữ liệu tới nó: nhánh đó không có gì của link. Lượt thật, rồi các chuỗi dài hơn
// ghi thẳng vào sổ.
#[tokio::test]
async fn a_branch_that_left_before_the_data_came_is_not_followed() {
    TestDatabase::run(async |test| {
        test.clock().set(Timestamp::from_utc(2030, 1, 1, 8, 0, 0).unwrap());
        let app = app(test).await;
        let seeded = seed(&app).await;
        let (a, b) = (tenant(&app, "a").await, tenant(&app, "b").await);
        let (of_a, of_b) = (link_token(&a, "raw"), link_token(&b, "raw"));
        // B tách ra đầu tiên để có khách ở database khác gộp vào A sau khi A đã tách `south`.
        let north = app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
        let of_north = link_token(&north, "raw");
        test.clock().advance(Duration::from_hours(1));
        app.split_tenant("a", seeded.south, "a-south", "spare").await.unwrap();
        test.clock().advance(Duration::from_hours(1));
        app.merge_tenant("a-north", "a", OrgId::from_uuid(a.id().as_uuid())).await.unwrap();
        app.registry().invalidate(north.id());
        // `south` rời A khi dữ liệu của `north` còn ở khách riêng: link của `north` chỉ tới A. Link của A thì tới cả hai.
        assert_eq!(followed(&app, None, &of_north, None).await, ["a"]);
        assert_eq!(followed(&app, None, &of_a, None).await, ["a", "a-south"]);
        assert_eq!(followed(&app, None, &of_b, None).await, ["b"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn long_chains_follow_the_order_of_the_runs() {
    TestDatabase::run(async |test| {
        let slugs = ["c", "d", "e", "f"];
        let mut builder = TestApp::builder(test).tenant("a").tenant("b");
        for slug in slugs {
            builder = builder.tenant(slug);
        }
        let app = builder.module(Shop::default()).build().await.unwrap();
        let mut ids = std::collections::HashMap::new();
        for slug in ["a", "b", "c", "d", "e", "f"] {
            ids.insert(slug, app.tenant(slug).await.unwrap());
        }
        let id = |slug: &str| ids[slug].id().as_uuid();
        let clear = async || {
            let all = Query::delete().from_table(Alias::new("kernel_relocations")).to_owned();
            app.database().write().execute(&all).await.unwrap();
        };
        let from_b = link_token(&ids["b"], "raw");
        for frozen in [true, false] {
            // A tách C (1), B gộp vào A (2), A tách D (3), A gộp vào E (5) mà E đã tách F (4).
            clear().await;
            ran(&app, "split", id("a"), id("c"), 1, frozen).await;
            ran(&app, "merge", id("b"), id("a"), 2, frozen).await;
            ran(&app, "split", id("a"), id("d"), 3, frozen).await;
            ran(&app, "split", id("e"), id("f"), 4, frozen).await;
            ran(&app, "merge", id("a"), id("e"), 5, frozen).await;
            let mut found = followed(&app, None, &from_b, None).await;
            found.sort();
            assert_eq!(found, ["a", "b", "d", "e"], "{frozen}");
            // Link của chính A cấp trước mọi lượt: C là nhánh của nó.
            let mut found = followed(&app, None, &link_token(&ids["a"], "raw"), None).await;
            found.sort();
            assert_eq!(found, ["a", "c", "d", "e"], "{frozen}");
        }
        // Hai đường tới C: thẳng từ B (1), và vòng qua A (7). C tách D (5) sau đường sớm: D được theo dù đường muộn hiện ra
        // trước; C tách E (0) trước cả hai: không.
        clear().await;
        ran(&app, "split", id("b"), id("a"), 1, true).await;
        ran(&app, "split", id("a"), id("f"), 2, true).await;
        ran(&app, "merge", id("f"), id("c"), 3, true).await;
        ran(&app, "merge", id("a"), id("c"), 7, true).await;
        ran(&app, "split", id("c"), id("e"), 0, true).await;
        ran(&app, "split", id("c"), id("d"), 5, true).await;
        let mut found = followed(&app, None, &from_b, None).await;
        found.sort();
        assert_eq!(found, ["a", "b", "c", "d", "f"]);
    })
    .await
    .unwrap();
}

/// Dữ liệu của một khách có thể từ đâu tới: mọi khách phía trên trong chuỗi tách / gộp, kể cả lượt chạy sai thứ tự (thừa thì an toàn), và lúc
/// dữ liệu tới lần cuối bằng lượt gộp (gộp vào một khách phía trên thì chỉ khi trước lúc dữ liệu rời khách đó), lần cuối chính khách đó
/// tách hay gộp. Lượt chưa chuyển, lượt hỏng thì không tính.
#[tokio::test]
async fn the_sources_of_a_tenant_are_every_tenant_above_it() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let start = Timestamp::from_utc(2030, 1, 1, 0, 0, 0).unwrap();
        let [a, b, c, d, lone] = [(); 5].map(|()| Uuid::now_v7());
        ran(&app, "split", a, b, 1, true).await;
        ran(&app, "split", b, c, 2, true).await;
        ran(&app, "merge", d, b, 3, true).await;
        ran(&app, "merge", b, a, 4, true).await;
        let sources = async |of: Uuid| {
            let found = directory(&app).tenant_sources(TenantId::from_uuid(of)).await.unwrap();
            let mut tenants: Vec<Uuid> = found.tenants.iter().map(|id| id.as_uuid()).collect();
            tenants.sort();
            (tenants, found.last_merge, found.last_relocation)
        };
        // Các lượt xong 30 phút sau khi đóng băng.
        let at = |hour: i64| Some(start + Duration::from_hours(hour) + Duration::from_mins(30));
        let sorted = |mut ids: Vec<Uuid>| {
            ids.sort();
            ids
        };
        assert_eq!(sources(c).await, (sorted(vec![a, b, d]), None, at(2)));
        assert_eq!(sources(b).await, (sorted(vec![a, b, d]), at(3), at(4)));
        assert_eq!(sources(a).await, (sorted(vec![a, b, d]), at(4), at(4)));
        // Tách từ `a` sau khi `a` đã nhận gộp: có cả phần `d` đã đưa vào `b`.
        let late = Uuid::now_v7();
        ran(&app, "split", a, late, 5, true).await;
        assert_eq!(sources(late).await, (sorted(vec![a, b, d]), at(4), at(5)));
        // Dữ liệu của hai khách từng ở chung một chỗ: cùng một nguồn là đủ, không cần khách này tách từ khách kia.
        let e = Uuid::now_v7();
        ran(&app, "split", d, e, 0, true).await;
        for (one, other, shared) in [(c, a, true), (c, e, true), (d, e, true), (lone, c, false)] {
            let [one, other] = [one, other].map(TenantId::from_uuid);
            let of = async |id| directory(&app).tenant_sources(id).await.unwrap();
            assert_eq!(of(one).await.shared_with(one, &of(other).await, other), shared);
            assert_eq!(of(other).await.shared_with(other, &of(one).await, one), shared);
        }
        assert_eq!(sources(d).await, (vec![], None, at(3)));
        assert_eq!(sources(lone).await, (vec![], None, None));
        let failed = Query::update()
            .table(Alias::new("kernel_relocations"))
            .value(Alias::new("state"), "failed")
            .and_where(Expr::col(Alias::new("target_tenant_id")).eq(c))
            .to_owned();
        app.database().write().execute(&failed).await.unwrap();
        assert_eq!(sources(c).await, (vec![], None, None));
    })
    .await
    .unwrap();
}
