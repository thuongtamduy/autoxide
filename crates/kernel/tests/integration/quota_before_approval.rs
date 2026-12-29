//! Thứ tự lớp: khách chỉ đọc và hạn mức request chặn TRƯỚC duyệt của agent. Lệnh bị từ chối vì chúng không tạo yêu cầu
//! duyệt và không tiêu lượt duyệt đã có: hết bị chặn, gửi lại thì lệnh chạy. Câu trả lời 202 (lệnh chưa chạy) không tính
//! vào hạn mức `kernel.api_requests`. Tool MCP cùng thứ tự. Cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};

use autoxide_kernel::access::{ActorKind, Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{State, endpoint};
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Data;
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::entitlement::{Entitlements, Limit, TenantEntitlements};
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{MemoryIdempotencyStore, TestApp, TestDatabase, TestResponse, tool};
use serde_json::{Value, json};
use uuid::Uuid;

const RUN: Permission = Permission::new("shop.run", "Run the risky command.");

/// Run the risky command; an AI agent's call waits for approval.
#[endpoint(post, path = "/run", permission = "shop.run", approval = "agent",
    responses((status = 200, description = "How many times it ran.", body = Data<usize>)))]
async fn run(State(runs): State<Arc<AtomicUsize>>) -> Data<usize> {
    Data { data: runs.fetch_add(1, Ordering::SeqCst) + 1 }
}

struct Shop(Arc<AtomicUsize>);

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        Manifest::new("shop", "").permissions([RUN])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(routes![run].with_state(self.0.clone()))?;
        let runs = self.0.clone();
        context.tools([Tool::new(
            "run",
            "Run the risky command.",
            move |_: TenantContext, _: Principal, _: NoInput| {
                let runs = runs.clone();
                async move { Ok::<_, Error>(runs.fetch_add(1, Ordering::SeqCst) + 1) }
            },
        )
        .requires(RUN)
        .requires_approval_for_agent()])
    }
}

/// Sổ lượng dùng; `counted`: tổng request đã ghi vào sổ.
#[derive(Default)]
struct Ledger {
    exhausted: AtomicBool,
    counted: AtomicI64,
}

#[async_trait::async_trait]
impl Entitlements for Ledger {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        Ok(Arc::new(TenantEntitlements::default()))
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

    async fn record_usage(
        &self,
        _: TenantId,
        _: &Limit,
        amount: i64,
        _: &str,
    ) -> Result<(), Error> {
        if self.exhausted.load(Ordering::SeqCst) {
            return Err(autoxide_kernel::unstable::entitlement::quota_exhausted(
                "kernel.api_requests",
                600,
            ));
        }
        self.counted.fetch_add(amount, Ordering::SeqCst);
        Ok(())
    }
}

/// Hai cách một lệnh bị chặn trước lớp duyệt: tên, trạng thái và mã lỗi.
const REFUSALS: [(&str, StatusCode, &str); 2] = [
    ("read_only", StatusCode::FORBIDDEN, "tenant_read_only"),
    ("exhausted", StatusCode::TOO_MANY_REQUESTS, "quota_exhausted"),
];

struct Setup {
    app: TestApp,
    ledger: Arc<Ledger>,
    runs: Arc<AtomicUsize>,
    slot: AtomicI64,
}

async fn setup(test: &TestDatabase) -> Setup {
    let (ledger, runs) = (Arc::new(Ledger::default()), Arc::new(AtomicUsize::new(0)));
    let agent = Principal::new(Uuid::from_u128(1), ["shop.run".to_owned()])
        .via_api_key(Uuid::from_u128(9))
        .with_actor_kind(ActorKind::Agent);
    let app = TestApp::builder(test)
        .tenant("acme")
        .user("platform", 3, &["kernel.tenants.manage", "kernel.tenants.read"])
        .user_in("acme", "owner", 2, &["shop.run"])
        .principal_in("acme", "agent", agent)
        .provide::<dyn Entitlements>(ledger.clone())
        .provide::<dyn IdempotencyStore>(Arc::new(MemoryIdempotencyStore::default()))
        .module(Shop(runs.clone()))
        .build()
        .await
        .unwrap();
    Setup { app, ledger, runs, slot: AtomicI64::new(0) }
}

impl Setup {
    /// Ghi lượng đã đếm vào sổ; trả số request được đếm từ lần ghi trước.
    async fn flush(&self) -> i64 {
        let slot = self.slot.fetch_add(1, Ordering::SeqCst);
        let before = self.ledger.counted.load(Ordering::SeqCst);
        self.app.modules().entitlements().flush_usage("test", slot).await;
        self.ledger.counted.load(Ordering::SeqCst) - before
    }

    /// Bật hay tắt cách chặn `name`.
    async fn refuse(&self, name: &str, on: bool) {
        match name {
            "read_only" => {
                let id = self.app.tenant("acme").await.unwrap().id();
                let path = format!("/api/v1/kernel/tenants/{id}");
                let request = self.app.patch(&path).token("platform");
                let answer = request.json(json!({"read_only": on})).send().await.unwrap();
                assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            }
            _ => {
                // Khách thành "hết lượng" ở lần ghi sổ kế tiếp có request đã đếm (đọc danh sách yêu cầu duyệt là một);
                // tắt đi thì lần ghi sổ sau gỡ chặn.
                self.pending().await;
                self.ledger.exhausted.store(on, Ordering::SeqCst);
                self.flush().await;
            }
        }
    }

