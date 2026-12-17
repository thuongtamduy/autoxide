// Hợp đồng của `RelocateTable`: kernel gọi `copy_into` (bảng tự mở transaction ở đích qua `begin_target`) và
// `clean_from` (trong transaction kernel mở qua `begin_on`) của bảng, nhận đúng số dòng bảng trả về. Snapshot của
// nguồn mở được khi transaction ở đích (cùng database) đang mở.

use crate::db::SqlQueries as _;
use std::collections::HashSet;

use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use super::{RelocateTable, RelocationContext, RelocationKind, TableReport};
use crate::config::{ConfigReader, ConfigSource, DatabaseConfig};
use crate::database::Database;
use crate::db::AllTenantsTx;
use crate::error::Error;
use crate::tenancy::{OrgId, TenantId};

struct Handler;

#[async_trait::async_trait]
impl RelocateTable for Handler {
    async fn plan(&self, _context: &RelocationContext) -> Result<TableReport, Error> {
        Ok(TableReport::rows(0))
    }
    async fn copy_into(&self, context: &RelocationContext) -> Result<u64, Error> {
        // Đọc nguồn trong lúc transaction ở đích (bảng tự mở) đang mở (cùng database ở test này).
        let target = context.begin_target().await?;
        let snapshot = context.source_snapshot().await?;
        let rows: Vec<(i64,)> = snapshot.sql("SELECT CAST(1 AS BIGINT)").all().await?;
        snapshot.finish().await?;
        target.commit().await?;
        Ok(rows.len() as u64)
    }
    async fn clean_from(&self, _: &RelocationContext, _: &AllTenantsTx) -> Result<u64, Error> {
        Ok(2)
    }
}

fn context(database: &Database) -> RelocationContext {
    RelocationContext::new(
        Uuid::now_v7(),
        RelocationKind::Merge,
        TenantId::from_uuid(Uuid::now_v7()),
        TenantId::from_uuid(Uuid::now_v7()),
        database.clone(),
        database.clone(),
        OrgId::from_uuid(Uuid::now_v7()),
        HashSet::new(),
    )
}

#[tokio::test]
async fn kernel_goi_copy_into_va_clean_from_cua_bang() {
    TestDatabase::run(async |test| {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = DatabaseConfig::read(&mut reader);
        let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
        let context = context(&database);
        let handler: &dyn RelocateTable = &Handler;
        let copied = handler.copy_into(&context).await.unwrap();
        let transaction = RelocationContext::begin_on(&database).await.unwrap();
        let cleaned = handler.clean_from(&context, &transaction).await.unwrap();
        transaction.rollback().await.unwrap();
        assert_eq!((copied, cleaned), (1, 2));
    })
    .await
    .unwrap();
}

// Pool ghi chỉ một kết nối, transaction ở đích (cùng database ở test này) đang giữ nó: snapshot của nguồn vẫn mở được
// ngay, không giành kết nối ghi.
#[tokio::test]
async fn snapshot_nguon_khi_pool_ghi_mot_ket_noi() {
    TestDatabase::run(async |test| {
        let open = async |pairs: Vec<(&str, String)>| {
            let source = ConfigSource::from_pairs(pairs);
            let mut reader = ConfigReader::new(&source);
            let config = DatabaseConfig::read(&mut reader);
            Database::connect(&reader.finish(config).unwrap().0).await.unwrap()
        };
        let one = ("AUTOXIDE_DATABASE_WRITE_CONNECTIONS", "1".to_owned());
        let database = open(vec![("DATABASE_URL", test.url().to_owned()), one]).await;
        let context = context(&database);
        let target = RelocationContext::begin_on(&database).await.unwrap();
        let wait = std::time::Duration::from_secs(5);
        let snapshot = tokio::time::timeout(wait, context.source_snapshot()).await;
        let snapshot = snapshot.expect("the snapshot must not wait for the write pool").unwrap();
        let rows: Vec<(i64,)> = snapshot.sql("SELECT CAST(1 AS BIGINT)").all().await.unwrap();
        assert_eq!(rows.len(), 1);
        snapshot.finish().await.unwrap();
        target.rollback().await.unwrap();
    })
    .await
    .unwrap();
}
