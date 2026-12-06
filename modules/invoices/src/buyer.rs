//! Kiểm người mua của chứng từ: loại (`consumer` / `business` / `enterprise`), tên, địa chỉ, email, mã số thuế.
//! `enterprise` làm thuế "không kê khai" (thu thiếu thì người bán chịu) nên phải kèm mã số thuế doanh nghiệp.

use autoxide_kernel::error::FieldError;
use autoxide_tax::api::BuyerKind;

use crate::api::{Buyer, enterprise_tax_code, valid_tax_code};

/// Kiểm người mua; lỗi vào `problems`.
pub(crate) fn check_buyer(buyer: &Buyer, kind: &str, problems: &mut Vec<FieldError>) {
    if BuyerKind::parse(&buyer.kind).is_none() {
        problems.push(FieldError::new(
            "buyer.kind",
            "invalid",
            "must be `consumer`, `business` or `enterprise`",
        ));
    }
    if buyer.name.as_ref().is_some_and(|name| !(1..=200).contains(&name.chars().count())) {
        problems.push(FieldError::new("buyer.name", "length", "must be 1 to 200 characters long"));
    }
    if buyer.address.as_ref().is_some_and(|text| text.chars().count() > 400) {
        problems.push(FieldError::new(
            "buyer.address",
            "length",
            "must be at most 400 characters long",
        ));
    }
    if let Some(email) = &buyer.email {
        autoxide_kernel::unstable::email::checked(email, "buyer.email", problems);
    }
    match &buyer.tax_code {
        Some(code) if !valid_tax_code(code) => problems.push(FieldError::new(
            "buyer.tax_code",
            "format",
            "must have 10 or 13 digits (10-3), or be a 12-digit personal id",
        )),
        None if buyer.kind == "business" && kind == "vat_invoice" => problems.push(
            FieldError::new("buyer.tax_code", "required", "is required for a business buyer"),
        ),
        // Doanh nghiệp, hợp tác xã luôn có mã số thuế 10 / 13 chữ số; số định danh cá nhân 12 chữ số là của cá nhân,
        // hộ kinh doanh — không phải doanh nghiệp. Đánh dấu `enterprise` làm thuế không kê khai (thu thiếu thì người bán
        // chịu), nên phải có mã đúng dạng.
        Some(code) if buyer.kind == "enterprise" && !enterprise_tax_code(code) => problems.push(
            FieldError::new(
                "buyer.tax_code",
                "format",
                "must be the 10- or 13-digit tax code of an enterprise or cooperative, not a personal id",
            ),
        ),
        None if buyer.kind == "enterprise" => problems.push(FieldError::new(
            "buyer.tax_code",
            "required",
            "is required for an enterprise buyer",
        )),
        _ => {}
    }
}
