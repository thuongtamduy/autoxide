// Quyết định quyền cần cây tổ chức và bảng chia sẻ: `reaches`, `check` (theo độ sâu, chủ bản ghi, rào của key, đơn vị
// không có trong cây), `bounded_by` với `subtree`, `check_on` / `require_on` theo chia sẻ. Chạy trên SQLite và Postgres
// (`TEST_DATABASE_URL`).
//
// Cây của khách mặc định: gốc R; A dưới R; A1 dưới A; B dưới R.

use super::super::decision::Purpose;
use super::super::*;
use crate::config::{Config, ConfigReader, ConfigSource};
use crate::database::Database;
use crate::migration::{Migrator, ModuleMigrations};
use crate::tenancy::{OrgTree, TenantContext};
use crate::time::{Duration, Timestamp};
use autoxide_testkit::TestDatabase;

pub(super) const READ: Permission = ScopedPermission::new("notes.read", "Read notes.").permission();
pub(super) const WRITE: Permission =
    ScopedPermission::new("notes.write", "Write notes.").permission();
pub(super) const NOTE_SHARES: ShareKind = ShareKind::new(
    "notes.note",
    WRITE,
    &[ShareRelation::new("viewer", &[READ]), ShareRelation::new("editor", &[READ, WRITE])],
);
pub(super) const EXPORT_SHARES: ShareKind = ShareKind::new("notes.export", WRITE, &[]);

pub(super) struct Tree {
    pub(super) tenant: TenantContext,
    pub(super) a: OrgId,
    pub(super) a1: OrgId,
    pub(super) b: OrgId,
}

pub(super) fn org() -> OrgId {
    OrgId::from_uuid(Uuid::now_v7())
}

pub(super) fn user() -> Uuid {
    Uuid::from_u128(1)
}

// Khách mặc định trên database đã có bảng của kernel, chưa dựng cây tổ chức.
pub(super) async fn treeless(test: &TestDatabase) -> TenantContext {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    let (config, _) = reader.finish(config).unwrap();
    let database = Database::connect(&config.database).await.unwrap();
    Migrator::new(vec![ModuleMigrations::new("kernel", crate::ops::builtin::migrations())])
        .unwrap()
        .up(&database)
        .await
        .unwrap();
    TenantContext::default_on(database)
}

pub(super) async fn tree(test: &TestDatabase) -> Tree {
    let tenant = treeless(test).await;
    let (a, a1, b) = (org(), org(), org());
    let write = tenant.db().begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, a1, a, 8).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, b, root, 8).await.unwrap();
    write.commit().await.unwrap();
    Tree { tenant, a, a1, b }
}

pub(super) fn holding(grants: &[(Permission, OrgId, Scope)]) -> Principal {
    Principal::with_grants(
        user(),
        grants.iter().map(|(permission, org, scope)| {
            (permission.name().to_owned(), Grant::new(*org, *scope))
        }),
    )
}

async fn decide(tree: &Tree, principal: &Principal, org: OrgId, owner: Option<Uuid>) -> Decision {
    let read = tree.tenant.db().read();
    let target = match owner {
        Some(_) => OrgTarget::owned(org, owner),
        None => OrgTarget::unowned(org),
    };
    principal.check(&read, &READ, target).await.unwrap()
}

