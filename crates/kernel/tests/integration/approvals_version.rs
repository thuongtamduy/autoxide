//! Lệnh agent chờ duyệt gắn với phiên bản bản ghi người duyệt đã xem (`If-Match`), và chạy đúng một lần: bản ghi đổi giữa
//! chừng thì không chạy; hai người duyệt cùng lúc, hai lần gửi lại cùng lúc, lần chạy hỏng giữa chừng đều không chạy
//! hai lần. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{ActorKind, Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::endpoint;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::routes;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_kernel::unstable::version::Precondition;
use autoxide_kernel::version::{IfMatch, Tagged, changed_with, etag};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, TestResponse};
use axum::extract::State;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait, Query};
use serde_json::{Value, json};
use uuid::Uuid;

const WRITE: Permission = Permission::new("sheet.write", "Change the sheet.");

/// Bản ghi duy nhất của module thử.
#[derive(Default)]
struct Sheet {
    version: Timestamp,
    runs: usize,
    /// Lần chạy kế hỏng sau khi lớp duyệt đã dùng lượt duyệt.
    broken: bool,
    /// Tiêu đề: tạo ở lần `PUT` đầu, thay ở các lần sau.
    title: Option<(Timestamp, String)>,
}

type Shared = Arc<Mutex<Sheet>>;

/// Clear the sheet.
#[endpoint(
    post,
    path = "/clear",
    permission = "sheet.write",
    approval = "agent",
    params(("If-Match" = Option<String>, Header, description = "The `ETag` you read.")),
    responses((status = 200, description = "Cleared.", body = Value))
)]
async fn clear(State(sheet): State<Shared>, if_match: IfMatch) -> Result<Tagged<Value>, Error> {
    let expected = if_match.expected()?;
    let mut sheet = sheet.lock().unwrap();
    if expected.is_some_and(|expected| expected != sheet.version) {
        return Err(changed_with(&json!({"runs": sheet.runs}), sheet.version));
    }
    if std::mem::take(&mut sheet.broken) {
        return Err(Error::internal("the server broke down here"));
    }
    sheet.runs += 1;
    Ok(Tagged { version: sheet.version, data: json!({"runs": sheet.runs}) })
}

/// Print the sheet; takes no version.
#[endpoint(
    post,
    path = "/print",
    permission = "sheet.write",
    approval = "agent",
    responses((status = 200, description = "Printed.", body = Value))
)]
async fn print(State(sheet): State<Shared>) -> String {
    sheet.lock().unwrap().runs += 1;
    "printed".to_owned()
}

/// Set the title: creates it the first time, replaces it afterwards.
#[endpoint(
    put,
    path = "/title",
    permission = "sheet.write",
    approval = "agent",
    params(
        ("If-Match" = Option<String>, Header, description = "The `ETag` you read."),
        ("If-None-Match" = Option<String>, Header, description = "`*`: you saw no title yet."),
    ),
    request_body = Value,
    responses((status = 200, description = "The title.", body = Value))
)]
async fn set_title(
    State(sheet): State<Shared>,
    seen: Precondition,
    axum::Json(input): axum::Json<Value>,
) -> Result<Tagged<Value>, Error> {
    let mut sheet = sheet.lock().unwrap();
    seen.check(sheet.title.as_ref().map(|(version, _)| *version))?;
    let version = sheet.title.as_ref().map_or(self::version(1), |(old, _)| {
        Timestamp::from_unix_micros(old.as_unix_micros() + 1).unwrap()
    });
    let title = input["title"].as_str().unwrap().to_owned();
    sheet.runs += 1;
    sheet.title = Some((version, title.clone()));
    Ok(Tagged { version, data: json!({"title": title}) })
}

struct Sheets(Shared);

impl Module for Sheets {
    fn manifest(&self) -> Manifest {
        Manifest::new("sheet", "").permissions([WRITE])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(routes![clear, print, set_title].with_state(self.0.clone()))
    }
}

