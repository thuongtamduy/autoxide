//! Tool MCP đủ cho agent làm việc nhiều bước (UT-5): liệt kê bảng giá, giá trị lọc sai báo lỗi, mã nhóm thuế phải có
//! trong engine thuế ngay lúc tạo và sửa — cùng service với REST nên cùng kết quả.

use std::sync::Arc;

use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_tax::api::{
    InvoiceRequirements, TaxEngine, TaxProfile, TaxQuote, TaxQuoteRequest, WithholdingQuote,
    WithholdingRequest,
};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestDatabase, tool};
use serde_json::{Value, json};

use super::{app, app_with, call, product_body};

// Engine thuế giả: `nope` không có trong danh mục; mã khác thì engine báo lỗi khác (service bỏ qua, như engine thật
// thiếu thuế suất).
struct FakeTax;

// Mã lỗi của engine thuế thật (`tax.*`), không phải của module catalog.
fn failure(code: &'static str) -> Error {
    Error::new(ErrorKind::Validation, code, "Refused.")
}

#[autoxide_kernel::async_trait]
impl TaxEngine for FakeTax {
    async fn quote(&self, _: &TenantContext, request: TaxQuoteRequest) -> Result<TaxQuote, Error> {
        if request.lines.iter().any(|line| line.category == "nope") {
            return Err(failure("tax.category_unknown"));
        }
        Err(failure("tax.rate_missing"))
    }

    async fn withholding(
        &self,
        _: &TenantContext,
        _: WithholdingRequest,
    ) -> Result<WithholdingQuote, Error> {
        Err(failure("tax.rate_missing"))
    }

    async fn profile(&self, _: &TenantContext, org: OrgId) -> Result<Option<TaxProfile>, Error> {
        let profile = json!({
            "org_id": org.as_uuid(), "jurisdiction": "VN", "regime": "vat_credit",
            "business_lines": ["goods"],
        });
        Ok(serde_json::from_value(profile).ok())
    }

    async fn invoice_requirements(
        &self,
        _: &TenantContext,
        _: OrgId,
        _: autoxide_kernel::time::Date,
    ) -> Result<InvoiceRequirements, Error> {
        Err(failure("tax.rate_missing"))
    }
}

fn error_code(result: &autoxide_testkit::mcp::CallToolResult) -> String {
    let text = result.content[0]["text"].as_str().unwrap().to_owned();
    let body: Value = serde_json::from_str(&text).unwrap();
    body["code"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn tool_liet_ke_bang_gia_nhu_rest() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let body = json!({"org_id": tree.chain.as_uuid(), "name": "Retail", "currency": "VND", "tax_inclusive": true});
        let (status, made) = call(&app, "POST", "/price-lists", "boss", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let (_, rest) = call(&app, "GET", "/price-lists?count=true", "boss", None).await;
        let client = app.mcp("boss").await.unwrap();
        let found = client
            .call_tool(tool("catalog.list_price_lists", json!({"count": true})))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(found["data"], rest["data"]);
        assert_eq!(found["data"][0]["id"], made["data"]["id"]);
        assert_eq!(found["pagination"]["total"], 1);
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn loc_readiness_sai_bao_loi_o_rest_va_tool() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let (status, bad) = call(&app, "GET", "/products?readiness=x", "boss", None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        assert_eq!(bad["errors"][0]["field"], "readiness");
        let (status, _) = call(&app, "GET", "/products?readiness=ready", "boss", None).await;
        assert_eq!(status, StatusCode::OK);
        let client = app.mcp("boss").await.unwrap();
        let refused = client
            .call_tool(tool("catalog.list_products", json!({"readiness": "x"})))
            .await
            .unwrap();
        assert_eq!(refused.is_error, Some(true));
        assert_eq!(error_code(&refused), "validation_failed");
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhom_thue_la_bi_chan_khi_tao_va_khi_sua() {
    TestDatabase::run(async |test| {
        let (app, tree) =
            app_with(test, |builder| builder.provide::<dyn TaxEngine>(Arc::new(FakeTax))).await;
        let mut body = product_body(tree.chain, "T-1", "Áo");
        body["tax_category"] = json!("nope");
        let (status, refused) = call(&app, "POST", "/products", "boss", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(refused["code"], "catalog.tax_category_unknown");

        let (status, made) =
            call(&app, "POST", "/products", "boss", Some(product_body(tree.chain, "T-1", "Áo")))
                .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let id = made["data"]["id"].as_str().unwrap();
        let client = app.mcp("boss").await.unwrap();
        let refused = client
            .call_tool(tool("catalog.update_product", json!({"id": id, "tax_category": "nope"})))
            .await
            .unwrap();
        assert_eq!(refused.is_error, Some(true));
        assert_eq!(error_code(&refused), "catalog.tax_category_unknown");
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
