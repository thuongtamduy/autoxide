//! `RequestDomain`: request (nhất là route công khai) tới qua tên miền riêng nào của khách và tên miền đó gắn nút tổ
//! chức nào. Tên miền có / không gắn nút, địa chỉ chung, header chọn khách, khách khác cùng máy chủ, gắn / gỡ nút và
//! thu hồi khi tên miền đã nằm trong cache, bản sao đọc bị trễ, proxy tin cậy / lạ, HTTP/2, GraphQL, nhân sự nền tảng
//! vào khách khác, chế độ một khách.

use autoxide_kernel::tenancy::RequestDomain;
use autoxide_testkit::TestRequest;

use super::org_nodes::{OrgsModule, attach};
use super::*;

const PATH: &str = "/api/v1/site";

/// Module thử: website của khách, mỗi tên miền một chi nhánh.
struct Site;

/// The site a request reached.
#[derive(serde::Serialize, utoipa::ToSchema)]
struct Seen {
    tenant: String,
    domain: Option<String>,
    org: Option<Uuid>,
}

/// Tell which site of which tenant the request reached.
#[autoxide_kernel::http::endpoint(
    get,
    path = "/",
    public,
    responses((status = 200, description = "The site of the request.", body = Data<Seen>))
)]
async fn site(tenant: TenantContext, domain: RequestDomain) -> Result<Data<Seen>, Error> {
    let data = Seen {
        tenant: tenant.slug().to_owned(),
        domain: domain.name().map(str::to_owned),
        org: domain.org().map(|org| org.as_uuid()),
    };
    Ok(Data { data })
}

impl Module for Site {
    fn manifest(&self) -> Manifest {
        Manifest::new("site", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(autoxide_kernel::routes![site])
    }
}

/// Khách `a` có `store-a.test` (sẽ gắn nút) và `www-a.test` (cả khách), khách `b` có `store-b.test`.
fn builder(
    test: &TestDatabase,
    store_a: Uuid,
    store_b: Uuid,
) -> autoxide_testkit::TestAppBuilder<'_> {
    TestApp::builder(test)
        .tenant("a")
        .tenant("b")
        .domain("a", "store-a.test")
        .domain("a", "www-a.test")
        .domain("b", "store-b.test")
        .user_in("a", "admin-a", 1, &[MANAGE])
        .user_in("b", "admin-b", 2, &[MANAGE])
        .module(OrgsModule(vec![("a", store_a), ("b", store_b)]))
        .module(Site)
}

async fn id_of(app: &TestApp, token: &str, domain: &str) -> String {
    let list = app.get("/api/v1/kernel/domains").token(token).send().await.unwrap().json();
    let rows = list["data"].as_array().unwrap();
    let row = rows.iter().find(|row| row["domain"] == domain).unwrap();
    row["id"].as_str().unwrap().to_owned()
}

