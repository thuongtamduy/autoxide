//! Danh sách hồ sơ cho nhân viên (bước 47 mục 1): theo phạm vi `customers.read`, tìm theo tên không
//! dấu / số điện thoại / email, lọc theo nhóm, hạng, nhãn, nút; lịch sử mua của một hồ sơ.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::{group_member, order_fact, profile};
use crate::permissions::READ;
use crate::profiles::ProfileFilter;
use crate::service::{CUSTOMER, CustomersService};

impl CustomersService {
    /// Một trang hồ sơ trong phạm vi người gọi.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &ProfileFilter,
        page: &PageRequest,
    ) -> Result<Page<profile::Model>, Error> {
        let scope =
            principal.scope(&READ, profile::Model::ORG_ID, None::<Col<profile::Model, Uuid>>)?;
        let db = tenant.db();
        let read = db.read();
        let mut select = read.find::<profile::Model>().filter(scope);
        if let Some(q) = filter.q.as_deref().filter(|q| !q.trim().is_empty()) {
            select = select.filter(self.search_condition(tenant, q).await?);
        }
        if let Some(group_id) = filter.group_id {
            // Subquery trên bảng thành viên, cùng handle (đã lọc theo khách).
            let members = read
                .sub(group_member::Model::PROFILE_ID)
                .filter(group_member::Model::GROUP_ID.eq(group_id));
            select = select.filter(profile::Model::ID.in_sub(members));
        }
        if let Some(tier) = &filter.tier {
            select = select.filter(profile::Model::TIER_CODE.eq(Some(tier.clone())));
        }
        if !filter.tag_ids.is_empty() {
            // CẦN KERNEL: bản `db` của `TagIndex::condition` (trả `Cond<R>` trên cột `Col<R, Uuid>`).
            select = select.filter(autoxide_kernel::unstable::tags::TagIndex.tagged(
                tenant,
                CUSTOMER,
                profile::Model::ID,
                &filter.tag_ids,
                &[],
            ));
        }
        if let Some(org) = filter.org_id {
            select = select.filter(profile::Model::ORG_ID.eq(org));
        }
        select.page(profile::Model::ID, page).await
    }

    /// Lịch sử mua của hồ sơ `id` (mới nhất trước), từ `customers_order_facts`.
    pub(crate) async fn orders_of(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<order_fact::Model>, Error> {
        let found = self.get(tenant, principal, id).await?;
        self.order_page(tenant, found.id, page).await
    }

    /// Lịch sử mua của hồ sơ `profile_id`, không kiểm quyền (người mua xem của mình).
    pub(crate) async fn order_page(
        &self,
        tenant: &TenantContext,
        profile_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<order_fact::Model>, Error> {
        tenant
            .db()
            .read()
            .find::<order_fact::Model>()
            .filter(order_fact::Model::PROFILE_ID.eq(profile_id))
            .page_keyed(order_fact::Model::ORDER_ID, |row| row.order_id, page)
            .await
    }
}
