//! GraphQL (bước 71 G7): mỗi field chạy đúng handler REST — cùng permission, cùng khách, cùng idempotency, cùng
//! giới hạn; lỗi mang `code` của REST; giới hạn kích thước / độ sâu / số field gốc; quan hệ nạp theo lô.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::graphql::Relation;
use autoxide_kernel::http::{Params, Query};
use autoxide_kernel::idempotency::IdempotencyStore;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest, page_of};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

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
            .user_in("a", "admin_a", 1, &["kernel.tags.manage"])
            .user_in("a", "reader_a", 2, &[])
            .user_in("b", "admin_b", 3, &["kernel.tags.manage"])
            .provide::<dyn IdempotencyStore>(Arc::new(
                autoxide_testkit::MemoryIdempotencyStore::default(),
            ))
            .build()
            .await
            .unwrap();
        let create = "mutation($name: String!, $key: String) { \
                      kernel_create_tag(input: {name: $name}, idempotency_key: $key) { id name } }";

        // Thiếu permission: field null, lỗi mang đúng `code` REST trả cho cùng người gọi; không ghi gì.
        let denied = graphql(&app, "reader_a", create, json!({"name": "Alpha"})).await;
        assert_eq!(denied["data"]["kernel_create_tag"], Value::Null, "{denied}");
        let rest = app
            .post("/api/v1/kernel/tags")
            .token("reader_a")
            .json(json!({"name": "Alpha"}))
            .send()
            .await
            .unwrap();
        assert_eq!(rest.status_code(), StatusCode::FORBIDDEN);
        assert_eq!(first_code(&denied), rest.json()["code"].as_str().unwrap(), "{denied}");
        assert_eq!(denied["errors"][0]["extensions"]["status"], 403);
        assert_eq!(denied["errors"][0]["path"], json!(["kernel_create_tag"]), "{denied}");

        // Có permission: tạo được; gọi lại cùng `idempotency_key` trả đúng bản đầu, không tạo thêm.
        let key = Uuid::now_v7().to_string();
        let created = graphql(&app, "admin_a", create, json!({"name": "Alpha", "key": key})).await;
        let id = created["data"]["kernel_create_tag"]["id"].as_str().unwrap().to_owned();
        assert_eq!(created["data"]["kernel_create_tag"]["name"], "Alpha");
        let again = graphql(&app, "admin_a", create, json!({"name": "Alpha", "key": key})).await;
        assert_eq!(again["data"]["kernel_create_tag"]["id"], id.as_str(), "{again}");

        // Đọc qua connection: khách `a` thấy, khách `b` không thấy.
        let list = "{ kernel_list_tags(first: 50) { nodes { id name } edges { cursor node { id } } \
                    pageInfo { hasNextPage hasPreviousPage endCursor } } }";
        let mine = graphql(&app, "reader_a", list, json!({})).await;
        let names: Vec<&str> = mine["data"]["kernel_list_tags"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|node| node["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["Alpha"], "{mine}");
        assert_eq!(mine["data"]["kernel_list_tags"]["pageInfo"]["hasNextPage"], false);
        assert_eq!(mine["data"]["kernel_list_tags"]["pageInfo"]["hasPreviousPage"], false);
        let other = graphql(&app, "admin_b", list, json!({})).await;
        assert_eq!(other["data"]["kernel_list_tags"]["nodes"], json!([]), "{other}");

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
            .get("/api/v1/kernel/tags")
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
            "mutation($id: ID!) { kernel_update_tag(id: $id, input: {name: \"Beta\"}) { id } }";
        let foreign = graphql(&app, "admin_b", rename, json!({"id": id})).await;
        assert_eq!(foreign["data"]["kernel_update_tag"], Value::Null, "{foreign}");
        let rest = app
            .patch(&format!("/api/v1/kernel/tags/{id}"))
            .token("admin_b")
            .json(json!({"name": "Beta"}))
            .send()
            .await
            .unwrap();
        assert_eq!(first_code(&foreign), rest.json()["code"].as_str().unwrap(), "{foreign}");

        // Không đăng nhập: lỗi xác thực của REST.
        let anonymous = graphql(&app, "", list, json!({})).await;
        let rest = app.get("/api/v1/kernel/tags").send().await.unwrap();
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
            .post("/api/v1/kernel/tags")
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
            "{ a: kernel_list_tags { nodes { id } } b: kernel_list_tags { nodes { id } } \
             c: kernel_list_tags { nodes { id } } }",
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
            .map(|index| format!("f{index}: kernel_list_tags {{ nodes {{ id }} }} "))
            .collect();
        let answer = graphql(&app, "ann", &format!("{{ {many} }}"), json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_many_fields", "{answer}");
        assert!(answer.get("data").is_none(), "{answer}");

        // Field dữ liệu: sâu quá `AUTOXIDE_GRAPHQL_MAX_DEPTH` (10).
        let deep =
            "{ kernel_list_tags { a { b { c { d { e { f { g { h { i { j } } } } } } } } } } }";
        let answer = graphql(&app, "ann", deep, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_deep", "{answer}");
        // Cây introspection: tới 16 tầng (query chuẩn của client cần ~13), sâu hơn thì từ chối.
        let of_type = "ofType { ".repeat(13) + "name" + &" }".repeat(13);
        let deep = format!("{{ __schema {{ types {{ fields {{ type {{ {of_type} }} }} }} }} }}");
        let answer = graphql(&app, "ann", &deep, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_deep", "{answer}");

        let broken = graphql(&app, "ann", "{ kernel_list_tags { ", json!({})).await;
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
            "{{\"query\": \"{{ kernel_list_tags {{ nodes {{ id }} }} }}\", \"x\": \"{}\"}}",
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
            .bytes("{ kernel_list_tags { nodes { id } } }")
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
        let fine = graphql(&app, "ann", "{ kernel_list_tags { nodes { id } } }", json!({})).await;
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
        let robot = Principal::new(Uuid::from_u128(9), ["kernel.tags.manage".to_owned()])
            .via_api_key(Uuid::from_u128(10))
            .with_actor_kind(autoxide_kernel::access::ActorKind::Agent);
        let app = TestApp::builder(test)
            .user("boss", 1, &["kernel.tags.manage"])
            .principal("robot", robot)
            .provide::<dyn IdempotencyStore>(Arc::new(
                autoxide_testkit::MemoryIdempotencyStore::default(),
            ))
            .build()
            .await
            .unwrap();
        let created = app
            .post("/api/v1/kernel/tags")
            .token("boss")
            .json(json!({"name": "Old"}))
            .send()
            .await
            .unwrap();
        let id = created.json()["data"]["id"].as_str().unwrap().to_owned();
        let delete = "mutation($id: ID!, $key: String, $approval: ID) { \
                      kernel_delete_tag(id: $id, idempotency_key: $key, approval: $approval) }";
        let key = Uuid::now_v7().to_string();

        // Agent: chưa làm gì, nhận yêu cầu duyệt.
        let waiting = graphql(&app, "robot", delete, json!({"id": id, "key": key})).await;
        assert_eq!(first_code(&waiting), "approval_required", "{waiting}");
        let approval =
            waiting["errors"][0]["extensions"]["approval"]["id"].as_str().unwrap().to_owned();
        let still = app.get("/api/v1/kernel/tags").token("boss").send().await.unwrap().json();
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
        assert_eq!(done["data"]["kernel_delete_tag"], true, "{done}");
        let after = app.get("/api/v1/kernel/tags").token("boss").send().await.unwrap().json();
        assert_eq!(after["data"], json!([]), "{after}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chan_cac_duong_tu_choi_dich_vu_kiem_doc_lap_neu() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ann", 1, &[])
            .provide::<dyn IdempotencyStore>(Arc::new(autoxide_testkit::MemoryIdempotencyStore::default()))
            .build()
            .await
            .unwrap();

        // Giá trị lồng vài nghìn tầng: từ chối trước khi parse (parser đệ quy, tràn stack thì cả tiến trình chết).
        let deep = format!("{{ kernel_list_tags(order: {}1{}) {{ nodes {{ id }} }} }}", "[".repeat(5000), "]".repeat(5000));
        let answer = graphql(&app, "ann", &deep, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_deep", "{answer}");

        // "Fragment bomb": kích thước sau khi mở fragment nhân đôi mỗi tầng; từ chối trước bước kiểm hợp lệ.
        let mut bomb = String::from("query { ...F0 }");
        for index in 0..30 {
            bomb.push_str(&format!(" fragment F{index} on Query {{ ...F{} ...F{} }}", index + 1, index + 1));
        }
        bomb.push_str(" fragment F30 on Query { kernel_list_tags { nodes { id } } }");
        let started = std::time::Instant::now();
        let answer = graphql(&app, "ann", &bomb, json!({})).await;
        // Đếm field gốc theo mỗi lần xuất hiện chặn nó trước cả bước đếm kích thước.
        assert!(
            ["graphql_too_many_fields", "graphql_too_complex"].contains(&first_code(&answer)),
            "{answer}"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(5));

        // Ký tự NUL trong đối số: lỗi `invalid_character` như REST, trên cả hai database (Postgres không nhận NUL).
        let nul = graphql(
            &app,
            "ann",
            "query($kind: String!) { kernel_list_record_notes(kind: $kind, id: \"x\") { nodes { id } } }",
            json!({"kind": "a\u{0}b"}),
        )
        .await;
        assert_eq!(first_code(&nul), "invalid_character", "{nul}");

        // Credential hỏng: 401 như REST ngay ở endpoint, client làm mới token được.
        let stale = app
            .post("/api/v1/graphql")
            .without_idempotency_key()
            .token("no-such-token")
            .json(json!({"query": "{ kernel_list_tags { nodes { id } } }"}))
            .send()
            .await
            .unwrap();
        assert_eq!(stale.status_code(), StatusCode::UNAUTHORIZED, "{}", stale.text());

        // Header `Idempotency-Key` trên chính request GraphQL bị bỏ qua: gửi lại cùng key vẫn chạy lại, không 409.
        for _ in 0..2 {
            let response = app
                .post("/api/v1/graphql")
                .token("ann")
                .header("idempotency-key", "same-key")
                .json(json!({"query": "{ kernel_list_tags { nodes { id } } }"}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status_code(), StatusCode::OK, "{}", response.text());
            assert!(response.json().get("errors").is_none(), "{}", response.text());
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tran_loi_goi_va_ngan_sach_dau_ra() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_GRAPHQL_MAX_ROOT_FIELDS", "50")
            .user("ann", 1, &["probe.read"])
            .module(Probe)
            .build()
            .await
            .unwrap();
        // 50 field gốc (50 lời gọi) cộng lô quan hệ của chúng (gom chung một lô): 51 lời gọi REST > 50.
        let many: String = (0..50)
            .map(|index| format!("p{index}: probe_list_posts {{ nodes {{ author {{ name }} }} }} "))
            .collect();
        let answer = graphql(&app, "ann", &format!("{{ {many} }}"), json!({})).await;
        let refused = answer["errors"]
            .as_array()
            .unwrap_or_else(|| panic!("{answer}"))
            .iter()
            .filter(|error| error["extensions"]["code"] == "graphql_too_many_calls")
            .count();
        assert!(refused > 0, "{answer}");

        // Một lời gọi REST 3,9 MB, chọn lại cùng field chữ 9 lần: vượt ngân sách 32 MiB.
        let aliases: String = (0..9).map(|index| format!("t{index}: text ")).collect();
        let answer =
            graphql(&app, "ann", &format!("{{ probe_read_blob {{ {aliases} }} }}"), json!({}))
                .await;
        let codes: Vec<&str> = answer["errors"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|error| error["extensions"]["code"].as_str())
            .collect();
        assert!(codes.contains(&"graphql_response_too_large"), "{codes:?}");
        // Ít alias: trong ngân sách.
        let fine = graphql(&app, "ann", "{ probe_read_blob { a: text b: text } }", json!({})).await;
        assert!(fine.get("errors").is_none());

        // Chuỗi ký tự điều khiển: 100 KB trong bộ nhớ nhưng 600 KB khi viết ra JSON. 70 alias: 7 MB theo độ dài
        // chuỗi, 42 MB sau escape — vượt ngân sách; lỗi chỉ báo một lần dù mọi alias sau đó đều vượt.
        let aliases: String = (0..70).map(|index| format!("t{index}: text ")).collect();
        let answer =
            graphql(&app, "ann", &format!("{{ probe_read_controls {{ {aliases} }} }}"), json!({}))
                .await;
        let codes: Vec<&str> = answer["errors"]
            .as_array()
            .unwrap_or_else(|| panic!("data of {} bytes", answer.to_string().len()))
            .iter()
            .filter_map(|error| error["extensions"]["code"].as_str())
            .collect();
        assert_eq!(codes, ["graphql_response_too_large"]);
        let fine = graphql(&app, "ann", "{ probe_read_controls { a: text } }", json!({})).await;
        assert!(fine.get("errors").is_none(), "{}", fine["errors"]);
        assert_eq!(fine["data"]["probe_read_controls"]["a"].as_str().map(str::len), Some(100_000));

        // Alias dài: mỗi object chép tên trả về của từng field chọn — tính theo độ dài tên, vượt ngân sách.
        let long: String =
            (0..8).map(|index| format!("{}{index}: kind ", "k".repeat(244))).collect();
        let answer = graphql(
            &app,
            "ann",
            &format!("{{ probe_read_many {{ items {{ {long} }} }} }}"),
            json!({}),
        )
        .await;
        let codes: Vec<&str> = answer["errors"]
            .as_array()
            .unwrap_or_else(|| panic!("data of {} bytes", answer.to_string().len()))
            .iter()
            .filter_map(|error| error["extensions"]["code"].as_str())
            .collect();
        assert_eq!(codes, ["graphql_response_too_large"]);

        // Mutation (field gốc chạy lần lượt): lệnh đã chạy mà kết quả vượt trần (16 MiB thân REST) báo
        // `graphql_result_omitted` ở path của nó; lệnh sau không chạy, mỗi lệnh báo `graphql_budget_not_started`.
        let before = TEXT_WRITES.load(Ordering::SeqCst);
        let writes: String = (0..10).map(|index| format!("w{index}: probe_write_text ")).collect();
        let answer = graphql(&app, "ann", &format!("mutation {{ {writes} }}"), json!({})).await;
        let errors: Vec<(String, String)> = answer["errors"]
            .as_array()
            .unwrap_or_else(|| panic!("{}", answer.to_string().len()))
            .iter()
            .map(|error| {
                (
                    error["path"][0].as_str().unwrap_or_default().to_owned(),
                    error["extensions"]["code"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect();
        let expected: Vec<(String, String)> = (4..10)
            .map(|index| {
                let code = if index == 4 {
                    "graphql_result_omitted"
                } else {
                    "graphql_budget_not_started"
                };
                (format!("w{index}"), code.to_owned())
            })
            .collect();
        assert_eq!(errors, expected);
        assert_eq!(TEXT_WRITES.load(Ordering::SeqCst) - before, 5);
        assert_eq!(answer["data"]["w3"].as_str().map(str::len), Some(3_900_000));

        // Hết ngân sách đầu ra ở field lồng của lệnh đầu (alias chữ dài): lệnh sau không chạy, lỗi ở path của nó.
        let before = TEXT_WRITES.load(Ordering::SeqCst);
        let aliases: String = (0..9).map(|index| format!("t{index}: text ")).collect();
        let answer = graphql(
            &app,
            "ann",
            &format!(
                "mutation {{ a: probe_write_blob {{ {aliases} }} b: probe_write_blob {{ text }} }}"
            ),
            json!({}),
        )
        .await;
        let errors: Vec<(String, String)> = answer["errors"]
            .as_array()
            .unwrap_or_else(|| panic!("{}", answer.to_string().len()))
            .iter()
            .map(|error| {
                (
                    error["path"][0].as_str().unwrap_or_default().to_owned(),
                    error["extensions"]["code"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect();
        assert!(
            errors.contains(&("b".to_owned(), "graphql_budget_not_started".to_owned())),
            "{errors:?}"
        );
        assert_eq!(TEXT_WRITES.load(Ordering::SeqCst) - before, 1);

        // Danh sách dài phần tử nhỏ, chọn `__typename` dưới nhiều alias (thư viện tự trả, không resolver nào tính):
        // mỗi phần tử là một object với ngần ấy mục — tính theo phần tử × số field chọn, vượt ngân sách.
        let names: String = (0..60).map(|index| format!("a{index}: __typename ")).collect();
        let answer = graphql(
            &app,
            "ann",
            &format!("{{ probe_read_many {{ items {{ {names} }} }} }}"),
            json!({}),
        )
        .await;
        let codes: Vec<&str> = answer["errors"]
            .as_array()
            .unwrap_or_else(|| panic!("data of {} bytes", answer.to_string().len()))
            .iter()
            .filter_map(|error| error["extensions"]["code"].as_str())
            .collect();
        assert!(codes.contains(&"graphql_response_too_large"), "{codes:?}");
        assert!(
            answer["data"]["probe_read_many"]["items"].is_null(),
            "{}",
            answer.to_string().len()
        );
        // Cùng danh sách, ít field: trả đủ.
        let fine =
            graphql(&app, "ann", "{ probe_read_many { items { kind __typename } } }", json!({}))
                .await;
        assert!(fine.get("errors").is_none(), "{}", fine["errors"]);
        assert_eq!(fine["data"]["probe_read_many"]["items"].as_array().map(Vec::len), Some(20_000));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn het_gio_giua_chung_luu_ket_qua_khong_ro_nhu_rest() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS", "4")
            .user("ann", 1, &["probe.read"])
            .provide::<dyn IdempotencyStore>(Arc::new(
                autoxide_testkit::MemoryIdempotencyStore::default(),
            ))
            .module(Probe)
            .build()
            .await
            .unwrap();
        let slow = "mutation($key: String) { probe_run_slow(idempotency_key: $key) }";
        let key = Uuid::now_v7().to_string();
        let before = SLOW_RUNS.load(Ordering::SeqCst);
        let first = graphql(&app, "ann", slow, json!({"key": key})).await;
        assert_eq!(first["data"]["probe_run_slow"], Value::Null, "{first}");
        assert_eq!(first_code(&first), "request_timeout", "{first}");
        // Gửi lại cùng key: lớp idempotency trả kết quả "không rõ" đã lưu, lệnh không chạy lần hai.
        let again = graphql(&app, "ann", slow, json!({"key": key})).await;
        assert_eq!(again["data"]["probe_run_slow"], Value::Null, "{again}");
        assert_eq!(first_code(&again), "idempotency_result_unknown", "{again}");
        assert_eq!(SLOW_RUNS.load(Ordering::SeqCst) - before, 1, "{again}");
        // Mutation chạy lần lượt: field đầu bị cắt giữa chừng (`request_timeout`), field sau chưa bắt đầu khi hết giờ —
        // mã riêng `request_not_started`, không chạy.
        let two = "mutation($a: String, $b: String) { \
                   first: probe_run_slow(idempotency_key: $a) second: probe_run_slow(idempotency_key: $b) }";
        let before = SLOW_RUNS.load(Ordering::SeqCst);
        let answer = graphql(
            &app,
            "ann",
            two,
            json!({"a": Uuid::now_v7().to_string(), "b": Uuid::now_v7().to_string()}),
        )
        .await;
        let code_at = |field: &str| {
            answer["errors"]
                .as_array()
                .and_then(|errors| errors.iter().find(|error| error["path"][0] == field))
                .and_then(|error| error["extensions"]["code"].as_str())
                .unwrap_or_default()
                .to_owned()
        };
        assert_eq!(code_at("first"), "request_timeout", "{answer}");
        assert_eq!(code_at("second"), "request_not_started", "{answer}");
        assert_eq!(SLOW_RUNS.load(Ordering::SeqCst) - before, 1, "{answer}");
    })
    .await
    .unwrap();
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

#[tokio::test]
async fn loi_rieng_cua_graphql_dich_theo_code() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).user("ann", 1, &[]).build().await.unwrap();
        // Từ chối trước khi chạy, có tham số.
        let many: String = (0..21)
            .map(|index| format!("f{index}: kernel_list_tags {{ nodes {{ id }} }} "))
            .collect();
        let answer = graphql_vi(&app, &format!("{{ {many} }}")).await;
        assert_eq!(first_code(&answer), "graphql_too_many_fields", "{answer}");
        assert_eq!(
            answer["errors"][0]["message"],
            "Truy vấn chọn hơn 20 field ở tầng gốc; hãy tách thành nhiều request.",
            "{answer}"
        );
        // Lỗi thư viện báo (cú pháp): câu tiếng Việt, chi tiết của thư viện giữ nguyên.
        let broken = graphql_vi(&app, "{ no_such_field }").await;
        assert_eq!(first_code(&broken), "graphql_invalid_query", "{broken}");
        let message = broken["errors"][0]["message"].as_str().unwrap();
        assert!(message.starts_with("Truy vấn GraphQL không hợp lệ: "), "{message}");
        // Không nêu ngôn ngữ: tiếng Anh.
        let english = graphql(&app, "ann", "{ no_such_field }", json!({})).await;
        let message = english["errors"][0]["message"].as_str().unwrap();
        assert!(message.starts_with("The query is invalid: "), "{message}");
    })
    .await
    .unwrap();
}

/// PT2-L2: một query ẩn danh ~63 KiB lặp directive không được trả về hàng MB lỗi kiểm hợp lệ. Quá nhiều directive /
/// đối số: từ chối trước khi kiểm (một lỗi); ít hơn trần mà vẫn nhiều lỗi: tối đa 50 lỗi cộng một lỗi tóm tắt.
#[tokio::test]
async fn khong_khuech_dai_loi_kiem_hop_le() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).build().await.unwrap();

        let flood = format!(
            "{{ kernel_list_tags {} {{ nodes {{ id }} }} }}",
            "@skip(if: true) ".repeat(4000)
        );
        assert!(flood.len() < 64 * 1024);
        let response = app
            .post("/api/v1/graphql")
            .without_idempotency_key()
            .json(json!({"query": flood}))
            .send()
            .await
            .unwrap();
        let body = response.text();
        assert!(body.len() < 4096, "trả {} byte", body.len());
        let answer: Value = serde_json::from_str(&body).unwrap();
        assert_refused_early(&answer);

        // Tên operation dài lặp trong mỗi lỗi "biến không dùng" (kiểm độc lập): tên dài bị từ chối trước khi parse;
        // tên ngắn mà nhiều biến thì biến được đếm như đối số.
        let variables: String = (0..3000).map(|index| format!("$v{index}: Int ")).collect();
        let long = format!(
            "query {}({variables}) {{ kernel_list_tags {{ nodes {{ id }} }} }}",
            "N".repeat(20_000)
        );
        let answer = graphql(&app, "", &long, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_name_too_long", "{answer}");
        assert_eq!(answer["errors"].as_array().unwrap().len(), 1);
        let many = format!("query Q({variables}) {{ kernel_list_tags {{ nodes {{ id }} }} }}");
        let answer = graphql(&app, "", &many, json!({})).await;
        assert_refused_early(&answer);

        // Hàng nghìn spread tới fragment không có (kiểm độc lập): bị chặn trước bước kiểm hợp lệ, một lỗi. Fragment không
        // dùng chứa hàng nghìn field lạ: bị bỏ khỏi document trước khi kiểm, không sinh lỗi nào.
        let missing = format!("{{ __typename {} }}", "...A ".repeat(12_000));
        let answer = graphql(&app, "", &missing, json!({})).await;
        assert_refused_early(&answer);
        assert_eq!(answer["errors"].as_array().unwrap().len(), 1, "{answer}");
        let unused = format!("{{ __typename }} fragment F on Query {{ {} }}", "a ".repeat(30_000));
        let answer = graphql(&app, "", &unused, json!({})).await;
        assert!(answer.get("errors").is_none(), "{answer}");

        // Kiểm độc lập lần 3. Field cùng tên trả về lặp lại (rule gộp field so từng cái với cái đầu, mỗi đối số một
        // lỗi): bình phương; chặn trước khi kiểm.
        let arguments = "first: 1 ".repeat(999);
        let quadratic = format!("{{ obj {{ z: a({arguments}) {} }} }}", "z: b ".repeat(998));
        let answer = graphql(&app, "", &quadratic, json!({})).await;
        assert_refused_early(&answer);
        // Fragment không dùng nhân rule đó lên: bỏ khỏi document trước khi kiểm, không còn lỗi nào từ chúng.
        let mut unused = format!(
            "{{ __typename }} fragment F on Query {{ z: a({}) {} }}",
            "first: 1 ".repeat(150),
            "z: b ".repeat(150)
        );
        for index in 0..200 {
            unused.push_str(&format!(" fragment G{index} on Query {{ ...F }}"));
        }
        let started = std::time::Instant::now();
        let answer = graphql(&app, "", &unused, json!({})).await;
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert!(answer.get("errors").is_none(), "{answer}");
        // Nhiều operation × biến chưa khai báo qua một fragment: không nêu operation thì từ chối; nêu thì chỉ operation
        // đó được kiểm, và mọi tham chiếu biến được đếm.
        let variables: String = (0..4000).map(|index| format!("$v{index} ")).collect();
        let mut many = format!("fragment F on Query {{ ...M @include(if: [{variables}]) }}");
        for index in 0..1000 {
            many.push_str(&format!(" query Q{index} {{ ...F }}"));
        }
        let answer = graphql(&app, "", &many, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_operation_required", "{answer}");
        let named = app
            .post("/api/v1/graphql")
            .without_idempotency_key()
            .json(json!({"query": many, "operationName": "Q7"}))
            .send()
            .await
            .unwrap();
        let answer: Value = named.json();
        assert_refused_early(&answer);

        // Kiểm độc lập lần 4. Biến lớn dùng lại nhiều lần: thư viện chép giá trị mỗi lần dùng.
        let refs = "$v ".repeat(1900);
        let copies = app
            .post("/api/v1/graphql")
            .without_idempotency_key()
            .json(json!({"query": format!("{{ __typename @skip(if: [{refs}]) }}"), "variables": {"v": vec![1; 28_000]}}))
            .send()
            .await
            .unwrap();
        let answer: Value = copies.json();
        assert_refused_early(&answer);
        // Biến là một chuỗi lớn (một nút JSON) dùng lại nhiều lần: tính theo cỡ, không theo số nút.
        let big = "a".repeat(60_000);
        let refs = "$v ".repeat(495);
        for query in [
            format!("query($v: Boolean) {{ a @skip(if: [{refs}]) }}"),
            format!("query($v: String) {{ b(x: [{refs}]) }}"),
            format!(
                "query($v: Boolean) {{ {} }} fragment F on Query {{ a @skip(if: $v) }}",
                "...F ".repeat(10)
            ),
        ] {
            let answer = graphql(&app, "", &query, json!({"v": big})).await;
            assert_eq!(first_code(&answer), "graphql_too_many_parts", "{query}: {answer}");
        }
        // Biến không gửi lên mà có giá trị mặc định lớn: tính theo cỡ giá trị mặc định.
        let defaulted = format!("query($d: String = \"{big}\") {{ b(x: [{}]) }}", "$d ".repeat(495));
        let answer = graphql(&app, "", &defaulted, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_many_parts", "{answer}");
        // Dùng một lần thì không bị chặn vì cỡ (lỗi kiểu là chuyện khác).
        let answer =
            graphql(&app, "", "query($v: Boolean) { __typename @skip(if: $v) }", json!({"v": big})).await;
        assert_ne!(first_code(&answer), "graphql_too_many_parts", "{answer}");
        // Fragment toả nhánh (`F1 { ...F0 ...F0 }`…): field gốc tính theo mỗi lần xuất hiện.
        let mut fan = String::from("{ ...F10 } fragment F0 on Query { __typename }");
        for index in 1..=10 {
            fan.push_str(&format!(" fragment F{index} on Query {{ a{index}: __typename ...F{0} ...F{0} }}", index - 1));
        }
        let answer = graphql(&app, "", &fan, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_many_fields", "{answer}");
        // Fragment bomb không có field nào (kiểm độc lập lần 5): mỗi lần mở spread tính một bước.
        let mut empty = String::from("{ ...F28 } fragment F0 on Query { ...Missing }");
        for index in 1..=28 {
            empty.push_str(&format!(" fragment F{index} on Query {{ ...F{0} ...F{0} }}", index - 1));
        }
        let started = std::time::Instant::now();
        let answer = graphql(&app, "", &empty, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_complex", "{answer}");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        // Chuỗi spread dài: từ chối trước mọi phép đếm đệ quy.
        let mut chain = String::from("{ ...F0 }");
        for index in 0..100 {
            chain.push_str(&format!(" fragment F{index} on Query {{ ...F{} }}", index + 1));
        }
        chain.push_str(" fragment F100 on Query { __typename }");
        let answer = graphql(&app, "", &chain, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_deep", "{answer}");
        // Field lạ: lỗi không kèm gợi ý "Did you mean" (tốn CPU theo số field của kiểu).
        let answer = graphql(&app, "", "{ kernel_list_tagz { nodes { id } } }", json!({})).await;
        assert!(!answer.to_string().contains("Did you mean"), "{answer}");

        // Dưới trần nhưng mỗi directive lạ là một lỗi: chỉ 50 lỗi đầu, rồi một lỗi báo phần bị lược.
        let unknown =
            format!("{{ kernel_list_tags {} {{ nodes {{ id }} }} }}", "@nope ".repeat(300));
        let answer = graphql(&app, "", &unknown, json!({})).await;
        let errors = answer["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 51, "{answer}");
        let last = &errors[50];
        assert_eq!(last["extensions"]["code"], "graphql_too_many_errors", "{answer}");
        assert!(last["message"].as_str().unwrap().contains("250"), "{last}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tran_token_truoc_khi_parse() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_GRAPHQL_MAX_BODY_BYTES", "262144")
            .build()
            .await
            .unwrap();
        // Thân lớn toàn dấu ngoặc ngắn: từ chối trước khi parse.
        let many = format!("{{ b(x: [{}]) }}", "[]".repeat(40_000));
        let started = std::time::Instant::now();
        let answer = graphql(&app, "", &many, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_many_tokens", "{answer}");
        assert_eq!(answer["errors"].as_array().map(Vec::len), Some(1), "{answer}");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        // Chuỗi khối không đóng: từ chối trước khi parse, một lượt quét.
        let unclosed = format!("{{ a }} {}", "\\\"\"\"".repeat(25_000));
        let started = std::time::Instant::now();
        let answer = graphql(&app, "", &unclosed, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_invalid_query", "{answer}");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert!(answer.to_string().contains("block string"), "{answer}");
        let answer = graphql(&app, "", "{ a(x: [\"\"\"x\"]) }", json!({})).await;
        assert_eq!(first_code(&answer), "graphql_invalid_query", "{answer}");
        assert!(answer.to_string().contains("block string"), "{answer}");
        // Lỗi cú pháp thường: vẫn một lỗi, có vị trí.
        let answer = graphql(&app, "", "{ a(", json!({})).await;
        assert_eq!(first_code(&answer), "graphql_invalid_query", "{answer}");
        assert!(
            answer["errors"][0]["locations"].as_array().is_some_and(|list| !list.is_empty()),
            "{answer}"
        );
        // Dưới trần thì đi tiếp tới các bước kiểm sau.
        let fewer = format!("{{ b(x: [{}]) }}", "[]".repeat(30_000));
        let answer = graphql(&app, "", &fewer, json!({})).await;
        assert_ne!(first_code(&answer), "graphql_too_many_tokens", "{answer}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chan_introspection_lap_va_cac_duong_dem_le() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ann", 1, &[])
            .setting("AUTOXIDE_GRAPHQL_MAX_BODY_BYTES", "262144")
            .build()
            .await
            .unwrap();
        // Introspection một lần: trả lời như thường.
        let once =
            graphql(&app, "", "{ __schema { types { name fields { name } } } }", json!({})).await;
        assert!(
            once["data"]["__schema"]["types"].as_array().is_some_and(|types| !types.is_empty())
        );
        // Cùng field introspection dưới nhiều alias (mỗi alias một bản sao schema): từ chối trước khi chạy.
        let copies: String =
            (0..40).map(|index| format!("t{index}: types {{ name fields {{ name }} }} ")).collect();
        let answer = graphql(&app, "", &format!("{{ __schema {{ {copies} }} }}"), json!({})).await;
        assert_eq!(first_code(&answer), "graphql_introspection_repeated", "{answer}");
        assert!(answer.get("data").is_none_or(Value::is_null), "{answer}");
        let answer = graphql(
            &app,
            "",
            "{ a: __schema { queryType { name } } b: __schema { queryType { name } } }",
            json!({}),
        )
        .await;
        assert_eq!(first_code(&answer), "graphql_introspection_repeated", "{answer}");
        let answer = graphql(
            &app,
            "",
            "{ __schema { types { a: fields { name } b: fields { name } } } }",
            json!({}),
        )
        .await;
        assert_eq!(first_code(&answer), "graphql_introspection_repeated", "{answer}");

        // `__typename` dưới nhiều alias trong cây introspection (mỗi alias thêm một mục cho mọi field của schema).
        let names: String = (0..40).map(|index| format!("a{index}: __typename ")).collect();
        let answer = graphql(
            &app,
            "",
            &format!("{{ __schema {{ types {{ fields {{ name {names} }} }} }} }}"),
            json!({}),
        )
        .await;
        assert_eq!(first_code(&answer), "graphql_introspection_repeated", "{answer}");
        // Một `__typename` mỗi tầng: trả lời như thường.
        let once = graphql(
            &app,
            "",
            "{ __schema { __typename types { __typename name fields { __typename name } } } }",
            json!({}),
        )
        .await;
        assert!(once.get("errors").is_none(), "{once}");
        assert_eq!(once["data"]["__schema"]["types"][0]["__typename"], "__Type");

        // Query introspection chuẩn của graphql-js (GraphiQL, Apollo, codegen): `ofType` lồng sâu hơn trần độ sâu của
        // field dữ liệu, vẫn trả lời.
        let answer = graphql(&app, "", INTROSPECTION_QUERY, json!({})).await;
        assert!(answer.get("errors").is_none(), "{}", answer["errors"]);
        assert!(
            answer["data"]["__schema"]["types"].as_array().is_some_and(|types| types.len() > 10)
        );
        // `__schema` và `__type` cùng query: mỗi field gốc một lần, được.
        let answer = graphql(
            &app,
            "",
            "{ __schema { queryType { name } } __type(name: \"Query\") { name } }",
            json!({}),
        )
        .await;
        assert!(answer.get("errors").is_none(), "{answer}");
        assert_eq!(answer["data"]["__type"]["name"], "Query");

        // Câu lỗi dịch vẫn bị cắt: lỗi cú pháp chép cả dòng nguồn vào câu.
        let line = format!("{{ a {} (", "b ".repeat(20_000));
        let answer = graphql_vi(&app, &line).await;
        assert_eq!(first_code(&answer), "graphql_invalid_query", "{answer}");
        let message = answer["errors"][0]["message"].as_str().unwrap();
        assert!(message.starts_with("Truy vấn GraphQL không hợp lệ: "), "{message}");
        assert!(message.len() <= 1024 + '…'.len_utf8(), "{}", message.len());

        // Comment và xuống dòng tính vào trần token.
        let comments = format!("{{ a {}}}", "#\n".repeat(70_000));
        let answer = graphql(&app, "", &comments, json!({})).await;
        assert_eq!(first_code(&answer), "graphql_too_many_tokens", "{answer}");

        // Văn bản dài viết thẳng trong đối số (dấu phẩy, `$`, ngoặc trong chuỗi) không làm query "quá phức tạp".
        let text = "a, $b: [c] {d}, ".repeat(1_500);
        let answer = graphql(
            &app,
            "ann",
            &format!("mutation {{ kernel_create_tag(input: {{name: \"{text}\"}}) {{ id }} }}"),
            json!({}),
        )
        .await;
        assert!(
            !["graphql_too_complex", "graphql_too_many_parts"].contains(&first_code(&answer)),
            "{answer}"
        );
        assert!(
            answer["errors"][0]["path"].as_array().is_some_and(|path| !path.is_empty()),
            "{answer}"
        );
    })
    .await
    .unwrap();
}

/// `getIntrospectionQuery()` của graphql-js 16 (mô tả, directive lặp, `ofType` lồng 7 tầng).
const INTROSPECTION_QUERY: &str = r#"
query IntrospectionQuery {
  __schema {
    queryType { name }
    mutationType { name }
    subscriptionType { name }
    types { ...FullType }
    directives { name description isRepeatable locations args { ...InputValue } }
  }
}
fragment FullType on __Type {
  kind name description specifiedByURL
  fields(includeDeprecated: true) {
    name description args { ...InputValue } type { ...TypeRef } isDeprecated deprecationReason
  }
  inputFields { ...InputValue }
  interfaces { ...TypeRef }
  enumValues(includeDeprecated: true) { name description isDeprecated deprecationReason }
  possibleTypes { ...TypeRef }
}
fragment InputValue on __InputValue {
  name description type { ...TypeRef } defaultValue
}
fragment TypeRef on __Type {
  kind name
  ofType { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name
    ofType { kind name ofType { kind name } } } } } } }
}
"#;
