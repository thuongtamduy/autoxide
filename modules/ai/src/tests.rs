//! Test của module `ai` với một máy chủ HTTP giả chạy ngay trong test: không gọi mạng, không cần
//! key. Kiểm dạng request gửi đi và mọi nhánh của câu trả lời. Test chạm database chạy trên cả
//! SQLite và Postgres.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::unstable::ai::{Effort, EmbedKind, Embedder, Part, Prompt, TextModel};
use autoxide_kernel::unstable::config::{Config, ConfigSource};
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::{FakeProviderServer, ProviderRequest, Reply, TestDatabase};
use serde_json::{Value, json};

use crate::config::{EmbeddingConfig, Provider, TextConfig};
use crate::embedding::OpenAiEmbeddings;
use crate::providers::{self, Anthropic, OpenAi};
use crate::service::{Embeddings, Text};
use crate::usage::UsageBook;

/// Một câu trả lời định sẵn của máy chủ giả (của testkit).
fn ok(body: Value) -> Reply {
    Reply::json(200, body)
}

fn failing(status: u16, retry_after: Option<&'static str>) -> Reply {
    let body = json!({"type": "error", "error": {"type": "x", "message": "nope"}});
    let reply = Reply::json(status, body);
    match retry_after {
        Some(seconds) => reply.header("retry-after", seconds),
        None => reply,
    }
}

/// Máy chủ giả và mọi request nó đã nhận, theo thứ tự.
struct Fake {
    server: FakeProviderServer,
    log: Mutex<Vec<ProviderRequest>>,
}

impl Fake {
    fn seen(&self) -> Vec<ProviderRequest> {
        let mut log = self.log.lock().unwrap();
        log.extend(self.server.take_requests());
        log.clone()
    }
}

/// Máy chủ giả trả lần lượt `answers` cho `POST path` (câu cuối dùng lại nếu gọi thêm); trả địa chỉ gốc và nơi
/// ghi request.
async fn server(path: &str, answers: Vec<Reply>) -> (String, Arc<Fake>) {
    let server = FakeProviderServer::start().await.unwrap();
    for answer in answers {
        server.reply_with("POST", path, answer);
    }
    let url = server.url().to_owned();
    (url, Arc::new(Fake { server, log: Mutex::new(Vec::new()) }))
}

fn text_config(provider: Provider, base_url: &str) -> TextConfig {
    TextConfig {
        provider,
        api_key: Some("test-key".to_owned()),
        base_url: base_url.to_owned(),
        model: "model-x".to_owned(),
        images: true,
        timeout: Duration::from_secs(5),
        anthropic_fallback: true,
        openai_strict: true,
        openai_send_effort: false,
        openai_max_tokens_param: "max_completion_tokens".to_owned(),
        country: None,
    }
}

async fn database(test: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let kernel = Config::read(&mut reader);
    let (kernel, _) = reader.finish(kernel).unwrap();
    let database = Database::connect(&kernel.database).await.unwrap();
    Migrator::new(vec![ModuleMigrations::new("ai", crate::migration::all())])
        .unwrap()
        .up(&database)
        .await
        .unwrap();
    database
}

fn text(provider: Box<dyn providers::Provider>, book: Arc<UsageBook>) -> Text {
    let capabilities =
        autoxide_kernel::unstable::ai::Capabilities::enabled("x".into(), "model-x".into())
            .images(true);
    Text { provider: Some(Arc::from(provider)), capabilities, book, tenant_override: None }
}

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {"title": {"type": "string"}},
        "required": ["title"],
        "additionalProperties": false
    })
}

fn prompt(input: Vec<Part>) -> Prompt {
    Prompt::new("test.title", "Write a title.".into(), schema())
        .input(input)
        .effort(Effort::Low)
        .max_output_tokens(500)
}

fn anthropic_answer(text: &str, stop: &str) -> Value {
    json!({
        "model": "model-x",
        "stop_reason": stop,
        "content": [{"type": "thinking", "thinking": ""}, {"type": "text", "text": text}],
        "usage": {"input_tokens": 10, "output_tokens": 5, "cache_read_input_tokens": 2}
    })
}