#[tokio::test]
async fn nguoi_goi_lam_viec_o_nut_nao() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let read = tree.tenant.db().read();
        let reaches =
            async |principal: &Principal, org: OrgId| principal.reaches(&read, org).await.unwrap();
        let unit = holding(&[(READ, tree.a, Scope::Unit)]);
        assert!(reaches(&unit, tree.a).await);
        assert!(!reaches(&unit, tree.a1).await);
        assert!(!reaches(&unit, tree.b).await);
        let own = holding(&[(READ, tree.a, Scope::Own)]);
        assert!(reaches(&own, tree.a).await);
        assert!(!reaches(&own, tree.b).await);
        let branch = holding(&[(READ, tree.a, Scope::Subtree)]);
        assert!(reaches(&branch, tree.a1).await);
        assert!(!reaches(&branch, tree.b).await);
        assert!(reaches(&holding(&[(READ, tree.b, Scope::Tenant)]), tree.a1).await);
        assert!(reaches(&Principal::with_all_permissions(user()), tree.a1).await);
        assert!(!reaches(&holding(&[]), tree.a).await);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quyet_dinh_theo_do_sau_va_chu_ban_ghi() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let other = Uuid::from_u128(2);
        let unit = holding(&[(READ, tree.a, Scope::Unit)]);
        assert_eq!(decide(&tree, &unit, tree.a, None).await, Decision::Allow);
        assert_eq!(decide(&tree, &unit, tree.a1, None).await, Decision::OutOfScope);
        assert_eq!(decide(&tree, &unit, tree.b, None).await, Decision::OutOfScope);
        // Không có `own`: bản ghi của chính mình ở nút khác vẫn ngoài phạm vi.
        assert_eq!(decide(&tree, &unit, tree.b, Some(user())).await, Decision::OutOfScope);

        let branch = holding(&[(READ, tree.a, Scope::Subtree)]);
        assert_eq!(decide(&tree, &branch, tree.a1, None).await, Decision::Allow);
        assert_eq!(decide(&tree, &branch, tree.a, None).await, Decision::Allow);
        assert_eq!(decide(&tree, &branch, tree.b, None).await, Decision::OutOfScope);

        let own = holding(&[(READ, tree.a, Scope::Own)]);
        assert_eq!(decide(&tree, &own, tree.b, Some(user())).await, Decision::Allow);
        assert_eq!(decide(&tree, &own, tree.a, Some(other)).await, Decision::OutOfScope);
        assert_eq!(
            decide(&tree, &own, tree.a, None).await,
            Decision::Allow,
            "không có chủ: như `unit`"
        );
        assert_eq!(decide(&tree, &own, tree.b, None).await, Decision::OutOfScope);
        // Bản ghi của mình ở đơn vị không có trong cây: không qua.
        assert_eq!(decide(&tree, &own, org(), Some(user())).await, Decision::OutOfScope);

        let whole = holding(&[(READ, tree.b, Scope::Tenant)]);
        assert_eq!(decide(&tree, &whole, tree.a1, None).await, Decision::Allow);
        assert_eq!(decide(&tree, &whole, org(), None).await, Decision::OutOfScope, "đơn vị bịa");
        // Rào của key gắn nút: chỉ trong nhánh A.
        let fenced = whole.clone().with_fence(tree.a);
        assert_eq!(decide(&tree, &fenced, tree.a1, None).await, Decision::Allow);
        assert_eq!(decide(&tree, &fenced, tree.b, None).await, Decision::OutOfScope);
        let fenced_unit = unit.with_fence(tree.b);
        assert_eq!(decide(&tree, &fenced_unit, tree.a, None).await, Decision::OutOfScope);
        // Grant ở đúng đơn vị đích là bằng chứng đơn vị tồn tại (không tra lại cây).
        let ghost = org();
        let at_ghost = holding(&[(READ, ghost, Scope::Unit)]);
        assert_eq!(decide(&tree, &at_ghost, ghost, None).await, Decision::Allow);
        let own_ghost = holding(&[(READ, ghost, Scope::Own)]);
        assert_eq!(decide(&tree, &own_ghost, ghost, None).await, Decision::Allow);

        // `require_at` / `require_write_at` đổi kết quả thành lỗi.
        let read = tree.tenant.db().read();
        let unit = holding(&[(READ, tree.a, Scope::Unit)]);
        let target = |org| OrgTarget::unowned(org);
        assert!(unit.require_at(&read, &READ, target(tree.a)).await.is_ok());
        let error = unit.require_at(&read, &READ, target(tree.b)).await.unwrap_err();
        assert_eq!(error.code(), "org_out_of_scope");
        let write = tree.tenant.db().begin_write().await.unwrap();
        assert!(unit.require_write_at(&write, &READ, target(tree.a)).await.is_ok());
        let error = unit.require_write_at(&write, &READ, target(tree.b)).await.unwrap_err();
        assert_eq!(error.code(), "org_out_of_scope");
    })
    .await
    .unwrap();
}

