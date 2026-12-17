//! GraphQL: mỗi field chạy đúng handler REST — cùng permission, cùng khách, cùng idempotency, cùng
//! giới hạn; lỗi mang `code` của REST; giới hạn kích thước / độ sâu / số field gốc; quan hệ nạp theo lô.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::graphql::Relation;
use autoxide_kernel::http::{Params, Query};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest, page_of};
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

// Biến vắng trong object đầu vào.
mod absent;
// Trần đầu ra, ngân sách byte và introspection: tách riêng cho file ngắn.
mod budget;
// Module thử có danh sách, tạo, sửa, xoá theo khách.
mod labels;
// Các đường từ chối dịch vụ, hết giờ, lỗi dịch theo `code`, trần token.
mod refusals;

const PROBE_READ: Permission = Permission::new("probe.read", "Read the probe.");

/// Số lần endpoint danh sách người được gọi (đo việc nạp theo lô).
static PEOPLE_CALLS: AtomicUsize = AtomicUsize::new(0);

/// A person.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
struct Person {
    id: String,
    name: String,
}

/// A post.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
struct Post {
    id: String,
    author_id: String,
    title: String,
}

/// Filters of the people list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
struct PeopleQuery {
    /// Comma-separated ids.
    ids: Option<String>,
}

/// Filters of the post list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
struct PostsQuery {
    /// Comma-separated author ids.
    author_ids: Option<String>,
}

fn people() -> Vec<Person> {
    ["ann", "bob", "cid"].map(|id| Person { id: id.to_owned(), name: id.to_uppercase() }).to_vec()
}

fn posts() -> Vec<Post> {
    [("p1", "ann"), ("p2", "bob"), ("p3", "ann")]
        .map(|(id, author)| Post {
            id: id.to_owned(),
            author_id: author.to_owned(),
            title: format!("T{id}"),
        })
        .to_vec()
}

fn listed(raw: Option<&str>) -> Option<Vec<String>> {
    raw.map(|raw| raw.split(',').map(str::to_owned).collect())
}

/// List people.
#[autoxide_kernel::http::endpoint(get, path = "/people", permission = "probe.read",
    params(PeopleQuery, NaturalOrderPageQuery),
    responses((status = 200, description = "People.", body = Page<Person>)))]
async fn list_people(
    principal: Principal,
    Query(filter): Query<PeopleQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<Person>, Error> {
    principal.require(&PROBE_READ)?;
    PEOPLE_CALLS.fetch_add(1, Ordering::SeqCst);
    let page = PageRequest::try_from(page)?;
    let wanted = listed(filter.ids.as_deref());
    let found = people()
        .into_iter()
        .filter(|person| wanted.as_ref().is_none_or(|ids| ids.contains(&person.id)))
        .collect();
    page_of(found, |person| person.id.clone(), &page)
}

/// List posts.
#[autoxide_kernel::http::endpoint(get, path = "/posts", permission = "probe.read",
    params(PostsQuery, NaturalOrderPageQuery),
    responses((status = 200, description = "Posts.", body = Page<Post>)))]
async fn list_posts(
    principal: Principal,
    Query(filter): Query<PostsQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<Post>, Error> {
    principal.require(&PROBE_READ)?;
    let page = PageRequest::try_from(page)?;
    let wanted = listed(filter.author_ids.as_deref());
    let found = posts()
        .into_iter()
        .filter(|post| wanted.as_ref().is_none_or(|ids| ids.contains(&post.author_id)))
        .collect();
    page_of(found, |post| post.id.clone(), &page)
}

/// A large text.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
struct Blob {
    text: String,
}

/// One item of a long list.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
struct Item {
    kind: String,
}

/// A long list of small objects.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
struct Many {
    items: Vec<Item>,
}

/// Read a long list.
#[autoxide_kernel::http::endpoint(get, path = "/many", permission = "probe.read",
    responses((status = 200, description = "Items.", body = autoxide_kernel::response::Data<Many>)))]
