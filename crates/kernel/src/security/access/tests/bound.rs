// Thu hẹp quyền theo một người hay một bản chụp khác, khi phải hỏi cây tổ chức: `own` là của ai, hợp nhiều grant hẹp,
// quyền giữ ở gốc, và grant cắt theo rào của key. Cây như ở `tree.rs`: gốc R; A dưới R; A1 dưới A; B dưới R.

use super::super::*;
use super::tree::{READ, Tree, WRITE, holding, org, tree};
use crate::access::{covered, within_fence};
use autoxide_testkit::TestDatabase;

fn root() -> OrgId {
    root_of(DEFAULT_TENANT)
}

// Người khác (không phải người của `holding`) giữ `notes.read`.
fn someone_else(org: OrgId, scope: Scope) -> Principal {
    Principal::with_grants(Uuid::from_u128(2), [(READ.name().to_owned(), Grant::new(org, scope))])
}

fn mine(org: OrgId, scope: Scope) -> Principal {
    holding(&[(READ, org, scope)])
}

async fn bounded(tree: &Tree, current: Principal, limit: &Principal) -> Principal {
    let catalog = PermissionCatalog::new(vec![("notes", vec![READ, WRITE])]).unwrap();
    current.bounded_by(&tree.tenant, limit, &catalog).await.unwrap()
}

// Phần còn lại của `notes.read`.
async fn left(tree: &Tree, current: Principal, limit: &Principal) -> Vec<Grant> {
    let kept = bounded(tree, current, limit).await;
    kept.grant_map().unwrap().get(READ.name()).cloned().unwrap_or_default()
}

// "Bản ghi của chính mình" trong giới hạn của người khác là bản ghi của HỌ: không biến thành của người đang bị giới hạn.
// Grant theo đơn vị của người khác thì vẫn giới hạn như thường.
#[tokio::test]
async fn own_cua_nguoi_khac_khong_thanh_cua_minh() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let whole = mine(root(), Scope::Tenant);
        assert!(left(&tree, whole.clone(), &someone_else(tree.a, Scope::Own)).await.is_empty());
        let own = vec![Grant::new(tree.a, Scope::Own)];
        assert_eq!(left(&tree, whole.clone(), &mine(tree.a, Scope::Own)).await, own);
        for scope in [Scope::Unit, Scope::Subtree] {
            let kept = left(&tree, whole.clone(), &someone_else(tree.a, scope)).await;
            assert_eq!(kept, [Grant::new(tree.a, scope)], "{scope:?}");
        }
        // Cả hai giữ `own` ở cùng đơn vị: là bản ghi của hai người khác nhau, không có phần chung.
        let limit = someone_else(tree.a, Scope::Own);
        assert!(left(&tree, mine(tree.a, Scope::Own), &limit).await.is_empty());
    })
    .await
    .unwrap();
}

// `own` với tới bản ghi của mình ở mọi đơn vị, nên chỉ giữ được khi bên kia cũng với tới mọi nơi đó: một nhánh là chưa đủ,
// cả cây (hay cả nhánh của rào) thì đủ.
#[tokio::test]
async fn own_chi_con_khi_ben_kia_voi_toi_moi_noi() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let own = mine(tree.a, Scope::Own);
        let kept = [Grant::new(tree.a, Scope::Own)];
        assert_eq!(left(&tree, own.clone(), &own).await, kept);
        assert!(left(&tree, own.clone(), &mine(tree.b, Scope::Own)).await.is_empty());
        assert!(left(&tree, own.clone(), &mine(tree.a, Scope::Subtree)).await.is_empty());
        let everywhere = holding(&[
            (READ, root(), Scope::Unit),
            (READ, tree.a, Scope::Subtree),
            (READ, tree.b, Scope::Unit),
        ]);
        assert_eq!(left(&tree, own.clone(), &everywhere).await, kept);
        // Key gắn nhánh A chỉ thấy bản ghi của mình trong A: nhánh A phủ hết.
        let fenced = own.with_fence(tree.a);
        assert_eq!(left(&tree, fenced.clone(), &mine(tree.a, Scope::Subtree)).await, kept);
        assert!(left(&tree, fenced, &mine(tree.a1, Scope::Subtree)).await.is_empty());
    })
    .await
    .unwrap();
}