// Độ sâu `own` khi GHI (`require_write_at`, `require_write_on`): bản ghi của mình chỉ trong nhánh của nút grant — tạo
// hay dời tới đơn vị ngoài nhánh là `org_out_of_scope`. Khi ĐỌC (`check`, `require_at`) vẫn thấy bản ghi của mình ở
// mọi đơn vị, như danh sách.
#[tokio::test]
async fn own_ghi_chi_trong_nhanh_doc_moi_noi() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let own = holding(&[(WRITE, tree.a, Scope::Own)]);
        let other = Uuid::from_u128(2);
        let out = || Err::<(), _>("org_out_of_scope".to_owned());
        let write = tree.tenant.db().begin_write().await.unwrap();
        let writes = async |principal: &Principal, target: OrgTarget| {
            principal
                .require_write_at(&write, &WRITE, target)
                .await
                .map_err(|error| error.code().to_owned())
        };
        // Trong nhánh A: nút của grant và nút con.
        assert_eq!(writes(&own, OrgTarget::owned(tree.a, Some(user()))).await, Ok(()));
        assert_eq!(writes(&own, OrgTarget::owned(tree.a1, Some(user()))).await, Ok(()));
        // Nhánh anh em B, nút gốc, đơn vị bịa: ngoài nhánh.
        let root = root_of(DEFAULT_TENANT);
        for org in [tree.b, root, org()] {
            assert_eq!(writes(&own, OrgTarget::owned(org, Some(user()))).await, out(), "{org:?}");
        }
        // Của người khác, hay không chủ: không qua dù trong nhánh.
        assert_eq!(writes(&own, OrgTarget::owned(tree.a1, Some(other))).await, out());
        assert_eq!(writes(&own, OrgTarget::owned(tree.a, None)).await, out());
        // Loại không có chủ: `own` như `unit` ở A, cả khi ghi.
        assert_eq!(writes(&own, OrgTarget::unowned(tree.a)).await, Ok(()));
        assert_eq!(writes(&own, OrgTarget::unowned(tree.a1)).await, out());
        // Bản ghi của mình nhưng ngoài nhánh của grant `own`: không ghi được.
        assert_eq!(writes(&own, OrgTarget::owned(tree.b, Some(user()))).await, out());
        // Nhiều grant `own`: hợp các nhánh.
        let two = holding(&[(WRITE, tree.a1, Scope::Own), (WRITE, tree.b, Scope::Own)]);
        assert_eq!(writes(&two, OrgTarget::owned(tree.b, Some(user()))).await, Ok(()));
        assert_eq!(writes(&two, OrgTarget::owned(tree.a1, Some(user()))).await, Ok(()));
        assert_eq!(
            writes(&two, OrgTarget::owned(tree.a, Some(user()))).await,
            out(),
            "nút cha của grant không nằm trong nhánh"
        );
        // Cộng với grant khác: `subtree` ở B mở B cho mọi bản ghi; rào của key vẫn áp.
        let mixed = holding(&[(WRITE, tree.a, Scope::Own), (WRITE, tree.b, Scope::Subtree)]);
        assert_eq!(writes(&mixed, OrgTarget::owned(tree.b, Some(other))).await, Ok(()));
        assert_eq!(writes(&mixed, OrgTarget::owned(tree.a1, Some(user()))).await, Ok(()));
        let fenced = own.clone().with_fence(tree.a1);
        assert_eq!(writes(&fenced, OrgTarget::owned(tree.a1, Some(user()))).await, Ok(()));
        assert_eq!(writes(&fenced, OrgTarget::owned(tree.a, Some(user()))).await, out());
        // Toàn khách: không đổi.
        let whole = holding(&[(WRITE, tree.a, Scope::Tenant)]);
        assert_eq!(writes(&whole, OrgTarget::owned(tree.b, Some(other))).await, Ok(()));
        write.rollback().await.unwrap();

        // Đọc: bản ghi của mình ở B vẫn thấy (cả `require_at`), như danh sách lọc bằng `scope`.
        let read = tree.tenant.db().read();
        let mine_at_b = OrgTarget::owned(tree.b, Some(user()));
        assert_eq!(own.check(&read, &WRITE, mine_at_b).await.unwrap(), Decision::Allow);
        own.require_at(&read, &WRITE, mine_at_b).await.unwrap();
        // Kiểm sớm không khoá (trước upload…): cùng nghĩa ghi.
        own.require_write_at_unlocked(&read, &WRITE, OrgTarget::owned(tree.a1, Some(user())))
            .await
            .unwrap();
        let error = own.require_write_at_unlocked(&read, &WRITE, mine_at_b).await.unwrap_err();
        assert_eq!(error.code(), "org_out_of_scope");
    })
    .await
    .unwrap();
}

