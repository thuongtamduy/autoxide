//! Khoá dữ liệu khi xoá hẳn khách: khoá của bảng giữ lại (`Manifest::retained_keys`) được bọc lại bằng khoá bản cài
//! trước khi huỷ khoá của khách, nên dòng giữ lại vẫn mở được; khoá khác bị xoá, và bản sao cũ của nó (như trong bản
//! backup) không mở được nữa. Chạy trên cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{Plan, Table, prelude::*};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::security::{DataKeys, KeyKind};
use autoxide_testkit::{TestApp, TestDatabase, all_tenants};
use serde_json::json;
use uuid::Uuid;

const SECRET: &str = "q8Vt0m3nYc2Lw9Rk5Jx1Hb7Df4Gs6Pa0Ze2Ui8Oy";
/// Purpose của khoá niêm phong chứng từ (giữ lại khi xoá khách).
const DOCS: &str = "vault.docs";
/// Purpose của khoá dữ liệu thường (huỷ cùng khách).
const NOTES: &str = "vault.notes";

struct Vault;

impl Module for Vault {
    fn manifest(&self) -> Manifest {
        Manifest::new("vault", "Test module with a retained table of sealed documents.")
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_create_vault",
                    |plan: &mut Plan| {
                        plan.create_table(
                            Table::new("vault_docs")
                                .column(schema::uuid("tenant_id"))
                                .column(schema::uuid("id"))
                                .column(schema::text("body"))
                                .primary_key(["tenant_id", "id"]),
                        );
                        plan.create_table(
                            Table::new("vault_notes")
                                .column(schema::uuid("tenant_id"))
                                .column(schema::uuid("id"))
                                .column(schema::text("body"))
                                .primary_key(["tenant_id", "id"]),
                        );
                    },
                    |plan: &mut Plan| {
                        plan.drop_table("vault_notes");
                        plan.drop_table("vault_docs");
                    },
                )]
            })
            .retained_tables(["vault_docs"])
            .retained_keys([DOCS])
    }

    fn start(&mut self, _context: &mut StartContext<'_>) -> Result<(), Error> {
        Ok(())
    }
}

