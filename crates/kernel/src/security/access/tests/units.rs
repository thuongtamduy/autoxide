// Đơn vị nào tính là của khách và nằm trong tầm với: rào của key, gốc khách khi chưa dựng cây, đơn vị không có trong cây;
// hỏi một bản ghi và hỏi cả trang phải như nhau. Cây như ở `tree.rs`: gốc R; A dưới R; A1 dưới A; B dưới R.

use super::super::share::RecordAccess;
use super::super::*;
use super::tree::{EXPORT_SHARES, READ, Tree, holding, org, tree, treeless};
use autoxide_testkit::TestDatabase;

fn root() -> OrgId {
    root_of(DEFAULT_TENANT)
}

// Key gắn một nhánh không làm việc được ở đơn vị ngoài nhánh, dù chủ key có quyền cả khách.
#[tokio::test]
async fn key_gan_nhanh_khong_lam_viec_ngoai_nhanh() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let read = tree.tenant.db().read();
        let owners = [
            Principal::with_all_permissions(super::tree::user()),
            holding(&[(READ, root(), Scope::Tenant)]),
            holding(&[(READ, root(), Scope::Subtree)]),
        ];
        for owner in owners {
            for unit in [root(), tree.a, tree.a1, tree.b] {
                assert!(owner.reaches(&read, unit).await.unwrap(), "chủ key: {unit:?}");
            }
            let key = owner.via_api_key(Uuid::from_u128(77)).with_fence(tree.a);
            for (unit, inside) in
                [(tree.a, true), (tree.a1, true), (tree.b, false), (root(), false)]
            {
                assert_eq!(key.reaches(&read, unit).await.unwrap(), inside, "{unit:?}");
            }
        }
        // Trong rào nhưng chủ key không có quyền ở đó: vẫn không.
        let elsewhere = holding(&[(READ, tree.b, Scope::Unit)]).with_fence(tree.a);
        assert!(!elsewhere.reaches(&read, tree.a).await.unwrap());
    })
    .await
    .unwrap();
}

// Khách chưa dựng cây: quyền cả nhánh ở gốc vẫn tới chính gốc. Chỉ gốc có ngoại lệ này: một ID không có trong cây không nằm
// trong nhánh nào, kể cả nhánh mang tên nó.
#[tokio::test]
async fn goc_la_mot_don_vi_khi_chua_dung_cay() {
    TestDatabase::run(async |test| {
        let tenant = treeless(test).await;
        let read = tenant.db().read();
        let at_root = holding(&[(READ, root(), Scope::Subtree)]);
        assert!(at_root.reaches(&read, root()).await.unwrap());
        let decision = at_root.check(&read, &READ, OrgTarget::unowned(root())).await.unwrap();
        assert_eq!(decision, Decision::Allow);
        let unknown = org();
        let at_unknown = holding(&[(READ, unknown, Scope::Subtree)]);
        assert!(!at_unknown.reaches(&read, unknown).await.unwrap());
        assert!(!at_root.reaches(&read, unknown).await.unwrap());
    })
    .await
    .unwrap();
}

// Mỗi hàng: người gọi, rồi có đọc được bản ghi ở R, A, A1, B và ở một đơn vị không có trong cây không.
#[tokio::test]
async fn ca_trang_va_tung_ban_ghi_theo_don_vi() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let unknown = org();
        let units = [root(), tree.a, tree.a1, tree.b, unknown];
        let whole = || holding(&[(READ, tree.b, Scope::Tenant)]);
        let (y, n) = (true, false);
        readable(&tree, &units, whole(), [y, y, y, y, n]).await;
        readable(&tree, &units, whole().with_fence(tree.a), [n, y, y, n, n]).await;
        let branch = holding(&[(READ, tree.a, Scope::Subtree)]);
        readable(&tree, &units, branch, [n, y, y, n, n]).await;
        let everywhere = holding(&[(READ, root(), Scope::Subtree)]);
        readable(&tree, &units, everywhere, [y, y, y, y, n]).await;
        readable(&tree, &units, holding(&[(READ, tree.a, Scope::Unit)]), [n, y, n, n, n]).await;
        // Grant ở đúng đơn vị là bằng chứng đơn vị đó có.
        readable(&tree, &units, holding(&[(READ, unknown, Scope::Unit)]), [n, n, n, n, y]).await;
        readable(&tree, &units, holding(&[]), [n; 5]).await;
    })
    .await
    .unwrap();
}

async fn readable(tree: &Tree, units: &[OrgId; 5], caller: Principal, expected: [bool; 5]) {
    let read = tree.tenant.db().read();
    let page: Vec<(Uuid, OrgTarget)> =
        units.iter().map(|unit| (Uuid::now_v7(), OrgTarget::unowned(*unit))).collect();
    // Cả trang TRƯỚC: người gọi nhớ đơn vị đã tra, hỏi từng bản ghi trước thì trang chỉ đọc lại bộ nhớ đó.
    let many = caller.access_on_many(&read, &READ, &EXPORT_SHARES, &page).await.unwrap();
    assert_eq!(many, expected.map(|yes| yes.then_some(RecordAccess::Scope)), "{caller:?}");
    for ((id, target), expected) in page.into_iter().zip(expected) {
        let one = caller.access_on(&read, &READ, &EXPORT_SHARES, id, target).await.unwrap();
        assert_eq!(one.is_some(), expected, "{target:?} {caller:?}");
    }
}
