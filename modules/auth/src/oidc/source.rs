//! Nơi phát danh tính của một nhà cung cấp đăng nhập ngoài. `subject` chỉ có nghĩa ở nơi đã phát nó, nên một liên kết chỉ có
//! giá trị với đúng `issuer` + `client_id` lúc nó được tạo. Bất biến (dữ liệu ghi từ bản có luật này): mọi dòng `auth_identity` của một nhà cung cấp thuộc nơi
//! phát HIỆN TẠI của nó, vì:
//!
//! - đổi nơi phát xoá mọi liên kết trong cùng transaction (`ProviderService::update`);
//! - lượt đang dở nhớ nơi phát lúc mở, và chỉ thêm liên kết khi nơi phát chưa đổi, dưới khoá dòng nhà cung cấp
//!   ([`Source::hold`]);
//! - tra liên kết và cấp phiên kèm điều kiện nơi phát trong cùng một câu SQL ([`Source::unchanged`]): một câu nhìn một ảnh
//!   chụp, nên lần đổi chen giữa không để kết quả của nơi này mở tài khoản đã liên kết ở nơi kia.

use autoxide_kernel::db::{Cond, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::provider::{Provider, ProviderRow};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Source {
    pub provider_id: Uuid,
    /// `None`: github.com.
    pub issuer: Option<String>,
    /// Client khác là nơi phát khác: nơi phát được quyền cho mỗi client một `subject` khác (OIDC Core §8.1).
    pub client_id: String,
}

impl Source {
    pub(crate) fn of(provider: &Provider) -> Self {
        Source {
            provider_id: provider.id,
            issuer: provider.issuer.clone(),
            client_id: provider.client_id.clone(),
        }
    }

    /// Dòng nhà cung cấp còn bật và vẫn là nơi phát này.
    pub(crate) fn unchanged(&self) -> Cond<ProviderRow> {
        let issuer = match &self.issuer {
            Some(issuer) => ProviderRow::ISSUER.eq(Some(issuer.clone())),
            None => ProviderRow::ISSUER.is_null(),
        };
        Cond::all()
            .with(ProviderRow::ID.eq(self.provider_id))
            .with(ProviderRow::CLIENT_ID.eq(self.client_id.clone()))
            .with(ProviderRow::ENABLED.eq(true))
            .with(issuer)
    }

    /// Giữ nơi phát đứng yên tới hết `transaction` (khoá chung dòng nhà cung cấp: các lượt đăng nhập không chờ nhau, lệnh sửa /
    /// xoá nhà cung cấp chờ) và trả dòng đang có; đã đổi, đã tắt hay đã xoá thì lượt hết hiệu lực. Gọi SAU khi khoá dòng người
    /// dùng, cùng thứ tự với `forget_configurer_in`.
    pub(super) async fn hold(&self, transaction: &TenantTx) -> Result<Provider, Error> {
        let found =
            transaction.find::<ProviderRow>().filter(self.unchanged()).for_share().one().await?;
        found.ok_or_else(super::provider_changed)
    }
}

/// Như [`Source::hold`], đòi CẢ dòng nhà cung cấp còn đúng như `provider` đã đọc: tự liên kết và tự đăng ký quyết định theo
/// người cấu hình, tên miền, role mặc định của nó, nên một thứ trong đó đổi giữa chừng thì người dùng bắt đầu lại.
pub(super) async fn hold_as_read(transaction: &TenantTx, provider: &Provider) -> Result<(), Error> {
    if Source::of(provider).hold(transaction).await? == *provider {
        Ok(())
    } else {
        Err(super::provider_changed())
    }
}
