//! Hợp đồng `dyn TaxEngine` mà module khác dùng: giá trị mặc định của trait (bộ máy không biết luật vùng thuế) và
//! bản cài của module `tax` (hồ sơ thuế gần nhất, ngày thuế theo múi giờ của vùng). Chỉ khẳng định hành vi đang có.

use super::*;
use crate::api::{
    InvoiceRequirements, TaxEngine, TaxProfile, TaxQuote, TaxQuoteRequest, WithholdingQuote,
    WithholdingRequest,
};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;

/// Bộ máy chỉ cài phần bắt buộc: mọi thứ khác lấy mặc định của trait.
struct Bare;

fn unused() -> Error {
    Error::internal("not used in this test")
}

#[autoxide_kernel::async_trait]
impl TaxEngine for Bare {
    async fn quote(&self, _: &TenantContext, _: TaxQuoteRequest) -> Result<TaxQuote, Error> {
        Err(unused())
    }
    async fn withholding(
        &self,
        _: &TenantContext,
        _: WithholdingRequest,
    ) -> Result<WithholdingQuote, Error> {
        Err(unused())
    }
    async fn profile(&self, _: &TenantContext, _: OrgId) -> Result<Option<TaxProfile>, Error> {
        Err(unused())
    }
    async fn invoice_requirements(
        &self,
        _: &TenantContext,
        _: OrgId,
        _: Date,
    ) -> Result<InvoiceRequirements, Error> {
        Err(unused())
    }
}

#[tokio::test]
async fn mac_dinh_cua_trait_khong_cam_gi_va_dung_ngay_utc() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).build().await.unwrap();
        let engine: &dyn TaxEngine = &Bare;
        let tenant = app.default_tenant();
        let org = OrgId::from_uuid(uuid::Uuid::now_v7());
        let day = Date::new(2026, 12, 31).unwrap();
        // 18:00 UTC ngày 31/12 đã là 01/01 ở Việt Nam: bản mặc định không biết múi giờ, dùng ngày UTC.
        let at = Timestamp::parse_rfc3339("2026-12-31T18:00:00Z").unwrap();
        assert_eq!(engine.einvoice_cancel_forbidden(&tenant, org, day).await.unwrap(), None);
        assert!(engine.invoice_advice(&tenant, org, day, true).await.unwrap().is_none());
        assert_eq!(engine.tax_date_in("VN", at).await.unwrap(), None);
        assert_eq!(engine.tax_date(&tenant, org, at).await.unwrap(), day);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ban_cai_cua_module_tra_ho_so_gan_nhat_va_ngay_theo_vung() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let engine = app.api::<dyn TaxEngine>().unwrap();
        let tenant = app.default_tenant();
        assert!(engine.profile(&tenant, tree.store).await.unwrap().is_none());
        let body = json!({"jurisdiction": "VN", "tax_code": "0101234567", "regime": "vat_credit"});
        let path = format!("/profiles/{}", tree.north.as_uuid());
        let (status, answer) = call(&app, "PUT", &path, "ops", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        // Cửa hàng dưới nhánh Bắc: hồ sơ của nhánh Bắc.
        let profile = engine.profile(&tenant, tree.store).await.unwrap().unwrap();
        assert_eq!((profile.org_id, profile.regime.as_str()), (tree.north.as_uuid(), "vat_credit"));
        assert_eq!(profile.tax_code.as_deref(), Some("0101234567"));

        let at = Timestamp::parse_rfc3339("2026-12-31T18:00:00Z").unwrap();
        assert_eq!(
            engine.tax_date_in("VN", at).await.unwrap(),
            Some(Date::new(2027, 1, 1).unwrap())
        );
        assert_eq!(engine.tax_date_in("QQ", at).await.unwrap(), None);
    })
    .await
    .unwrap();
}
