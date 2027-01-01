// Quyền đến từ đâu khi bản ghi chia sẻ được: phạm vi hay chia sẻ, hỏi từng bản ghi, cả trang, và điều kiện của luồng đồng
// bộ; cùng hai mép của luồng đó (rào của key, chia sẻ đã hết). Cây như ở `tree.rs`: gốc R; A dưới R; A1 dưới A; B dưới R.

use std::collections::HashSet;

use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Condition, Expr, Query, SqliteQueryBuilder};

use super::super::share::RecordAccess;
use super::super::*;
use super::tree::{EXPORT_SHARES, NOTE_SHARES, READ, Tree, WRITE, holding, share, tree, user};
use crate::tenancy::TenantContext;
use crate::time::{Duration, Timestamp};
use autoxide_testkit::TestDatabase;

const SCOPE: Option<RecordAccess> = Some(RecordAccess::Scope);
const SHARE: Option<RecordAccess> = Some(RecordAccess::Share);

fn root() -> OrgId {
    root_of(DEFAULT_TENANT)
}

fn past() -> Timestamp {
    Timestamp::now() - Duration::from_hours(1)
}

// Nguồn quyền của từng bản ghi trên `page`, hỏi cả trang và hỏi từng cái: hai đường phải như nhau.
async fn sources(
    tree: &Tree,
    caller: &Principal,
    permission: &Permission,
    kind: &ShareKind,
    page: &[(Uuid, OrgTarget)],
) -> Vec<Option<RecordAccess>> {
    let read = tree.tenant.db().read();
    let many = caller.access_on_many(&read, permission, kind, page).await.unwrap();
    for ((id, target), listed) in page.iter().zip(&many) {
        let one = caller.access_on(&read, permission, kind, *id, *target).await.unwrap();
        assert_eq!(one, *listed, "{target:?} {caller:?}");
    }
    many
}

// Chia sẻ thắng phạm vi (người được chia đọc như chủ bản ghi chọn); chia sẻ hết hạn thì mất; rào của key áp cả trên bản ghi
// được chia.
#[tokio::test]
async fn nguon_quyen_la_pham_vi_hay_chia_se() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let at = OrgTarget::unowned;
        let [own, both, shared, hidden, expired] = [(); 5].map(|()| Uuid::now_v7());
        let to_me = ShareSubject::User(user());
        share(&tree, &NOTE_SHARES, both, to_me, "viewer", None).await;
        share(&tree, &NOTE_SHARES, shared, to_me, "viewer", None).await;
        share(&tree, &NOTE_SHARES, expired, to_me, "viewer", Some(past())).await;
        let page = [
            (own, at(tree.a)),
            (both, at(tree.a)),
            (shared, at(tree.b)),
            (hidden, at(tree.b)),
            (expired, at(tree.b)),
        ];
        let member = holding(&[(READ, tree.a, Scope::Unit), (WRITE, tree.a, Scope::Unit)]);
        let asked = async |caller: &Principal, permission: &Permission, kind: &ShareKind| {
            sources(&tree, caller, permission, kind, &page).await
        };
        assert_eq!(asked(&member, &READ, &NOTE_SHARES).await, [SCOPE, SHARE, SHARE, None, None]);
        // `viewer` không cho ghi, và loại không khai quan hệ nào: chỉ còn phạm vi.
        assert_eq!(asked(&member, &WRITE, &NOTE_SHARES).await, [SCOPE, SCOPE, None, None, None]);
        assert_eq!(asked(&member, &READ, &EXPORT_SHARES).await, [SCOPE, SCOPE, None, None, None]);
        // Rào: ngoài nhánh thì cả chia sẻ cũng không mở.
        let in_a = member.clone().with_fence(tree.a);
        assert_eq!(asked(&in_a, &READ, &NOTE_SHARES).await, [SCOPE, SHARE, None, None, None]);
        let in_b = member.with_fence(tree.b);
        assert_eq!(asked(&in_b, &READ, &NOTE_SHARES).await, [None, None, SHARE, None, None]);
        // Không giữ permission ở đâu: chia sẻ không cấp permission.
        assert_eq!(asked(&holding(&[]), &READ, &NOTE_SHARES).await, [None; 5]);
    })
    .await
    .unwrap();
}