fn openai_answer(content: &str, finish: &str) -> Value {
    json!({
        "model": "model-x",
        "choices": [{"finish_reason": finish, "message": {"role": "assistant", "content": content, "refusal": null}}],
        "usage": {"prompt_tokens": 7, "completion_tokens": 3}
    })
}

/// Anthropic: header, thân request (schema, effort, fallback, ảnh trước chữ), kết quả trong khối
/// `text` sau khối `thinking`, token cộng vào hạn mức.
#[tokio::test]
async fn anthropic_dang_request_va_ket_qua() {
    TestDatabase::run(async |test| {
        let (url, fake) = server(
            "/v1/messages",
            vec![ok(anthropic_answer(r#"{"title": "Đà Lạt"}"#, "end_turn"))],
        )
        .await;
        let database = database(test).await;
        let tenant = autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone())
            .default_tenant();
        let book = Arc::new(UsageBook::new(0));
        let model = text(
            Box::new(Anthropic::new(&text_config(Provider::Anthropic, &url)).unwrap()),
            book.clone(),
        );
        let image = Part::Image { media_type: "image/png".into(), bytes: vec![1, 2, 3] };
        let done = model
            .generate(&tenant, prompt(vec![Part::Text("Một bài về Đà Lạt".into()), image]))
            .await
            .unwrap();
        assert_eq!(done.output, json!({"title": "Đà Lạt"}));
        assert_eq!((done.usage.input_tokens, done.usage.output_tokens), (12, 5));
        assert_eq!(book.used_today(&tenant).await.unwrap(), 17);

        let seen = fake.seen()[0].clone();
        assert_eq!(seen.path, "/v1/messages");
        assert_eq!(seen.header("x-api-key").unwrap(), "test-key");
        assert_eq!(seen.header("anthropic-version").unwrap(), providers::ANTHROPIC_VERSION);
        assert_eq!(seen.header("anthropic-beta").unwrap(), providers::ANTHROPIC_FALLBACK_BETA);
        let body = seen.json();
        assert_eq!(body["model"], "model-x");
        assert_eq!(body["system"], "Write a title.");
        assert_eq!(body["max_tokens"], 500);
        assert_eq!(body["fallbacks"], "default");
        assert_eq!(body["output_config"]["effort"], "low");
        assert_eq!(body["output_config"]["format"]["schema"], schema());
        let content = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(
            (content[0]["type"].as_str(), content[1]["type"].as_str()),
            (Some("image"), Some("text"))
        );
        assert_eq!(content[0]["source"]["data"], "AQID");
        assert!(body.get("temperature").is_none());
    })
    .await
    .unwrap();
}

/// Mọi nhánh lỗi: từ chối, bị cắt, sai dạng rồi đúng (thử lại một lần), sai dạng hai lần, sai
/// key, rate limit có `retry-after`, quá tải, hết giờ chờ.
#[tokio::test]
async fn anthropic_cac_nhanh_loi() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let tenant = autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone())
            .default_tenant();
        let book = Arc::new(UsageBook::new(0));
        let answers = vec![
            ok(anthropic_answer("", "refusal")),
            ok(anthropic_answer(r#"{"title": "x"#, "max_tokens")),
            ok(anthropic_answer("not json", "end_turn")),
            ok(anthropic_answer(r#"{"title": "second try"}"#, "end_turn")),
            ok(anthropic_answer(r#"{"wrong": 1}"#, "end_turn")),
            ok(anthropic_answer(r#"{"title": 5}"#, "end_turn")),
            failing(401, None),
            failing(429, Some("7")),
            failing(529, None),
            failing(400, None),
            ok(anthropic_answer("{}", "end_turn")).delay(Duration::from_secs(3)),
        ];
        let (url, fake) = server("/v1/messages", answers).await;
        let mut config = text_config(Provider::Anthropic, &url);
        config.anthropic_fallback = false;
        config.timeout = Duration::from_secs(1);
        let model = text(Box::new(Anthropic::new(&config).unwrap()), book);
        let run = || model.generate(&tenant, prompt(vec![Part::Text("x".into())]));
        assert_eq!(run().await.unwrap_err().code(), "ai.refused");
        assert_eq!(run().await.unwrap_err().code(), "ai.output_truncated");
        assert_eq!(run().await.unwrap().output, json!({"title": "second try"}));
        assert_eq!(run().await.unwrap_err().code(), "ai.output_invalid");
        assert_eq!(run().await.unwrap_err().code(), "ai.misconfigured");
        let busy = run().await.unwrap_err();
        assert_eq!((busy.code(), busy.retry_after()), ("ai.provider_unavailable", Some(7)));
        assert_eq!(run().await.unwrap_err().code(), "ai.provider_unavailable");
        assert_eq!(run().await.unwrap_err().code(), "ai.request_rejected");
        assert_eq!(run().await.unwrap_err().code(), "ai.provider_unavailable");
        // Không có header beta khi tắt fallback.
        assert!(fake.seen()[0].header("anthropic-beta").is_none());
    })
    .await
    .unwrap();
}

/// Chat Completions: `response_format` chặt, `max_completion_tokens`, không gửi
/// `reasoning_effort`, key là `Bearer`; chế độ `json_object` đưa schema vào lời dặn và đọc được
/// JSON bọc trong ```` ``` ````; `refusal`, `length`, `content_filter`.
#[tokio::test]
async fn openai_dang_request_va_cac_nhanh() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let tenant = autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone()).default_tenant();
        let book = Arc::new(UsageBook::new(0));
        let refusal = json!({"model": "m", "choices": [{"finish_reason": "stop", "message": {"content": null, "refusal": "I can't."}}]});
        let answers = vec![
            ok(openai_answer(r#"{"title": "A"}"#, "stop")),
            ok(openai_answer("```json\n{\"title\": \"B\"}\n```", "stop")),
            ok(refusal),
            ok(openai_answer("{", "length")),
            ok(openai_answer("", "content_filter")),
        ];
        let (url, fake) = server("/chat/completions", answers).await;
        let config = text_config(Provider::OpenAi, &url);
        let strict = text(Box::new(OpenAi::new(&config).unwrap()), book.clone());
        let image = Part::Image { media_type: "image/jpeg".into(), bytes: vec![255] };
        let done = strict.generate(&tenant, prompt(vec![Part::Text("x".into()), image])).await.unwrap();
        assert_eq!(done.output, json!({"title": "A"}));
        assert_eq!(book.used_today(&tenant).await.unwrap(), 10);
        let seen = fake.seen()[0].clone();
        assert_eq!(seen.path, "/chat/completions");
        assert_eq!(seen.header("authorization").unwrap(), "Bearer test-key");
        let body = seen.json();
        assert_eq!(body["response_format"]["type"], "json_schema");
        assert_eq!(body["response_format"]["json_schema"]["name"], "test_title");
        assert_eq!(body["response_format"]["json_schema"]["strict"], true);
        assert_eq!(body["max_completion_tokens"], 500);
        assert!(body.get("reasoning_effort").is_none());
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["content"][1]["image_url"]["url"], "data:image/jpeg;base64,/w==");

        let mut loose = config.clone();
        loose.openai_strict = false;
        loose.openai_send_effort = true;
        loose.openai_max_tokens_param = "max_tokens".into();
        loose.api_key = None;
        let loose = text(Box::new(OpenAi::new(&loose).unwrap()), book);
        let run = || loose.generate(&tenant, prompt(vec![Part::Text("x".into())]));
        assert_eq!(run().await.unwrap().output, json!({"title": "B"}));
        let seen = fake.seen()[1].clone();
        assert!(seen.header("authorization").is_none());
        assert_eq!(seen.json()["response_format"], json!({"type": "json_object"}));
        assert!(seen.json()["messages"][0]["content"].as_str().unwrap().contains("JSON Schema"));
        assert_eq!((seen.json()["max_tokens"].as_u64(), seen.json()["reasoning_effort"].as_str()), (Some(500), Some("low")));
        assert_eq!(run().await.unwrap_err().code(), "ai.refused");
        assert_eq!(run().await.unwrap_err().code(), "ai.output_truncated");
        assert_eq!(run().await.unwrap_err().code(), "ai.refused");
    })
    .await
    .unwrap();
}

/// Embedding: chia lô, xếp theo `index`, gửi `dimensions` khi bật, sai số chiều bị từ chối.
#[tokio::test]
async fn embedding_chia_lo_va_kiem_so_chieu() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let tenant = autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone()).default_tenant();
        let book = Arc::new(UsageBook::new(0));
        let answers = vec![
            ok(json!({"data": [{"index": 1, "embedding": [0.0, 1.0]}, {"index": 0, "embedding": [1.0, 0.0]}], "usage": {"prompt_tokens": 4}})),
            ok(json!({"data": [{"index": 0, "embedding": [0.5, 0.5]}], "usage": {"total_tokens": 2}})),
            ok(json!({"data": [{"index": 0, "embedding": [0.5]}]})),
        ];
        let (url, fake) = server("/embeddings", answers).await;
        let config = EmbeddingConfig {
            base_url: url,
            api_key: None,
            model: "bge-m3".into(),
            dimensions: 2,
            batch_size: 2,
            send_dimensions: true,
            timeout: Duration::from_secs(5),
            country: None,
        };
        let embeddings = Embeddings { client: Some(OpenAiEmbeddings::new(&config).unwrap()), book: book.clone() };
        assert!(embeddings.enabled());
        assert_eq!((embeddings.model_id(), embeddings.dimensions()), ("bge-m3", 2));
        let texts: Vec<String> = ["a", "b", "c"].map(str::to_owned).to_vec();
        let vectors = embeddings.embed(&tenant, "test.embed", &texts, EmbedKind::Document).await.unwrap();
        assert_eq!(vectors, [vec![1.0, 0.0], vec![0.0, 1.0], vec![0.5, 0.5]]);
        assert_eq!(book.used_today(&tenant).await.unwrap(), 6);
        let seen = fake.seen().clone();
        assert_eq!(seen[0].path, "/embeddings");
        assert_eq!(seen[0].json(), json!({"model": "bge-m3", "input": ["a", "b"], "dimensions": 2}));
        assert_eq!(seen[1].json()["input"], json!(["c"]));
        let wrong = embeddings.embed(&tenant, "test.embed", &["d".to_owned()], EmbedKind::Query).await;
        assert_eq!(wrong.unwrap_err().code(), "ai.output_invalid");
    })
    .await
    .unwrap();
}

