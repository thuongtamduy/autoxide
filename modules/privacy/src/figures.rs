//! Số liệu tổng quan của module: yêu cầu về dữ liệu cá nhân chưa đóng và sự cố chưa đóng, hai việc có hạn luật định.
//! Permission không theo đơn vị nên kernel chỉ hỏi cho người giữ nó ở nút gốc, như danh sách tương ứng (`staff`).

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::{Figure, FigureSource, FigureValue};
use autoxide_kernel::tenancy::CallerScope;

use crate::breaches::{CONTAINED, OPEN};
use crate::entity::{Breach, Request};
use crate::permissions::{BREACHES_READ, REQUESTS_READ};
use crate::service::staff;

pub(crate) struct OpenRequests;

#[autoxide_kernel::async_trait]
impl FigureSource for OpenRequests {
    fn figure(&self) -> Figure {
        Figure::count("privacy.open_requests", "Open personal data requests", REQUESTS_READ)
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        staff(scope.principal(), &REQUESTS_READ)?;
        let read = scope.tenant().db().read();
        let open = read.find::<Request>().filter(Request::CLOSED_AT.is_null());
        Ok(FigureValue::Count(open.count().await?))
    }
}

pub(crate) struct OpenBreaches;

#[autoxide_kernel::async_trait]
impl FigureSource for OpenBreaches {
    fn figure(&self) -> Figure {
        Figure::count("privacy.open_breaches", "Open personal data breaches", BREACHES_READ)
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        staff(scope.principal(), &BREACHES_READ)?;
        let read = scope.tenant().db().read();
        let open = read
            .find::<Breach>()
            .filter(Breach::STATUS.is_in([OPEN.to_owned(), CONTAINED.to_owned()]));
        Ok(FigureValue::Count(open.count().await?))
    }
}