// Key chỉ bản ghi đã chọn: cần CẢ hai — bản ghi được chia cho key, và chủ key còn với tới nó.
#[tokio::test]
async fn key_chi_ban_ghi_da_chon_can_ca_chia_se_lan_tam_voi_cua_chu() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let key = ShareSubject::ApiKey(Uuid::from_u128(77));
        let [chosen, unchosen, lost] = [(); 3].map(|()| Uuid::now_v7());
        share(&tree, &NOTE_SHARES, chosen, key, "viewer", None).await;
        share(&tree, &NOTE_SHARES, unchosen, ShareSubject::User(user()), "viewer", None).await;
        share(&tree, &NOTE_SHARES, lost, key, "viewer", None).await;
        let page = [
            (chosen, OrgTarget::unowned(tree.a1)),
            (unchosen, OrgTarget::unowned(tree.a1)),
            (lost, OrgTarget::unowned(tree.b)),
        ];
        let owner = holding(&[(READ, tree.a, Scope::Subtree)]);
        let fenced = owner
            .clone()
            .via_api_key(key.id())
            .with_record_fence([READ.name().to_owned(), WRITE.name().to_owned()]);
        let asked = async |caller: &Principal, kind: &ShareKind| {
            sources(&tree, caller, &READ, kind, &page).await
        };
        assert_eq!(asked(&owner, &NOTE_SHARES).await, [SCOPE, SHARE, None]);
        assert_eq!(asked(&fenced, &NOTE_SHARES).await, [SHARE, None, None]);
        assert_eq!(asked(&fenced, &EXPORT_SHARES).await, [None; 3]);
    })
    .await
    .unwrap();
}

// Lệnh đã duyệt của agent: cả agent lẫn người duyệt phải đọc được bản ghi, mỗi người theo đường của mình.
#[tokio::test]
async fn lenh_da_duyet_can_ca_agent_lan_nguoi_duyet() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let approver = Uuid::from_u128(2);
        let [only_agent, common, only_approver, shared] = [(); 4].map(|()| Uuid::now_v7());
        share(&tree, &NOTE_SHARES, shared, ShareSubject::User(approver), "viewer", None).await;
        let agent = holding(&[(READ, tree.a, Scope::Subtree)])
            .via_api_key(Uuid::from_u128(77))
            .with_actor_kind(ActorKind::Agent);
        let reads = |unit, scope| (READ.name().to_owned(), Grant::new(unit, scope));
        let person = Principal::with_grants(
            approver,
            [reads(tree.a1, Scope::Unit), reads(tree.b, Scope::Unit)],
        );
        let approval = CommandApproval {
            id: Uuid::from_u128(5),
            approved_by: approver,
            requested_at: Timestamp::now(),
        };
        // Phần chung của hai người: chỉ A1.
        let both = holding(&[(READ, tree.a1, Scope::Unit)])
            .via_api_key(Uuid::from_u128(77))
            .with_actor_kind(ActorKind::Agent);
        let run = both.approved_between(approval, agent.clone(), agent, person);
        let page = [
            (only_agent, OrgTarget::unowned(tree.a)),
            (common, OrgTarget::unowned(tree.a1)),
            (only_approver, OrgTarget::unowned(tree.b)),
            (shared, OrgTarget::unowned(tree.a)),
        ];
        let got = sources(&tree, &run, &READ, &NOTE_SHARES, &page).await;
        assert_eq!(got, [None, SCOPE, None, SCOPE]);
    })
    .await
    .unwrap();
}

