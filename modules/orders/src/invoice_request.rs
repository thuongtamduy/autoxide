//! Thông tin xuất hoá đơn người mua đưa (`invoice_request` của đơn) và người mua ghi trên hoá đơn của đơn: loại người
//! mua tính thuế (`enterprise` chỉ khi đánh dấu rõ, kèm mã số thuế doanh nghiệp), kiểm đầu vào.

use autoxide_invoices::api::{Buyer, enterprise_tax_code, valid_tax_code};
use autoxide_kernel::error::FieldError;
use autoxide_tax::api::BuyerKind;
use serde::Deserialize;

use crate::checkout::Contact;
use crate::entity::order;

/// Thông tin xuất hoá đơn cho doanh nghiệp người mua đưa lúc đặt hay xin sau (`invoice_request`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
pub(crate) struct InvoiceRequest {
    pub tax_code: Option<String>,
    pub name: Option<String>,
    pub address: Option<String>,
    pub email: Option<String>,
    /// `enterprise`: người mua là doanh nghiệp, hợp tác xã, liên hiệp hợp tác xã (mã số thuế 10 / 13 chữ số); không
    /// ghi hay `business`: có mã số thuế mà không rõ là doanh nghiệp (hộ kinh doanh, cơ quan nhà nước…). Chỉ
    /// `enterprise` đổi thuế (nông sản thô bán cho doanh nghiệp không kê khai GTGT từ 01/01/2026).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

impl InvoiceRequest {
    /// Thông tin xuất hoá đơn trong thân `POST /checkout` (JSON tự do), đã kiểm: lỗi vào `problems` (tên trường tiền tố
    /// `invoice_request.`); `None` khi không có hay sai dạng.
    pub(crate) fn parse(
        raw: Option<&serde_json::Value>,
        problems: &mut Vec<FieldError>,
    ) -> Option<InvoiceRequest> {
        let raw = raw?;
        // Đúng như schema OpenAPI (`OrdersInvoiceRequest`): không nhận trường lạ.
        let known = ["tax_code", "name", "address", "email", "kind"];
        for unknown in raw.as_object().into_iter().flat_map(|fields| fields.keys()) {
            if !known.contains(&unknown.as_str()) {
                problems.push(FieldError::new(
                    format!("invoice_request.{unknown}"),
                    "unknown",
                    "is not a field of `invoice_request`",
                ));
            }
        }
        match serde_json::from_value::<InvoiceRequest>(raw.clone()) {
            Ok(request) => {
                request.check("invoice_request.", problems);
                Some(request)
            }
            Err(_) => {
                problems.push(FieldError::new(
                    "invoice_request",
                    "invalid",
                    "must be an object with `tax_code`, `name`, `address`, `email` and `kind`",
                ));
                None
            }
        }
    }

    /// Loại người mua để tính thuế: `enterprise` chỉ khi người mua tự đánh dấu RÕ và có mã số thuế của doanh nghiệp
    /// (10 / 13 chữ số, không phải số định danh cá nhân 12 chữ số) — thu thiếu thì người bán chịu, nên không rõ thì
    /// coi là `business` (thuế đủ).
    pub(crate) fn buyer_kind(&self) -> BuyerKind {
        match (self.tax_code.as_deref(), self.kind.as_deref()) {
            (Some(code), Some("enterprise")) if enterprise_tax_code(code) => BuyerKind::Enterprise,
            (Some(_), _) => BuyerKind::Business,
            (None, _) => BuyerKind::Consumer,
        }
    }

