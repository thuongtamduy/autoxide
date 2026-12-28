//! Người có tài khoản ở hai khách, và lần xoá đang chờ lượt quét đêm khi khách tách hay gộp.

use super::*;
use autoxide_kernel::unstable::tenancy::NewTenant;

pub(super) async fn child_of(
    app: &TestApp,
    parent: &TenantContext,
    slug: &str,
    placement: Option<&str>,
) -> TenantContext {
    let mut new = NewTenant::new(slug, slug).parent_id(Some(parent.id().as_uuid()));
    new.placement = placement.map(str::to_owned);
    app.api::<TenantAdmin>().unwrap().create(Actor::system(), new).await.unwrap();
    tenant(app, slug).await
}

async fn has_account(tenant: &TenantContext, id: Uuid) -> bool {
    let select = Query::select()
        .column(Alias::new("id"))
        .from(Alias::new("auth_user"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    tenant.database().write().query_one(&select).await.unwrap().is_some()
}

/// Người có email `name@example.com` tự xoá tài khoản của họ ở `slug`.
pub(super) async fn delete_own(app: &TestApp, slug: &str, name: &str) {
    let email = format!("{name}@example.com");
    let token = crate::e2e::usable::kit::login_in(app, slug, &email, PASSWORD).await;
    let own = app.delete("/api/v1/auth/me").token(&token);
    let answer = own.json(json!({"current_password": PASSWORD})).send().await.unwrap();
    assert_eq!(answer.status_code(), 204, "{}", answer.text());
}

/// `a` tách nhánh thành `a-north`; `mover` có role ở cả hai phía nên có tài khoản ở cả hai, rồi `a` gỡ tài khoản cũ của họ. Họ vào làm ở `shop`,
/// khách con của `a-north`, bằng uỷ quyền. `a-north` bị xoá hẳn: họ chưa từng xin `a-north` hay `shop` xoá gì. Chính họ xoá tài khoản ở đó thì mới dọn.
#[tokio::test]
async fn erasing_the_tenant_with_the_other_account_erases_nobody() {
    for erased in [true, false] {
        TestDatabase::run(async |test| two_accounts(test, erased).await).await.unwrap();
    }
}

async fn two_accounts(test: &TestDatabase, erased: bool) {
    let app = app(test).await;
    let (north, people) = people_with_notes(&app, &["mover"]).await;
    let mover = people[0];
    let a = tenant(&app, "a").await;
    let (main, root) = (a.database().clone(), a.id().as_uuid());
    let desk = [("notes.read", "subtree"), ("notes.write", "subtree")];
    let desk = role(&main, root, "desk", &desk).await;
    member(&main, root, mover, desk, north.as_uuid()).await;
    let moved = quiet_split(&app, "a", north, "a-north", "spare").await;
    assert!(has_account(&a, mover).await && has_account(&moved, mover).await);
    delete_account(&app, "a", mover).await;
    nights(&app, 1).await;
    assert_eq!(notes_of(&moved, mover).await, 1);

    let shop = child_of(&app, &moved, "shop", None).await;
    let row = vec![
        ("tenant_id", moved.id().as_uuid().into()),
        ("id", Uuid::now_v7().into()),
        ("child_tenant_id", shop.id().as_uuid().into()),
        ("role_id", desk.into()),
        ("org_id", shop.id().as_uuid().into()),
        ("reason", "Runs the shop".into()),
        ("created_at", Timestamp::now().into()),
    ];
    super::super::one_row::insert(moved.database(), "auth_delegation", row).await;
    let email = "mover@example.com";
    let token = crate::e2e::usable::kit::login_in(&app, "a-north", email, PASSWORD).await;
    let answer = app
        .post("/api/v1/notes")
        .token(&token)
        .header("autoxide-tenant", "shop")
        .json(json!({"title": "Shop", "body": "text", "org_id": shop.id().as_uuid()}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), 201, "{}", answer.text());
    nights(&app, 2).await;
    assert_eq!(notes_of(&shop, mover).await, 1, "there is still an account at a-north");

    if erased {
        erase_tenant(&app, "a-north").await;
    } else {
        // Chính họ, ở nơi còn lại.
        delete_own(&app, "a-north", "mover").await;
    }
    nights(&app, 2).await;
    assert_eq!(notes_of(&shop, mover).await, i64::from(erased), "erased: {erased}");
}

/// Dòng ghi muộn cho người đã xoá tài khoản ở chính khách nhận, chưa tới lượt quét đêm thì khách nhận gộp: vẫn dọn, và chỉ dòng đó.
#[tokio::test]
async fn what_waits_for_the_night_is_erased_before_a_merge() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (north, people) = people_with_notes(&app, &["left"]).await;
        let moved = quiet_split(&app, "a", north, "a-north", "spare").await;
        let a = tenant(&app, "a").await;
        delete_account(&app, "a", people[0]).await;
        settle(&app).await;
        written_late(&a, people[0]).await;
        assert_eq!((notes_of(&a, people[0]).await, notes_of(&moved, people[0]).await), (1, 1));
        let under = OrgId::from_uuid(a.id().as_uuid());
        let merged = quiet_merge(&app, "a-north", "a", under).await;
        nights(&app, 3).await;
        assert_eq!(notes_of(&merged, people[0]).await, 1, "the branch's own note");
    })
    .await
    .unwrap();
}