// Nguồn "chia sẻ" mở bản không che, nên với lệnh đã duyệt nó chỉ đúng khi bản ghi được chia cho CẢ HAI người; chỉ một người thì
// là phạm vi. Hỏi một bản ghi hay cả trang như nhau.
#[tokio::test]
async fn lenh_da_duyet_la_chia_se_chi_khi_ca_hai_duoc_chia() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let (mine, common_role) = (Uuid::from_u128(11), Uuid::from_u128(12));
        let approver = Uuid::from_u128(2);
        let [to_agent, to_role, to_approver, to_both] = [(); 4].map(|()| Uuid::now_v7());
        for (note, subject) in [
            (to_agent, ShareSubject::User(user())),
            (to_role, ShareSubject::Role(mine)),
            (to_approver, ShareSubject::User(approver)),
            (to_both, ShareSubject::Role(common_role)),
        ] {
            share(&tree, &NOTE_SHARES, note, subject, "viewer", None).await;
        }
        let reads = (READ.name().to_owned(), Grant::new(tree.a, Scope::Unit));
        let person = Principal::with_grants(approver, [reads]).with_roles([common_role]);
        let robot = |roles: &[Uuid]| {
            holding(&[(READ, tree.a, Scope::Unit)])
                .with_roles(roles.iter().copied())
                .via_api_key(Uuid::from_u128(77))
                .with_actor_kind(ActorKind::Agent)
        };
        let agent = robot(&[mine, common_role]);
        let approval = CommandApproval {
            id: Uuid::from_u128(5),
            approved_by: approver,
            requested_at: Timestamp::now(),
        };
        let run = robot(&[common_role]).approved_between(approval, agent.clone(), agent, person);
        let page = [to_agent, to_role, to_approver, to_both]
            .map(|note| (note, OrgTarget::unowned(tree.a)));
        let got = sources(&tree, &run, &READ, &NOTE_SHARES, &page).await;
        assert_eq!(got, [SCOPE, SCOPE, SCOPE, SHARE]);
    })
    .await
    .unwrap();
}

// Mỗi đơn vị của cây đóng vai một bản ghi nằm ở chính nó (`id` là cả mã bản ghi lẫn đơn vị), nên điều kiện viết tay của
// luồng đồng bộ chạy thẳng trên bảng có sẵn.
async fn rows(tenant: &TenantContext, condition: Condition) -> HashSet<OrgId> {
    let statement = Query::select()
        .column(Alias::new("id"))
        .from(Alias::new("kernel_org_units"))
        .cond_where(condition)
        .to_owned();
    let found = tenant.database().fresh_connection().query_all(&statement).await.unwrap();
    found.iter().map(|row| OrgId::from_uuid(row.try_get_by_index::<Uuid>(0).unwrap())).collect()
}

fn id() -> Expr {
    Expr::col(Alias::new("id"))
}

// Luồng đồng bộ thấy đúng những bản ghi mà danh sách thấy: phạm vi hoặc chia sẻ còn hạn, trong rào của key.
#[tokio::test]
async fn luong_dong_bo_thay_pham_vi_va_chia_se_con_han() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let (a, a1, b) = (tree.a, tree.a1, tree.b);
        let key = ShareSubject::ApiKey(Uuid::from_u128(77));
        let to_me = ShareSubject::User(user());
        share(&tree, &NOTE_SHARES, b.as_uuid(), to_me, "viewer", None).await;
        share(&tree, &NOTE_SHARES, a1.as_uuid(), to_me, "viewer", Some(past())).await;
        share(&tree, &NOTE_SHARES, a.as_uuid(), key, "viewer", None).await;
        let seen = async |caller: &Principal, kind: &ShareKind| {
            let tenant = tree.tenant.id();
            let condition =
                caller.scope_condition_on_shared(tenant, &READ, kind, id(), id(), None).unwrap();
            rows(&tree.tenant, condition).await
        };
        let set = |units: &[OrgId]| units.iter().copied().collect::<HashSet<_>>();
        let member = holding(&[(READ, a, Scope::Unit)]);
        assert_eq!(seen(&member, &NOTE_SHARES).await, set(&[a, b]));
        assert_eq!(seen(&member, &EXPORT_SHARES).await, set(&[a]));
        assert_eq!(seen(&member.clone().with_fence(a), &NOTE_SHARES).await, set(&[a]));
        let whole = holding(&[(READ, b, Scope::Tenant)]);
        assert_eq!(seen(&whole, &NOTE_SHARES).await, set(&[root(), a, a1, b]));
        assert_eq!(seen(&whole.clone().with_fence(a), &NOTE_SHARES).await, set(&[a, a1]));
        let picked = whole.via_api_key(key.id()).with_record_fence([READ.name().to_owned()]);
        assert_eq!(seen(&picked, &NOTE_SHARES).await, set(&[a]));
        assert!(seen(&picked, &EXPORT_SHARES).await.is_empty());
    })
    .await
    .unwrap();
}

// Mục luồng đồng bộ thêm ngoài bộ lọc của module vẫn phải qua rào của key; không có rào thì không có điều kiện nào.
#[tokio::test]
async fn rao_cua_key_ap_cho_muc_them_cua_luong_dong_bo() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let owner = holding(&[(READ, root(), Scope::Tenant)]);
        assert!(owner.fence_condition_on(id()).is_none());
        let condition = owner.with_fence(tree.a).fence_condition_on(id()).unwrap();
        assert_eq!(rows(&tree.tenant, condition).await, HashSet::from([tree.a, tree.a1]));
    })
    .await
    .unwrap();
}