/// Tắt: sinh chữ trả `ai.disabled`, embedding `ai.embedding_disabled`; mô hình không đọc ảnh
/// thì từ chối ảnh; hết hạn mức thì `ai.quota_exceeded` kèm `Retry-After`.
#[tokio::test]
async fn tat_khong_doc_anh_va_het_han_muc() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let tenant = autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone())
            .default_tenant();
        let book = Arc::new(UsageBook::new(0));
        let off = Text {
            provider: None,
            capabilities: Default::default(),
            book: book.clone(),
            tenant_override: None,
        };
        assert!(!off.capabilities().enabled);
        assert_eq!(
            off.generate(&tenant, prompt(Vec::new())).await.unwrap_err().code(),
            "ai.disabled"
        );
        let no_embeddings = Embeddings { client: None, book: book.clone() };
        assert!(!no_embeddings.enabled());
        let error =
            no_embeddings.embed(&tenant, "test.embed", &["a".to_owned()], EmbedKind::Query).await;
        assert_eq!(error.unwrap_err().code(), "ai.embedding_disabled");

        let (url, _) =
            server("/v1/messages", vec![ok(anthropic_answer(r#"{"title": "x"}"#, "end_turn"))])
                .await;
        let mut blind =
            text(Box::new(Anthropic::new(&text_config(Provider::Anthropic, &url)).unwrap()), book);
        blind.capabilities.images = false;
        let image = Part::Image { media_type: "image/png".into(), bytes: vec![1] };
        assert_eq!(
            blind.generate(&tenant, prompt(vec![image])).await.unwrap_err().code(),
            "ai.unsupported_input"
        );

        let limited = Arc::new(UsageBook::new(15));
        let model = text(
            Box::new(Anthropic::new(&text_config(Provider::Anthropic, &url)).unwrap()),
            limited.clone(),
        );
        model.generate(&tenant, prompt(vec![Part::Text("x".into())])).await.unwrap();
        let error =
            model.generate(&tenant, prompt(vec![Part::Text("x".into())])).await.unwrap_err();
        assert_eq!(error.code(), "ai.quota_exceeded");
        assert!(error.retry_after().is_some_and(|seconds| seconds <= 86_400));
    })
    .await
    .unwrap();
}

/// Nhiều tiến trình cùng cộng token: không mất số, một dòng mỗi (ngày, việc); dọn dòng cũ.
#[tokio::test]
async fn cong_token_dong_thoi() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let tenant = autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone())
            .default_tenant();
        let book = Arc::new(UsageBook::new(0));
        let tasks: Vec<_> = (0..12)
            .map(|_| {
                let book = book.clone();
                let tenant = tenant.clone();
                tokio::spawn(async move {
                    let usage = autoxide_kernel::unstable::ai::Usage::new(3, 2);
                    book.record(&tenant, "test.parallel", usage).await
                })
            })
            .collect();
        for task in tasks {
            task.await.unwrap().unwrap();
        }
        assert_eq!(book.used_today(&tenant).await.unwrap(), 60);
        use autoxide_kernel::db::Queries as _;
        let rows = tenant.db().read().find::<crate::usage::entity::AiUsage>().all().await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].requests, 12);
        let sweep = autoxide_testkit::all_tenants(&database);
        assert_eq!(book.prune(sweep, 1).await.unwrap(), 0);
    })
    .await
    .unwrap();
}

