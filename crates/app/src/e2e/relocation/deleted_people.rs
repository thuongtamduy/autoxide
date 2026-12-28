//! Tách / gộp / xoá hẳn khách, và lượt dọn hằng đêm `privacy.forget_gone`: khách mới là bên kiểm soát riêng. Người xoá tài khoản ở khách
//! cũ, hay khách cũ bị xoá hẳn, không làm khách mới mất dữ liệu; chỉ chính người đó đã xoá tài khoản ở nơi tính cho khách đang quét thì dữ
//! liệu mới được dọn. Ghi chú (`notes`) đóng vai dữ liệu của module: chủ ghi chú là người của khách cũ, không có tài khoản ở khách mới.

use super::access::{PASSWORD, account, member, role};
use super::settings::branch;
use super::*;
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::tenancy::{TenantAdmin, TenantChanges};

mod parents;
mod tree;
mod waiting;

/// `count` đêm.
async fn nights(app: &TestApp, count: i64) {
    for _ in 0..count * 4 {
        app.clock().advance(Duration::from_hours(6));
        for _ in 0..200 {
            if app.run_jobs().await.unwrap() == 0 && app.deliver_events().await.unwrap() == 0 {
                break;
            }
        }
    }
}

/// Số ghi chú của `owner` ở `tenant`.
async fn notes_of(tenant: &TenantContext, owner: Uuid) -> i64 {
    let select = Query::select()
        .expr_as(Expr::cust("COUNT(*)"), Alias::new("n"))
        .from(Alias::new("notes_note"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("owner_id")).eq(owner))
        .to_owned();
    let row = tenant.database().write().query_one(&select).await.unwrap().unwrap();
    row.try_get("", "n").unwrap()
}

/// `owner` ghi một ghi chú ở nút `org` của khách `slug`, bằng phiên của chính họ.
async fn write(app: &TestApp, slug: &str, name: &str, org: Uuid) {
    let email = format!("{name}@example.com");
    let token = crate::e2e::usable::kit::login_in(app, slug, &email, PASSWORD).await;
    let answer = app
        .post("/api/v1/notes")
        .token(&token)
        .header("autoxide-tenant", slug)
        .json(json!({"title": format!("Order {org}"), "body": "text", "org_id": org}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), 201, "{}", answer.text());
}

/// Nhân sự của `slug` xoá tài khoản `id`.
async fn delete_account(app: &TestApp, slug: &str, id: Uuid) {
    let token = if slug == "b" { "owner-b" } else { "owner" };
    let request = app.delete(&format!("/api/v1/auth/users/{id}")).token(token);
    let answer = request.header("autoxide-tenant", slug).send().await.unwrap();
    assert_eq!(answer.status_code(), 204, "{}", answer.text());
}

/// Xoá hẳn khách `slug`.
async fn erase_tenant(app: &TestApp, slug: &str) {
    let admin = app.api::<TenantAdmin>().unwrap();
    let id = tenant(app, slug).await.id().as_uuid();
    let mut change = TenantChanges::default();
    change.status = Some("suspended".to_owned());
    admin.update(Actor::system(), id, change, None).await.unwrap();
    admin.erase(Actor::system(), slug, "The company closed.").await.unwrap();
}

/// Khách `a` có người ghi ghi chú ở nút North và ở nút gốc bằng role ở nút gốc: tách North thì ghi chú đi, tài khoản ở lại.
async fn people_with_notes(app: &TestApp, names: &[&str]) -> (OrgId, Vec<Uuid>) {
    let north = branch(app).await;
    let a = tenant(app, "a").await;
    let (main, root) = (a.database().clone(), a.id().as_uuid());
    let writer = [("notes.read", "subtree"), ("notes.write", "subtree")];
    let writer = role(&main, root, "writer", &writer).await;
    let mut people = Vec::new();
    for name in names {
        let id = account(app, "a", name).await;
        member(&main, root, id, writer, root).await;
        write(app, "a", name, north.as_uuid()).await;
        write(app, "a", name, root).await;
        people.push(id);
    }
    (north, people)
}