// `require_write_on` (bản ghi chia sẻ được) dùng cùng nghĩa ghi; chia sẻ `editor` vẫn mở bản ghi ngoài nhánh.
#[tokio::test]
async fn own_ghi_ban_ghi_chia_se_duoc() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let (note, shared) = (Uuid::now_v7(), Uuid::now_v7());
        share(&tree, &NOTE_SHARES, shared, ShareSubject::User(user()), "editor", None).await;
        let own = holding(&[(READ, tree.a, Scope::Own), (WRITE, tree.a, Scope::Own)]);
        let mine_at_b = OrgTarget::owned(tree.b, Some(user()));
        let read = tree.tenant.db().read();
        // Đọc được, sửa thì không: 403 chứ không 404.
        own.require_on(&read, &READ, &NOTE_SHARES, note, mine_at_b).await.unwrap();
        own.require_on(&read, &WRITE, &NOTE_SHARES, note, mine_at_b).await.unwrap();
        let write = tree.tenant.db().begin_write().await.unwrap();
        let error =
            own.require_write_on(&write, &WRITE, &NOTE_SHARES, note, mine_at_b).await.unwrap_err();
        assert_eq!(error.code(), "org_out_of_scope");
        own.require_write_on(
            &write,
            &WRITE,
            &NOTE_SHARES,
            note,
            OrgTarget::owned(tree.a1, Some(user())),
        )
        .await
        .unwrap();
        // Chia sẻ `editor` cho người gọi: sửa được ở B.
        own.require_write_on(&write, &WRITE, &NOTE_SHARES, shared, mine_at_b).await.unwrap();
        write.rollback().await.unwrap();
    })
    .await
    .unwrap();
}

// Key gắn một nhánh, giới hạn theo người cũng gắn một nhánh: rào hẹp hơn của hai bên; hai nhánh rời nhau thì không còn gì.
#[tokio::test]
async fn gioi_han_giu_rao_hep_hon() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let catalog = PermissionCatalog::new(vec![("notes", vec![READ, WRITE])]).unwrap();
        let wide = holding(&[(READ, tree.a, Scope::Subtree), (READ, tree.b, Scope::Subtree)]);
        let fenced = |fence: Option<OrgId>| match fence {
            Some(unit) => wide.clone().via_api_key(user()).with_fence(unit),
            None => wide.clone(),
        };
        let (a, a1, b) = (Some(tree.a), Some(tree.a1), Some(tree.b));
        for (own, limit, kept) in [
            (None, a, a),
            (a, None, a),
            (a, a, a),
            (a, a1, a1),
            (a1, a, a1),
            (a, b, None),
            (a1, b, None),
        ] {
            let both = fenced(own).bounded_by(&tree.tenant, &fenced(limit), &catalog).await;
            let both = both.unwrap();
            assert_eq!(both.allows(READ.name()), kept.is_some(), "{own:?} {limit:?}");
            if kept.is_some() {
                assert_eq!(both.fence(), kept, "{own:?} {limit:?}");
            }
        }
    })
    .await
    .unwrap();
}

