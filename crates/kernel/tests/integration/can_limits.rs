//! `POST /me/can` với hạn mức: hạn mức đã dùng hết → `quota_exceeded` (kèm lượng dùng thật), chỉ khi người hỏi có
//! permission của việc đó.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use autoxide_kernel::access::Permission;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::{Module, StartContext};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantEntitlements, UsageCounter,
};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;

const SHOP_WRITE: Permission = Permission::new("shop.write", "Change the shop.");
const ITEMS: Limit = Limit::count("shop.items", "Items a shop may list.");

/// Module có hạn mức; giữ số lần bộ đếm của nó được hỏi.
#[derive(Default)]
struct Shop(Arc<AtomicUsize>);

/// Khách đã có 3 mặt hàng; đếm số lần được hỏi.
struct Three(Arc<AtomicUsize>);

#[async_trait::async_trait]
impl UsageCounter for Three {
    async fn count(&self, _: &TenantContext) -> Result<i64, Error> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(3)
    }
}

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        Manifest::new("shop", "").permissions([SHOP_WRITE]).limits([ITEMS])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.usage_counter(&ITEMS, Arc::new(Three(self.0.clone())))
    }
}

/// Mọi khách: tối đa 3 mặt hàng.
struct ThreeItems;

#[async_trait::async_trait]
impl Entitlements for ThreeItems {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        Ok(Arc::new(TenantEntitlements::default().set_limit("shop.items", Some(3))))
    }

    async fn reserve(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn release(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

#[tokio::test]
async fn giai_thich_han_muc_da_het() {
    TestDatabase::run(async |test| {
        let limits: Arc<dyn Entitlements> = Arc::new(ThreeItems);
        let app = TestApp::builder(test)
            .tenant("acme")
            .user_in("acme", "clerk", 1, &["shop.write"])
            .provide::<dyn Entitlements>(limits)
            .module(Shop::default())
            .build()
            .await
            .unwrap();
        let answers = app
            .post("/api/v1/me/can")
            .token("clerk")
            .header("autoxide-tenant", "acme")
            .json(json!({"checks": [
                {"permission": "shop.write"},
                {"permission": "shop.write", "limit": "shop.items"},
            ]}))
            .send()
            .await
            .unwrap()
            .json();
        let data = &answers["data"];
        assert_eq!(data[0]["allowed"], true, "{answers}");
        assert_eq!(data[1]["reason"], "quota_exceeded");
        assert_eq!((data[1]["used"].as_i64(), data[1]["max"].as_i64()), (Some(3), Some(3)));
    })
    .await
    .unwrap();
}

/// Người không có permission hỏi về việc có hạn mức: nhận `missing_permission`, không thấy lượng đang dùng của khách
/// (như endpoint thật: kiểm permission trước hạn mức); nhiều câu hỏi cùng một hạn mức chỉ đếm một lần.
#[tokio::test]
async fn khong_co_quyen_khong_thay_han_muc_dem_mot_lan() {
    TestDatabase::run(async |test| {
        let limits: Arc<dyn Entitlements> = Arc::new(ThreeItems);
        let counted = Arc::new(AtomicUsize::new(0));
        let app = TestApp::builder(test)
            .tenant("acme")
            .user_in("acme", "clerk", 1, &["shop.write"])
            .user_in("acme", "nobody", 2, &[])
            .provide::<dyn Entitlements>(limits)
            .module(Shop(counted.clone()))
            .build()
            .await
            .unwrap();
        let ask = async |token: &str, times: usize| {
            let checks: Vec<_> = (0..times)
                .map(|_| json!({"permission": "shop.write", "limit": "shop.items"}))
                .collect();
            app.post("/api/v1/me/can")
                .token(token)
                .header("autoxide-tenant", "acme")
                .json(json!({"checks": checks}))
                .send()
                .await
                .unwrap()
                .json()
        };
        let refused = ask("nobody", 1).await;
        assert_eq!(refused["data"][0]["reason"], "missing_permission", "{refused}");
        assert!(refused["data"][0]["used"].is_null(), "{refused}");
        assert!(refused["data"][0]["max"].is_null(), "{refused}");

        let before = counted.load(Ordering::SeqCst);
        let many = ask("clerk", 5).await;
        assert!(
            many["data"]
                .as_array()
                .unwrap()
                .iter()
                .all(|answer| answer["reason"] == "quota_exceeded")
        );
        assert_eq!(counted.load(Ordering::SeqCst) - before, 1, "counted once per limit");
    })
    .await
    .unwrap();
}

const NOTES_READ: Permission = Permission::new("notes.read", "Read notes.");

/// Module thứ hai, không có hạn mức.
struct Notes;

impl Module for Notes {
    fn manifest(&self) -> Manifest {
        Manifest::new("notes", "").permissions([NOTES_READ])
    }
}

/// Câu hỏi ghép một permission với hạn mức của module khác không đọc được lượng dùng của hạn mức đó: chỉ hạn mức `<module>.…` của chính permission được xét.
#[tokio::test]
async fn han_muc_cua_module_khac_khong_duoc_xet() {
    TestDatabase::run(async |test| {
        let limits: Arc<dyn Entitlements> = Arc::new(ThreeItems);
        let app = TestApp::builder(test)
            .tenant("acme")
            .user_in("acme", "reader", 1, &["notes.read"])
            .provide::<dyn Entitlements>(limits)
            .module(Shop::default())
            .module(Notes)
            .build()
            .await
            .unwrap();
        let answers = app
            .post("/api/v1/me/can")
            .token("reader")
            .header("autoxide-tenant", "acme")
            .json(json!({"checks": [{"permission": "notes.read", "limit": "shop.items"}]}))
            .send()
            .await
            .unwrap()
            .json();
        let answer = &answers["data"][0];
        assert!(answer["used"].is_null() && answer["max"].is_null(), "{answers}");
        assert_eq!(answer["allowed"], true, "{answers}");
    })
    .await
    .unwrap();
}