/// Thư mục tạm cho kho khoá, xoá khi hết test.
struct Scratch(std::path::PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Mọi dòng khoá (id, purpose, sealed_key, wrapped_with) của khách `tenant`.
async fn key_rows(
    database: &Database,
    tenant: TenantId,
) -> Vec<(Uuid, String, String, Option<String>)> {
    // tenant-scope: test đọc khoá của một khách nêu rõ ở câu.
    all_tenants(database)
        .read_latest()
        .sql(
            "SELECT id, purpose, sealed_key, wrapped_with FROM kernel_data_keys \
             WHERE tenant_id = :owner ORDER BY id",
        )
        .bind("owner", tenant.as_uuid())
        .all()
        .await
        .unwrap()
}

#[tokio::test]
async fn xoa_khach_giu_khoa_cua_bang_giu_lai_va_huy_khoa_khac() {
    TestDatabase::run(async |test| {
        let store =
            Scratch(std::env::temp_dir().join(format!("autoxide-keys-{}", Uuid::now_v7())));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_SECRET_KEY", SECRET)
            .setting("AUTOXIDE_KEY_STORE", store.0.to_str().unwrap())
            .module(Vault)
            .tenant("a")
            .user(
                "platform",
                1,
                &["kernel.tenants.read", "kernel.tenants.manage", "kernel.tenants.delete"],
            )
            .build()
            .await
            .unwrap();
        let keys: Arc<DataKeys> = app.api::<DataKeys>().unwrap();
        let a = app.tenant("a").await.unwrap();
        let database = a.database().clone();
        let on = keys.for_tenant(&a);
        // Hai khoá cho chứng từ (một đã nghỉ) và một khoá dữ liệu thường.
        let old_doc = on.active(DOCS, KeyKind::Data).await.unwrap();
        let doc = on.rotate(DOCS, KeyKind::Data, None).await.unwrap();
        let index = on.active(DOCS, KeyKind::Index).await.unwrap();
        let note = on.active(NOTES, KeyKind::Data).await.unwrap();
        let write = all_tenants(&database).begin_write().await.unwrap();
        for table in ["vault_docs", "vault_notes"] {
            write
                .sql(&format!("INSERT INTO {table} (tenant_id, id, body) VALUES (:t, :id, 'x')"))
                .bind("t", a.id().as_uuid())
                .bind("id", Uuid::now_v7())
                .execute()
                .await
                .unwrap();
        }
        write.commit().await.unwrap();
        // Dòng khoá dữ liệu thường như nằm trong một bản backup cũ.
        let backup =
            key_rows(&database, a.id()).await.into_iter().find(|row| row.1 == NOTES).unwrap();

        let answer = app
            .patch(&format!("/api/v1/kernel/tenants/{}", a.id().as_uuid()))
            .token("platform")
            .json(json!({"status": "suspended"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 200, "{}", answer.text());
        let answer = app
            .post(&format!("/api/v1/kernel/tenants/{}/erase", a.id().as_uuid()))
            .token("platform")
            .json(json!({"confirm": "a", "reason": "Closing the account"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 200, "{}", answer.text());

        // Còn đúng khoá của chứng từ, bọc bằng khoá bản cài; bảng giữ lại còn dòng, bảng thường không.
        let left = key_rows(&database, a.id()).await;
        assert_eq!(left.len(), 3, "{left:?}");
        assert!(left.iter().all(|row| row.1 == DOCS && row.3.as_deref() == Some("installation")));
        // Khoá của khách đã huỷ mà khoá chứng từ vẫn mở được, đúng khoá cũ (kể cả khoá đã nghỉ và khoá chỉ mục).
        let opened = keys.all(&database, a.id(), DOCS, KeyKind::Data).await.unwrap();
        let pairs: Vec<(Uuid, [u8; 32], bool)> =
            opened.iter().map(|key| (key.id(), *key.bytes(), key.is_retired())).collect();
        assert_eq!(
            pairs,
            vec![(old_doc.id(), *old_doc.bytes(), true), (doc.id(), *doc.bytes(), false)]
        );
        let opened = keys.all(&database, a.id(), DOCS, KeyKind::Index).await.unwrap();
        assert_eq!(opened.iter().map(|key| *key.bytes()).collect::<Vec<_>>(), [*index.bytes()]);
        assert!(keys.all(&database, a.id(), NOTES, KeyKind::Data).await.unwrap().is_empty());
        // Lùi migration thêm cột `wrapped_with` khi còn khoá đã bọc lại: từ chối (khoá sẽ không mở được nữa).
        let refused =
            app.modules().migrator().unwrap().down(&database, "kernel", 1).await.unwrap_err();
        assert!(refused.to_string().contains("retained tables"), "{refused}");
        for (table, kept) in [("vault_docs", 1), ("vault_notes", 0)] {
            // tenant-scope: test đếm dòng của một khách nêu rõ ở câu.
            let rows: Vec<(i64,)> = all_tenants(&database)
                .read_latest()
                .sql(&format!("SELECT COUNT(id) FROM {table} WHERE tenant_id = :t"))
                .bind("t", a.id().as_uuid())
                .all()
                .await
                .unwrap();
            assert_eq!(rows[0].0, kept, "{table}");
        }

        // Dòng khoá thường khôi phục từ bản backup: khoá của khách đã huỷ, không mở được.
        let write = all_tenants(&database).begin_write().await.unwrap();
        write
            .sql(
                "INSERT INTO kernel_data_keys (id, tenant_id, purpose, kind, sealed_key, created_at) \
                 VALUES (:id, :t, :p, 'data', :s, :at)",
            )
            .bind("id", backup.0)
            .bind("t", a.id().as_uuid())
            .bind("p", NOTES.to_owned())
            .bind("s", backup.2)
            .bind("at", autoxide_kernel::time::Timestamp::now())
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        assert!(keys.all(&database, a.id(), NOTES, KeyKind::Data).await.is_err());
        let _ = note;
    })
    .await
    .unwrap();
}

/// Module chỉ giữ được khoá của chính nó: khai purpose của module khác, hay giữ khoá mà không có bảng giữ lại, là lỗi
/// khởi động.
#[tokio::test]
async fn module_chi_giu_duoc_khoa_cua_chinh_no() {
    struct Greedy(&'static str, bool);

    impl Module for Greedy {
        fn manifest(&self) -> Manifest {
            let manifest = Manifest::new("greedy", "Test module.").retained_keys([self.0]);
            if self.1 { manifest.retained_tables(["greedy_docs"]) } else { manifest }
        }

        fn start(&mut self, _context: &mut StartContext<'_>) -> Result<(), Error> {
            Ok(())
        }
    }

    TestDatabase::run(async |test| {
        for (purpose, tables, wanted) in [
            ("auth.secret", true, "of another module"),
            ("kernel.audit_chain", true, "of another module"),
            ("greedy.docs", false, "declares no retained table"),
        ] {
            let built = TestApp::builder(test).module(Greedy(purpose, tables)).build().await;
            let error = built.err().map(|error| error.to_string()).unwrap_or_default();
            assert!(error.contains(wanted), "{purpose}: {error}");
        }
    })
    .await
    .unwrap();
}