// Đọc cả trang một lần trả lời y hệt hỏi từng bản ghi, với mọi độ sâu, rào và loại bản ghi (có chủ, chủ trống, không có chủ).
#[tokio::test]
async fn ca_trang_tra_loi_nhu_tung_ban_ghi() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let db = crate::db::Raw::of(tree.tenant.database().read());
        let units = [tree.a, tree.a1, tree.b, org()];
        let targets: Vec<OrgTarget> = units
            .into_iter()
            .flat_map(|unit| {
                [
                    OrgTarget::unowned(unit),
                    OrgTarget::owned(unit, None),
                    OrgTarget::owned(unit, Some(user())),
                    OrgTarget::owned(unit, Some(Uuid::from_u128(2))),
                ]
            })
            .collect();
        for scope in [Scope::Own, Scope::Unit, Scope::Subtree, Scope::Tenant] {
            for fence in [None, Some(tree.a), Some(tree.a1), Some(tree.b)] {
                let mut caller = holding(&[(READ, tree.a, scope)]);
                if let Some(unit) = fence {
                    caller = caller.via_api_key(user()).with_fence(unit);
                }
                // `Reach` nhớ đơn vị đã tra: mỗi cách hỏi một bản riêng.
                let page = caller.reach(&READ).unwrap();
                let page = page.covers_read_many(&db, &targets).await.unwrap();
                for (target, listed) in targets.iter().zip(page) {
                    let one = caller.reach(&READ).unwrap();
                    let one = one.covers(&db, *target, Purpose::Read).await.unwrap();
                    assert_eq!(listed, one, "{scope:?} {fence:?} {target:?}");
                }
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gioi_han_theo_ban_chup_voi_nhanh() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let catalog = PermissionCatalog::new(vec![("notes", vec![READ, WRITE])]).unwrap();
        let branch = holding(&[(READ, tree.a, Scope::Subtree)]);
        let inside = holding(&[(READ, tree.a1, Scope::Unit)]);
        let outside = holding(&[(READ, tree.b, Scope::Unit)]);
        let kept = branch.clone().bounded_by(&tree.tenant, &inside, &catalog).await.unwrap();
        assert_eq!(kept.grant_map().unwrap()[READ.name()], vec![Grant::new(tree.a1, Scope::Unit)]);
        let kept = inside.clone().bounded_by(&tree.tenant, &branch, &catalog).await.unwrap();
        assert_eq!(kept.grant_map().unwrap()[READ.name()], vec![Grant::new(tree.a1, Scope::Unit)]);
        let dropped = branch.clone().bounded_by(&tree.tenant, &outside, &catalog).await.unwrap();
        assert!(!dropped.allows(READ.name()));
        let dropped = outside.bounded_by(&tree.tenant, &branch, &catalog).await.unwrap();
        assert!(!dropped.allows(READ.name()));
        // Cùng một người, nay có cả nhánh gốc: "bản ghi của mình" lúc chụp vẫn giữ, theo cả hai chiều; của người khác thì không.
        let root = holding(&[(READ, root_of(DEFAULT_TENANT), Scope::Subtree)]);
        let own = holding(&[(READ, tree.a, Scope::Own)]);
        let mine = vec![Grant::new(tree.a, Scope::Own)];
        let kept = root.clone().bounded_by(&tree.tenant, &own, &catalog).await.unwrap();
        assert_eq!(kept.grant_map().unwrap()[READ.name()], mine);
        let kept = own.clone().bounded_by(&tree.tenant, &root, &catalog).await.unwrap();
        assert_eq!(kept.grant_map().unwrap()[READ.name()], mine);
        let theirs = Principal::with_grants(
            Uuid::from_u128(2),
            [(READ.name().to_owned(), Grant::new(tree.a, Scope::Own))],
        );
        let kept = root.bounded_by(&tree.tenant, &theirs, &catalog).await.unwrap();
        assert!(!kept.allows(READ.name()));
        // Nhánh lồng nhau: giữ nhánh hẹp hơn.
        let deeper = holding(&[(READ, tree.a1, Scope::Subtree)]);
        let kept = branch.bounded_by(&tree.tenant, &deeper, &catalog).await.unwrap();
        assert_eq!(
            kept.grant_map().unwrap()[READ.name()],
            vec![Grant::new(tree.a1, Scope::Subtree)]
        );
    })
    .await
    .unwrap();
}

