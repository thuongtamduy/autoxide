//! Người giả có phiên đăng nhập (`FakeUsers::sign_in` / `end_session`): việc chạy sau thay người dùng bị từ chối khi
//! phiên bắt đầu nó đã kết thúc. Bài này chỉ gọi API ổn định, như test của một module ở repo riêng.

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{Permission, Principal, PrincipalSnapshot, Recheck, Rights};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{NoContent, State};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

const POSTS_WRITE: Permission = Permission::new("diary.write", "Write diary posts.");
const ADA: u128 = 1;

#[derive(Default)]
struct Queued {
    recheck: Option<Recheck>,
    snapshot: Option<PrincipalSnapshot>,
}

type Shared = Arc<Mutex<Queued>>;

struct Diary(Shared);

impl Module for Diary {
    fn manifest(&self) -> Manifest {
        Manifest::new("diary", "").permissions([POSTS_WRITE])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        self.0.lock().unwrap().recheck = Some(context.recheck());
        context.routes(autoxide_kernel::routes![schedule].with_state(Arc::clone(&self.0)))
    }
}

/// Queue a post for later.
#[autoxide_kernel::http::endpoint(
    post,
    path = "/",
    permission = "diary.write",
    responses((status = 204, description = "Queued."))
)]
async fn schedule(State(queued): State<Shared>, principal: Principal) -> Result<NoContent, Error> {
    principal.require(&POSTS_WRITE)?;
    queued.lock().unwrap().snapshot = Some(principal.snapshot());
    Ok(NoContent)
}

/// Gọi `POST` bằng token `token`, trả status.
async fn queue(app: &TestApp, token: &str) -> StatusCode {
    let request = app.request(Method::POST, "/api/v1/diary").token(token);
    request.send().await.unwrap().status_code()
}

/// Kiểm lại bản chụp đang chờ; `Err` trả `code` của lỗi.
async fn check(app: &TestApp, queued: &Shared, rights: Rights) -> Result<(), String> {
    let (recheck, snapshot) = {
        let queued = queued.lock().unwrap();
        (queued.recheck.clone().unwrap(), queued.snapshot.clone().unwrap())
    };
    let checked = snapshot.recheck(&app.default_tenant(), &recheck, rights, &[&POSTS_WRITE]).await;
    checked.map(|_| ()).map_err(|error| error.code().to_owned())
}

#[tokio::test]
async fn ket_thuc_phien_thi_viec_cho_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let queued = Shared::default();
        let app = TestApp::builder(test)
            .module(Diary(Arc::clone(&queued)))
            .user("ada", ADA, &["diary.write"])
            .principal(
                "ada-key",
                Principal::new(Uuid::from_u128(ADA), ["diary.write".to_owned()])
                    .via_api_key(Uuid::from_u128(9)),
            )
            .publish_users()
            .build()
            .await
            .unwrap();
        let users = app.users();
        assert_eq!(users.sign_in("ada-key"), None, "API key không có phiên");
        assert_eq!(users.sign_in("nobody"), None);

        let session = users.sign_in("ada").unwrap();
        assert_eq!(queue(&app, "ada").await, StatusCode::NO_CONTENT);
        assert_eq!(check(&app, &queued, Rights::Acting).await, Ok(()));

        // Đổi quyền không phải đăng xuất: token vẫn mang phiên cũ.
        users.set("ada", Principal::new(Uuid::from_u128(ADA), ["diary.write".to_owned()]));
        users.end_session(session);
        assert_eq!(queue(&app, "ada").await, StatusCode::UNAUTHORIZED);
        assert_eq!(check(&app, &queued, Rights::Acting).await, Err("actor_revoked".to_owned()));
        // Quyền thường trực không phụ thuộc phiên.
        assert_eq!(check(&app, &queued, Rights::Standing).await, Ok(()));

        // Đăng nhập lại: token dùng được, việc bắt đầu từ phiên cũ vẫn bị từ chối.
        assert_ne!(users.sign_in("ada").unwrap(), session);
        assert_eq!(check(&app, &queued, Rights::Acting).await, Err("actor_revoked".to_owned()));
        assert_eq!(queue(&app, "ada").await, StatusCode::NO_CONTENT);
        assert_eq!(check(&app, &queued, Rights::Acting).await, Ok(()));
    })
    .await
    .unwrap();
}
