//! Quy tắc tự động gọi tool qua `AutomationDirectory::call` (rà core K4 vòng 2): tool chỉ cho phiên đăng nhập
//! (`not_for_api_keys`, vd tạo API key) không bao giờ chạy từ quy tắc — với API key, token, hay quy tắc lưu trong một
//! phiên — kể cả khi tool không đòi permission nào.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::automation::AutomationDirectory;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

struct Probe(Arc<Mutex<Option<AutomationDirectory>>>);

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel()?);
        context.tools([Tool::new(
            "mint",
            "Make a credential.",
            |_: TenantContext, _: Principal, _: NoInput| async move { Ok::<_, Error>(true) },
        )
        .for_any_signed_in()
        .not_for_api_keys()])
    }
}

#[tokio::test]
async fn tool_chi_cho_phien_khong_chay_bang_api_key() {
    TestDatabase::run(async |test| {
        let slot = Arc::new(Mutex::new(None));
        let app = TestApp::builder(test).module(Probe(slot.clone())).build().await.unwrap();
        let directory = slot.lock().unwrap().clone().unwrap();
        let tool = directory.tool("probe.mint").unwrap();
        let tenant = app.default_tenant();
        let session = Principal::new(Uuid::from_u128(1), Vec::<String>::new());
        let key = session.clone().via_api_key(Uuid::from_u128(9));

        // Quy tắc không bao giờ là phiên đăng nhập của người đang ngồi đó: kể cả quy tắc lưu trong một phiên (người gọi
        // khôi phục mang credential phiên) cũng không chạy tool này.
        for caller in [key, session] {
            let refused =
                directory.call(&tool, tenant.clone(), caller, json!({})).await.unwrap_err();
            assert_eq!(refused.code(), "kernel.tool_session_only", "{refused:?}");
        }
    })
    .await
    .unwrap();
}
