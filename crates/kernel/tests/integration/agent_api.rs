//! Những chỗ agent gọi API hay đoán sai: tham số query lạ bị từ chối (REST, GraphQL chiếu từ REST), `title` của
//! Problem dịch theo `Accept-Language`, module khai trang tài liệu lỗi riêng (`Manifest::error_docs`), và
//! `tools/list` chỉ liệt kê tool người gọi thật sự gọi được (quyền chỉ đọc không thấy tool ghi).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Query, endpoint};
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa::IntoParams;

const PROBE_READ: Permission = Permission::new("probe.read", "Read probes.");

/// Filter of the probe list.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct ProbeFilter {
    /// Only probes in this state.
    status: Option<String>,
}

/// List probes, optionally filtered by `status`.
#[endpoint(
    get,
    path = "/items",
    permission = "probe.read",
    params(ProbeFilter),
    responses(
        (status = 200, description = "The filter applied.", body = Data<String>),
        (status = 400, description = "Unknown query parameter; code `unknown_query_parameter`.", body = Problem),
    )
)]
async fn items(Query(filter): Query<ProbeFilter>) -> Data<String> {
    Data { data: filter.status.unwrap_or_else(|| "all".to_owned()) }
}

/// Fail with the module's own error code.
#[endpoint(
    get,
    path = "/broken",
    public,
    responses((status = 409, description = "Always; code `probe.broken`.", body = Problem))
)]
async fn broken() -> Result<Data<String>, Error> {
    Err(Error::conflict("probe.broken", "The probe is broken."))
}

/// A form other systems post to with their own parameters (public: not checked).
#[endpoint(
    get,
    path = "/callback",
    public,
    responses((status = 200, description = "Received.", body = Data<String>))
)]
async fn callback() -> Data<String> {
    Data { data: "ok".to_owned() }
}

/// Run a probe; an AI agent's call waits for a person's approval.
#[endpoint(
    post,
    path = "/run",
    permission = "probe.read",
    approval = "agent",
    responses((status = 200, description = "Ran.", body = Data<String>))
)]
async fn run() -> Data<String> {
    Data { data: "ran".to_owned() }
}

#[derive(Deserialize)]
struct ThingPath {
    id: uuid::Uuid,
    #[allow(dead_code)]
    kind: String,
}

/// Read a thing by id (a path parameter that must be a UUID).
#[endpoint(
    get,
    path = "/things/{id}/{kind}",
    public,
    params(("id" = String, Path, description = "Id of the thing."), ("kind" = String, Path, description = "Kind.")),
    responses((status = 200, description = "The id.", body = Data<String>))
)]
async fn thing(
    autoxide_kernel::http::Path(path): autoxide_kernel::http::Path<ThingPath>,
) -> Data<String> {
    Data { data: path.id.to_string() }
}

struct Probe {
    error_docs: Option<&'static str>,
}

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        let manifest = Manifest::new("probe", "")
            .permissions([PROBE_READ])
            .translation("vi", r#"{"probe.broken": "Đầu dò hỏng."}"#);
        match self.error_docs {
            Some(page) => manifest.error_docs(page),
            None => manifest,
        }
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(routes![items, broken, callback, run, thing])?;
        context.tools([
            Tool::new(
                "look",
                "Look at the probes.",
                |_: TenantContext, _: Principal, _: NoInput| async { Ok::<_, Error>(true) },
            )
            .requires(PROBE_READ)
            .read_only(),
            // Tool ghi chỉ cần đăng nhập: người gọi có quyền chỉ đọc không gọi được, nên không thấy.
            Tool::new(
                "poke",
                "Poke a probe.",
                |_: TenantContext, _: Principal, _: NoInput| async { Ok::<_, Error>(true) },
            )
            .for_any_signed_in(),
        ])
    }
}

async fn app(test: &TestDatabase, error_docs: Option<&'static str>) -> TestApp {
    TestApp::builder(test)
        .user("reader", 1, &["probe.read"])
        .module(Probe { error_docs })
        .build()
        .await
        .unwrap()
}

