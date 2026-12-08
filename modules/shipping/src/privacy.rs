//! Dữ liệu cá nhân trong sổ địa chỉ (Luật 91/2025/QH15, NĐ 356/2025): bản xuất cho người dùng, và
//! xoá khi tài khoản bị xoá. Mục đích duy nhất là giao hàng. Vận đơn đã tạo giữ bản chụp người nhận
//! theo luật kế toán / bưu chính, không thuộc sổ địa chỉ. Nhận lại event cũng không sao: lần sau
//! không còn gì để xoá.

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::{PersonalData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::service::ShippingService;

#[autoxide_kernel::async_trait]
impl PersonalData for Erasure {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let addresses = ShippingService::all_addresses(tenant, user_id).await?;
        Ok(json!({
            "addresses": addresses.iter().map(|entry| json!({
                "label": entry.label,
                "recipient_name": entry.recipient_name,
                "phone": entry.phone,
                "address": entry.address,
                "postal_code": entry.postal_code,
                "is_default": entry.is_default,
                "updated_at": entry.updated_at,
            })).collect::<Vec<_>>(),
        }))
    }
}

/// Bản xuất sổ địa chỉ, và bên nghe `privacy.user_deleted`: xoá sổ địa chỉ của tài khoản. Chỉ cần database
/// của khách, nên dùng được cả khi module đang tắt (chế độ "nghỉ", bước 70 P9).
pub(crate) struct Erasure;

#[autoxide_kernel::async_trait]
impl EventHandler for Erasure {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user_id) = deleted_user(event) else {
            return Ok(());
        };
        let removed = ShippingService::erase_addresses(&event.tenant, user_id).await?;
        tracing::info!(user_id = %user_id, removed, "shipping addresses of a deleted user erased");
        Ok(())
    }
}

/// Bên xử lý dữ liệu (G22 mục 5): mỗi hãng có tài khoản đang bật của khách nhận tên, số điện thoại, địa chỉ người
/// nhận khi tạo vận đơn. Nước do bộ nối của hãng khai (`ShippingCarrier::country`); hãng giả (`fake`) không gửi gì
/// ra ngoài nên bỏ qua.
pub(crate) struct CarrierProcessors(pub(crate) std::sync::Arc<crate::registry::Registry>);

#[autoxide_kernel::async_trait]
impl autoxide_kernel::privacy::DataProcessors for CarrierProcessors {
    async fn processors(
        &self,
        tenant: &TenantContext,
    ) -> Result<Vec<autoxide_kernel::privacy::Processor>, Error> {
        use autoxide_kernel::db::Queries as _;
        use autoxide_kernel::privacy::{Processor, ProcessorService, data_kind};

        use crate::api::CarrierRegistry as _;
        use crate::entity::CarrierAccountRow;

        // `GROUP BY carrier_code`: mỗi hãng một lần (như `DISTINCT`); bảng tài khoản hãng của một khách nhỏ.
        let codes: Vec<(String,)> = tenant
            .db()
            .read()
            .find::<CarrierAccountRow>()
            .filter(CarrierAccountRow::ACTIVE.eq(true))
            .select((CarrierAccountRow::CARRIER_CODE,))
            .group_by(CarrierAccountRow::CARRIER_CODE)
            .all()
            .await?;
        Ok(codes
            .into_iter()
            .filter(|(code,)| code != "fake")
            .map(|(code,)| {
                let country = self.0.get(&code).and_then(|carrier| carrier.country());
                // Mã hãng chỉ chữ thường / số / `_` ở khoá; mã lạ (dòng cũ) thay ký tự khác bằng `_`.
                let key: String = code
                    .chars()
                    .map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() { c } else { '_' })
                    .collect();
                Processor::new(
                    format!("shipping.carrier_{key}"),
                    code.to_ascii_uppercase(),
                    ProcessorService::Shipping,
                )
                .data([data_kind::NAME, data_kind::PHONE, data_kind::ADDRESS])
                .subjects(["customers"])
                .country(country)
                .purpose("Delivering parcels to buyers")
            })
            .collect())
    }
}