/// Gắn tên miền `domain` với nút `org` (`null`: cả khách).
async fn put_on(app: &TestApp, token: &str, domain: &str, org: Option<Uuid>) {
    let id = id_of(app, token, domain).await;
    let (status, body) = attach(app, token, &id, json!({"org_id": org})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

async fn data(request: TestRequest<'_>) -> Value {
    let answer = request.send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer.json()["data"].clone()
}

async fn at(app: &TestApp, host: &str) -> Value {
    data(app.get(PATH).host(host)).await
}

#[tokio::test]
async fn nut_cua_ten_mien_ma_request_toi() {
    TestDatabase::run(async |test| {
        let (store_a, store_b) = (Uuid::now_v7(), Uuid::now_v7());
        let app = builder(test, store_a, store_b).build().await.unwrap();
        put_on(&app, "admin-a", "store-a.test", Some(store_a)).await;
        put_on(&app, "admin-b", "store-b.test", Some(store_b)).await;

        let store = json!({"tenant": "a", "domain": "store-a.test", "org": store_a});
        assert_eq!(at(&app, "store-a.test").await, store);
        // Hoa thường, cổng, dấu chấm cuối: cùng một tên miền.
        assert_eq!(at(&app, "Store-A.Test.:8443").await, store);
        // Tên miền không gắn nút: biết tên miền, không có nút.
        assert_eq!(
            at(&app, "www-a.test").await,
            json!({"tenant": "a", "domain": "www-a.test", "org": null})
        );
        // Khách khác cùng máy chủ: nút của chính họ.
        assert_eq!(
            at(&app, "store-b.test").await,
            json!({"tenant": "b", "domain": "store-b.test", "org": store_b})
        );

        // Địa chỉ chung, khách chọn bằng header: không tên miền, không nút.
        let common = json!({"tenant": "a", "domain": null, "org": null});
        let by_header = app.get(PATH).host("api.platform.test").header("autoxide-tenant", "a");
        assert_eq!(data(by_header).await, common);
        // Header chọn khách B trên tên miền của A: KHÔNG nhận nút của A.
        let crossed = app.get(PATH).host("store-a.test").header("autoxide-tenant", "b");
        assert_eq!(data(crossed).await, json!({"tenant": "b", "domain": null, "org": null}));
        // Header nêu chính khách của tên miền (client gửi kèm mọi request): vẫn là website của chi nhánh.
        let same = app.get(PATH).host("store-a.test").header("autoxide-tenant", "a");
        assert_eq!(data(same).await, store);

        // Người đã đăng nhập: khách lấy từ credential, tên miền phải của khách đó.
        assert_eq!(data(app.get(PATH).host("store-a.test").token("admin-a")).await, store);
        let own = app.get(PATH).host("api.platform.test").token("admin-a");
        assert_eq!(data(own).await, common);
        let other = app.get(PATH).host("store-a.test").token("admin-b").send().await.unwrap();
        assert_eq!(other.json()["code"], "tenant_mismatch");

        // Host không của ai, không header: không biết khách, như `TenantContext`.
        let nobody = app.get(PATH).host("nobody.test").send().await.unwrap();
        assert_eq!(nobody.json()["code"], "tenant_required");
    })
    .await
    .unwrap();
}

/// Trang trên tên miền của A gọi API ở địa chỉ chung (CORS): khách là A nhờ `Origin`, nhưng request không tới qua tên
/// miền riêng nên không có nút.
#[tokio::test]
async fn origin_cua_trang_khong_tinh_la_ten_mien_cua_request() {
    TestDatabase::run(async |test| {
        let (store_a, store_b) = (Uuid::now_v7(), Uuid::now_v7());
        let app = builder(test, store_a, store_b).build().await.unwrap();
        put_on(&app, "admin-a", "store-a.test", Some(store_a)).await;
        let request =
            app.get(PATH).host("api.platform.test").header("origin", "https://store-a.test");
        assert_eq!(data(request).await, json!({"tenant": "a", "domain": null, "org": null}));
    })
    .await
    .unwrap();
}

/// Tên miền đã nằm trong cache (vừa có request tới): đổi nút, gỡ nút, thu hồi có hiệu lực ngay ở máy chủ này; giữa hai
/// lần đổi, request không đọc lại bảng tên miền.
#[tokio::test]
async fn doi_nut_va_thu_hoi_co_hieu_luc_ngay_du_dang_cache() {
    TestDatabase::run(async |test| {
        let (store_a, store_b) = (Uuid::now_v7(), Uuid::now_v7());
        let app = builder(test, store_a, store_b).build().await.unwrap();
        assert_eq!(at(&app, "store-a.test").await["org"], Value::Null);
        put_on(&app, "admin-a", "store-a.test", Some(store_a)).await;
        assert_eq!(at(&app, "store-a.test").await["org"], json!(store_a));

        // Đã có trong cache: không câu nào đọc bảng tên miền nữa.
        let (answer, statements) = app.statements(at(&app, "store-a.test")).await;
        assert_eq!(answer["org"], json!(store_a));
        assert!(
            !statements.iter().any(|sql| sql.contains("kernel_tenant_domains")),
            "{statements:?}"
        );

        put_on(&app, "admin-a", "store-a.test", None).await;
        assert_eq!(
            at(&app, "store-a.test").await,
            json!({"tenant": "a", "domain": "store-a.test", "org": null})
        );

        // Gắn lại rồi thu hồi: tên miền không còn chọn khách, và khách chọn bằng header cũng không thấy nút cũ.
        put_on(&app, "admin-a", "store-a.test", Some(store_a)).await;
        assert_eq!(at(&app, "store-a.test").await["org"], json!(store_a));
        let id = id_of(&app, "admin-a", "store-a.test").await;
        let gone = app.delete(&format!("/api/v1/kernel/domains/{id}")).token("admin-a");
        assert_eq!(gone.send().await.unwrap().status_code(), StatusCode::NO_CONTENT);
        let answer = app.get(PATH).host("store-a.test").send().await.unwrap();
        assert_eq!(answer.json()["code"], "tenant_required");
        let by_header = app.get(PATH).host("store-a.test").header("autoxide-tenant", "a");
        assert_eq!(data(by_header).await, json!({"tenant": "a", "domain": null, "org": null}));

        // Khách B nhận tên miền đó: không thừa hưởng nút của A.
        let (_, added) = add(&app, "admin-b", "store-a.test").await;
        let record = &added["data"]["record"];
        app.dns().set_txt(record["name"].as_str().unwrap(), &[record["value"].as_str().unwrap()]);
        let (_, verified) = verify(&app, "admin-b", added["data"]["id"].as_str().unwrap()).await;
        assert_eq!(verified["data"]["status"], "verified", "{verified}");
        assert_eq!(
            at(&app, "store-a.test").await,
            json!({"tenant": "b", "domain": "store-a.test", "org": null})
        );
    })
    .await
    .unwrap();
}

/// Tên miền chưa xác minh dù đã gắn nút: chưa có hiệu lực.
#[tokio::test]
async fn ten_mien_chua_xac_minh_khong_co_nut() {
    TestDatabase::run(async |test| {
        let (store_a, store_b) = (Uuid::now_v7(), Uuid::now_v7());
        let app = builder(test, store_a, store_b).build().await.unwrap();
        let (status, body) = add(&app, "admin-a", "pending-a.test").await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        put_on(&app, "admin-a", "pending-a.test", Some(store_a)).await;
        let request = app.get(PATH).host("pending-a.test").header("autoxide-tenant", "a");
        assert_eq!(data(request).await, json!({"tenant": "a", "domain": null, "org": null}));
    })
    .await
    .unwrap();
}

/// Chế độ một khách: tên miền riêng không có tác dụng, luôn rỗng.
#[tokio::test]
async fn mot_khach_thi_luon_rong() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(Site).build().await.unwrap();
        assert_eq!(
            at(&app, "store-a.test").await,
            json!({"tenant": "default", "domain": null, "org": null})
        );
    })
    .await
    .unwrap();
}

