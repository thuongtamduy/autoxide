//! Tìm kiếm chung (`GET /api/v1/kernel/find`): file còn sống có tên chứa mọi từ tìm, cùng cách khớp và cùng tập file với
//! `GET /api/v1/files?q=` — file của mình; có `files.manage` thì của mọi người trong khách.

use autoxide_kernel::access::Permission;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::find::{FinderSource, Found, SearchQuery};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::CallerScope;

use crate::entity::{FileRow, NO_OWNER};
use crate::filter::NAME_SEARCH;
use crate::permissions::{FILES_MANAGE, FILES_UPLOAD};

pub(crate) struct Files;

#[autoxide_kernel::async_trait]
impl FinderSource for Files {
    fn kind(&self) -> &'static str {
        "files.file"
    }

    // Một nguồn khai được một quyền. Người chỉ có `files.manage` (không `files.upload`) không được hỏi ở đây, dùng danh sách.
    fn permission(&self) -> Permission {
        FILES_UPLOAD
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        // Chuỗi rỗng khớp mọi file (`TextSearch::page`).
        if query.text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let principal = scope.principal();
        let read = scope.tenant().db().read();
        let mut files = read.find::<FileRow>();
        // `require`, không `has`: quyền bị đánh dấu nhạy cảm mà phiên chưa xác nhận lại thì coi như chưa có — ô tìm chung
        // không có chỗ để hỏi, và file của mình vẫn tìm được.
        if principal.require(&FILES_MANAGE).is_err() {
            if principal.user_id() == NO_OWNER {
                return Ok(Vec::new());
            }
            files = files.filter(FileRow::OWNER_ID.eq(principal.user_id()));
        }
        let page = PageRequest::first(u32::from(query.limit), Order::Desc);
        let found = NAME_SEARCH.page(files, Some(&query.text), &page).await?;
        Ok(found
            .data
            .into_iter()
            .map(|file| Found::new(file.id, file.name).subtitle(file.content_type))
            .collect())
    }
}

#[cfg(test)]
#[path = "find_tests.rs"]
mod tests;