async fn app(test: &TestDatabase) -> (TestApp, Shared) {
    let sheet = Shared::default();
    sheet.lock().unwrap().version = version(1);
    let app = TestApp::builder(test)
        .provide::<dyn IdempotencyStore>(Arc::new(
            autoxide_testkit::MemoryIdempotencyStore::default(),
        ))
        .user("boss", 2, &["sheet.write"])
        .user("chief", 3, &["sheet.write"])
        .principal(
            "robot",
            Principal::new(Uuid::from_u128(1), ["sheet.write".to_owned()])
                .via_api_key(Uuid::from_u128(10))
                .with_actor_kind(ActorKind::Agent),
        )
        .module(Sheets(sheet.clone()))
        .build()
        .await
        .unwrap();
    (app, sheet)
}

fn version(second: i64) -> Timestamp {
    Timestamp::from_unix_micros(1_700_000_000_000_000 + second * 1_000_000).unwrap()
}

/// Agent gửi lệnh với các header `headers`.
async fn send(app: &TestApp, command: &str, headers: &[(&str, &str)]) -> TestResponse {
    let mut request =
        app.request(Method::POST, &format!("/api/v1/sheet/{command}")).token("robot").unchecked();
    if !headers.iter().any(|(name, _)| *name == "Idempotency-Key") {
        request = request.header("Idempotency-Key", &Uuid::now_v7().to_string());
    }
    for (name, value) in headers {
        request = request.header(name, value);
    }
    request.send().await.unwrap()
}

async fn approve(app: &TestApp, who: &str, id: &str) -> StatusCode {
    let path = format!("/api/v1/kernel/approvals/{id}/approve");
    app.request(Method::POST, &path).token(who).unchecked().send().await.unwrap().status_code()
}

fn id_of(asked: &TestResponse) -> String {
    assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
    asked.json()["data"]["id"].as_str().unwrap().to_owned()
}

fn refused(answer: &TestResponse, status: StatusCode, code: &str) {
    assert_eq!(answer.status_code(), status, "{}", answer.text());
    assert_eq!(answer.json()["code"], code, "{}", answer.text());
}

#[tokio::test]
async fn lenh_da_duyet_chi_chay_tren_phien_ban_da_xem() {
    TestDatabase::run(async |test| {
        let (app, sheet) = app(test).await;
        let (first, second) = (etag(version(1)), etag(version(2)));
        // Agent phải nêu một phiên bản; `*` là "bản nào cũng được", không ai duyệt được điều đó.
        for headers in [&[][..], &[("If-Match", "*")]] {
            let answer = send(&app, "clear", headers).await;
            refused(&answer, StatusCode::PRECONDITION_REQUIRED, "kernel.approval_version_required");
        }
        let asked = send(&app, "clear", &[("If-Match", &first)]).await;
        let id = id_of(&asked);
        let fields = &asked.json()["data"]["details"]["fields"];
        assert_eq!(fields[0]["name"], "@if_match", "{fields}");
        assert_eq!(fields[0]["value"], json!(first).to_string());
        assert_eq!(approve(&app, "boss", &id).await, StatusCode::OK);

        // Lượt duyệt không dùng được cho phiên bản khác.
        let other = [("If-Match", second.as_str()), ("Autoxide-Approval", &id)];
        refused(
            &send(&app, "clear", &other).await,
            StatusCode::CONFLICT,
            "kernel.approval_invalid",
        );

        // Bản ghi đổi sau lúc xin: không chạy, lỗi nói rõ phải xin lại, kèm bản hiện tại và phiên bản mới.
        sheet.lock().unwrap().version = version(2);
        let same = [("If-Match", first.as_str()), ("Autoxide-Approval", &id)];
        let stale = send(&app, "clear", &same).await;
        refused(&stale, StatusCode::PRECONDITION_FAILED, "kernel.approval_outdated");
        assert_eq!(stale.header("etag"), second);
        assert_eq!(stale.json()["current"], json!({"runs": 0}));
        // Lượt duyệt đã dùng, kể cả khi bản ghi quay về phiên bản cũ.
        sheet.lock().unwrap().version = version(1);
        refused(&send(&app, "clear", &same).await, StatusCode::CONFLICT, "kernel.approval_invalid");
        sheet.lock().unwrap().version = version(2);
        assert_eq!(sheet.lock().unwrap().runs, 0);

        // Xin lại với phiên bản mới: một yêu cầu mới, duyệt xong thì chạy.
        let again = id_of(&send(&app, "clear", &[("If-Match", &second)]).await);
        assert_ne!(again, id);
        assert_eq!(approve(&app, "boss", &again).await, StatusCode::OK);
        let ran = [("If-Match", second.as_str()), ("Autoxide-Approval", &again)];
        assert_eq!(send(&app, "clear", &ran).await.status_code(), StatusCode::OK);
        assert_eq!(sheet.lock().unwrap().runs, 1);
    })
    .await
    .unwrap();
}