pub(super) async fn share(
    tree: &Tree,
    kind: &ShareKind,
    object: Uuid,
    subject: ShareSubject,
    relation: &str,
    expires_at: Option<Timestamp>,
) {
    let write = tree.tenant.db().begin_write().await.unwrap();
    write
        .insert(share::ShareRow {
            id: Uuid::now_v7(),
            tenant_id: crate::db::TenantKey::new(DEFAULT_TENANT),
            object_kind: kind.name().to_owned(),
            object_id: object,
            subject_kind: subject.kind().to_owned(),
            subject_id: subject.id(),
            relation: relation.to_owned(),
            expires_at,
            granted_by: Uuid::from_u128(99),
            created_at: Timestamp::now(),
            temporary_until: None,
            ended_at: None,
        })
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

#[tokio::test]
async fn chia_se_mo_ban_ghi_ngoai_pham_vi() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let read = tree.tenant.db().read();
        let (note, other_note, expired_note, role) =
            (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::from_u128(11));
        // Ghi chú ở nhánh B; người gọi chỉ có quyền ở A.
        let target = OrgTarget::unowned(tree.b);
        share(&tree, &NOTE_SHARES, note, ShareSubject::User(user()), "viewer", None).await;
        share(&tree, &NOTE_SHARES, other_note, ShareSubject::Role(role), "editor", None).await;
        let past = Timestamp::now() - Duration::from_hours(1);
        share(&tree, &NOTE_SHARES, expired_note, ShareSubject::User(user()), "editor", Some(past))
            .await;
        let member = holding(&[(READ, tree.a, Scope::Unit), (WRITE, tree.a, Scope::Unit)]);
        let check =
            async |principal: &Principal, permission: &Permission, kind: &ShareKind, id: Uuid| {
                principal.check_on(&read, permission, kind, id, target).await.unwrap()
            };
        assert_eq!(check(&member, &READ, &NOTE_SHARES, note).await, Decision::Allow);
        // `viewer` không cho ghi; chia sẻ hết hạn không còn; bản ghi khác không được chia sẻ.
        assert_eq!(check(&member, &WRITE, &NOTE_SHARES, note).await, Decision::OutOfScope);
        assert_eq!(check(&member, &READ, &NOTE_SHARES, expired_note).await, Decision::OutOfScope);
        assert_eq!(check(&member, &READ, &NOTE_SHARES, Uuid::now_v7()).await, Decision::OutOfScope);
        // Loại khác cùng ID, hay loại không khai quan hệ nào: không mở.
        assert_eq!(check(&member, &READ, &EXPORT_SHARES, note).await, Decision::OutOfScope);
        // Chia cho role: chỉ người giữ role.
        assert_eq!(check(&member, &WRITE, &NOTE_SHARES, other_note).await, Decision::OutOfScope);
        let in_role = member.clone().with_roles([role]);
        assert_eq!(check(&in_role, &WRITE, &NOTE_SHARES, other_note).await, Decision::Allow);
        // Không có permission ở đâu: chia sẻ không cấp thêm permission.
        let nobody = holding(&[]);
        assert_eq!(check(&nobody, &READ, &NOTE_SHARES, note).await, Decision::Missing);
        // Rào nút của key vẫn áp trên bản ghi được chia sẻ.
        let fenced = member.clone().with_fence(tree.a);
        assert_eq!(check(&fenced, &READ, &NOTE_SHARES, note).await, Decision::OutOfScope);
        let fenced_b = member.clone().with_fence(tree.b);
        assert_eq!(check(&fenced_b, &READ, &NOTE_SHARES, note).await, Decision::Allow);

        // `require_on` / `require_write_on`.
        assert!(member.require_on(&read, &READ, &NOTE_SHARES, note, target).await.is_ok());
        let error = member.require_on(&read, &WRITE, &NOTE_SHARES, note, target).await.unwrap_err();
        assert_eq!(error.code(), "org_out_of_scope");
        let error = nobody.require_on(&read, &READ, &NOTE_SHARES, note, target).await.unwrap_err();
        assert_eq!(error.code(), "permission_denied");
        let write = tree.tenant.db().begin_write().await.unwrap();
        assert!(member.require_write_on(&write, &READ, &NOTE_SHARES, note, target).await.is_ok());
        let error =
            member.require_write_on(&write, &WRITE, &NOTE_SHARES, note, target).await.unwrap_err();
        assert_eq!(error.code(), "org_out_of_scope");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn key_chi_ban_ghi_da_chon_chi_thay_ban_ghi_chia_cho_key() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let read = tree.tenant.db().read();
        let key = Uuid::from_u128(77);
        let (chosen, mine) = (Uuid::now_v7(), Uuid::now_v7());
        share(&tree, &NOTE_SHARES, chosen, ShareSubject::ApiKey(key), "viewer", None).await;
        share(&tree, &NOTE_SHARES, mine, ShareSubject::User(user()), "viewer", None).await;
        let owner = holding(&[(READ, tree.a, Scope::Subtree), (WRITE, tree.a, Scope::Subtree)]);
        let fenced = owner
            .clone()
            .via_api_key(key)
            .with_record_fence([READ.name().to_owned(), WRITE.name().to_owned()]);
        let at_a = OrgTarget::unowned(tree.a1);
        let check =
            async |principal: &Principal, permission: &Permission, kind: &ShareKind, id: Uuid| {
                principal.check_on(&read, permission, kind, id, at_a).await.unwrap()
            };
        // Chủ key với tới cả nhánh A; key chỉ thấy bản ghi chia cho key.
        assert_eq!(check(&owner, &READ, &NOTE_SHARES, mine).await, Decision::Allow);
        assert_eq!(check(&fenced, &READ, &NOTE_SHARES, chosen).await, Decision::Allow);
        assert_eq!(check(&fenced, &READ, &NOTE_SHARES, mine).await, Decision::OutOfScope);
        assert_eq!(check(&fenced, &WRITE, &NOTE_SHARES, chosen).await, Decision::OutOfScope);
        // Loại không có quan hệ nào cho permission này: key không thấy gì.
        assert_eq!(check(&fenced, &READ, &EXPORT_SHARES, chosen).await, Decision::OutOfScope);
        // Bản ghi chia cho key nhưng ngoài phạm vi của chủ key: không qua.
        let outside = OrgTarget::unowned(tree.b);
        let decision = fenced.check_on(&read, &READ, &NOTE_SHARES, chosen, outside).await.unwrap();
        assert_eq!(decision, Decision::OutOfScope);
    })
    .await
    .unwrap();
}