async fn read_many(principal: Principal) -> Result<autoxide_kernel::response::Data<Many>, Error> {
    principal.require(&PROBE_READ)?;
    let items = (0..20_000).map(|_| Item { kind: "p".to_owned() }).collect();
    Ok(autoxide_kernel::response::Data { data: Many { items } })
}

/// Số lần endpoint chậm bắt đầu chạy (đo việc gửi lại sau khi hết giờ không chạy hai lần).
static SLOW_RUNS: AtomicUsize = AtomicUsize::new(0);

/// Read a large text.
#[autoxide_kernel::http::endpoint(get, path = "/blob", permission = "probe.read",
    responses((status = 200, description = "Text.", body = autoxide_kernel::response::Data<Blob>)))]
async fn read_blob(principal: Principal) -> Result<autoxide_kernel::response::Data<Blob>, Error> {
    principal.require(&PROBE_READ)?;
    Ok(autoxide_kernel::response::Data { data: Blob { text: "x".repeat(3_900_000) } })
}

/// Read a text of control characters (each one is six bytes once written as JSON).
#[autoxide_kernel::http::endpoint(get, path = "/controls", permission = "probe.read",
    responses((status = 200, description = "Text.", body = autoxide_kernel::response::Data<Blob>)))]
async fn read_controls(
    principal: Principal,
) -> Result<autoxide_kernel::response::Data<Blob>, Error> {
    principal.require(&PROBE_READ)?;
    Ok(autoxide_kernel::response::Data { data: Blob { text: "\u{1}".repeat(100_000) } })
}

/// Read a page larger than GraphQL takes from one REST call.
#[autoxide_kernel::http::endpoint(get, path = "/huge", permission = "probe.read",
    responses((status = 200, description = "Text.", body = autoxide_kernel::response::Data<String>)))]
async fn read_huge(principal: Principal) -> Result<autoxide_kernel::response::Data<String>, Error> {
    principal.require(&PROBE_READ)?;
    Ok(autoxide_kernel::response::Data { data: "x".repeat(4_500_000) })
}

/// Số lần lệnh ghi trả chữ dài chạy (đo field gốc bị bỏ vì hết ngân sách không chạy).
static TEXT_WRITES: AtomicUsize = AtomicUsize::new(0);

/// Write something and answer with a large text.
#[autoxide_kernel::http::endpoint(post, path = "/text", permission = "probe.read",
    responses((status = 200, description = "Text.", body = autoxide_kernel::response::Data<String>)))]
async fn write_text(
    principal: Principal,
) -> Result<autoxide_kernel::response::Data<String>, Error> {
    principal.require(&PROBE_READ)?;
    TEXT_WRITES.fetch_add(1, Ordering::SeqCst);
    Ok(autoxide_kernel::response::Data { data: "x".repeat(3_900_000) })
}

/// Write something and answer with an object holding a large text.
#[autoxide_kernel::http::endpoint(post, path = "/blob-writes", permission = "probe.read",
    responses((status = 200, description = "Text.", body = autoxide_kernel::response::Data<Blob>)))]
async fn write_blob(principal: Principal) -> Result<autoxide_kernel::response::Data<Blob>, Error> {
    principal.require(&PROBE_READ)?;
    TEXT_WRITES.fetch_add(1, Ordering::SeqCst);
    Ok(autoxide_kernel::response::Data { data: Blob { text: "x".repeat(3_900_000) } })
}

/// Do something slow.
#[autoxide_kernel::http::endpoint(post, path = "/slow", permission = "probe.read",
    responses((status = 200, description = "Done.", body = autoxide_kernel::response::Data<bool>)))]
async fn run_slow(principal: Principal) -> Result<autoxide_kernel::response::Data<bool>, Error> {
    principal.require(&PROBE_READ)?;
    SLOW_RUNS.fetch_add(1, Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
    Ok(autoxide_kernel::response::Data { data: true })
}

struct Probe;

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "").permissions([PROBE_READ]).graphql([
            Relation::one("Post", "author", "author_id", "probe_list_people", "ids"),
            Relation::many("Person", "posts", "probe_list_posts", "author_ids", "author_id"),
        ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(autoxide_kernel::routes![
            list_people,
            list_posts,
            read_blob,
            read_controls,
            read_huge,
            read_many,
            run_slow,
            write_blob,
            write_text
        ])?;
        Ok(())
    }
}

