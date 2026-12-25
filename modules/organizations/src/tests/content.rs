//! Tên đơn vị, nhóm cho bộ quét nội dung: khai đủ, nạp đủ, chỉ người xem được đơn vị mới thấy. Cả SQLite và Postgres.

use autoxide_kernel::access::{Grant, Principal};
use autoxide_kernel::unstable::content::Want;

use super::*;

#[tokio::test]
async fn khai_du_nap_du_dung_nhanh() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder.user("groups", 9, &["organizations.groups.manage"])).await;
        assert_eq!(app.undeclared_content("organizations"), Vec::<String>::new());
        let tree = tree(&app).await;
        let named = json!({"name": "Cửa hàng 7", "code": "CH7", "unit_type": "store", "parent_id": tree.r1});
        let unit = id(&expect(&app, "POST", "/units", "admin", Some(named), StatusCode::CREATED).await);
        let group = json!({"name": "Miền Bắc", "description": "Để báo cáo"});
        let group = id(&expect(&app, "POST", "/groups", "groups", Some(group), StatusCode::CREATED).await);
        let tenant = app.default_tenant();
        let missing = app.unloaded_content(&tenant, "organizations").await.unwrap();
        assert_eq!(missing, Vec::<String>::new());

        let contents = app.modules().contents();
        let load = async |kind: &str, id: &str| {
            let ids = [Uuid::parse_str(id).unwrap()];
            contents.load(&tenant, kind, &ids, Want::Texts).await.unwrap().remove(0)
        };
        let unit = load("organizations.unit", &unit).await;
        let texts: Vec<&str> = unit.texts.iter().map(|text| text.text.as_str()).collect();
        assert_eq!(texts, ["Cửa hàng 7", "CH7"]);
        assert_eq!(contents.outside("organizations.unit", &unit), None);
        let group = load("organizations.group", &group).await;
        let may = async |at: &str, kind: &str, record| {
            let grant = Grant::new(org(at), Scope::Subtree);
            let who = Principal::with_grants(
                Uuid::from_u128(5),
                [("organizations.units.read".to_owned(), grant)],
            );
            contents.may_read(&tenant, &who, kind, record).await.unwrap()
        };
        assert!(may(&tree.r1, "organizations.unit", &unit).await);
        assert!(!may(&tree.r2, "organizations.unit", &unit).await, "nhánh khác");
        // Nhóm là của cả khách.
        assert!(may(&root(), "organizations.group", &group).await);
        assert!(!may(&tree.r1, "organizations.group", &group).await);
    })
    .await
    .unwrap();
}