// Endpoint không đọc `If-Match`: không đòi, và header thừa không hiện cho người duyệt như thể lệnh đã gắn phiên bản —
// nhưng vẫn là một phần của lệnh đã duyệt.
#[tokio::test]
async fn header_endpoint_khong_doc_thi_khong_hien() {
    TestDatabase::run(async |test| {
        let (app, sheet) = app(test).await;
        let asked = send(&app, "print", &[("If-Match", "\"9\"")]).await;
        let id = id_of(&asked);
        assert_eq!(asked.json()["data"]["details"]["fields"], json!([]));
        assert_eq!(approve(&app, "boss", &id).await, StatusCode::OK);
        let bare = send(&app, "print", &[("Autoxide-Approval", &id)]).await;
        refused(&bare, StatusCode::CONFLICT, "kernel.approval_invalid");
        let same = [("If-Match", "\"9\""), ("Autoxide-Approval", &id)];
        assert_eq!(send(&app, "print", &same).await.status_code(), StatusCode::OK);
        assert_eq!(sheet.lock().unwrap().runs, 1);
    })
    .await
    .unwrap();
}

// Gửi lại quá sớm (chưa ai duyệt) nhận 409, nhưng lời từ chối đó không bị giữ theo `Idempotency-Key`: duyệt xong gửi
// lại đúng request đó thì lệnh chạy. Gửi thêm lần nữa cùng key: trả kết quả đã lưu, không chạy lần hai.
#[tokio::test]
async fn gui_lai_som_khong_ket_theo_key() {
    TestDatabase::run(async |test| {
        let (app, sheet) = app(test).await;
        let (key, seen) = (Uuid::now_v7().to_string(), etag(version(1)));
        let ask = [("Idempotency-Key", key.as_str()), ("If-Match", &seen)];
        let id = id_of(&send(&app, "clear", &ask).await);
        let run = [ask[0], ask[1], ("Autoxide-Approval", &id)];
        refused(&send(&app, "clear", &run).await, StatusCode::CONFLICT, "kernel.approval_invalid");
        assert_eq!(approve(&app, "boss", &id).await, StatusCode::OK);
        for _ in 0..2 {
            let answer = send(&app, "clear", &run).await;
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            assert_eq!(answer.json()["data"]["runs"], 1);
        }
        assert_eq!(sheet.lock().unwrap().runs, 1);
    })
    .await
    .unwrap();
}

/// Số event `kernel.approval_decided` về yêu cầu `id`.
async fn decisions(app: &TestApp, id: &str) -> usize {
    let select = Query::select()
        .column(Alias::new("id"))
        .from(Alias::new("kernel_events"))
        .and_where(Expr::col(Alias::new("name")).eq("kernel.approval_decided"))
        .and_where(Expr::col(Alias::new("subject")).eq(format!("kernel.approval:{id}")))
        .to_owned();
    app.database().write().query_all(&select).await.unwrap().len()
}

// Hai người duyệt cùng lúc: đúng một quyết định, một event. Hai lần gửi lại cùng lúc (khác key): đúng một lần chạy. Lặp
// vài lượt để hai bên chen nhau.
#[tokio::test]
async fn duyet_dua_va_gui_lai_dua_dung_mot_lan() {
    TestDatabase::run(async |test| {
        let (app, sheet) = app(test).await;
        let seen = etag(version(1));
        for round in 1..=5 {
            let id = id_of(&send(&app, "clear", &[("If-Match", &seen)]).await);
            let (one, two) = tokio::join!(approve(&app, "boss", &id), approve(&app, "chief", &id));
            let mut outcomes = [one, two];
            outcomes.sort();
            assert_eq!(outcomes, [StatusCode::OK, StatusCode::CONFLICT]);
            assert_eq!(decisions(&app, &id).await, 1);
            // Duyệt lại sau đó: vẫn một quyết định.
            assert_eq!(approve(&app, "boss", &id).await, StatusCode::CONFLICT);
            assert_eq!(decisions(&app, &id).await, 1);

            let run = [("If-Match", seen.as_str()), ("Autoxide-Approval", &id)];
            let (one, two) = tokio::join!(send(&app, "clear", &run), send(&app, "clear", &run));
            let mut outcomes = [one.status_code(), two.status_code()];
            outcomes.sort();
            assert_eq!(outcomes, [StatusCode::OK, StatusCode::CONFLICT]);
            assert_eq!(sheet.lock().unwrap().runs, round);
        }
    })
    .await
    .unwrap();
}

