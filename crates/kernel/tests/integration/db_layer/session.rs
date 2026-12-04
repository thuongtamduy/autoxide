//! `db.sql` không đổi trạng thái của kết nối (phiên): kết nối về pool dùng chung, nên `SET …`, advisory lock cấp phiên,
//! `BEGIN` / `COMMIT` viết tay, `DO`, bảng tạm, `PRAGMA` / `ATTACH` bị chốt `db/sql/session.rs` từ chối trước khi gửi,
//! trên MỌI handle (đọc, đọc bản mới nhất, control-plane, transaction ghi) — cả SQLite và Postgres. Lỗ cũ: SQL viết tay
//! không cần `:tenant` (handle control-plane, mọi khách) gỡ được chốt chỉ đọc của pool đọc.

use autoxide_kernel::config::DatabaseBackend;

use super::*;

/// Lỗi đến từ chốt của `db.sql` (không phải lỗi cú pháp hay lỗi của database): câu không được gửi đi.
fn refused_by_guard<T: std::fmt::Debug>(result: Result<T, autoxide_kernel::error::Error>) -> bool {
    match result {
        Ok(value) => panic!("expected a refusal, got {value:?}"),
        Err(error) => {
            let message = error.to_string();
            message.contains("may not change the session")
                || message.contains("one statement per call")
        }
    }
}

const SESSION_CHANGES: &[&str] = &[
    "SET default_transaction_read_only = off",
    "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE",
    "SELECT set_config('default_transaction_read_only', 'off', false)",
    "SELECT pg_advisory_lock(42)",
    "SELECT pg_try_advisory_lock(42)",
    "RESET ALL",
    "DISCARD ALL",
    "BEGIN",
    "COMMIT",
    "PRAGMA query_only = 0",
    "ATTACH DATABASE 'other.sqlite' AS other",
    "DO 'BEGIN SET default_transaction_read_only = off; END'",
    "CREATE TEMP TABLE kernel_t_scratch (a integer)",
];

#[tokio::test]
async fn sql_doi_trang_thai_phien_bi_tu_choi_tren_moi_handle() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let everyone = all_tenants_for_tests(&database);
        let control = control_plane_for_tests(&database, "kernel");
        for text in SESSION_CHANGES {
            let read = everyone.read().sql(text).all::<(String,)>().await;
            assert!(refused_by_guard(read), "read: {text}");
            let latest = everyone.read_latest().sql(text).all::<(String,)>().await;
            assert!(refused_by_guard(latest), "read_latest: {text}");
            let global = control.read().sql(text).execute().await;
            assert!(refused_by_guard(global), "control plane: {text}");
            let tx = everyone.begin_write().await.unwrap();
            assert!(refused_by_guard(tx.sql(text).execute().await), "write transaction: {text}");
            tx.rollback().await.unwrap();
        }
        // Câu bị chặn trước khi gửi: pool đọc vẫn chỉ đọc, câu ghi vẫn bị database từ chối.
        let update = "UPDATE kernel_t_plan SET code = 'x'";
        assert!(everyone.read().sql(update).execute().await.is_err());
        assert!(everyone.read_latest().sql(update).execute().await.is_err());
        if database.backend() == DatabaseBackend::Postgres {
            for _ in 0..12 {
                let mode: Vec<(String,)> = control
                    .read()
                    .sql("SELECT current_setting('transaction_read_only')")
                    .all()
                    .await
                    .unwrap();
                assert_eq!(mode, vec![("on".to_owned(),)]);
            }
        }
    })
    .await
    .unwrap();
}

/// Khoá cấp transaction (chỉ sống tới hết transaction) thì được (Postgres).
#[tokio::test]
async fn sql_trong_transaction_duoc_khoa_cap_transaction() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        if database.backend() != DatabaseBackend::Postgres {
            return;
        }
        let everyone = all_tenants_for_tests(&database);
        let tx = everyone.begin_write().await.unwrap();
        let locked: Vec<(String,)> =
            tx.sql("SELECT pg_advisory_xact_lock(42)::text").all().await.unwrap();
        assert_eq!(locked.len(), 1);
        tx.commit().await.unwrap();
        // Khoá đã thả khi commit: transaction khác lấy lại được ngay.
        let tx = everyone.begin_write().await.unwrap();
        let again: Vec<(bool,)> =
            tx.sql("SELECT pg_try_advisory_xact_lock(42)").all().await.unwrap();
        assert_eq!(again, vec![(true,)]);
        tx.commit().await.unwrap();
    })
    .await
    .unwrap();
}
