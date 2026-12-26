//! Khai cho bộ quét đọc một trường nằm trong kiểu lồng nhau: `undeclared_content` xét cả tên trường và kiểu bao ngoài, và cả điều câu
//! trả lời của module nói về trường bao ngoài. Chạy trên SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::access::Permission;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::EventInfo;
use autoxide_kernel::http::{Path, Schema, ValidJson, Validate, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Data;
use autoxide_kernel::routes;
use autoxide_kernel::unstable::content::{
    ContentField, ContentKind, ContentRecord, ContentSource, Want,
};
use autoxide_testkit::{TestApp, TestDatabase};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const READ: Permission = Permission::new("stall.read", "Read orders.");
const ORDER: &str = "stall.order";
const KINDS: [ContentKind; 1] =
    [ContentKind::new(ORDER, "order", "/api/v1/stall/orders/{id}", READ)
        .changed_by(&["stall.order_changed"])];

/// Tên trung tính: đứng riêng thì không có gì để ngờ.
#[derive(Debug, Deserialize, Serialize, Schema, Validate)]
struct Label {
    line: String,
}

#[derive(Debug, Deserialize, Schema, Validate)]
struct Order {
    sticker: Label,
    seller: Option<Label>,
}

/// Câu trả lời phẳng: module nói `seller` là dữ liệu cá nhân ở đây, còn thân request lồng nó trong một kiểu.
#[derive(Debug, Serialize, Schema)]
struct OrderResponse {
    sticker: String,
    #[schema(extensions(("x-data-class" = json!("personal"))))]
    seller: Option<String>,
}

#[derive(Debug, Deserialize, Schema, Validate)]
struct CardOrder {
    card: Label,
}

/// Saves an order.
#[endpoint(post, path = "/orders", permission = "stall.read", request_body = Order,
    responses((status = 200, description = "Saved.", body = Data<OrderResponse>)))]
async fn save(ValidJson(order): ValidJson<Order>) -> Result<Data<OrderResponse>, Error> {
    let seller = order.seller.map(|seller| seller.line);
    Ok(Data { data: OrderResponse { sticker: order.sticker.line, seller } })
}

/// Saves an order paid by card.
#[endpoint(post, path = "/card-orders", permission = "stall.read", request_body = CardOrder,
    responses((status = 200, description = "Saved.", body = Data<Label>)))]
async fn save_card(ValidJson(order): ValidJson<CardOrder>) -> Result<Data<Label>, Error> {
    Ok(Data { data: order.card })
}

/// Shows an order.
#[endpoint(get, path = "/orders/{id}", permission = "stall.read", params(("id" = Uuid, Path, description = "The order.")),
    responses((status = 200, description = "The order.", body = Data<OrderResponse>)))]
async fn show(_: Path<Uuid>) -> Result<Data<OrderResponse>, Error> {
    Err(Error::not_found("stall.order_not_found", "No order."))
}

/// `card`: có thêm endpoint đặt `Label` dưới trường `card`.
struct Stall {
    card: bool,
    field: ContentField,
}

struct Nothing;

#[async_trait::async_trait]
impl ContentSource for Nothing {
    async fn load(
        &self,
        _: &autoxide_kernel::tenancy::TenantContext,
        _: &str,
        _: &[Uuid],
        _: Want,
    ) -> Result<Vec<ContentRecord>, Error> {
        Ok(Vec::new())
    }

    async fn ids_after(
        &self,
        _: &autoxide_kernel::tenancy::TenantContext,
        _: &str,
        _: Uuid,
        _: u64,
    ) -> Result<Vec<Uuid>, Error> {
        Ok(Vec::new())
    }
}

impl Module for Stall {
    fn manifest(&self) -> Manifest {
        let field = self.field;
        Manifest::new("stall", "")
            .permissions([READ])
            .events([EventInfo::new("stall.order_changed", "An order changed.")])
            .unstable(|unstable| unstable.content(KINDS, [field]))
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn ContentSource>(std::sync::Arc::new(Nothing))?;
        if self.card {
            return context.routes(routes![save, show, save_card]);
        }
        context.routes(routes![save, show])
    }
}

async fn found(test: &TestDatabase, card: bool, field: ContentField) -> String {
    let app = TestApp::builder(test).module(Stall { card, field }).build().await.unwrap();
    app.undeclared_content("stall").join("\n")
}

#[tokio::test]
async fn ten_bao_ngoai_cung_bi_xet() {
    const HERE: ContentField = ContentField::here(ORDER, "label", &["Label.line"]);
    const OUTSIDE: ContentField = ContentField::outside(ORDER, "label", &["Label.line"]);
    TestDatabase::run(async |test| {
        assert_eq!(found(test, false, HERE).await, "");
        let paid = found(test, true, HERE).await;
        assert!(paid.contains("card.line") && paid.contains("can never be read"), "{paid}");
        // `seller` không phải tên bị ngờ, nhưng câu trả lời của module nói nó là dữ liệu cá nhân.
        let sent = found(test, false, OUTSIDE).await;
        assert!(sent.contains("says `seller` is personal data"), "{sent}");
    })
    .await
    .unwrap();
}