// Máy chủ hỏng sau khi đã dùng lượt duyệt: không ai biết lệnh đã chạy tới đâu, nên gửi lại (cùng key hay key mới) không
// bao giờ chạy tiếp bằng lượt duyệt đó; xin lại, được duyệt thì chạy đúng một lần.
#[tokio::test]
async fn hong_giua_chung_khong_chay_lai_bang_luot_duyet_cu() {
    TestDatabase::run(async |test| {
        let (app, sheet) = app(test).await;
        let (key, seen) = (Uuid::now_v7().to_string(), etag(version(1)));
        let ask = [("Idempotency-Key", key.as_str()), ("If-Match", &seen)];
        let id = id_of(&send(&app, "clear", &ask).await);
        assert_eq!(approve(&app, "boss", &id).await, StatusCode::OK);
        sheet.lock().unwrap().broken = true;
        let run = [ask[0], ask[1], ("Autoxide-Approval", &id)];
        let broken = send(&app, "clear", &run).await;
        assert_eq!(broken.status_code(), StatusCode::INTERNAL_SERVER_ERROR);
        refused(&send(&app, "clear", &run).await, StatusCode::CONFLICT, "kernel.approval_invalid");
        let fresh = [("If-Match", seen.as_str()), ("Autoxide-Approval", &id)];
        refused(
            &send(&app, "clear", &fresh).await,
            StatusCode::CONFLICT,
            "kernel.approval_invalid",
        );
        assert_eq!(sheet.lock().unwrap().runs, 0);

        // Cùng key, bỏ header duyệt: xin lại được ngay.
        let again = id_of(&send(&app, "clear", &ask).await);
        assert_ne!(again, id);
        assert_eq!(approve(&app, "boss", &again).await, StatusCode::OK);
        let run = [ask[0], ask[1], ("Autoxide-Approval", &again)];
        assert_eq!(send(&app, "clear", &run).await.status_code(), StatusCode::OK);
        assert_eq!(sheet.lock().unwrap().runs, 1);
    })
    .await
    .unwrap();
}

/// Đặt tiêu đề bằng token `who` với các header `headers`.
async fn put_title(
    app: &TestApp,
    who: &str,
    title: &str,
    headers: &[(&str, &str)],
) -> TestResponse {
    let mut request = app.request(Method::PUT, "/api/v1/sheet/title").token(who).unchecked();
    if !headers.iter().any(|(name, _)| *name == "Idempotency-Key") {
        request = request.header("Idempotency-Key", &Uuid::now_v7().to_string());
    }
    for (name, value) in headers {
        request = request.header(name, value);
    }
    request.json(json!({"title": title})).send().await.unwrap()
}

const ABSENT: (&str, &str) = ("If-None-Match", "*");