    /// Agent gửi lệnh, kèm lượt duyệt `approval` nếu có.
    async fn send(&self, key: &str, approval: Option<&str>) -> TestResponse {
        let mut request =
            self.app.post("/api/v1/shop/run").token("agent").header("Idempotency-Key", key);
        if let Some(id) = approval {
            request = request.header("Autoxide-Approval", id);
        }
        request.send().await.unwrap()
    }

    async fn approve(&self, id: &str) {
        let path = format!("/api/v1/kernel/approvals/{id}/approve");
        let answer = self.app.post(&path).token("owner").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    }

    /// Mọi yêu cầu duyệt của agent: (id, trạng thái).
    async fn pending(&self) -> Vec<(String, String)> {
        let answer = self.app.get("/api/v1/kernel/approvals").token("agent").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let rows = answer.json()["data"].as_array().unwrap().clone();
        let text = |row: &Value, name: &str| row[name].as_str().unwrap().to_owned();
        rows.iter().map(|row| (text(row, "id"), text(row, "status"))).collect()
    }
}

/// Lệnh đã được duyệt gửi lại lúc bị chặn: lượt duyệt còn nguyên; hết bị chặn thì đúng lệnh đó chạy, một lần.
#[tokio::test]
async fn bi_chan_khong_tieu_luot_duyet() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        for (index, (name, status, code)) in REFUSALS.into_iter().enumerate() {
            let key = Uuid::now_v7().to_string();
            let asked = setup.send(&key, None).await;
            assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{name}: {}", asked.text());
            let id = asked.json()["data"]["id"].as_str().unwrap().to_owned();
            setup.approve(&id).await;

            setup.refuse(name, true).await;
            let refused = setup.send(&key, Some(&id)).await;
            assert_eq!(refused.status_code(), status, "{name}: {}", refused.text());
            assert_eq!(refused.json()["code"], code, "{name}");
            assert_eq!(setup.runs.load(Ordering::SeqCst), index, "{name}: nothing ran");
            let state =
                setup.pending().await.into_iter().find(|(known, _)| *known == id).unwrap().1;
            assert_eq!(state, "approved", "{name}: the approval is not used up");

            setup.refuse(name, false).await;
            let ran = setup.send(&key, Some(&id)).await;
            assert_eq!(ran.status_code(), StatusCode::OK, "{name}: {}", ran.text());
            assert_eq!(ran.json()["data"], index + 1, "{name}");
        }
    })
    .await
    .unwrap();
}

/// Lệnh mới lúc bị chặn: đúng lời từ chối đó, không phải 202, và không ai bị nhờ duyệt.
#[tokio::test]
async fn bi_chan_thi_khong_tao_yeu_cau_duyet() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        for (name, status, code) in REFUSALS {
            setup.refuse(name, true).await;
            let refused = setup.send(&Uuid::now_v7().to_string(), None).await;
            assert_eq!(refused.status_code(), status, "{name}: {}", refused.text());
            assert_eq!(refused.json()["code"], code, "{name}");
            setup.refuse(name, false).await;
            assert_eq!(setup.pending().await, [], "{name}: nobody is asked");
        }
    })
    .await
    .unwrap();
}

/// 202 và lượt duyệt không hợp lệ (lệnh chưa chạy) không tính vào hạn mức; lệnh đã duyệt chạy thì tính một.
#[tokio::test]
async fn cho_duyet_khong_tinh_vao_han_muc() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let key = Uuid::now_v7().to_string();
        let asked = setup.send(&key, None).await;
        assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
        assert_eq!(setup.flush().await, 0, "waiting for a person");
        let id = asked.json()["data"]["id"].as_str().unwrap().to_owned();
        let early = setup.send(&key, Some(&id)).await;
        assert_eq!(early.json()["code"], "kernel.approval_invalid");
        assert_eq!(setup.flush().await, 0, "not approved yet");
        setup.approve(&id).await;
        setup.flush().await;
        let ran = setup.send(&key, Some(&id)).await;
        assert_eq!(ran.status_code(), StatusCode::OK, "{}", ran.text());
        assert_eq!(setup.flush().await, 1, "it ran");
        // Người thường (không phải agent) không qua duyệt: tính như mọi lệnh.
        let person = setup.app.post("/api/v1/shop/run").token("owner").send().await.unwrap();
        assert_eq!(person.status_code(), StatusCode::OK, "{}", person.text());
        assert_eq!(setup.flush().await, 1);
    })
    .await
    .unwrap();
}

/// Tool MCP cần duyệt: lúc bị chặn thì agent nhận đúng lời từ chối đó, không bị chỉ sang REST để xin duyệt một lệnh đằng
/// nào cũng bị chặn; hết bị chặn thì `approval_required`, không tính vào hạn mức.
#[tokio::test]
async fn tool_mcp_cung_thu_tu() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let client = setup.app.mcp("agent").await.unwrap();
        let call = async || {
            let answer = client.call_tool(tool("shop.run", json!({}))).await.unwrap();
            answer.structured_content.unwrap()["code"].as_str().unwrap_or_default().to_owned()
        };
        for (name, _, code) in REFUSALS {
            setup.refuse(name, true).await;
            assert_eq!(call().await, code, "{name}");
            setup.refuse(name, false).await;
            setup.flush().await;
            assert_eq!(call().await, "approval_required", "{name}");
            assert_eq!(setup.flush().await, 0, "{name}: a refused call costs nothing");
        }
        assert_eq!(setup.runs.load(Ordering::SeqCst), 0);
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