/// Người xoá tài khoản ở khách cũ sau khi tách: khách cũ dọn, khách mới (mặc định là khách con của khách cũ) giữ.
#[tokio::test]
async fn a_deletion_at_the_old_tenant_does_not_reach_the_new_one() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (north, people) = people_with_notes(&app, &["buyer", "staying"]).await;
        let moved = quiet_split(&app, "a", north, "a-north", "spare").await;
        let a = tenant(&app, "a").await;
        for id in &people {
            assert_eq!((notes_of(&a, *id).await, notes_of(&moved, *id).await), (1, 1));
        }
        delete_account(&app, "a", people[0]).await;
        nights(&app, 3).await;
        assert_eq!(notes_of(&a, people[0]).await, 0, "the tenant that was asked");
        assert_eq!(notes_of(&moved, people[0]).await, 1, "the tenant nobody asked");
        assert_eq!((notes_of(&a, people[1]).await, notes_of(&moved, people[1]).await), (1, 1));
    })
    .await
    .unwrap();
}

/// Khách cũ bị xoá hẳn: không ai ở đó đã xin xoá gì ở khách mới.
#[tokio::test]
async fn erasing_the_old_tenant_leaves_the_people_of_the_new_one() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (north, people) = people_with_notes(&app, &["buyer", "other"]).await;
        let moved = quiet_split(&app, "a", north, "a-north", "spare").await;
        nights(&app, 1).await;
        erase_tenant(&app, "a").await;
        nights(&app, 3).await;
        for id in people {
            assert_eq!(notes_of(&moved, id).await, 1);
        }
    })
    .await
    .unwrap();
}

/// Dấu "đã xoá tài khoản" của khách `tenant`: ai, và có còn tính cho dữ liệu của chính khách đó không.
async fn proofs(tenant: &TenantContext) -> Vec<(Uuid, bool)> {
    let select = Query::select()
        .columns(["user_id", "applies_here"].map(Alias::new))
        .from(Alias::new("auth_deleted_account"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .order_by(Alias::new("user_id"), sea_orm::sea_query::Order::Asc)
        .to_owned();
    let rows = tenant.database().write().query_all(&select).await.unwrap();
    rows.iter()
        .map(|row| (row.try_get("", "user_id").unwrap(), row.try_get("", "applies_here").unwrap()))
        .collect()
}

/// Dữ liệu một module ghi muộn cho `owner` ở khách `tenant`, sau khi event xoá đã qua.
async fn written_late(tenant: &TenantContext, owner: Uuid) {
    written_at(tenant, owner, tenant.id().as_uuid()).await;
}

/// Như [`written_late`], ở nút `org`.
async fn written_at(tenant: &TenantContext, owner: Uuid, org: Uuid) {
    let (id, now) = (Uuid::now_v7(), Timestamp::now());
    let row = vec![
        ("tenant_id", tenant.id().as_uuid().into()),
        ("id", id.into()),
        ("owner_id", owner.into()),
        ("org_id", org.into()),
        ("title", format!("Late {id}").into()),
        ("title_folded", format!("late {id}").into()),
        ("body", "text".into()),
        ("created_at", now.into()),
        ("updated_at", now.into()),
    ];
    super::one_row::insert(tenant.database(), "notes_note", row).await;
}

/// Xoá tài khoản TRƯỚC lúc tách: khách mới giữ một phần của đúng dữ liệu người đó đã xin xoá, nên thứ sót lại ở đó vẫn được dọn, kể cả khi
/// khách cũ đã bị xoá hẳn.
#[tokio::test]
async fn a_deletion_before_the_split_counts_in_the_new_tenant_too() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (north, people) = people_with_notes(&app, &["left", "staying"]).await;
        delete_account(&app, "a", people[0]).await;
        settle(&app).await;
        let moved = quiet_split(&app, "a", north, "a-north", "spare").await;
        assert_eq!(proofs(&moved).await, [(people[0], true)]);
        assert_eq!(notes_of(&moved, people[0]).await, 0);
        written_late(&moved, people[0]).await;
        erase_tenant(&app, "a").await;
        nights(&app, 2).await;
        assert_eq!(notes_of(&moved, people[0]).await, 0);
        assert_eq!(notes_of(&moved, people[1]).await, 1);
    })
    .await
    .unwrap();
}