// Lệnh "tạo lần đầu hoặc thay": agent thấy chưa có gì thì nêu `If-None-Match: *`, người duyệt thấy điều đó; có người tạo bản
// ghi trong lúc chờ thì lệnh đã duyệt không ghi đè lên nó.
#[tokio::test]
async fn lan_dau_chua_co_phien_ban_thi_neu_chua_co_gi() {
    TestDatabase::run(async |test| {
        let (app, sheet) = app(test).await;
        let missing = put_title(&app, "robot", "A", &[]).await;
        refused(&missing, StatusCode::PRECONDITION_REQUIRED, "kernel.approval_version_required");
        let wrong = put_title(&app, "robot", "A", &[("If-None-Match", "\"1\"")]).await;
        refused(&wrong, StatusCode::UNPROCESSABLE_ENTITY, "validation_failed");
        let first = etag(version(1));
        let both = put_title(&app, "robot", "A", &[ABSENT, ("If-Match", &first)]).await;
        refused(&both, StatusCode::PRECONDITION_FAILED, "precondition_failed");

        let asked = put_title(&app, "robot", "A", &[ABSENT]).await;
        let id = id_of(&asked);
        let fields = &asked.json()["data"]["details"]["fields"];
        assert_eq!(fields[0]["name"], "@if_none_match", "{fields}");
        assert_eq!(fields[0]["value"], "\"*\"");
        assert_eq!(fields[1]["name"], "title");
        assert_eq!(approve(&app, "boss", &id).await, StatusCode::OK);
        // Điều kiện là một phần của lệnh đã duyệt: bỏ đi hay đổi thành một phiên bản thì không dùng được lượt duyệt.
        let run = [ABSENT, ("Autoxide-Approval", id.as_str())];
        let bare = put_title(&app, "robot", "A", &run[1..]).await;
        refused(&bare, StatusCode::PRECONDITION_REQUIRED, "kernel.approval_version_required");
        let other = put_title(&app, "robot", "A", &[("If-Match", &first), run[1]]).await;
        refused(&other, StatusCode::CONFLICT, "kernel.approval_invalid");

        // Có người tạo trong lúc chờ: không chạy, bản của người đó còn nguyên.
        assert_eq!(put_title(&app, "boss", "Human", &[]).await.status_code(), StatusCode::OK);
        let late = put_title(&app, "robot", "A", &run).await;
        refused(&late, StatusCode::PRECONDITION_FAILED, "kernel.approval_outdated");
        assert_eq!(sheet.lock().unwrap().title.as_ref().unwrap().1, "Human");
        // Nay đã có phiên bản: xin lại với `If-Match`.
        let id = id_of(&put_title(&app, "robot", "A", &[("If-Match", &first)]).await);
        assert_eq!(approve(&app, "boss", &id).await, StatusCode::OK);
        let run = [("If-Match", first.as_str()), ("Autoxide-Approval", &id)];
        assert_eq!(put_title(&app, "robot", "A", &run).await.status_code(), StatusCode::OK);
        assert_eq!(sheet.lock().unwrap().title.as_ref().unwrap().1, "A");

        // Vẫn chưa có gì lúc chạy: chạy.
        sheet.lock().unwrap().title = None;
        let id = id_of(&put_title(&app, "robot", "B", &[ABSENT]).await);
        assert_eq!(approve(&app, "boss", &id).await, StatusCode::OK);
        let run = [ABSENT, ("Autoxide-Approval", id.as_str())];
        assert_eq!(put_title(&app, "robot", "B", &run).await.status_code(), StatusCode::OK);
        assert_eq!(sheet.lock().unwrap().title.as_ref().unwrap().1, "B");
    })
    .await
    .unwrap();
}

// Endpoint chỉ sửa bản ghi có sẵn không nhận `If-None-Match` thay cho phiên bản. Với người, `If-None-Match` là một phần của
// request như `If-Match`: cùng key mà khác điều kiện là request khác.
#[tokio::test]
async fn if_none_match_chi_o_endpoint_khai_va_vao_dau_cua_key() {
    TestDatabase::run(async |test| {
        let (app, sheet) = app(test).await;
        let answer = send(&app, "clear", &[ABSENT]).await;
        refused(&answer, StatusCode::PRECONDITION_REQUIRED, "kernel.approval_version_required");

        let key = Uuid::now_v7().to_string();
        let first = [("Idempotency-Key", key.as_str()), ABSENT];
        for _ in 0..2 {
            let answer = put_title(&app, "boss", "A", &first).await;
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        }
        assert_eq!(sheet.lock().unwrap().runs, 1);
        let reused = put_title(&app, "boss", "A", &first[..1]).await;
        refused(&reused, StatusCode::UNPROCESSABLE_ENTITY, "idempotency_key_reused");
        let again = put_title(&app, "boss", "A", &[ABSENT]).await;
        refused(&again, StatusCode::PRECONDITION_FAILED, "precondition_failed");
    })
    .await
    .unwrap();
}
