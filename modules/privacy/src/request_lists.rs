//! Danh sách yêu cầu của chủ thể dữ liệu: của nhân sự (lọc, sắp theo hạn) và của chính người gọi. Mỗi cách lọc + sắp
//! có index khớp (`m0012_request_lists`).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Order, Page, PageRequest, SortChoicePageQuery};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entity::Request;
use crate::permissions::REQUESTS_READ;
use crate::requests::STATUSES;
use crate::rules::KINDS;
use crate::service::{PrivacyService, invalid, one_of, staff};

/// Bộ lọc và cách sắp danh sách của nhân sự (chưa kiểm: service kiểm, gom mọi lỗi một lần).
#[derive(Debug, Clone, Default)]
pub(crate) struct RequestFilter {
    pub status: Option<String>,
    pub user_id: Option<Uuid>,
    pub kind: Option<String>,
    pub assignee_id: Option<Uuid>,
    /// Chỉ yêu cầu còn mở có hạn thực hiện trước mốc này (bây giờ: đã quá hạn; vài ngày tới: sắp quá hạn).
    pub due_before: Option<Timestamp>,
    /// `received` (mặc định, mới trước) hay `due` (hạn thực hiện, gần nhất trước).
    pub sort: Option<String>,
}

/// Cách sắp danh sách yêu cầu của nhân sự.
const SORTS: [&str; 2] = ["received", "due"];

impl PrivacyService {
    /// Một trang yêu cầu của mọi người: mới nhận trước theo mặc định, hay hạn gần nhất trước (`sort = due`). Cần
    /// `privacy.requests.read` ở nút gốc. Mỗi cách lọc + sắp có index khớp (`m0012_request_lists`).
    pub(crate) async fn list_requests(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: RequestFilter,
        page: SortChoicePageQuery,
    ) -> Result<Page<Request>, Error> {
        staff(principal, &REQUESTS_READ)?;
        let mut problems = Vec::new();
        if let Some(status) = &filter.status {
            one_of(&mut problems, "status", status, &STATUSES);
        }
        if let Some(kind) = &filter.kind {
            one_of(&mut problems, "kind", kind, &KINDS);
        }
        let sort = filter.sort.as_deref().unwrap_or("received");
        one_of(&mut problems, "sort", sort, &SORTS);
        // Hạn: gần nhất trước; lúc nhận (ID là UUIDv7): mới nhất trước.
        let by_due = sort == "due";
        let page = match page.into_request(if by_due { Order::Asc } else { Order::Desc }) {
            Ok(page) => page,
            Err(error) => {
                return Err(problems
                    .into_iter()
                    .fold(error, |error, field| error.with_field(field)));
            }
        };
        invalid(problems)?;
        let read = tenant.db().read();
        let mut find = read.find::<Request>();
        if let Some(user) = filter.user_id {
            find = find.filter(Request::USER_ID.eq(user));
        }
        if let Some(status) = filter.status {
            find = find.filter(Request::STATUS.eq(status));
        }
        if let Some(kind) = filter.kind {
            find = find.filter(Request::KIND.eq(kind));
        }
        if let Some(assignee) = filter.assignee_id {
            find = find.filter(Request::ASSIGNEE_ID.eq(Some(assignee)));
        }
        if let Some(before) = filter.due_before {
            find = find.filter(Request::CLOSED_AT.is_null()).filter(Request::DUE_AT.lt(before));
        }
        if by_due {
            find.page_by(Request::DUE_AT, |request| request.due_at, Request::ID, &page).await
        } else {
            find.page(Request::ID, &page).await
        }
    }

    /// Một trang của cả sổ yêu cầu theo thứ tự nhận, không lọc (bản xuất CSV). Cùng quyền với [`Self::list_requests`].
    pub(crate) async fn requests_received(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Request>, Error> {
        staff(principal, &REQUESTS_READ)?;
        tenant.db().read().find::<Request>().page(Request::ID, page).await
    }

    /// Một trang yêu cầu của chính người gọi.
    pub(crate) async fn list_own_requests(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Request>, Error> {
        tenant
            .db()
            .read()
            .find::<Request>()
            .filter(Request::USER_ID.eq(principal.user_id()))
            .page(Request::ID, page)
            .await
    }
}