/// Bản sao đọc bị trễ: đổi nút rồi thì request kế tiếp thấy nút mới (không đưa nút cũ trong bản sao trở lại cache), và
/// gỡ nút ngay sau đó thật sự ghi — không tưởng "vốn đã không gắn" theo bản sao.
#[tokio::test]
async fn doi_nut_khi_ban_sao_doc_bi_tre() {
    TestDatabase::run(async |test| {
        let (store_a, store_b) = (Uuid::now_v7(), Uuid::now_v7());
        let app = builder(test, store_a, store_b).build().await.unwrap();
        let id = id_of(&app, "admin-a", "store-a.test").await;
        let whole = json!({"tenant": "a", "domain": "store-a.test", "org": null});
        assert_eq!(at(&app, "store-a.test").await, whole);
        test.freeze_reads(app.database()).await.unwrap();

        let (status, body) = attach(&app, "admin-a", &id, json!({"org_id": store_a})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(at(&app, "store-a.test").await["org"], json!(store_a));
        let (status, body) = attach(&app, "admin-a", &id, json!({"org_id": null})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(at(&app, "store-a.test").await, whole);
        // Lệnh gỡ có ghi thật: event thứ hai mang nút cũ.
        let latest: Vec<(Option<Uuid>,)> = {
            use autoxide_kernel::unstable::db::SqlQueries as _;
            autoxide_testkit::all_tenants(app.database())
                .read_latest()
                .sql("SELECT org_id FROM kernel_tenant_domains WHERE domain = 'store-a.test'")
                .all()
                .await
                .unwrap()
        };
        assert_eq!(latest, [(None,)]);
    })
    .await
    .unwrap();
}

/// Tên miền do proxy chuyển tiếp chỉ tính khi kết nối đến từ dải tin cậy.
#[tokio::test]
async fn proxy_tin_cay_chuyen_tiep_ten_mien() {
    use tower::ServiceExt as _;
    TestDatabase::run(async |test| {
        let (store_a, store_b) = (Uuid::now_v7(), Uuid::now_v7());
        let app = builder(test, store_a, store_b)
            .setting("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For")
            .setting("AUTOXIDE_HTTP_TRUSTED_PROXIES", "10.0.0.0/24")
            .build()
            .await
            .unwrap();
        put_on(&app, "admin-a", "store-a.test", Some(store_a)).await;
        for (peer, domain, org) in [
            ("10.0.0.5", json!("store-a.test"), json!(store_a)),
            ("203.0.113.50", json!(null), json!(null)),
        ] {
            let mut request = axum::http::Request::get(PATH)
                .header("host", "internal.platform.test")
                .header("autoxide-tenant", "a")
                .header("x-forwarded-host", "store-a.test")
                .body(axum::body::Body::empty())
                .unwrap();
            let address: std::net::SocketAddr = format!("{peer}:4711").parse().unwrap();
            request.extensions_mut().insert(axum::extract::ConnectInfo(address));
            let answer = app.router().into_axum().oneshot(request).await.unwrap();
            let body = axum::body::to_bytes(answer.into_body(), usize::MAX).await.unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(
                body["data"],
                json!({"tenant": "a", "domain": domain, "org": org}),
                "{peer}"
            );
        }
    })
    .await
    .unwrap();
}

/// HTTP/2 không gửi `Host`, tên miền nằm ở `:authority` (URI của request).
#[tokio::test]
async fn http2_doc_ten_mien_tu_authority() {
    use tower::ServiceExt as _;
    TestDatabase::run(async |test| {
        let (store_a, store_b) = (Uuid::now_v7(), Uuid::now_v7());
        let app = builder(test, store_a, store_b).build().await.unwrap();
        put_on(&app, "admin-a", "store-a.test", Some(store_a)).await;
        let request = axum::http::Request::get(format!("https://store-a.test{PATH}"))
            .version(axum::http::Version::HTTP_2)
            .body(axum::body::Body::empty())
            .unwrap();
        let answer = app.router().into_axum().oneshot(request).await.unwrap();
        let body = axum::body::to_bytes(answer.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["data"], json!({"tenant": "a", "domain": "store-a.test", "org": store_a}));
    })
    .await
    .unwrap();
}

/// GraphQL chạy handler REST bên trong: cùng website như request bên ngoài.
#[tokio::test]
async fn graphql_thay_cung_ten_mien() {
    TestDatabase::run(async |test| {
        let (store_a, store_b) = (Uuid::now_v7(), Uuid::now_v7());
        let app = builder(test, store_a, store_b).build().await.unwrap();
        put_on(&app, "admin-a", "store-a.test", Some(store_a)).await;
        let query = json!({"query": "{ site_site { tenant domain org } }"});
        let ask = app.post("/api/v1/graphql").host("store-a.test").token("admin-a").json(query);
        let answer = ask.send().await.unwrap().json();
        assert_eq!(
            answer["data"]["site_site"],
            json!({"tenant": "a", "domain": "store-a.test", "org": store_a}),
            "{answer}"
        );
    })
    .await
    .unwrap();
}

/// Nhân sự nền tảng vào khách B từ tên miền của A: không nhận nút của A.
#[tokio::test]
async fn nhan_su_nen_tang_vao_khach_khac_khong_nhan_nut() {
    TestDatabase::run(async |test| {
        let (store_a, store_b) = (Uuid::now_v7(), Uuid::now_v7());
        let app = builder(test, store_a, store_b)
            .user("ops", 9, &["kernel.tenants.operate"])
            .build()
            .await
            .unwrap();
        put_on(&app, "admin-a", "store-a.test", Some(store_a)).await;
        let into = |slug: &str| {
            app.get(PATH).host("store-a.test").token("ops").header("autoxide-tenant", slug)
        };
        assert_eq!(data(into("b")).await, json!({"tenant": "b", "domain": null, "org": null}));
        assert_eq!(
            data(into("a")).await,
            json!({"tenant": "a", "domain": "store-a.test", "org": store_a})
        );
    })
    .await
    .unwrap();
}