/// Nhân sự của khách cha vào làm ở khách con `shop`, xoá tài khoản ở khách cha; `shop` gộp vào khách độc lập `b` trước lượt quét đêm. Ở `b`, lần
/// xoá đó không còn tính.
#[tokio::test]
async fn staff_of_the_parent_deleted_before_the_child_merges_away() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-relocate-{}", Uuid::now_v7()));
        let owner = Principal::with_all_permissions(Uuid::from_u128(3));
        let builder = builder_at(test, &dir, &["spare"]).tenant("b");
        let builder = builder.principal_in("b", "owner-b", owner);
        let app = with_modules(builder).build().await.unwrap();
        app.skip_relocation_wait().unwrap();
        let a = tenant(&app, "a").await;
        let helper = account(&app, "a", "helper").await;
        let shop = child_of(&app, &a, "shop", Some("spare")).await;
        written_late(&shop, helper).await;
        delete_account(&app, "a", helper).await;
        settle(&app).await;
        assert_eq!(notes_of(&shop, helper).await, 1);
        let b = tenant(&app, "b").await;
        // Role dựng sẵn trùng tên giữa hai khách độc lập: đổi tên ở b, như bài gộp vào khách thứ ba.
        let rename = Query::update()
            .table(Alias::new("auth_role"))
            .value(Alias::new("name"), Expr::cust("name || ' of b'"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(b.id().as_uuid()))
            .to_owned();
        b.database().write().execute(&rename).await.unwrap();
        let under = OrgId::from_uuid(b.id().as_uuid());
        let b = quiet_merge(&app, "shop", "b", under).await;
        nights(&app, 3).await;
        assert_eq!(notes_of(&b, helper).await, 0, "deleted before the merge");
    })
    .await
    .unwrap();
}

/// Lượt gộp dừng vì xung đột xuất hiện sau kế hoạch: dấu của khách nhận còn nguyên, và vẫn dọn được dòng ghi muộn. Gỡ xung đột rồi gộp lại từng
/// bước: dấu chỉ đổi cùng bước chép.
#[tokio::test]
async fn a_failed_merge_leaves_the_proofs_alone() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (north, people) = people_with_notes(&app, &["left"]).await;
        quiet_split(&app, "a", north, "a-north", "spare").await;
        let a = tenant(&app, "a").await;
        delete_account(&app, "a", people[0]).await;
        settle(&app).await;
        let under = Some(a.id().as_uuid());
        let input = RelocationInput::new(RelocationKind::Merge, "a-north", "Back.")
            .into(Some("a".to_owned()))
            .under_org(under);
        quiet(&app, &["a-north", "a"]).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let run = service.start(Actor::system(), &input, None, false).await.unwrap();
        account(&app, "a", "dup").await;
        let twin = account(&app, "a-north", "dup").await;
        settle(&app).await;
        assert_eq!(service.run(run.id, "test").await.unwrap().state, "failed");
        assert_eq!(proofs(&a).await, [(people[0], true)]);
        written_late(&a, people[0]).await;
        nights(&app, 2).await;
        assert_eq!(notes_of(&a, people[0]).await, 0);

        let gone = Query::delete()
            .from_table(Alias::new("auth_user"))
            .and_where(Expr::col(Alias::new("id")).eq(twin))
            .to_owned();
        tenant(&app, "a-north").await.database().write().execute(&gone).await.unwrap();
        quiet(&app, &["a-north", "a"]).await;
        let run = service.start(Actor::system(), &input, None, false).await.unwrap();
        let mut seen = Vec::new();
        loop {
            let now = service.step(run.id, "test").await.unwrap();
            seen.push((now.state.clone(), proofs(&a).await.iter().all(|(_, applies)| *applies)));
            if now.state == "done" {
                break;
            }
        }
        assert!(seen.iter().all(|(state, applies)| (state == "frozen") == *applies), "{seen:?}");
        nights(&app, 2).await;
        assert_eq!(notes_of(&a, people[0]).await, 1, "the branch's own note");
    })
    .await
    .unwrap();
}

