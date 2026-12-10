//! Nguồn gợi ý tìm của `organizations` (`SuggestSource` của kernel; module nào phục vụ ô tìm công khai thì gom):
//! cửa hàng công khai của khách, đúng tập `GET /api/v1/organizations/public/stores` (hồ sơ công
//! khai, nút đang hoạt động). Số cửa hàng của một khách nhỏ nên lọc trong ứng dụng.
//! Khớp theo từ / đầu từ như mọi ô tìm (`search::TextQuery`); tên khớp đúng dấu trước, rồi theo tầng khớp.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::search;
use autoxide_kernel::unstable::suggest::{SuggestSource, Suggestion};
use autoxide_kernel::unstable::tenancy::Site;

use crate::service::OrgService;

/// Cửa hàng công khai. `context` là địa chỉ ngắn (phường / xã, tỉnh); website mở cửa hàng theo `id`.
pub(crate) struct Stores(pub(crate) Arc<OrgService>);

#[autoxide_kernel::async_trait]
impl SuggestSource for Stores {
    fn kind(&self) -> &'static str {
        "organizations.store"
    }

    async fn suggest(
        &self,
        tenant: &TenantContext,
        _site: &Site,
        _locale: &str,
        q: &str,
        limit: u16,
    ) -> Result<Vec<Suggestion>, Error> {
        let Some(query) = search::TextQuery::parse(q) else {
            return Ok(Vec::new());
        };
        let stores = self.0.public_stores(tenant).await?;
        let wanted_exact = search::exact_key(q);
        // (khớp đúng dấu trước, tầng khớp theo từ, thứ tự gặp): cùng luật khớp với danh sách có chỉ mục.
        let mut found = Vec::new();
        for store in stores {
            let place = store
                .address
                .as_ref()
                .map(|address| format!("{}, {}", address.commune_name, address.province_name))
                .unwrap_or_default();
            // Tìm theo tên và địa chỉ: người mua hay gõ tên phường / quận để tìm cửa hàng gần.
            let haystack = format!("{} {place}", store.display_name);
            let Some(tier) = query.rank(&search::word_key(&haystack)) else {
                continue;
            };
            let is_exact = search::exact_key(&haystack).contains(&wanted_exact);
            let item = Suggestion::new("organizations.store", store.display_name, is_exact)
                .id(store.unit_id)
                .context(place);
            found.push((!is_exact, tier, found.len(), item));
        }
        found.sort_by_key(|(loose, tier, seen, _)| (*loose, *tier, *seen));
        Ok(found.into_iter().take(usize::from(limit)).map(|(.., item)| item).collect())
    }
}