/// Tách rồi gộp lại, chiều nào cũng vậy: người xoá tài khoản ở một bên lúc hai bên đứng riêng thì dữ liệu của họ ở bên kia không mất vì lượt
/// gộp. Sau khi gộp mà ai xoá tài khoản thì lần xoá đó lại tính cho mọi thứ khách đang giữ.
#[tokio::test]
async fn a_merge_does_not_apply_an_old_deletion_to_what_arrives() {
    for into_old in [true, false] {
        TestDatabase::run(async |test| {
            let app = app(test).await;
            let (north, people) = people_with_notes(&app, &["buyer", "later"]).await;
            let input = RelocationInput::new(RelocationKind::Split, "a", "Stands alone.")
                .org_id(Some(north.as_uuid()))
                .slug(Some("a-north".to_owned()))
                .name(Some("North".to_owned()))
                .placement(Some("spare".to_owned()))
                .keep_parent(false);
            quiet(&app, &["a"]).await;
            let service = app.api::<TenantRelocations>().unwrap();
            let run = service.start(Actor::system(), &input, None, false).await.unwrap();
            assert_eq!(service.run(run.id, "test").await.unwrap().state, "done");
            delete_account(&app, "a", people[0]).await;
            nights(&app, 1).await;
            let a = tenant(&app, "a").await;
            assert_eq!(proofs(&a).await, [(people[0], true)]);

            let (from, into) = if into_old { ("a-north", "a") } else { ("a", "a-north") };
            let under = OrgId::from_uuid(tenant(&app, into).await.id().as_uuid());
            let merged = quiet_merge(&app, from, into, under).await;
            assert_eq!(proofs(&merged).await, [(people[0], false)], "into {into}");
            nights(&app, 2).await;
            assert_eq!(notes_of(&merged, people[0]).await, 1, "into {into}: the branch's own note");
            assert_eq!(notes_of(&merged, people[1]).await, 2);
            if into_old {
                delete_account(&app, "a", people[1]).await;
                nights(&app, 1).await;
                assert_eq!(notes_of(&merged, people[1]).await, 0);
                written_late(&merged, people[1]).await;
                nights(&app, 1).await;
                assert_eq!(notes_of(&merged, people[1]).await, 0, "a deletion after the merge");
            }
        })
        .await
        .unwrap();
    }
}

/// Xoá tài khoản, tách, rồi gộp lại: hai bên cùng có dấu của một người, và lượt gộp không vướng vì thế. Dấu tính ở cả hai bên tới lúc gộp, nên thứ
/// ghi muộn ở nhánh được dọn trước khi sang.
#[tokio::test]
async fn both_sides_with_the_same_proof_merge() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (north, people) = people_with_notes(&app, &["left", "staying"]).await;
        delete_account(&app, "a", people[0]).await;
        settle(&app).await;
        let moved = quiet_split(&app, "a", north, "a-north", "spare").await;
        let a = tenant(&app, "a").await;
        for side in [&a, &moved] {
            assert_eq!(proofs(side).await, [(people[0], true)]);
        }
        written_late(&moved, people[0]).await;
        let under = OrgId::from_uuid(a.id().as_uuid());
        let merged = quiet_merge(&app, "a-north", "a", under).await;
        assert_eq!(proofs(&merged).await, [(people[0], false)]);
        nights(&app, 2).await;
        assert_eq!(notes_of(&merged, people[0]).await, 0);
        assert_eq!(notes_of(&merged, people[1]).await, 2);
    })
    .await
    .unwrap();
}

/// Khách cũ tách ra khách mới, rồi gộp vào khách thứ ba, nơi tài khoản sang theo. Người đó xoá tài khoản ở khách thứ ba: khách mới, nay là
/// khách con của khách thứ ba, không được hỏi nên giữ phần của mình.
#[tokio::test]
async fn a_deletion_at_the_tenant_that_took_the_old_one_in_stays_there() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-relocate-{}", Uuid::now_v7()));
        let owner = Principal::with_all_permissions(Uuid::from_u128(3));
        let builder = builder_at(test, &dir, &["spare", "west"]).tenant("b");
        let builder = builder.principal_in("b", "owner-b", owner);
        let app = with_modules(builder).build().await.unwrap();
        app.skip_relocation_wait().unwrap();
        app.skip_move_wait().await.unwrap();
        // Gộp chỉ chạy giữa hai database, và database đích không được có bản sao role mà lượt tách để lại.
        let moves = app.api::<autoxide_kernel::unstable::tenancy::TenantMoves>().unwrap();
        quiet(&app, &["b"]).await;
        let started = moves.start(Actor::system(), "b", "west", false, false).await.unwrap();
        assert_eq!(moves.run(started.id, "test").await.unwrap().state, "done");
        let (north, people) = people_with_notes(&app, &["buyer"]).await;
        let moved = quiet_split(&app, "a", north, "a-north", "spare").await;
        let b = tenant(&app, "b").await;
        let rename = Query::update()
            .table(Alias::new("auth_role"))
            .value(Alias::new("name"), Expr::cust("name || ' of b'"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(b.id().as_uuid()))
            .to_owned();
        b.database().write().execute(&rename).await.unwrap();
        let under = OrgId::from_uuid(b.id().as_uuid());
        let b = quiet_merge(&app, "a", "b", under).await;
        assert_eq!((notes_of(&b, people[0]).await, notes_of(&moved, people[0]).await), (1, 1));
        delete_account(&app, "b", people[0]).await;
        nights(&app, 2).await;
        assert_eq!((notes_of(&b, people[0]).await, notes_of(&moved, people[0]).await), (0, 1));
    })
    .await
    .unwrap();
}

