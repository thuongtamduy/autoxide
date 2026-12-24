//! Số liệu tổng quan của module: API key chờ duyệt (khách bật `auth.api_keys.require_approval`).

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::{Figure, FigureSource, FigureValue};
use autoxide_kernel::tenancy::CallerScope;

use super::approval::PENDING;
use super::entity::KeyRow;
use crate::permissions::API_KEYS_APPROVE;

pub(crate) struct PendingKeys;

#[autoxide_kernel::async_trait]
impl FigureSource for PendingKeys {
    fn figure(&self) -> Figure {
        Figure::count("auth.pending_api_keys", "API keys waiting for approval", API_KEYS_APPROVE)
            .screen("settings.api_keys")
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        let read = scope.tenant().db().read();
        let pending = read.find::<KeyRow>().filter(KeyRow::STATUS.eq(PENDING.to_owned()));
        Ok(FigureValue::Count(pending.count().await?))
    }
}
