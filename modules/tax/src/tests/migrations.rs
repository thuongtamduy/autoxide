//! Migration của `tax`: tên đã phát hành, chỉ mục duy nhất của gói, và khứ hồi down → up ra đúng schema cũ (trên
//! database test đang chọn). Chỉ khẳng định hành vi đang có.

use super::*;
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::schema_snapshot_where;

#[tokio::test]
async fn migration_khu_hoi_ra_dung_schema() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(crate::module()).build().await.unwrap();
        let database = app.database();
        let tax_tables = |name: &str| name.starts_with("tax_") && !name.ends_with("_migrations");
        let before = schema_snapshot_where(database, tax_tables).await.unwrap();
        let packs = before.tables.iter().find(|table| table.name == "tax_packs").unwrap();
        let unique = packs
            .indexes
            .iter()
            .find(|index| index.name == "tax_packs_code_version_unique")
            .unwrap();
        assert!(unique.unique);
        assert_eq!(unique.columns, ["code", "version"]);

        let all = crate::migration::all();
        let steps = u32::try_from(all.len()).unwrap();
        let migrator = Migrator::new(vec![ModuleMigrations::new("tax", all)]).unwrap();
        let names: Vec<String> =
            migrator.status(database).await.unwrap().into_iter().map(|state| state.name).collect();
        assert_eq!(names.first().map(String::as_str), Some("m0001_create_tax"));
        assert!(names.iter().any(|name| name == "m0007_profile_tax_resident"), "{names:?}");

        // Lùi đúng một bước (m0007): cột `tax_resident` mất; tiến lại thì có.
        let resident = |snapshot: &autoxide_testkit::SchemaSnapshot| {
            snapshot.tables.iter().find(|table| table.name == "tax_profiles").is_some_and(|table| {
                table.columns.iter().any(|column| column.name == "tax_resident")
            })
        };
        assert!(resident(&before));
        migrator.down(database, "tax", 1).await.unwrap();
        assert!(!resident(&schema_snapshot_where(database, tax_tables).await.unwrap()));
        migrator.up(database).await.unwrap();

        migrator.down(database, "tax", steps).await.unwrap();
        let empty = schema_snapshot_where(database, tax_tables).await.unwrap();
        assert!(empty.table_names().is_empty(), "{:?}", empty.table_names());
        migrator.up(database).await.unwrap();
        let after = schema_snapshot_where(database, tax_tables).await.unwrap();
        assert_eq!(after, before);
    })
    .await
    .unwrap();
}