// Quyền ở gốc khách (đổi thứ cả khách dùng chung) chỉ còn khi CẢ HAI bên giữ ở gốc, dù tầm với bản ghi vẫn là cả khách.
#[tokio::test]
async fn giu_o_goc_chi_khi_ca_hai_ben_o_goc() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let (at_root, at_branch) = (mine(root(), Scope::Tenant), mine(tree.a, Scope::Tenant));
        bounded(&tree, at_root.clone(), &at_root).await.require_at_root(&READ).unwrap();
        for (current, limit) in
            [(&at_root, &at_branch), (&at_branch, &at_root), (&at_branch, &at_branch)]
        {
            let kept = bounded(&tree, current.clone(), limit).await;
            assert!(kept.allows(READ.name()), "vẫn với tới bản ghi của cả khách");
            let refused = kept.require_at_root(&READ).unwrap_err();
            assert_eq!(refused.code(), "org_out_of_scope");
        }
    })
    .await
    .unwrap();
}

// Người duyệt phải với tới ít nhất bằng agent: nhiều grant hẹp gộp lại phủ được một nhánh khi mọi đơn vị của nhánh đều có
// grant tới, thiếu một đơn vị là không.
#[tokio::test]
async fn nhieu_grant_hep_gop_lai_phai_phu_moi_don_vi() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let covers = async |outer: &[(OrgId, Scope)], inner: (OrgId, Scope)| {
            let outer: Vec<Grant> =
                outer.iter().map(|(org, scope)| Grant::new(*org, *scope)).collect();
            covered(&tree.tenant, &outer, Grant::new(inner.0, inner.1), true).await.unwrap()
        };
        let (a, a1, b) = (tree.a, tree.a1, tree.b);
        let (unit, branch) = (Scope::Unit, Scope::Subtree);
        assert!(covers(&[(a, unit), (a1, unit)], (a, branch)).await);
        assert!(covers(&[(a, unit), (b, unit), (a1, unit)], (a, branch)).await);
        assert!(!covers(&[(a, unit), (b, unit)], (a, branch)).await, "thiếu A1");
        assert!(!covers(&[(a, unit)], (a, branch)).await);
        assert!(!covers(&[(a, Scope::Own), (a1, Scope::Own)], (a, branch)).await);
        assert!(!covers(&[], (a, branch)).await);
        let whole = (root(), Scope::Tenant);
        assert!(covers(&[(root(), unit), (a, branch), (b, branch)], whole).await);
        assert!(!covers(&[(root(), unit), (a, branch)], whole).await, "thiếu B");
        assert!(!covers(&[(a, branch), (b, branch)], whole).await, "thiếu gốc");
        // Một đơn vị: chỉ grant tới đúng đơn vị đó; đơn vị không có trong cây thì không grant nhánh nào tới.
        assert!(covers(&[(b, unit), (a, branch)], (a1, unit)).await);
        assert!(!covers(&[(a, unit), (b, unit)], (a1, unit)).await);
        assert!(!covers(&[(a, branch), (b, branch)], (org(), unit)).await);
    })
    .await
    .unwrap();
}

// Key gắn nhánh A: grant trong nhánh giữ nguyên, grant rộng hơn cắt còn nhánh, grant ngoài nhánh mất; "bản ghi của mình"
// tính là cả nhánh (không grant hẹp nào tả được nó).
#[tokio::test]
async fn rao_cat_grant_ve_trong_nhanh() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let cut = async |grants: &[(OrgId, Scope)]| {
            let grants = grants.iter().map(|(org, scope)| Grant::new(*org, *scope)).collect();
            within_fence(&tree.tenant, grants, tree.a).await.unwrap()
        };
        let branch = Grant::new(tree.a, Scope::Subtree);
        for inside in [(tree.a, Scope::Unit), (tree.a1, Scope::Unit), (tree.a1, Scope::Subtree)] {
            assert_eq!(cut(&[inside]).await, [Grant::new(inside.0, inside.1)], "{inside:?}");
        }
        for around in [(root(), Scope::Subtree), (tree.b, Scope::Tenant), (tree.b, Scope::Own)] {
            assert_eq!(cut(&[around]).await, [branch], "{around:?}");
        }
        for outside in [(tree.b, Scope::Unit), (tree.b, Scope::Subtree), (root(), Scope::Unit)] {
            assert!(cut(&[outside]).await.is_empty(), "{outside:?}");
        }
        let mixed = [(root(), Scope::Tenant), (tree.b, Scope::Unit), (tree.a, Scope::Own)];
        assert_eq!(cut(&mixed).await, [branch], "một nhánh một lần");
    })
    .await
    .unwrap();
}