/// Người có tài khoản ở `a` và `a-north` sau lượt tách bỏ cái ở `a-north`, rồi vẫn vào đó làm bằng uỷ quyền của `a`. Một tháng sau họ nghỉ việc ở `a`: thứ
/// họ làm ở `a-north` trong tháng đó ở lại, như của người chưa từng có tài khoản ở đấy.
#[tokio::test]
async fn work_done_after_the_spare_account_went_stays() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (north, people) = people_with_notes(&app, &["mover", "buyer"]).await;
        let a = tenant(&app, "a").await;
        let (main, root) = (a.database().clone(), a.id().as_uuid());
        let desk = [("notes.read", "subtree"), ("notes.write", "subtree")];
        let desk = role(&main, root, "desk", &desk).await;
        member(&main, root, people[0], desk, north.as_uuid()).await;
        let moved = quiet_split(&app, "a", north, "a-north", "spare").await;
        delete_own(&app, "a-north", "mover").await;
        nights(&app, 2).await;
        assert_eq!(notes_of(&moved, people[0]).await, 0);
        // Role họ giữ ở nút gốc của `a` (`people_with_notes`).
        let select = Query::select()
            .column(Alias::new("id"))
            .from(Alias::new("auth_role"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(root))
            .and_where(Expr::col(Alias::new("name")).eq("writer"))
            .to_owned();
        let writer = main.write().query_one(&select).await.unwrap().unwrap();
        let writer: Uuid = writer.try_get("", "id").unwrap();
        let row = vec![
            ("tenant_id", root.into()),
            ("id", Uuid::now_v7().into()),
            ("child_tenant_id", moved.id().as_uuid().into()),
            ("role_id", writer.into()),
            ("org_id", moved.id().as_uuid().into()),
            ("reason", "Runs the branch".into()),
            ("created_at", Timestamp::now().into()),
        ];
        super::super::one_row::insert(&main, "auth_delegation", row).await;
        app.clock().advance(Duration::from_hours(24 * 30));
        let token =
            crate::e2e::usable::kit::login_in(&app, "a", "mover@example.com", PASSWORD).await;
        let org = moved.id().as_uuid();
        let note = app.post("/api/v1/notes").token(&token).header("autoxide-tenant", "a-north");
        let note = note.json(json!({"title": "New", "body": "text", "org_id": org}));
        let answer = note.send().await.unwrap();
        assert_eq!(answer.status_code(), 201, "{}", answer.text());
        for id in &people {
            delete_account(&app, "a", *id).await;
        }
        nights(&app, 2).await;
        assert_eq!((notes_of(&moved, people[0]).await, notes_of(&moved, people[1]).await), (1, 1));
        assert_eq!(notes_of(&a, people[0]).await, 0);
    })
    .await
    .unwrap();
}

/// Hai tài khoản của một người bị xoá cùng lúc ở hai khách: ít nhất một bên thấy mình là cái cuối cùng, và bên đó dọn dòng ghi muộn. Một tài khoản bị xoá khi lượt gộp còn đang dọn: lúc đó không
/// hỏi được mọi khách xem nó có phải cái cuối cùng, nên dòng ghi muộn ở lại tới khi có người xin.
#[tokio::test]
async fn deleted_at_an_awkward_moment() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (north, people) = people_with_notes(&app, &["both", "during"]).await;
        let a = tenant(&app, "a").await;
        let (main, root) = (a.database().clone(), a.id().as_uuid());
        let desk = role(&main, root, "desk", &[("notes.read", "subtree")]).await;
        member(&main, root, people[0], desk, north.as_uuid()).await;
        let moved = quiet_split(&app, "a", north, "a-north", "spare").await;
        assert!(has_account(&a, people[0]).await && has_account(&moved, people[0]).await);
        app.clock().advance(Duration::from_mins(10));
        tokio::join!(delete_account(&app, "a", people[0]), delete_own(&app, "a-north", "both"));
        settle(&app).await;
        written_late(&a, people[0]).await;
        written_late(&moved, people[0]).await;
        nights(&app, 2).await;
        let left = notes_of(&a, people[0]).await + notes_of(&moved, people[0]).await;
        assert!(left <= 1, "neither deletion was found to be the last");

        quiet(&app, &["a-north", "a"]).await;
        let input = RelocationInput::new(RelocationKind::Merge, "a-north", "Back.")
            .into(Some("a".to_owned()))
            .under_org(Some(root));
        let service = app.api::<TenantRelocations>().unwrap();
        let run = service.start(Actor::system(), &input, None, false).await.unwrap().id;
        while service.step(run, "test").await.unwrap().state != "switched" {}
        delete_account(&app, "a", people[1]).await;
        assert_eq!(service.run(run, "test").await.unwrap().state, "done");
        settle(&app).await;
        let a = tenant(&app, "a").await;
        written_late(&a, people[1]).await;
        nights(&app, 3).await;
        assert_eq!(notes_of(&a, people[1]).await, 1);
        let presence =
            app.api::<dyn autoxide_kernel::unstable::accounts::AccountPresence>().unwrap();
        assert!(presence.forget_on_request(&a, Actor::system(), people[1]).await.unwrap());
        settle(&app).await;
        assert_eq!(notes_of(&a, people[1]).await, 0);
    })
    .await
    .unwrap();
}
