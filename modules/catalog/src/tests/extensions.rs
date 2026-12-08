//! Điểm cắm cho module đăng ký sau `catalog`: điều kiện mở bán (`ListingGate`) của `marketplace` (bước 46).
//! Module giả công bố cổng bằng `context.provide`, `catalog` đọc muộn bằng `later`.

use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_testkit::http::StatusCode;
use serde_json::json;

use super::{app_with, call, create_product};
use crate::api::{Catalog, ListingCandidate, ListingDecision, ListingGate};

/// Cấm mở bán sản phẩm của một nút (như người bán chưa xác thực). Giữ `Arc<dyn Catalog>` như module sàn
/// thật (cần catalog để đọc sản phẩm): nếu `catalog` cũng giữ cổng bằng `Arc` thì hai bên thành vòng.
struct BlockOrg(Blocked, #[allow(dead_code)] Arc<dyn Catalog>);

/// Nút bị cấm: đặt sau khi dựng app (ID của cây sinh trong `app_with`).
type Blocked = Arc<Mutex<Option<OrgId>>>;

#[autoxide_kernel::async_trait]
impl ListingGate for BlockOrg {
    async fn can_publish(
        &self,
        _tenant: &TenantContext,
        candidate: &ListingCandidate,
    ) -> Result<ListingDecision, Error> {
        Ok(if Some(candidate.org_id) == *self.0.lock().unwrap() {
            ListingDecision::Deny {
                code: "marketplace.seller_not_verified".to_owned(),
                message: "verify the seller first".to_owned(),
            }
        } else {
            ListingDecision::Allow
        })
    }
}

/// Module giả đăng ký sau `catalog`, phụ thuộc nó và công bố `ListingGate`. `seen` trả cho test một `Weak`
/// tới catalog để đo việc giải phóng.
struct FakeMarketplace {
    blocked: Blocked,
    seen: Arc<Mutex<Option<Weak<dyn Catalog>>>>,
}

impl Module for FakeMarketplace {
    fn manifest(&self) -> Manifest {
        Manifest::new("fakemarket", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let catalog = context.require::<dyn Catalog>()?;
        *self.seen.lock().unwrap() = Some(Arc::downgrade(&catalog));
        context.provide::<dyn ListingGate>(Arc::new(BlockOrg(self.blocked.clone(), catalog)))
    }
}

#[tokio::test]
async fn dieu_kien_mo_ban_chan_san_pham_cua_nguoi_ban() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let cell = Blocked::default();
        let seen = Arc::default();
        let (app, tree) = app_with(test, |builder| {
            builder.module(FakeMarketplace { blocked: cell.clone(), seen })
        })
        .await;
        *cell.lock().unwrap() = Some(tree.a);

        let (denied, _) = create_product(&app, "boss", tree.a, "L-1", "Hàng người bán").await;
        let (allowed, _) = create_product(&app, "boss", tree.chain, "L-2", "Hàng chuỗi").await;
        let active = json!({"status": "active"});
        let (status, problem) = call(
            &app,
            "POST",
            &format!("/products/{denied}/status"),
            "boss",
            Some(active.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["code"], "catalog.listing_denied");
        assert!(
            problem["detail"]
                .as_str()
                .unwrap_or_default()
                .contains("marketplace.seller_not_verified"),
            "{problem}"
        );
        let (_, still) = call(&app, "GET", &format!("/products/{denied}"), "boss", None).await;
        assert_eq!(still["data"]["status"], "draft");
        let (status, sold) = call(
            &app,
            "POST",
            &format!("/products/{allowed}/status"),
            "boss",
            Some(active.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{sold}");
        // Ngoài phạm vi: báo không có sản phẩm, không lộ lý do của điều kiện mở bán.
        let (status, _) =
            call(&app, "POST", &format!("/products/{denied}/status"), "store_b", Some(active))
                .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Module sàn giữ `catalog` mà cắm cổng: bỏ app thì catalog được giải phóng (không vòng `Arc`). Với cổng giữ
/// bằng `Arc` trong service (cách cũ), `catalog` và cổng giữ nhau sống mãi.
#[tokio::test]
async fn cong_mo_ban_khong_tao_vong_tham_chieu() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let seen: Arc<Mutex<Option<Weak<dyn Catalog>>>> = Arc::default();
        let watch = {
            let (app, _tree) = app_with(test, |builder| {
                builder.module(FakeMarketplace { blocked: Blocked::default(), seen: seen.clone() })
            })
            .await;
            let watch = seen.lock().unwrap().clone().expect("module giả đã khởi động");
            assert!(watch.upgrade().is_some(), "catalog còn sống khi app còn");
            drop(app);
            watch
        };
        for _ in 0..250 {
            if watch.upgrade().is_none() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("catalog vẫn bị giữ sau khi bỏ app: vòng tham chiếu với cổng mở bán");
    })
    .await
    .unwrap();
}