#[tokio::test]
async fn tham_so_query_la_bi_tu_choi_va_neu_ten_hop_le() {
    TestDatabase::run(async |test| {
        let app = app(test, None).await;
        let ok = app.get("/api/v1/probe/items?status=open").token("reader").send().await.unwrap();
        assert_eq!(ok.status_code(), StatusCode::OK, "{}", ok.text());
        assert_eq!(ok.json()["data"], "open");

        // Gõ sai tên bộ lọc: không trả cả danh sách như thể đã lọc.
        let typo = app.get("/api/v1/probe/items?stauts=open").token("reader").send().await.unwrap();
        assert_eq!(typo.status_code(), StatusCode::BAD_REQUEST, "{}", typo.text());
        let problem = typo.json();
        assert_eq!(problem["code"], "unknown_query_parameter");
        let detail = problem["detail"].as_str().unwrap();
        assert!(detail.contains("`stauts`") && detail.contains("`status`"), "{detail}");
        assert_eq!(problem["errors"][0]["field"], "stauts");
        assert_eq!(problem["errors"][0]["code"], "unknown");

        // Bằng tiếng Việt: câu và ô lỗi đều dịch.
        let vi = app
            .get("/api/v1/probe/items?stauts=open")
            .token("reader")
            .header("accept-language", "vi")
            .send()
            .await
            .unwrap();
        let problem = vi.json();
        assert!(
            problem["detail"].as_str().unwrap().starts_with("Tham số query không có"),
            "{problem}"
        );
        assert_eq!(problem["errors"][0]["detail"], "không phải tham số query của endpoint này");

        // Người không có quyền nhận 403 như trước, không học được endpoint nhận tham số nào.
        let anonymous = app.get("/api/v1/probe/items?stauts=open").send().await.unwrap();
        assert_eq!(anonymous.status_code(), StatusCode::UNAUTHORIZED);

        // Endpoint công khai (OAuth, callback của nhà cung cấp…) theo chuẩn khác: không kiểm.
        let public = app.get("/api/v1/probe/callback?utm_source=x").send().await.unwrap();
        assert_eq!(public.status_code(), StatusCode::OK, "{}", public.text());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn graphql_chay_route_rest_nen_cung_bi_kiem() {
    TestDatabase::run(async |test| {
        let app = app(test, None).await;
        // Field GraphQL chiếu từ REST chỉ có đối số khai trong OpenAPI: đối số lạ bị GraphQL từ chối trước.
        let response = app
            .post("/api/v1/graphql")
            .without_idempotency_key()
            .token("reader")
            .json(json!({"query": "{ probe { items(stauts: \"open\") } }"}))
            .send()
            .await
            .unwrap();
        let answer = response.json();
        assert!(answer["errors"].as_array().is_some_and(|errors| !errors.is_empty()), "{answer}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn title_dich_theo_ngon_ngu() {
    TestDatabase::run(async |test| {
        let app = app(test, None).await;
        let en = app.get("/api/v1/probe/broken").send().await.unwrap().json();
        assert_eq!(en["title"], "Conflict");
        let vi = app.get("/api/v1/probe/broken").header("accept-language", "vi").send().await;
        let vi = vi.unwrap().json();
        assert_eq!(vi["title"], "Xung đột", "{vi}");
        assert_eq!(vi["detail"], "Đầu dò hỏng.");
        // Lỗi do thư viện trả (404 không có route) cũng dịch `title`.
        let missing = app.get("/api/v1/probe/nowhere").header("accept-language", "vi").send().await;
        assert_eq!(missing.unwrap().json()["title"], "Không tìm thấy");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn module_khai_trang_tai_lieu_loi_rieng() {
    TestDatabase::run(async |test| {
        let app = app(test, Some("https://probe.example/errors")).await;
        for language in ["en", "vi"] {
            let problem: Value = app
                .get("/api/v1/probe/broken")
                .header("accept-language", language)
                .send()
                .await
                .unwrap()
                .json();
            assert_eq!(problem["type"], "https://probe.example/errors#probe.broken", "{problem}");
        }
        // Mã của kernel vẫn trỏ danh mục của Autoxide.
        let kernel = app.get("/api/v1/probe/items?x=1").token("reader").send().await.unwrap();
        let kernel = kernel.json();
        assert_eq!(
            kernel["type"],
            autoxide_kernel::unstable::response::problem_type("unknown_query_parameter")
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn trang_tai_lieu_loi_sai_dang_la_loi_khoi_dong() {
    TestDatabase::run(async |test| {
        let started = TestApp::builder(test)
            .module(Probe { error_docs: Some("probe.example/errors#top") })
            .build()
            .await;
        let error = format!("{:?}", started.err().expect("a malformed URL must not start"));
        assert!(error.contains("error_docs"), "{error}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tools_list_chi_liet_ke_tool_goi_duoc() {
    TestDatabase::run(async |test| {
        let catalog = autoxide_kernel::unstable::access::PermissionCatalog::new(vec![(
            "probe",
            vec![PROBE_READ],
        )])
        .unwrap();
        let reader =
            Principal::new(uuid::Uuid::from_u128(2), ["probe.read".to_owned()]).read_only(&catalog);
        let app = TestApp::builder(test)
            .user("person", 1, &["probe.read"])
            .principal("viewer", reader)
            .module(Probe { error_docs: None })
            .build()
            .await
            .unwrap();
        let names = |tools: Vec<autoxide_testkit::mcp::Tool>| {
            let mut names: Vec<String> = tools.into_iter().map(|tool| tool.name).collect();
            names.sort();
            names
        };
        let person = app.mcp("person").await.unwrap();
        let listed = names(person.list_all_tools().await.unwrap());
        assert!(listed.contains(&"probe.poke".to_owned()), "{listed:?}");

        let viewer = app.mcp("viewer").await.unwrap();
        let listed = names(viewer.list_all_tools().await.unwrap());
        assert!(listed.contains(&"probe.look".to_owned()), "{listed:?}");
        assert!(!listed.contains(&"probe.poke".to_owned()), "{listed:?}");
        // Gọi thẳng vẫn bị chặn như trước (`read_only_access`), không thành "không có tool".
        let refused = viewer
            .request("tools/call", json!({"name": "probe.poke", "arguments": {}}))
            .await
            .unwrap();
        assert_eq!(refused["isError"], true, "{refused}");
        assert!(refused.to_string().contains("read_only_access"), "{refused}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lenh_can_duyet_sai_tham_so_khong_tao_yeu_cau_duyet() {
    TestDatabase::run(async |test| {
        let agent = Principal::new(uuid::Uuid::from_u128(3), ["probe.read".to_owned()])
            .via_api_key(uuid::Uuid::from_u128(4))
            .with_actor_kind(autoxide_kernel::access::ActorKind::Agent);
        let app = TestApp::builder(test)
            .principal("agent", agent)
            .module(Probe { error_docs: None })
            .build()
            .await
            .unwrap();
        // Tham số sai bị từ chối TRƯỚC lớp duyệt: không có yêu cầu duyệt nào cho một lệnh không bao giờ chạy được.
        let typo = app.post("/api/v1/probe/run?dry_rn=1").token("agent").send().await.unwrap();
        assert_eq!(typo.status_code(), StatusCode::BAD_REQUEST, "{}", typo.text());
        assert_eq!(typo.json()["code"], "unknown_query_parameter");
        // Gọi đúng: lớp duyệt vẫn giữ lệnh lại như trước.
        let asked = app.post("/api/v1/probe/run").token("agent").send().await.unwrap();
        assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
    })
    .await
    .unwrap();
}

// Tham số đường dẫn sai: lỗi nêu tên tham số và giá trị, ở cả tiếng Anh lẫn bản dịch.
#[tokio::test]
async fn tham_so_duong_dan_sai_giu_ten_va_gia_tri_sau_khi_dich() {
    TestDatabase::run(async |test| {
        let app = app(test, None).await;
        let en = app.get("/api/v1/probe/things/xyz/a").send().await.unwrap();
        assert_eq!(en.status_code(), StatusCode::BAD_REQUEST);
        let en = en.json();
        assert_eq!(en["code"], "invalid_path_parameter", "{en}");
        let detail = en["detail"].as_str().unwrap();
        assert!(detail.contains("`id`") && detail.contains("`xyz`"), "{detail}");
        let vi = app
            .get("/api/v1/probe/things/xyz/a")
            .header("accept-language", "vi")
            .send()
            .await
            .unwrap()
            .json();
        let detail = vi["detail"].as_str().unwrap();
        assert!(detail.contains("tham số đường dẫn `id`") && detail.contains("`xyz`"), "{detail}");
    })
    .await
    .unwrap();
}
