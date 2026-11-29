// Đường chuyển của `RelocateTable` (D-20261129-relocate-table-handles): kernel gọi `copy_into` / `clean_from`;
// bảng cài hàm cũ `copy` / `clean` vẫn chạy qua mặc định, bảng không cài hàm nào báo lỗi rõ. Snapshot của nguồn mở
// được khi transaction ở đích (cùng database) đang mở.

use std::collections::HashSet;

use autoxide_testkit::TestDatabase;
use sea_orm::DatabaseTransaction;
use uuid::Uuid;

use super::{RelocateTable, RelocationContext, RelocationKind, TableReport};
use crate::config::{ConfigReader, ConfigSource, DatabaseConfig};
use crate::database::Database;
use crate::db::{AllTenantsTx, Queries as _};
use crate::error::Error;
use crate::tenancy::{OrgId, TenantId};

struct Old;
struct New;
struct Neither;

// Bảng viết theo hợp đồng cũ (chỉ `copy` / `clean`, nay deprecated): vẫn chạy qua mặc định của hàm mới.
#[allow(deprecated)]
#[async_trait::async_trait]
impl RelocateTable for Old {
    async fn plan(&self, _context: &RelocationContext) -> Result<TableReport, Error> {
        Ok(TableReport::rows(0))
    }
    async fn copy(&self, _: &RelocationContext, _: &DatabaseTransaction) -> Result<u64, Error> {
        Ok(7)
    }
    async fn clean(&self, _: &RelocationContext, _: &DatabaseTransaction) -> Result<u64, Error> {
        Ok(3)
    }
}

#[async_trait::async_trait]
impl RelocateTable for New {
    async fn plan(&self, _context: &RelocationContext) -> Result<TableReport, Error> {
        Ok(TableReport::rows(0))
    }
    async fn copy_into(&self, context: &RelocationContext, _: &AllTenantsTx) -> Result<u64, Error> {
        // Đọc nguồn trong lúc transaction ở đích đang mở (cùng database ở test này).
        let snapshot = context.source_snapshot().await?;
        let rows: Vec<(i64,)> = snapshot.sql("SELECT CAST(1 AS BIGINT)").all().await?;
        snapshot.finish().await?;
        Ok(rows.len() as u64)
    }
    async fn clean_from(&self, _: &RelocationContext, _: &AllTenantsTx) -> Result<u64, Error> {
        Ok(2)
    }
}

#[async_trait::async_trait]
impl RelocateTable for Neither {
    async fn plan(&self, _context: &RelocationContext) -> Result<TableReport, Error> {
        Ok(TableReport::rows(0))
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
        crate::transfer::TenantTables::empty(),
    )
}

#[tokio::test]
async fn ham_moi_ham_cu_va_khong_cai_ham_nao() {
    TestDatabase::run(async |test| {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = DatabaseConfig::read(&mut reader);
        let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
        let context = context(&database);
        // (bảng, số dòng chép / xoá mong đợi; `None`: lỗi).
        type Case<'a> = (&'a dyn RelocateTable, Option<(u64, u64)>);
        let handlers: [Case<'_>; 3] =
            [(&Old, Some((7, 3))), (&New, Some((1, 2))), (&Neither, None)];
        for (handler, expected) in handlers {
            let transaction = RelocationContext::begin_on(&database).await.unwrap();
            let copied = handler.copy_into(&context, &transaction).await;
            let cleaned = handler.clean_from(&context, &transaction).await;
            transaction.rollback().await.unwrap();
            match expected {
                Some(counts) => assert_eq!((copied.unwrap(), cleaned.unwrap()), counts),
                None => {
                    assert!(format!("{:?}", copied.unwrap_err()).contains("copy_into"));
                    assert!(format!("{:?}", cleaned.unwrap_err()).contains("clean_from"));
                }
            }
        }
    })
    .await
    .unwrap();
}

// Pool ghi chỉ một kết nối, transaction ở đích đang giữ nó: snapshot của nguồn vẫn mở được ngay (không giành kết nối
// ghi). Postgres có bản sao đọc thì snapshot phải qua pool ghi: báo lỗi rõ ngay, không chờ tới hết thời gian chờ.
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
        let database = open(vec![("DATABASE_URL", test.url().to_owned()), one.clone()]).await;
        let context = context(&database);
        let target = RelocationContext::begin_on(&database).await.unwrap();
        let wait = std::time::Duration::from_secs(5);
        let snapshot = tokio::time::timeout(wait, context.source_snapshot()).await;
        let snapshot = snapshot.expect("the snapshot must not wait for the write pool").unwrap();
        let rows: Vec<(i64,)> = snapshot.sql("SELECT CAST(1 AS BIGINT)").all().await.unwrap();
        assert_eq!(rows.len(), 1);
        snapshot.finish().await.unwrap();
        target.rollback().await.unwrap();

        if database.backend() == crate::config::DatabaseBackend::Postgres {
            let replica = open(vec![
                ("DATABASE_URL", test.url().to_owned()),
                ("DATABASE_READ_URL", test.url().to_owned()),
                one,
            ])
            .await;
            let context = super::RelocationContext::new(
                Uuid::now_v7(),
                RelocationKind::Merge,
                TenantId::from_uuid(Uuid::now_v7()),
                TenantId::from_uuid(Uuid::now_v7()),
                replica.clone(),
                replica.clone(),
                OrgId::from_uuid(Uuid::now_v7()),
                HashSet::new(),
                crate::transfer::TenantTables::empty(),
            );
            let target = RelocationContext::begin_on(&replica).await.unwrap();
            let refused = tokio::time::timeout(wait, context.source_snapshot()).await;
            let error = refused.expect("refused at once, not after the pool timeout").unwrap_err();
            assert!(
                format!("{error:?}").contains("AUTOXIDE_DATABASE_WRITE_CONNECTIONS"),
                "{error:?}"
            );
            target.rollback().await.unwrap();
        }
    })
    .await
    .unwrap();
}
