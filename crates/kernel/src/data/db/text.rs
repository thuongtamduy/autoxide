//! Narrowing a [`Find`] through the kernel's "contains" index of a text column (`search::text_index`: FTS5
//! `trigram` on SQLite, `pg_trgm` on Postgres). Used by the search engine in the database and by
//! [`TextSearch`](crate::search::TextSearch), which modules call for their own lists.

use super::handle::{Access as _, Handle};
use super::query::Find;
use super::record::{Cond, Record, Scope as _, tenant_filter};
use crate::error::Error;
use crate::search::text_index::{TextColumn, text_index};

impl<H: Handle, R: Record> Find<'_, H, R> {
    // Chuẩn bị câu để tìm dòng có cột `target` chứa `key` (dạng đã lưu của cột) qua chỉ mục "chứa" của kernel.
    // `scope`: điều kiện khách (và loại) của người gọi trên cùng bảng — việc chọn đường chỉ theo dòng của chính
    // khách, và trên SQLite câu con đọc chỉ mục cũng lọc theo nó (chốt chặn khách đòi mỗi lần dùng bảng có bộ lọc
    // khách riêng). Bộ lọc khách của handle luôn được thêm vào `scope` ở đây: người gọi quên nó thì việc chọn đường
    // vẫn chỉ xét dòng của chính khách. Trả về câu đã chuẩn bị và điều kiện "chứa" ở dạng chỉ mục phục vụ được khi
    // `narrow` chọn chỉ mục (dạng không đụng chỉ mục khi không); người gọi thêm điều kiện đó vào các hạng của mình.
    // Chỉ thu hẹp trên handle đọc; handle khác (transaction) giữ kế hoạch thường.
    pub(crate) async fn narrow_contains(
        mut self,
        target: TextColumn,
        key: &str,
        scope: Cond<R>,
    ) -> Result<(Self, Cond<R>, bool), Error> {
        // Thay `FROM` của câu bằng bảng con của bảng khác thì sai âm thầm: chỉ mục phải thuộc đúng bảng của record.
        if target.table != R::TABLE {
            return Err(Error::internal(format!(
                "the contains index of `{}` cannot narrow a query of `{}`",
                target.table,
                R::TABLE
            )));
        }
        let handle = self.handle;
        let scope = match handle.access().tenant().filter(|_| R::Scope::TENANT) {
            Some(tenant) => Cond::wrap(tenant_filter::<R>(tenant)).with(scope),
            None => scope,
        };
        let connection = handle.connection();
        let index = text_index(connection.backend());
        let indexed = match connection.read_pool() {
            Some(pool) => {
                self.narrowed = true;
                index
                    .narrow(
                        pool,
                        &mut self.statement,
                        target,
                        key,
                        scope.render(connection.backend()),
                    )
                    .await?
            }
            None => false,
        };
        Ok((self, Cond::wrap(index.contains(target, key, indexed)), indexed))
    }
}
