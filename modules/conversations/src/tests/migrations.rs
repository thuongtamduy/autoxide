//! Migration `m0010_voice_line_zone`: bỏ cột `utc_offset_minutes` của đường dây; lùi rồi tiến lại ra đúng schema
//! (trên database test đang chọn; gate chạy cả SQLite và Postgres).

use super::*;
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::schema_snapshot_where;

#[tokio::test]
async fn migration_bo_do_lech_khu_hoi_ra_dung_schema() {
    TestDatabase::run(async |test| {
        let h = harness(test).await;
        let database = h.app.database();
        let tables =
            |name: &str| name.starts_with("conversations_") && !name.ends_with("_migrations");
        let before = schema_snapshot_where(database, tables).await.unwrap();
        let lines =
            before.tables.iter().find(|table| table.name == "conversations_voice_lines").unwrap();
        assert!(lines.columns.iter().all(|column| column.name != "utc_offset_minutes"));

        let all = crate::migration::all();
        assert_eq!(
            all.iter()
                .map(|m| m.name().to_owned())
                .filter(|n| n == "m0010_voice_line_zone")
                .count(),
            1
        );
        let migrator = Migrator::new(vec![ModuleMigrations::new("conversations", all)]).unwrap();
        // Lùi tới trước m0010: cột độ lệch trở lại.
        let names: Vec<String> =
            migrator.status(database).await.unwrap().into_iter().map(|state| state.name).collect();
        let position = names.iter().position(|name| name == "m0010_voice_line_zone").unwrap();
        let steps = u32::try_from(names.len() - position).unwrap();
        migrator.down(database, "conversations", steps).await.unwrap();
        let old = schema_snapshot_where(database, tables).await.unwrap();
        let lines =
            old.tables.iter().find(|table| table.name == "conversations_voice_lines").unwrap();
        assert!(lines.columns.iter().any(|column| column.name == "utc_offset_minutes"));
        migrator.up(database).await.unwrap();
        let after = schema_snapshot_where(database, tables).await.unwrap();
        assert_eq!(after, before);
    })
    .await
    .unwrap();
}
