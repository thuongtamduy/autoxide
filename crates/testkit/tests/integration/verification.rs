//! `FakeAccountVerification`: module lấy hợp đồng bằng `require` khi test không ghép module tài khoản; chưa đặt gì thì
//! "chưa xác thực", đặt rồi gỡ được giữa chừng, và chỉ ở đúng khách.

use std::sync::Arc;

use autoxide_kernel::access::{AccountVerification, PhoneVerification, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{NoContent, State, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Problem;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::{FakeAccountVerification, TestApp, TestDatabase};
use uuid::Uuid;

/// Post something: only accounts whose owner verified a Vietnamese mobile number.
#[endpoint(
    put,
    path = "/post",
    signed_in,
    responses(
        (status = 204, description = "Posted."),
        (status = 403, description = "Not verified.", body = Problem),
    )
)]
async fn post(
    State(accounts): State<Arc<dyn AccountVerification>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<NoContent, Error> {
    let phone = accounts.phone(&tenant, principal.user_id()).await?;
    if phone.is_some_and(PhoneVerification::owner_proved_vietnam_mobile) {
        return Ok(NoContent);
    }
    Err(Error::forbidden("forum.phone_not_verified", "Verify your phone number first."))
}

struct Forum;

impl Module for Forum {
    fn manifest(&self) -> Manifest {
        Manifest::new("forum", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let accounts = context.require::<dyn AccountVerification>()?;
        context.routes(autoxide_kernel::routes![post].with_state(accounts))
    }
}

#[tokio::test]
async fn module_chi_cho_tai_khoan_da_xac_thuc_dang_bai() {
    TestDatabase::run(async |test| {
        let fake = Arc::new(FakeAccountVerification::default());
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .user_in("a", "ada", 1, &[])
            .provide::<dyn AccountVerification>(fake.clone())
            .module(Forum)
            .build()
            .await
            .unwrap();
        let status = async || {
            let answer = app.put("/api/v1/forum/post").token("ada").send().await.unwrap();
            answer.status_code().as_u16()
        };
        let (a, b) = (app.tenant("a").await.unwrap().id(), app.tenant("b").await.unwrap().id());
        let ada = Uuid::from_u128(1);
        assert_eq!(status().await, 403);
        fake.set_phone(b, ada, PhoneVerification::by_owner(true));
        assert_eq!(status().await, 403, "xác thực ở khách khác");
        fake.set_phone(a, ada, PhoneVerification::by_administrator(true));
        assert_eq!(status().await, 403, "quản trị viên đặt hộ");
        fake.set_phone(a, ada, PhoneVerification::by_owner(false));
        assert_eq!(status().await, 403, "không phải số di động Việt Nam");
        fake.set_phone(a, ada, PhoneVerification::by_owner(true));
        assert_eq!(status().await, 204);
        fake.remove_phone(a, ada);
        assert_eq!(status().await, 403);
    })
    .await
    .unwrap();
}