    /// Kiểm thông tin xuất hoá đơn; lỗi vào `problems`, tên trường có tiền tố `prefix` (vd `invoice_request.`).
    pub(crate) fn check(&self, prefix: &str, problems: &mut Vec<FieldError>) {
        let field = |name: &str| format!("{prefix}{name}");
        // Cùng giới hạn với người mua của `invoices` (`buyer.rs`) và schema: đơn nhận gì thì hoá đơn lập được nấy.
        if self.name.as_ref().is_some_and(|name| !(1..=200).contains(&name.chars().count())) {
            problems.push(FieldError::new(
                field("name"),
                "length",
                "must be 1 to 200 characters long",
            ));
        }
        if self.address.as_ref().is_some_and(|text| !(1..=400).contains(&text.chars().count())) {
            problems.push(FieldError::new(
                field("address"),
                "length",
                "must be 1 to 400 characters long",
            ));
        }
        if let Some(email) = &self.email {
            check_email(email, &field("email"), problems);
        }
        if let Some(code) = self.tax_code.as_deref() {
            // Cùng hàm kiểm với `invoices`: mã `orders` nhận thì hoá đơn lập được.
            if !valid_tax_code(code) {
                problems.push(FieldError::new(field("tax_code"), "invalid", "is not a tax code"));
            }
            if self.name.as_deref().is_none_or(|name| name.trim().is_empty()) {
                problems.push(FieldError::new(
                    field("name"),
                    "required",
                    "is required with a tax code",
                ));
            }
        }
        match (self.kind.as_deref(), self.tax_code.as_deref()) {
            (None | Some("business"), _) => {}
            (Some("enterprise"), Some(code)) if enterprise_tax_code(code) => {}
            (Some("enterprise"), _) => problems.push(FieldError::new(
                field("tax_code"),
                "invalid",
                "must be the 10- or 13-digit tax code of an enterprise or cooperative for an `enterprise` buyer",
            )),
            (Some(_), _) => problems.push(FieldError::new(
                field("kind"),
                "invalid",
                "must be `business` or `enterprise`",
            )),
        }
    }
}

/// Email người mua sẽ ghi lên hoá đơn: cùng luật với `invoices` (`email::checked`) và với schema `format: email`
/// (không nhận khoảng trắng hai đầu) — đơn nhận email nào thì hoá đơn lập được với email đó. Dùng cho cả
/// `invoice_request.email` và `contact.email` (`buyer_of` lấy email liên hệ khi thiếu).
pub(crate) fn check_email(email: &str, field: &str, problems: &mut Vec<FieldError>) {
    if email.trim() != email {
        problems.push(autoxide_kernel::unstable::email::invalid(field));
    } else {
        autoxide_kernel::unstable::email::checked(email, field, problems);
    }
}

/// Người mua trên hoá đơn: có mã số thuế thì tổ chức — `enterprise` chỉ khi đơn đã được tính thuế cho doanh nghiệp
/// (`priced_for_enterprise`), để hoá đơn tính thuế đúng như đơn; còn lại `business` — không thì người tiêu dùng.
pub(crate) fn buyer_of(row: &order::Model, priced_for_enterprise: bool) -> Buyer {
    let request: Option<InvoiceRequest> =
        row.invoice_request.as_deref().and_then(|raw| serde_json::from_str(raw).ok());
    let contact: Option<Contact> = serde_json::from_str(&row.contact).ok();
    match request {
        Some(InvoiceRequest { tax_code: Some(code), name, address, email, .. }) => {
            let name = name.unwrap_or_default();
            let mut buyer = if priced_for_enterprise {
                Buyer::enterprise(name, code)
            } else {
                Buyer::business(name, code)
            };
            if let Some(address) = address {
                buyer = buyer.address(address);
            }
            if let Some(email) = email.or_else(|| contact.and_then(|contact| contact.email)) {
                buyer = buyer.email(email);
            }
            buyer
        }
        _ => {
            let mut buyer =
                Buyer::consumer(contact.as_ref().map(|contact| contact.name.trim().to_owned()));
            if let Some(email) = contact.and_then(|contact| contact.email) {
                buyer = buyer.email(email);
            }
            buyer
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(code: Option<&str>, kind: Option<&str>) -> InvoiceRequest {
        InvoiceRequest {
            tax_code: code.map(str::to_owned),
            name: Some("Công ty Ví Dụ".to_owned()),
            kind: kind.map(str::to_owned),
            ..InvoiceRequest::default()
        }
    }

    fn problems(request: &InvoiceRequest) -> Vec<String> {
        let mut found = Vec::new();
        request.check("invoice_request.", &mut found);
        found.into_iter().map(|problem| problem.field).collect()
    }

    /// `enterprise` chỉ khi đánh dấu rõ VÀ có mã số thuế 10 / 13 chữ số; có mã số thuế mà không đánh dấu (hay số định
    /// danh 12 chữ số) là `business` — thuế đủ, vì thu thiếu thì người bán chịu.
    #[test]
    fn loai_nguoi_mua_doanh_nghiep_chi_khi_danh_dau_ro() {
        assert_eq!(
            request(Some("0101234567"), Some("enterprise")).buyer_kind(),
            BuyerKind::Enterprise
        );
        assert_eq!(
            request(Some("0101234567-001"), Some("enterprise")).buyer_kind(),
            BuyerKind::Enterprise
        );
        assert_eq!(request(Some("0101234567"), None).buyer_kind(), BuyerKind::Business);
        assert_eq!(request(Some("0101234567"), Some("business")).buyer_kind(), BuyerKind::Business);
        assert_eq!(
            request(Some("001203004005"), Some("enterprise")).buyer_kind(),
            BuyerKind::Business
        );
        assert_eq!(request(None, Some("enterprise")).buyer_kind(), BuyerKind::Consumer);
        assert_eq!(request(None, None).buyer_kind(), BuyerKind::Consumer);
    }

    #[test]
    fn kiem_thong_tin_xuat_hoa_don() {
        assert!(problems(&request(Some("0101234567"), Some("enterprise"))).is_empty());
        assert!(problems(&request(Some("001203004005"), None)).is_empty());
        assert_eq!(
            problems(&request(Some("001203004005"), Some("enterprise"))),
            ["invoice_request.tax_code"]
        );
        assert_eq!(problems(&request(None, Some("enterprise"))), ["invoice_request.tax_code"]);
        assert_eq!(
            problems(&request(Some("0101234567"), Some("company"))),
            ["invoice_request.kind"]
        );
        assert_eq!(problems(&request(Some("12"), None)), ["invoice_request.tax_code"]);
        let mut bad = request(Some("0101234567"), None);
        bad.email = Some("x".to_owned());
        bad.name = Some("n".repeat(201));
        assert_eq!(problems(&bad), ["invoice_request.name", "invoice_request.email"]);
        let mut found = Vec::new();
        let raw = serde_json::json!({"tax_code": "0101234567", "name": "A", "vat": "x"});
        assert!(InvoiceRequest::parse(Some(&raw), &mut found).is_some());
        assert_eq!(
            found.iter().map(|problem| problem.field.clone()).collect::<Vec<_>>(),
            ["invoice_request.vat"]
        );
        // Cùng cách kiểm với `invoices`: dấu gạch chỉ ở dạng `10-3`, nên mã đơn nhận thì hoá đơn lập được.
        assert_eq!(
            problems(&request(Some("010-123-4567"), Some("enterprise"))),
            ["invoice_request.tax_code", "invoice_request.tax_code"]
        );
        assert_eq!(
            request(Some("010-123-4567"), Some("enterprise")).buyer_kind(),
            BuyerKind::Business
        );
    }
}
