//! Hai lần gửi chồng nhau bằng cùng một lượt duyệt, đúng lúc người duyệt mất quyền: lần đọc thấy "mất quyền" mà lần kia đã
//! chạy lệnh rồi thì không được trả lời "chưa làm gì, xin lại" (agent làm theo thì lệnh chạy hai lần).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_kernel::access::{ActorKind, Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::endpoint;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::access::Authenticator;
use autoxide_kernel::unstable::tenancy::TenantHint;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use tokio::sync::Notify;
use uuid::Uuid;

const ACT: &str = "race.act";
const RACE_ACT: Permission = Permission::new(ACT, "Act.");
const RUN: &str = "/api/v1/race/run";

/// Run; an AI agent's call waits for approval.
#[endpoint(
    post,
    path = "/run",
    permission = "race.act",
    approval = "agent",
    responses(
        (status = 200, description = "Done.", body = String),
        (status = 409, description = "Already running.", body = autoxide_kernel::response::Problem),
    )
)]
async fn run() -> String {
    "done".to_owned()
}

struct Race;

impl Module for Race {
    fn manifest(&self) -> Manifest {
        Manifest::new("race", "").permissions([RACE_ACT])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(routes![run])
    }
}

/// Lần hỏi quyền đầu tiên thấy người duyệt đã mất quyền, và dừng lại cho tới khi được thả; các lần sau thấy còn quyền.
#[derive(Default)]
struct Paused {
    asked: AtomicBool,
    reached: Notify,
    release: Notify,
}

#[async_trait::async_trait]
impl Authenticator for Paused {
    async fn authenticate(
        &self,
        authorization: Option<&str>,
        _: &TenantHint,
    ) -> Result<Principal, Error> {
        let person = |id: u128| Principal::new(Uuid::from_u128(id), [ACT.to_owned()]);
        match authorization {
            Some("Bearer boss") => Ok(person(1)),
            Some("Bearer robot") => {
                Ok(person(9).via_api_key(Uuid::from_u128(10)).with_actor_kind(ActorKind::Agent))
            }
            _ => Err(Error::unauthenticated("auth.missing_token", "Sign in.")),
        }
    }

    async fn principal_of(
        &self,
        _: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<Principal>, Error> {
        if !self.asked.swap(true, Ordering::SeqCst) {
            self.reached.notify_one();
            self.release.notified().await;
            return Ok(None);
        }
        Ok(Some(Principal::new(user_id, [ACT.to_owned()])))
    }
}

#[tokio::test]
async fn lan_kia_da_chay_thi_khong_bao_chua_lam_gi() {
    TestDatabase::run(async |test| {
        let auth = Arc::new(Paused::default());
        let app = TestApp::builder(test)
            .provide::<dyn Authenticator>(auth.clone())
            .module(Race)
            .build()
            .await
            .unwrap();
        let asked = app.post(RUN).token("robot").send().await.unwrap();
        let id = asked.json()["data"]["id"].as_str().unwrap().to_owned();
        let path = format!("/api/v1/kernel/approvals/{id}/approve");
        let approved = app.post(&path).token("boss").send().await.unwrap();
        assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.text());

        let send = || app.post(RUN).token("robot").header("Autoxide-Approval", &id).send();
        let other = async {
            auth.reached.notified().await;
            let ran = send().await.unwrap();
            auth.release.notify_one();
            ran
        };
        let (late, ran) = tokio::join!(send(), other);
        assert_eq!(ran.status_code(), StatusCode::OK, "{}", ran.text());
        // `approval_invalid` nói lượt có thể đã dùng và dặn kiểm xem lệnh đã có tác dụng chưa.
        let late = late.unwrap();
        assert_eq!(late.json()["code"], "kernel.approval_invalid", "{}", late.text());
        let read = app.get(&format!("/api/v1/kernel/approvals/{id}")).token("boss");
        assert_eq!(read.send().await.unwrap().json()["data"]["status"], "used");
    })
    .await
    .unwrap();
}

// Lệnh tự khai 409 của mình: mô tả vẫn nêu hai mã 409 của lớp duyệt.
#[tokio::test]
async fn mo_ta_409_co_san_van_neu_ma_cua_lop_duyet() {
    TestDatabase::run(async |test| {
        let app =
            TestApp::builder(test).user("boss", 1, &[ACT]).module(Race).build().await.unwrap();
        let document = app.get("/api/v1/openapi.json").token("boss").send().await.unwrap().json();
        let text = document["paths"][RUN]["post"]["responses"]["409"]["description"].as_str();
        let text = text.unwrap();
        assert!(text.starts_with("Already running. "), "{text}");
        for code in ["kernel.approval_invalid", "kernel.approval_approver_revoked"] {
            assert_eq!(text.matches(code).count(), 1, "{text}");
        }
    })
    .await
    .unwrap();
}