/// Bước 33: khách đặt khoá và mô hình riêng thì lời gọi của khách đi bằng chúng; hạn mức
/// đếm riêng từng khách.
#[tokio::test]
async fn khoa_mo_hinh_va_han_muc_theo_khach() {
    TestDatabase::run(async |test| {
        let answers =
            (0..3).map(|_| ok(anthropic_answer(r#"{"title": "x"}"#, "end_turn"))).collect();
        let (url, fake) = server("/v1/messages", answers).await;
        let app = autoxide_testkit::TestApp::builder(test)
            .setting("AUTOXIDE_AI_PROVIDER", "anthropic")
            .setting("AUTOXIDE_AI_API_KEY", "server-key")
            .setting("AUTOXIDE_AI_BASE_URL", &url)
            .setting("AUTOXIDE_AI_MODEL", "server-model")
            .setting("AUTOXIDE_AI_DAILY_TOKEN_LIMIT", "20")
            .tenant("shop")
            .user_in("shop", "owner", 1, &["kernel.settings.manage"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        // Tên theo quy ước kết nối đối tác.
        for (name, value) in
            [("ai.connection.text.api_key", "shop-key"), ("ai.connection.text.model", "shop-model")]
        {
            let answer = app
                .request(
                    autoxide_testkit::http::Method::PUT,
                    &format!("/api/v1/kernel/settings/{name}"),
                )
                .token("owner")
                .json(json!({"value": value}))
                .send()
                .await
                .unwrap();
            assert_eq!(
                answer.status_code(),
                autoxide_testkit::http::StatusCode::OK,
                "{}",
                answer.json()
            );
            assert_eq!(answer.json()["data"]["group"], "connection");
            let name = answer.json()["data"]["name"].as_str().unwrap().to_owned();
            assert!(name.starts_with("ai.connection.text."), "{name}");
        }
        let model = app.modules().api::<dyn TextModel>().unwrap();
        let shop = app.tenant("shop").await.unwrap();
        let home = app.default_tenant();
        model.generate(&shop, prompt(vec![Part::Text("a".into())])).await.unwrap();
        model.generate(&home, prompt(vec![Part::Text("b".into())])).await.unwrap();
        let seen = fake.seen().clone();
        assert_eq!(seen[0].header("x-api-key").unwrap(), "shop-key");
        assert_eq!(seen[0].json()["model"], "shop-model");
        assert_eq!(seen[1].header("x-api-key").unwrap(), "server-key");
        assert_eq!(seen[1].json()["model"], "server-model");

        // Mỗi lời gọi tốn 17 token, hạn mức 20 mỗi khách: `shop` đã dùng 17 < 20 nên còn gọi được
        // một lần, lần sau thì hết — lời gọi của khách mặc định không tính vào hạn mức của `shop`.
        model.generate(&shop, prompt(vec![Part::Text("c".into())])).await.unwrap();
        let error = model.generate(&shop, prompt(vec![Part::Text("d".into())])).await.unwrap_err();
        assert_eq!(error.code(), "ai.quota_exceeded");
        assert_eq!(fake.seen().len(), 3, "a tenant over its limit does not call");
    })
    .await
    .unwrap();
}

/// Gói giả: khách trong `limited` có `ai.daily_tokens` = 5; khách khác có gói nhưng không nêu hạn mức này.
struct DailyTokens {
    limited: Mutex<Option<autoxide_kernel::tenancy::TenantId>>,
}

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::entitlement::Entitlements for DailyTokens {
    async fn snapshot(
        &self,
        tenant: autoxide_kernel::tenancy::TenantId,
    ) -> Result<
        Arc<autoxide_kernel::unstable::entitlement::TenantEntitlements>,
        autoxide_kernel::error::Error,
    > {
        let mut entitlements =
            autoxide_kernel::unstable::entitlement::TenantEntitlements::default()
                .enable_module("ai");
        if *self.limited.lock().unwrap() == Some(tenant) {
            entitlements = entitlements.set_limit("ai.daily_tokens", Some(5));
        }
        Ok(Arc::new(entitlements))
    }

    async fn reserve(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: i64,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }

    async fn confirm(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }

    async fn release(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }

    async fn record_usage(
        &self,
        _: autoxide_kernel::tenancy::TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: i64,
        _: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }
}

/// Hạn mức token theo gói (`ai.daily_tokens`): khách có gói nêu hạn mức theo gói; khách có gói không nêu dùng
/// `AUTOXIDE_AI_DAILY_TOKEN_LIMIT` (gói không nêu ≠ 0, không chặn AI).
#[tokio::test]
async fn han_muc_token_theo_goi() {
    TestDatabase::run(async |test| {
        let plan = Arc::new(DailyTokens { limited: Mutex::new(None) });
        let provider: Arc<dyn autoxide_kernel::unstable::entitlement::Entitlements> = plan.clone();
        let app = autoxide_testkit::TestApp::builder(test)
            .setting("AUTOXIDE_AI_DAILY_TOKEN_LIMIT", "20")
            .tenant("a")
            .tenant("b")
            .user_in("a", "viewer-a", 1, &["ai.view"])
            .user_in("b", "viewer-b", 2, &["ai.view"])
            .provide::<dyn autoxide_kernel::unstable::entitlement::Entitlements>(provider)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        *plan.limited.lock().unwrap() = Some(app.tenant("a").await.unwrap().id());
        let limit = |token: &'static str| {
            let app = &app;
            async move {
                let answer = app.get("/api/v1/ai/status").token(token).send().await.unwrap();
                assert_eq!(
                    answer.status_code(),
                    autoxide_testkit::http::StatusCode::OK,
                    "{}",
                    answer.text()
                );
                answer.json()["data"]["daily_token_limit"].clone()
            }
        };
        assert_eq!(limit("viewer-a").await, 5);
        assert_eq!(limit("viewer-b").await, 20);
    })
    .await
    .unwrap();
}