// `OrgTarget::owned` (loại có cột chủ): độ sâu `own` chỉ bản ghi của chính người gọi — chủ trống là của không ai, khớp
// danh sách lọc bằng `scope` có cột chủ. `OrgTarget::unowned`: `own` như `unit`. `ScopedPermission` đi qua cùng đường.
#[tokio::test]
async fn ban_ghi_co_cot_chu_ma_chu_trong_khong_cho_own() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let read = tree.tenant.db().read();
        const SCOPED: ScopedPermission = ScopedPermission::new("notes.read", "Read notes.");
        let own = holding(&[(READ, tree.a, Scope::Own)]);
        let decide = async |target: OrgTarget| own.check(&read, &SCOPED, target).await.unwrap();
        assert_eq!(decide(OrgTarget::owned(tree.a, Some(user()))).await, Decision::Allow);
        assert_eq!(decide(OrgTarget::owned(tree.b, Some(user()))).await, Decision::Allow);
        assert_eq!(decide(OrgTarget::owned(tree.a, None)).await, Decision::OutOfScope);
        assert_eq!(
            decide(OrgTarget::owned(tree.a, Some(Uuid::from_u128(2)))).await,
            Decision::OutOfScope
        );
        assert_eq!(decide(OrgTarget::unowned(tree.a)).await, Decision::Allow);
        assert_eq!(decide(OrgTarget::unowned(tree.b)).await, Decision::OutOfScope);
        // `unit` không phân biệt: bản ghi không chủ ở nút của grant vẫn qua.
        let unit = holding(&[(READ, tree.a, Scope::Unit)]);
        assert_eq!(
            unit.check(&read, &SCOPED, OrgTarget::owned(tree.a, None)).await.unwrap(),
            Decision::Allow
        );
        assert_eq!(
            own.require_at(&read, &SCOPED, OrgTarget::owned(tree.a, None))
                .await
                .unwrap_err()
                .code(),
            "org_out_of_scope"
        );
        own.require_at(&read, &SCOPED, OrgTarget::owned(tree.a, Some(user()))).await.unwrap();
    })
    .await
    .unwrap();
}