/// Khách cũ và khách mới dời sang database khác sau khi tách: dấu đi theo khách, và vẫn chỉ tính cho khách đó.
#[tokio::test]
async fn the_proof_of_a_deletion_moves_with_its_tenant() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-relocate-{}", Uuid::now_v7()));
        let app = app_placed(test, &dir, &["spare", "west"]).await;
        app.skip_move_wait().await.unwrap();
        let (north, people) = people_with_notes(&app, &["buyer"]).await;
        quiet_split(&app, "a", north, "a-north", "spare").await;
        delete_account(&app, "a", people[0]).await;
        settle(&app).await;
        let moves = app.api::<autoxide_kernel::unstable::tenancy::TenantMoves>().unwrap();
        for (slug, to) in [("a", "west"), ("a-north", "main")] {
            quiet(&app, &[slug]).await;
            let started = moves.start(Actor::system(), slug, to, false, false).await.unwrap();
            assert_eq!(moves.run(started.id, "test").await.unwrap().state, "done", "{slug}");
        }
        let (a, moved) = (tenant(&app, "a").await, tenant(&app, "a-north").await);
        assert_eq!((proofs(&a).await, proofs(&moved).await), (vec![(people[0], true)], vec![]));
        written_late(&a, people[0]).await;
        nights(&app, 2).await;
        assert_eq!((notes_of(&a, people[0]).await, notes_of(&moved, people[0]).await), (0, 1));
    })
    .await
    .unwrap();
}

/// Người của khách cũ, không có tài khoản ở khách mới, xin chính khách mới xoá: nhân sự ở đó ghi được yêu cầu, xoá, và yêu cầu tự đóng kèm
/// bằng chứng. Khách cũ, và tài khoản họ còn giữ ở đó, không đổi gì.
#[tokio::test]
async fn staff_of_the_new_tenant_erase_a_person_who_asks_it() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (north, people) = people_with_notes(&app, &["buyer"]).await;
        let buyer = people[0];
        let moved = quiet_split(&app, "a", north, "a-north", "spare").await;
        account(&app, "a-north", "chief").await;
        // `admin` dựng sẵn chỉ có hiệu lực khi đã bật MFA; bài này không xét MFA.
        let open = Query::update()
            .table(Alias::new("auth_role"))
            .value(Alias::new("requires_mfa"), false)
            .to_owned();
        moved.database().write().execute(&open).await.unwrap();
        let email = "chief@example.com";
        let chief = crate::e2e::usable::kit::login_in(&app, "a-north", email, PASSWORD).await;
        let call = async |path: &str, body: Value| {
            let request = app.post(&format!("/api/v1/privacy{path}")).token(&chief).json(body);
            let answer = request.header("autoxide-tenant", "a-north").send().await.unwrap();
            let body = if answer.text().is_empty() { Value::Null } else { answer.json() };
            (answer.status_code().as_u16(), body)
        };
        let (status, body) = call("/subjects/resolve", json!({"kind": "user", "value": buyer})).await;
        assert_eq!(status, 200, "{body}");
        let asked = json!({"user_id": buyer, "kind": "delete", "channel": "paper", "details": "By letter."});
        let (status, asked) = call("/requests", asked).await;
        assert_eq!(status, 201, "{asked}");
        let (status, body) = call(&format!("/subjects/{buyer}/erase"), json!({})).await;
        assert_eq!(status, 204, "{body}");
        settle(&app).await;
        let id = asked["data"]["id"].as_str().unwrap();
        let request = app.get(&format!("/api/v1/privacy/requests/{id}")).token(&chief);
        let closed = request.header("autoxide-tenant", "a-north").send().await.unwrap().json();
        assert_eq!(closed["data"]["status"], "completed", "{closed}");

        let a = tenant(&app, "a").await;
        assert_eq!((notes_of(&a, buyer).await, notes_of(&moved, buyer).await), (1, 0));
        nights(&app, 2).await;
        assert_eq!(notes_of(&a, buyer).await, 1);
        let email = "buyer@example.com";
        crate::e2e::usable::kit::login_in(&app, "a", email, PASSWORD).await;
    })
    .await
    .unwrap();
}