/// Gửi `query` (và `variables`) tới `/api/v1/graphql` với token `who` (rỗng: không đăng nhập).
async fn graphql(app: &TestApp, who: &str, query: &str, variables: Value) -> Value {
    let mut request = app
        .post("/api/v1/graphql")
        .without_idempotency_key()
        .json(json!({"query": query, "variables": variables}));
    if !who.is_empty() {
        request = request.token(who);
    }
    let response = request.send().await.unwrap();
    assert_eq!(response.status_code(), StatusCode::OK, "{}", response.text());
    response.json()
}

/// Gửi `query` với `Accept-Language: vi`.
async fn graphql_vi(app: &TestApp, query: &str) -> Value {
    let response = app
        .post("/api/v1/graphql")
        .without_idempotency_key()
        .token("ann")
        .header("accept-language", "vi")
        .json(json!({"query": query}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status_code(), StatusCode::OK, "{}", response.text());
    response.json()
}

/// Bị từ chối trước bước kiểm hợp lệ của thư viện: đúng một lỗi, mã của một trong các giới hạn đếm trước.
fn assert_refused_early(answer: &Value) {
    let codes = [
        "graphql_too_many_parts",
        "graphql_too_complex",
        "graphql_too_many_fields",
        "graphql_too_deep",
    ];
    assert!(codes.contains(&first_code(answer)), "{answer}");
    assert_eq!(answer["errors"].as_array().map(Vec::len), Some(1), "{answer}");
}

fn first_code(answer: &Value) -> &str {
    answer["errors"][0]["extensions"]["code"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn field_chay_dung_quyen_va_khach_nhu_rest() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .user_in("a", "admin_a", 1, &["label.manage"])
            .user_in("a", "reader_a", 2, &[])
            .user_in("b", "admin_b", 3, &["label.manage"])
            .provide::<dyn IdempotencyStore>(Arc::new(
                autoxide_testkit::MemoryIdempotencyStore::default(),
            ))
            .module(labels::Labels::new())
            .build()
            .await
            .unwrap();
        let create = "mutation($name: String!, $key: String) { \
                      label_create_label(input: {name: $name}, idempotency_key: $key) { id name } }";

        // Thiếu permission: field null, lỗi mang đúng `code` REST trả cho cùng người gọi; không ghi gì.
        let denied = graphql(&app, "reader_a", create, json!({"name": "Alpha"})).await;
        assert_eq!(denied["data"]["label_create_label"], Value::Null, "{denied}");
        let rest = app
            .post("/api/v1/label")
            .token("reader_a")
            .json(json!({"name": "Alpha"}))
            .send()
            .await
            .unwrap();
        assert_eq!(rest.status_code(), StatusCode::FORBIDDEN);
        assert_eq!(first_code(&denied), rest.json()["code"].as_str().unwrap(), "{denied}");
        assert_eq!(denied["errors"][0]["extensions"]["status"], 403);
        assert_eq!(denied["errors"][0]["path"], json!(["label_create_label"]), "{denied}");

        // Có permission: tạo được; gọi lại cùng `idempotency_key` trả đúng bản đầu, không tạo thêm.
        let key = Uuid::now_v7().to_string();
        let created = graphql(&app, "admin_a", create, json!({"name": "Alpha", "key": key})).await;
        let id = created["data"]["label_create_label"]["id"].as_str().unwrap().to_owned();
        assert_eq!(created["data"]["label_create_label"]["name"], "Alpha");
        let again = graphql(&app, "admin_a", create, json!({"name": "Alpha", "key": key})).await;
        assert_eq!(again["data"]["label_create_label"]["id"], id.as_str(), "{again}");

        // Đọc qua connection: khách `a` thấy, khách `b` không thấy.
        let list = "{ label_list_labels(first: 50) { nodes { id name } edges { cursor node { id } } \
                    pageInfo { hasNextPage hasPreviousPage endCursor } } }";
        let mine = graphql(&app, "reader_a", list, json!({})).await;
        let names: Vec<&str> = mine["data"]["label_list_labels"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|node| node["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["Alpha"], "{mine}");
        assert_eq!(mine["data"]["label_list_labels"]["pageInfo"]["hasNextPage"], false);
        assert_eq!(mine["data"]["label_list_labels"]["pageInfo"]["hasPreviousPage"], false);
        let other = graphql(&app, "admin_b", list, json!({})).await;
        assert_eq!(other["data"]["label_list_labels"]["nodes"], json!([]), "{other}");

        // Người của `a` chọn khách `b` bằng header: GraphQL từ chối đúng như REST.
        let crossing = app
            .post("/api/v1/graphql")
            .token("admin_a")
            .header("autoxide-tenant", "b")
            .json(json!({"query": list}))
            .send()
            .await
            .unwrap();
        let rest = app
            .get("/api/v1/label")
            .token("admin_a")
            .header("autoxide-tenant", "b")
            .send()
            .await
            .unwrap();
        assert!(rest.status_code().as_u16() >= 400, "{}", rest.text());
        // Credential của khách khác bị chặn ngay ở endpoint, cùng status và `code` như REST.
        assert_eq!(crossing.status_code(), rest.status_code(), "{}", crossing.text());
        assert_eq!(crossing.json()["code"], rest.json()["code"], "{}", crossing.text());

        // Sửa bản ghi của khách khác bằng id của nó: không thấy, như REST.
        let rename =
            "mutation($id: ID!) { label_update_label(id: $id, input: {name: \"Beta\"}) { id } }";
        let foreign = graphql(&app, "admin_b", rename, json!({"id": id})).await;
        assert_eq!(foreign["data"]["label_update_label"], Value::Null, "{foreign}");
        let rest = app
            .patch(&format!("/api/v1/label/{id}"))
            .token("admin_b")
            .json(json!({"name": "Beta"}))
            .send()
            .await
            .unwrap();
        assert_eq!(first_code(&foreign), rest.json()["code"].as_str().unwrap(), "{foreign}");

        // Không đăng nhập: lỗi xác thực của REST.
        let anonymous = graphql(&app, "", list, json!({})).await;
        let rest = app.get("/api/v1/label").send().await.unwrap();
        assert_eq!(rest.status_code(), StatusCode::UNAUTHORIZED);
        assert_eq!(first_code(&anonymous), rest.json()["code"].as_str().unwrap(), "{anonymous}");

        // Lỗi kiểm dữ liệu giữ `errors` của REST.
        let invalid = graphql(
            &app,
            "admin_a",
            create,
            json!({"name": "", "key": Uuid::now_v7().to_string()}),
        )
        .await;
        let rest = app
            .post("/api/v1/label")
            .token("admin_a")
            .json(json!({"name": ""}))
            .send()
            .await
            .unwrap();
        assert_eq!(first_code(&invalid), rest.json()["code"].as_str().unwrap(), "{invalid}");
        assert!(invalid["errors"][0]["extensions"]["errors"].is_array(), "{invalid}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn moi_field_goc_dem_nhu_mot_request_rest() {
    TestDatabase::run(async |test| {
        let robot = Principal::new(Uuid::from_u128(9), Vec::<String>::new())
            .via_api_key(Uuid::from_u128(10));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_PER_MINUTE", "1")
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_BURST", "2")
            .principal("robot", robot)
            .build()
            .await
            .unwrap();
        let answer = graphql(
            &app,
            "robot",
            "{ a: kernel_list_record_types { nodes { kind } } b: kernel_list_record_types { nodes { kind } } \
             c: kernel_list_record_types { nodes { kind } } }",
            json!({}),
        )
        .await;
        let limited = answer["errors"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|error| error["extensions"]["code"] == "rate_limited")
            .count();
        // Burst 2: request GraphQL mang credential được xác thực (đếm một lượt), field `a` dùng lượt thứ hai, `b`
        // và `c` bị chặn — mỗi field đếm như một request REST.
        assert_eq!(limited, 2, "{answer}");
        assert_eq!(answer["data"]["a"]["nodes"], json!([]), "{answer}");
        assert!(answer["errors"][0]["extensions"]["retry_after"].is_number(), "{answer}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gioi_han_chong_tu_choi_dich_vu() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).user("ann", 1, &[]).build().await.unwrap();

        let many: String = (0..21)
            .map(|index| format!("f{index}: kernel_list_record_types {{ nodes {{ kind }} }} "))
            .collect();
        let answer = graphql(&app, "ann", &format!("{{ {many} }}"), json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_many_fields", "{answer}");
        assert!(answer.get("data").is_none(), "{answer}");

        // Field dữ liệu: sâu quá `AUTOXIDE_GRAPHQL_MAX_DEPTH` (10).
        let deep =
            "{ kernel_list_record_types { a { b { c { d { e { f { g { h { i { j } } } } } } } } } } }";
        let answer = graphql(&app, "ann", deep, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_deep", "{answer}");
        // Cây introspection: tới 16 tầng (query chuẩn của client cần ~13), sâu hơn thì từ chối.
        let of_type = "ofType { ".repeat(13) + "name" + &" }".repeat(13);
        let deep = format!("{{ __schema {{ types {{ fields {{ type {{ {of_type} }} }} }} }} }}");
        let answer = graphql(&app, "ann", &deep, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_deep", "{answer}");

        let broken = graphql(&app, "ann", "{ kernel_list_record_types { ", json!({})).await;
        assert_eq!(first_code(&broken), "graphql_invalid_query", "{broken}");
        let unknown = graphql(&app, "ann", "{ no_such_field }", json!({})).await;
        assert_eq!(first_code(&unknown), "graphql_invalid_query", "{unknown}");

        let batch = app
            .post("/api/v1/graphql")
            .token("ann")
            .json(json!([{"query": "{ api_version }"}]))
            .send()
            .await
            .unwrap();
        assert_eq!(batch.status_code(), StatusCode::BAD_REQUEST);
        assert_eq!(batch.json()["code"], "graphql_batch_unsupported");

        let huge = format!(
            "{{\"query\": \"{{ kernel_list_record_types {{ nodes {{ kind }} }} }}\", \"x\": \"{}\"}}",
            "a".repeat(70_000)
        );
        let too_large = app
            .post("/api/v1/graphql")
            .token("ann")
            .header("content-type", "application/json")
            .bytes(huge)
            .send()
            .await
            .unwrap();
        assert_eq!(too_large.status_code(), StatusCode::PAYLOAD_TOO_LARGE);

        let text = app
            .post("/api/v1/graphql")
            .header("content-type", "text/plain")
            .bytes("{ kernel_list_record_types { nodes { kind } } }")
            .send()
            .await
            .unwrap();
        assert_eq!(text.status_code(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tat_graphql_hay_tat_introspection_theo_cau_hinh() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_GRAPHQL_INTROSPECTION", "false")
            .user("ann", 1, &[])
            .build()
            .await
            .unwrap();
        let answer = graphql(&app, "ann", "{ __schema { queryType { name } } }", json!({})).await;
        assert!(answer["errors"].is_array(), "{answer}");
        let fine =
            graphql(&app, "ann", "{ kernel_list_record_types { nodes { kind } } }", json!({}))
                .await;
        assert!(fine.get("errors").is_none(), "{fine}");

        let off =
            TestApp::builder(test).setting("AUTOXIDE_GRAPHQL", "false").build().await.unwrap();
        let response = off
            .post("/api/v1/graphql")
            .json(json!({"query": "{ api_version }"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(response.json()["code"], "graphql_disabled");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quan_he_nap_theo_lo_va_giu_quyen() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ann", 1, &["probe.read"])
            .module(Probe)
            .build()
            .await
            .unwrap();
        let before = PEOPLE_CALLS.load(Ordering::SeqCst);
        let answer = graphql(
            &app,
            "ann",
            "{ probe_list_posts { nodes { title author { name } } } }",
            json!({}),
        )
        .await;
        assert!(answer.get("errors").is_none(), "{answer}");
        let authors: Vec<&str> = answer["data"]["probe_list_posts"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|post| post["author"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(authors, ["ANN", "BOB", "ANN"]);
        assert_eq!(
            PEOPLE_CALLS.load(Ordering::SeqCst) - before,
            1,
            "ba bài, một lời gọi REST cho tác giả"
        );

        let answer =
            graphql(&app, "ann", "{ probe_list_people { nodes { id posts { id } } } }", json!({}))
                .await;
        assert!(answer.get("errors").is_none(), "{answer}");
        assert_eq!(
            answer["data"]["probe_list_people"]["nodes"],
            json!([
                {"id": "ann", "posts": [{"id": "p1"}, {"id": "p3"}]},
                {"id": "bob", "posts": [{"id": "p2"}]},
                {"id": "cid", "posts": []},
            ])
        );

        // Không có permission: field gốc lỗi, không lộ gì qua quan hệ.
        let stranger =
            TestApp::builder(test).user("eve", 2, &[]).module(Probe).build().await.unwrap();
        let answer = graphql(
            &stranger,
            "eve",
            "{ probe_list_posts { nodes { author { name } } } }",
            json!({}),
        )
        .await;
        assert_eq!(answer["data"]["probe_list_posts"], Value::Null, "{answer}");
        assert_eq!(first_code(&answer), "permission_denied", "{answer}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn agent_goi_lenh_can_duyet_qua_graphql_nhu_rest() {
    TestDatabase::run(async |test| {
        let robot = Principal::new(Uuid::from_u128(9), ["label.manage".to_owned()])
            .via_api_key(Uuid::from_u128(10))
            .with_actor_kind(autoxide_kernel::access::ActorKind::Agent);
        let app = TestApp::builder(test)
            .user("boss", 1, &["label.manage"])
            .principal("robot", robot)
            .provide::<dyn IdempotencyStore>(Arc::new(
                autoxide_testkit::MemoryIdempotencyStore::default(),
            ))
            .module(labels::Labels::new())
            .build()
            .await
            .unwrap();
        let created = app
            .post("/api/v1/label")
            .token("boss")
            .json(json!({"name": "Old"}))
            .send()
            .await
            .unwrap();
        let id = created.json()["data"]["id"].as_str().unwrap().to_owned();
        let delete = "mutation($id: ID!, $key: String, $approval: ID) { \
                      label_delete_label(id: $id, idempotency_key: $key, approval: $approval) }";
        let key = Uuid::now_v7().to_string();

        // Agent: chưa làm gì, nhận yêu cầu duyệt.
        let waiting = graphql(&app, "robot", delete, json!({"id": id, "key": key})).await;
        assert_eq!(first_code(&waiting), "approval_required", "{waiting}");
        let approval =
            waiting["errors"][0]["extensions"]["approval"]["id"].as_str().unwrap().to_owned();
        let still = app.get("/api/v1/label").token("boss").send().await.unwrap().json();
        assert_eq!(still["data"].as_array().unwrap().len(), 1, "chưa xoá: {still}");

        // Mã duyệt bịa: bị từ chối như REST.
        let forged = graphql(
            &app,
            "robot",
            delete,
            json!({"id": id, "key": Uuid::now_v7().to_string(), "approval": Uuid::now_v7()}),
        )
        .await;
        assert_eq!(first_code(&forged), "kernel.approval_invalid", "{forged}");

        // Người duyệt, agent gửi lại đúng lệnh với cùng key và mã duyệt: chạy.
        let approved = app
            .post(&format!("/api/v1/kernel/approvals/{approval}/approve"))
            .token("boss")
            .send()
            .await
            .unwrap();
        assert!(approved.status_code().as_u16() < 300, "{}", approved.text());
        let done =
            graphql(&app, "robot", delete, json!({"id": id, "key": key, "approval": approval}))
                .await;
        assert!(done.get("errors").is_none(), "{done}");
        assert_eq!(done["data"]["label_delete_label"], true, "{done}");
        let after = app.get("/api/v1/label").token("boss").send().await.unwrap().json();
        assert_eq!(after["data"], json!([]), "{after}");
    })
    .await
    .unwrap();
}
