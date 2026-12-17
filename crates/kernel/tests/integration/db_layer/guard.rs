//! Chốt chặn khách lúc chạy trên handle của khách, cả SQLite và Postgres.

use super::*;

// Chốt chặn lúc chạy: câu chạy trên handle của khách mà chạm bảng cấp khách không lọc
// theo khách bị từ chối trước khi tới database, dù câu dựng bằng đường nào — SQL viết tay mà `:tenant` chỉ nằm trong
// comment, câu ghi lọc theo khách khác. Câu đúng vẫn chạy; dữ liệu không đổi. (Câu SeaORM không chạy được trên handle
// — doctest `compile_fail` ở `db::Read`; câu của kernel qua `Executor` — test đơn vị ở `handle.rs`.)
#[tokio::test]
async fn chot_chan_luc_chay_tu_choi_cau_thieu_khach() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        seed(&a, &b).await;
        let read = a.db().read();

        // SQL viết tay: rào chữ `:tenant` cũ cho qua vì thấy chữ đó; chốt mới thấy nó nằm trong comment.
        let commented = read
            .sql("SELECT id FROM kernel_t_line -- AND tenant_id = :tenant\n")
            .all::<(Uuid,)>()
            .await
            .unwrap_err();
        assert_eq!(commented.code(), "internal_error");

        // Ghi trên handle của A: xoá không lọc khách hay lọc theo khách khác bị chặn; dòng của khách B còn nguyên.
        let count_of_b = async || -> Vec<(i64,)> {
            b.db().read().sql("SELECT COUNT(*) FROM kernel_t_line WHERE tenant_id = :tenant").all().await.unwrap()
        };
        let before = count_of_b().await;
        let tx = a.db().begin_write().await.unwrap();
        assert!(tx.sql("DELETE FROM kernel_t_line").execute().await.is_err());
        // Lọc theo khách khác cũng bị chặn: handle của A chỉ chạy câu gắn khách A.
        assert!(tx.sql("DELETE FROM kernel_t_line WHERE tenant_id = :other").bind("other", b.id().as_uuid()).execute().await.is_err());
        // Bộ câu dò của kiểm độc lập (mỗi lần dùng bảng cần vế lọc riêng): chạy thật trên handle, đều bị chặn.
        let probes = [
            "UPDATE kernel_t_line SET amount_minor = (SELECT MAX(amount_minor) FROM kernel_t_line) WHERE tenant_id = :tenant",
            "SELECT a.id FROM kernel_t_line a JOIN kernel_t_line b ON b.account_id = a.account_id WHERE a.tenant_id = :tenant",
            "SELECT id FROM kernel_t_line WHERE tenant_id = :tenant UNION SELECT id FROM kernel_t_line",
            "SELECT id FROM kernel_t_line WHERE tenant_id = :tenant AND account_id IN (SELECT account_id FROM kernel_t_line)",
            "SELECT id FROM kernel_t_line l WHERE l.tenant_id = :tenant AND EXISTS (SELECT 1 FROM kernel_t_line m WHERE m.id = l.id)",
            "INSERT INTO kernel_t_line (id, tenant_id, account_id, side, amount_minor, effective_date) \
             SELECT id, :tenant, account_id, side, amount_minor, effective_date FROM kernel_t_line",
            // Gán `tenant_id` trong SET không phải lọc: câu này kéo dòng của khách khác về khách A.
            "UPDATE kernel_t_line SET tenant_id = :tenant WHERE amount_minor > 0",
            // Chiều ngược lại: lọc đúng khách A nhưng gán `tenant_id` = khách B — đẩy dòng của A sang B.
            "UPDATE kernel_t_line SET tenant_id = :other WHERE tenant_id = :tenant",
        ];
        for probe in probes {
            let mut statement = tx.sql(probe);
            if probe.contains(":other") {
                statement = statement.bind("other", b.id().as_uuid());
            }
            let error = statement.execute().await.unwrap_err();
            assert_eq!(error.code(), "internal_error", "let through: {probe}");
        }
        tx.rollback().await.unwrap();
        assert_eq!(count_of_b().await, before);
    })
    .await
    .unwrap();
}
