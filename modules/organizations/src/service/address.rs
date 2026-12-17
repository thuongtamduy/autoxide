//! Địa chỉ tuỳ chọn của nút: kiểm qua `AdministrativeUnits` của module `address` (gọi qua trait, không đọc bảng của nó),
//! lưu JSON của `Address` (mã, tên lúc ghi, dòng địa chỉ). Phần của `OrgService`, tách khỏi `service.rs` cho file ngắn.

use autoxide_address::api::{Address, AddressInput};
use autoxide_kernel::error::{Error, FieldError};

use super::OrgService;

impl OrgService {
    /// Kiểm địa chỉ mới của nút (`remove`: bỏ địa chỉ). Trả (JSON sẽ lưu: `None` không đổi, `Some(None)` bỏ địa chỉ; lỗi nhập liệu để báo cùng
    /// các trường khác). Lỗi máy chủ của module `address` (503) trả thẳng. App không có module `address`: lỗi ở trường
    /// `address` (`organizations.address_unsupported`), không lưu địa chỉ chưa kiểm.
    pub(super) async fn check_address(
        &self,
        address: Option<AddressInput>,
        remove: bool,
    ) -> Result<(Option<Option<String>>, Vec<FieldError>), Error> {
        let input = match (address, remove) {
            (None, false) => return Ok((None, Vec::new())),
            (None, true) => return Ok((Some(None), Vec::new())),
            (Some(_), true) => {
                let conflict = FieldError::new(
                    "remove_address",
                    "conflict",
                    "cannot be `true` together with `address`",
                );
                return Ok((None, vec![conflict]));
            }
            (Some(input), false) => input,
        };
        let Some(units) = &self.addresses else {
            return Ok((
                None,
                vec![FieldError::new(
                    "address",
                    "organizations.address_unsupported",
                    "cannot be checked: this server has no list of administrative units (module `address`)",
                )],
            ));
        };
        match units.validate(input, "address.", None).await? {
            Ok(address) => Ok((
                Some(Some(serde_json::to_string(&address).map_err(Error::internal)?)),
                Vec::new(),
            )),
            Err(problems) => Ok((None, problems)),
        }
    }
}

/// Địa chỉ đã lưu của nút (JSON hỏng: không có — chỉ dòng ghi ngoài chương trình mới vậy).
pub(crate) fn stored(address: Option<&str>) -> Option<Address> {
    address.and_then(|text| serde_json::from_str(text).ok())
}
