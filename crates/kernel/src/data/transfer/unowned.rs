//! Tables that hold rows but belong to none of the modules a copy takes: a backup or a copy would leave them
//! behind without a word.

// Vì sao cần: bản backup / bản chép chỉ dựng được schema của module mà chương trình này biết (migration của nó),
// nên bảng của module đã gỡ khỏi binary (hay bảng ai đó tự tạo trong cùng database) không đi theo. Trước đây lệnh
// vẫn báo "thành công" — người vận hành tưởng có đủ dữ liệu. Hàm này cho bên gọi biết để từ chối hay cảnh báo.

use crate::database::Database;

use super::{CopiedTable, TransferError, after_prefix, all_tables, count};

/// The tables of `database` (read on the main connection, not a lagging replica) that hold rows and that no
/// module of `modules` owns (by the `<module>_` prefix), in creation order, with their row count. Empty tables and
/// migration history tables (`<name>_migrations`) are left out: dropping them loses no data.
pub async fn unowned_tables(
    database: &Database,
    modules: &[&str],
) -> Result<Vec<CopiedTable>, TransferError> {
    let connection = database.fresh_connection();
    let mut unowned = Vec::new();
    for table in all_tables(connection).await? {
        let owned = modules.iter().any(|module| after_prefix(&table, module).is_some());
        if owned || table.ends_with("_migrations") {
            continue;
        }
        let rows = count(connection, &table).await?;
        if rows > 0 {
            unowned.push(CopiedTable::new(table, rows));
        }
    }
    Ok(unowned)
}