// Loại nhiều quan hệ và người giữ rất nhiều role: câu đọc chia sẻ đã hết phải chia trước khi vượt trần tham số của database
// (không thì người đó không đồng bộ được), và không chia vụn hơn mức trần đó buộc.
#[tokio::test]
async fn chia_se_da_het_cua_nguoi_giu_rat_nhieu_role() {
    const MANY: ShareKind =
        ShareKind::new("notes.note", WRITE, &[ShareRelation::new("viewer", &[READ]); 40]);
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let roles: Vec<Uuid> = (0..700u128).map(|n| Uuid::from_u128(0x1000 + n)).collect();
        let (mut expected, now) = (HashSet::new(), Timestamp::now());
        for role in [roles[0], roles[350], roles[699]] {
            let record = Uuid::now_v7();
            share(&tree, &MANY, record, ShareSubject::Role(role), "viewer", Some(past())).await;
            expected.insert(record);
        }
        // Còn hạn, hay của role người gọi không giữ: không phải chia sẻ đã hết của họ.
        let standing = ShareSubject::Role(roles[1]);
        share(&tree, &MANY, Uuid::now_v7(), standing, "viewer", None).await;
        let stranger = ShareSubject::Role(Uuid::from_u128(1));
        share(&tree, &MANY, Uuid::now_v7(), stranger, "viewer", Some(past())).await;

        let member = holding(&[(READ, tree.a, Scope::Unit)]).with_roles(roles);
        let after = (now - Duration::from_hours(2), Uuid::nil());
        let tenant = tree.tenant.id();
        let connection = tree.tenant.database().fresh_connection();
        let ended = member
            .shares_ended(connection, (tenant, &READ, &MANY), (after, now), 10)
            .await
            .unwrap();
        assert_eq!(ended.iter().map(|(record, _)| *record).collect::<HashSet<_>>(), expected);

        let statements = member.shares_ended_after(tenant, &READ, &MANY, after, now, 10).unwrap();
        let binds: Vec<usize> = statements
            .iter()
            .map(|statement| statement.build(SqliteQueryBuilder).1.0.len())
            .collect();
        let fewest = binds.iter().sum::<usize>().div_ceil(crate::db::BINDS_PER_STATEMENT);
        assert!(statements.len() <= fewest + 1, "{binds:?}");
        // Loại không quan hệ nào cho quyền này: không có gì để hỏi.
        assert!(member.shares_ended_after(tenant, &READ, &EXPORT_SHARES, after, now, 10).is_none());
    })
    .await
    .unwrap();
}

// Loại có dữ liệu che bớt với người đọc nêu thêm một quyền mới được chia tiếp; loại khác thì không.
#[test]
fn loai_che_du_lieu_neu_quyen_de_chia_tiep() {
    const PERSONAL: Permission = Permission::new("notes.read_personal", "Read notes.");
    assert_eq!(NOTE_SHARES.guard(), None);
    assert_eq!(NOTE_SHARES.guarded_by(PERSONAL).guard(), Some(PERSONAL));
}

// Nút của nhiều bản ghi một lần: bản ghi có thật kèm đúng nút của nó, bản ghi không có thì vắng mặt (không phải lỗi).
#[tokio::test]
async fn nut_cua_nhieu_ban_ghi_bo_ban_ghi_khong_co() {
    struct Known(Vec<(Uuid, OrgTarget)>);

    #[async_trait::async_trait]
    impl ShareTarget for Known {
        async fn target(&self, _: &TenantContext, id: Uuid) -> Result<Option<OrgTarget>, Error> {
            Ok(self.0.iter().find(|(known, _)| *known == id).map(|(_, target)| *target))
        }
    }

    let unit = |n: u128| OrgTarget::unowned(OrgId::from_uuid(Uuid::from_u128(n)));
    let [first, second, missing] = [1, 2, 3].map(Uuid::from_u128);
    let known = Known(vec![(first, unit(10)), (second, unit(20))]);
    let found =
        known.targets(&crate::tenancy::test_tenant(), &[second, missing, first]).await.unwrap();
    assert_eq!(found, [(second, unit(20)), (first, unit(10))]);
}