// `default_unit`: nút của bản ghi mới khi người tạo không nêu. Có rào nút (API key gắn nút): chỉ phần giao của từng
// grant với nhánh rào — grant phủ rào cho nút rào, grant trong rào cho nút của nó, grant ngoài rào bị bỏ.
#[tokio::test]
async fn nut_mac_dinh_lay_phan_giao_cua_grant_va_rao() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let read = tree.tenant.db().read_latest();
        let root = root_of(tree.tenant.id());
        let pick = async |principal: &Principal| principal.default_unit(&read, &WRITE).await;
        let code =
            |result: Result<OrgId, crate::error::Error>| result.unwrap_err().code().to_owned();
        // Không rào: một nút → nút đó; toàn khách → gốc; nhiều nút → 422 `org_required`; không grant → 403.
        assert_eq!(pick(&holding(&[(WRITE, tree.a, Scope::Unit)])).await.unwrap(), tree.a);
        let whole = holding(&[(WRITE, tree.b, Scope::Tenant)]);
        assert_eq!(pick(&whole).await.unwrap(), root);
        let two = holding(&[(WRITE, tree.a, Scope::Unit), (WRITE, tree.b, Scope::Subtree)]);
        let error = pick(&two).await.unwrap_err();
        assert_eq!((error.code(), error.fields()[0].field.as_str()), ("org_required", "org_id"));
        assert_eq!(code(pick(&holding(&[])).await), "permission_denied");
        // Rào: toàn khách → nút rào (gốc nằm ngoài rào).
        assert_eq!(pick(&whole.clone().with_fence(tree.a)).await.unwrap(), tree.a);
        // `subtree` ở A, rào ở A1 (dưới A) → A1, không phải A (ngoài rào).
        let branch = holding(&[(WRITE, tree.a, Scope::Subtree)]).with_fence(tree.a1);
        assert_eq!(pick(&branch).await.unwrap(), tree.a1);
        // `unit` ở A và B, rào ở A → chỉ A dùng được → A (không 422).
        assert_eq!(pick(&two.clone().with_fence(tree.a)).await.unwrap(), tree.a);
        let units = holding(&[(WRITE, tree.a, Scope::Unit), (WRITE, tree.b, Scope::Unit)]);
        assert_eq!(pick(&units.with_fence(tree.a)).await.unwrap(), tree.a);
        // `unit` ở A1 và A, rào ở A → hai nút trong rào → 422.
        let inside = holding(&[(WRITE, tree.a, Scope::Unit), (WRITE, tree.a1, Scope::Unit)]);
        assert_eq!(code(pick(&inside.with_fence(tree.a)).await), "org_required");
        // `unit` đúng ở rào → nút rào; `unit` / `own` ở trên rào (A, rào A1) → bỏ → 403; `own` trong rào → nút đó.
        let at_fence = holding(&[(WRITE, tree.a1, Scope::Unit)]).with_fence(tree.a1);
        assert_eq!(pick(&at_fence).await.unwrap(), tree.a1);
        for scope in [Scope::Unit, Scope::Own] {
            let above = holding(&[(WRITE, tree.a, scope)]).with_fence(tree.a1);
            assert_eq!(code(pick(&above).await), "org_out_of_scope", "{scope:?}");
        }
        let own_inside = holding(&[(WRITE, tree.a1, Scope::Own)]).with_fence(tree.a);
        assert_eq!(pick(&own_inside).await.unwrap(), tree.a1);
        // Giao rỗng: grant chỉ ở B, rào ở A → 403 `org_out_of_scope` (như khi nêu `org_id`).
        let apart = holding(&[(WRITE, tree.b, Scope::Subtree)]).with_fence(tree.a);
        assert_eq!(code(pick(&apart).await), "org_out_of_scope");
        // Key chỉ bản ghi đã chọn, loại chia sẻ được: không nút nào mở cho bản ghi mới → 403 `org_out_of_scope`.
        let picked = holding(&[(WRITE, tree.a, Scope::Unit)])
            .via_api_key(Uuid::from_u128(9))
            .with_record_fence([WRITE.name().to_owned()]);
        assert_eq!(code(pick(&picked).await), "org_out_of_scope");
    })
    .await
    .unwrap();
}
