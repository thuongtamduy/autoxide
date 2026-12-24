//! Yêu cầu của chủ thể không có tài khoản: qua link (token có hạn), nhân sự ghi thay, trẻ em / người đại diện, không dò
//! được chủ thể, token sai / hết hạn / khách khác, giới hạn yêu cầu mở, xoá chủ thể đóng yêu cầu, tool MCP — trên
//! database gate đang chọn.

use autoxide_kernel::event::Outbox;
use autoxide_kernel::privacy::Subject;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ALL, app, events, rest};
use crate::api::Subjects;

const EMAIL: &str = "walk.in@example.com";
/// Tên người giám hộ: không được lọt vào event.
const GUARDIAN: &str = "Tran Thi Mai";

/// Đăng ký (hay tra) chủ thể email ở khách mặc định; trả ID.
async fn resolve(app: &TestApp, who: &str, value: &str) -> String {
    let body = json!({"kind": "email", "value": value});
    let (status, found) = rest(app, "POST", "/subjects/resolve", who, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    found["data"]["id"].as_str().unwrap().to_owned()
}

/// Token gửi yêu cầu do `who` lấy cho chủ thể `id`.
async fn request_token(app: &TestApp, who: &str, id: &str) -> String {
    let (status, token) =
        rest(app, "GET", &format!("/subjects/{id}/request-token"), who, None).await;
    assert_eq!(status, StatusCode::OK, "{token}");
    token["data"]["token"].as_str().unwrap().to_owned()
}

/// Gửi yêu cầu qua link (không đăng nhập), ở khách `tenant`.
async fn submit(app: &TestApp, tenant: Option<&str>, body: Value) -> (StatusCode, Value) {
    let mut request = app.request(Method::POST, "/api/v1/privacy/subject-requests").json(body);
    if let Some(tenant) = tenant {
        request = request.header("autoxide-tenant", tenant);
    }
    let answer = request.send().await.unwrap();
    (answer.status_code(), answer.json())
}

fn code(answer: &(StatusCode, Value)) -> (StatusCode, Option<&str>) {
    (answer.0, answer.1["code"].as_str())
}

/// Service dùng cùng khoá gốc với app: ký được token tuỳ ý (hết hạn, chủ thể không có).
pub(super) fn service(app: &TestApp) -> crate::service::PrivacyService {
    crate::service::PrivacyService::new(
        Outbox::standalone("privacy", crate::events::all()),
        crate::rules::Rules::vietnam().unwrap(),
        crate::service::KernelParts {
            resources: Default::default(),
            export: app.modules().personal_data(),
            processors: Default::default(),
            retention: Default::default(),
            secrets: app.api::<autoxide_kernel::secret::SecretKey>().unwrap(),
            jobs: autoxide_kernel::job::JobQueue::new("privacy"),
            links: Default::default(),
        },
    )
}

#[tokio::test]
async fn gui_yeu_cau_qua_link_khong_can_tai_khoan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = resolve(&app, "dpo", EMAIL).await;
        let (status, issued) =
            rest(&app, "GET", &format!("/subjects/{id}/request-token"), "dpo", None).await;
        assert_eq!(status, StatusCode::OK, "{issued}");
        assert!(issued["data"]["expires_at"].is_string(), "{issued}");
        let token = issued["data"]["token"].as_str().unwrap().to_owned();
        assert!(token.starts_with("r1."), "{token}");

        let body = json!({"token": token, "kind": "access", "details": "Send me my data."});
        let (status, receipt) = submit(&app, None, body).await;
        assert_eq!(status, StatusCode::CREATED, "{receipt}");
        let receipt = &receipt["data"];
        assert_eq!(
            (receipt["kind"].as_str(), receipt["status"].as_str()),
            (Some("access"), Some("received"))
        );
        assert!(receipt.get("user_id").is_none(), "phiếu nhận không mang ID chủ thể: {receipt}");

        // Nhân sự thấy yêu cầu dưới ID chủ thể, kênh `link`, hạn như yêu cầu của người có tài khoản.
        let (_, listed) = rest(&app, "GET", &format!("/requests?user_id={id}"), "dpo", None).await;
        let request = &listed["data"][0];
        assert_eq!(
            (request["channel"].as_str(), request["id"].as_str()),
            (Some("link"), receipt["id"].as_str())
        );
        assert_eq!(
            (request["respond_by"].clone(), request["due_at"].clone()),
            (receipt["respond_by"].clone(), receipt["due_at"].clone())
        );
        let (_, own) =
            rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "access"}))).await;
        let span = |value: &Value| {
            let at = |field: &str| {
                autoxide_kernel::time::Timestamp::parse_rfc3339(value[field].as_str().unwrap())
                    .unwrap()
            };
            (at("due_at").as_unix_seconds() - at("received_at").as_unix_seconds()) / 3600
        };
        assert_eq!(span(request), span(&own["data"]), "cùng hạn thực hiện với người có tài khoản");
        assert!(
            events(app.database()).await.iter().any(|name| name == "privacy.request_submitted")
        );

        // Module khác lấy được token cho người nhận thư; người dùng thì phải đăng nhập.
        let consents = app.api::<dyn Subjects>().unwrap();
        let tenant = app.default_tenant();
        let module_token =
            consents.request_token(&tenant, &Subject::Email(EMAIL.to_owned())).await.unwrap();
        let (status, _) =
            submit(&app, None, json!({"token": module_token, "kind": "rectify"})).await;
        assert_eq!(status, StatusCode::CREATED);
        let user =
            consents.request_token(&tenant, &Subject::User(Uuid::from_u128(super::ADA))).await;
        assert_eq!(user.unwrap_err().code(), "privacy.subject_is_user");

        // Chống lạm dụng: tối đa 5 yêu cầu còn mở qua link cho một chủ thể.
        for _ in 0..3 {
            let (status, _) = submit(&app, None, json!({"token": token, "kind": "protect"})).await;
            assert_eq!(status, StatusCode::CREATED);
        }
        let over = submit(&app, None, json!({"token": token, "kind": "protect"})).await;
        assert_eq!(
            code(&over),
            (StatusCode::TOO_MANY_REQUESTS, Some("privacy.too_many_open_requests"))
        );
    })
    .await
    .unwrap();
}

/// Token sai, hết hạn, của khách khác, token rút đồng ý, chủ thể không có / đã xoá: không ghi gì; mọi trường hợp không
/// hợp lệ trả CÙNG một lỗi — người ngoài không biết chủ thể nào tồn tại.
#[tokio::test]
async fn token_sai_het_han_khach_khac_khong_do_duoc_chu_the() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("one")
            .tenant("two")
            .user_in("one", "dpo-one", 0xd1, &ALL)
            .user_in("two", "dpo-two", 0xd2, &ALL)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let id = resolve(&app, "dpo-one", EMAIL).await;
        let token = request_token(&app, "dpo-one", &id).await;
        let one = app.tenant("one").await.unwrap();
        let service = service(&app);
        let subject: Uuid = id.parse().unwrap();
        let future = autoxide_kernel::time::Timestamp::now().as_unix_seconds() + 3600;

        let mut forged = token.clone();
        forged.replace_range(forged.len() - 1.., if token.ends_with('0') { "1" } else { "0" });
        let stranger = service.sign_request_token(&one, Uuid::now_v7(), future).await.unwrap();
        let notice = "We send offers to your email. Controller: Example Co.";
        let (_, made) = rest(
            &app,
            "POST",
            "/purposes",
            "dpo-one",
            Some(json!({"key": "news", "name": "News", "notice": notice})),
        )
        .await;
        let purpose_id = made["data"]["id"].as_str().unwrap();
        let (_, withdrawal) = rest(
            &app,
            "GET",
            &format!("/subjects/{id}/withdrawal-token?purpose_id={purpose_id}"),
            "dpo-one",
            None,
        )
        .await;
        let withdrawal = withdrawal["data"]["token"].as_str().unwrap().to_owned();
        let mut answers = Vec::new();
        for bad in [forged.as_str(), stranger.as_str(), withdrawal.as_str(), "", "r1.x.1.y"] {
            let answer = submit(&app, Some("one"), json!({"token": bad, "kind": "access"})).await;
            assert_eq!(
                code(&answer),
                (StatusCode::BAD_REQUEST, Some("privacy.invalid_request_token")),
                "{bad}"
            );
            answers.push(answer.1["detail"].clone());
        }
        // Token đúng ở khách khác: như token sai.
        let answer = submit(&app, Some("two"), json!({"token": token, "kind": "access"})).await;
        assert_eq!(code(&answer), (StatusCode::BAD_REQUEST, Some("privacy.invalid_request_token")));
        answers.push(answer.1["detail"].clone());

        // Hết hạn: chữ ký đúng, hạn đã qua.
        let past = autoxide_kernel::time::Timestamp::now().as_unix_seconds() - 1;
        let expired = service.sign_request_token(&one, subject, past).await.unwrap();
        let answer = submit(&app, Some("one"), json!({"token": expired, "kind": "access"})).await;
        assert_eq!(code(&answer), (StatusCode::BAD_REQUEST, Some("privacy.request_token_expired")));

        // Chủ thể đã xoá: token cũ còn hạn trả như token sai.
        let (status, _) = super::erase_subject(&app, "dpo-one", &id).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let answer = submit(&app, Some("one"), json!({"token": token, "kind": "access"})).await;
        assert_eq!(code(&answer), (StatusCode::BAD_REQUEST, Some("privacy.invalid_request_token")));
        answers.push(answer.1["detail"].clone());
        assert!(
            answers.windows(2).all(|pair| pair[0] == pair[1]),
            "mọi lỗi giống hệt nhau: {answers:?}"
        );

        // Không yêu cầu nào được ghi ở cả hai khách.
        for dpo in ["dpo-one", "dpo-two"] {
            let (_, listed) = rest(&app, "GET", "/requests", dpo, None).await;
            assert_eq!(listed["data"].as_array().unwrap().len(), 0, "{dpo}: {listed}");
        }
        // Khách khác không lấy được token cho chủ thể của khách này.
        let (status, _) =
            rest(&app, "GET", &format!("/subjects/{id}/request-token"), "dpo-two", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Trẻ em: người đại diện theo pháp luật gửi thay (trừ yêu cầu chỉ làm dừng xử lý); người thành niên thì không ai gửi
/// thay với tư cách người giám hộ. Áp cho link, nhân sự ghi thay và người dùng tự gửi.
#[tokio::test]
async fn tre_em_can_nguoi_dai_dien() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let child = resolve(&app, "dpo", "child@example.com").await;
        let adult = resolve(&app, "dpo", EMAIL).await;
        for (id, born) in [(&child, "2022-01-01"), (&adult, "1990-05-05")] {
            let body = json!({"birth_date": born});
            let (status, _) = rest(&app, "PUT", &format!("/subjects/{id}/birth-date"), "dpo", Some(body)).await;
            assert_eq!(status, StatusCode::OK);
        }
        let guardian = json!({"relation": "parent", "name": GUARDIAN});
        let token = request_token(&app, "dpo", &child).await;

        let missing = submit(&app, None, json!({"token": token, "kind": "access"})).await;
        assert_eq!(code(&missing), (StatusCode::CONFLICT, Some("privacy.guardian_required")));
        let (status, _) = submit(&app, None, json!({"token": token, "kind": "object"})).await;
        assert_eq!(status, StatusCode::CREATED, "phản đối: trẻ tự gửi vẫn nhận");
        let body = json!({"token": token, "kind": "access", "guardian": guardian});
        let (status, receipt) = submit(&app, None, body).await;
        assert_eq!(status, StatusCode::CREATED, "{receipt}");
        let (_, got) = rest(&app, "GET", &format!("/requests/{}", receipt["data"]["id"].as_str().unwrap()), "dpo", None).await;
        assert_eq!((got["data"]["guardian_relation"].as_str(), got["data"]["guardian_name"].as_str()), (Some("parent"), Some(GUARDIAN)));
        let bad = json!({"token": token, "kind": "access", "guardian": {"relation": "uncle", "name": ""}});
        let (status, problem) = submit(&app, None, bad).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");

        // Nhân sự ghi thay: cùng quy tắc.
        let record = |user: &str, guardian: Option<Value>| {
            json!({"user_id": user, "kind": "delete", "channel": "paper", "guardian": guardian})
        };
        let missing = rest(&app, "POST", "/requests", "dpo", Some(record(&child, None))).await;
        assert_eq!(code(&missing), (StatusCode::CONFLICT, Some("privacy.guardian_required")));
        let (status, _) = rest(&app, "POST", "/requests", "dpo", Some(record(&child, Some(guardian.clone())))).await;
        assert_eq!(status, StatusCode::CREATED);
        let adult_guardian = rest(&app, "POST", "/requests", "dpo", Some(record(&adult, Some(guardian.clone())))).await;
        assert_eq!(code(&adult_guardian), (StatusCode::CONFLICT, Some("privacy.not_a_child")));
        let adult_token = request_token(&app, "dpo", &adult).await;
        let body = json!({"token": adult_token, "kind": "access", "guardian": guardian});
        assert_eq!(code(&submit(&app, None, body).await), (StatusCode::CONFLICT, Some("privacy.not_a_child")));

        // Tên người giám hộ không vào event.
        let rows: Vec<(String,)> = {
            use autoxide_kernel::unstable::db::SqlQueries as _;
            autoxide_testkit::all_tenants(app.database())
                .read()
                .sql("SELECT payload FROM privacy_events")
                .all()
                .await
                .unwrap()
        };
        assert!(rows.iter().all(|(payload,)| !payload.contains(GUARDIAN)));
        assert!(rows.iter().any(|(payload,)| payload.contains("\"guardian_relation\":\"parent\"")));
    })
    .await
    .unwrap();
}

/// Nhân sự có `privacy.requests.manage` ở nút gốc ghi thay yêu cầu nhận trực tiếp / giấy tờ cho người không có tài
/// khoản; thiếu quyền, quyền chỉ ở nhánh, hay chủ thể đã xoá thì không.
#[tokio::test]
async fn nhan_vien_ghi_thay_can_quyen() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = resolve(&app, "dpo", EMAIL).await;
        let body = json!({"user_id": id, "kind": "rectify", "details": "Wrong address.", "channel": "paper"});
        for who in ["ada", "branch"] {
            let (status, _) = rest(&app, "POST", "/requests", who, Some(body.clone())).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{who}");
            let (status, _) = rest(&app, "GET", &format!("/subjects/{id}/request-token"), who, None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{who}");
        }
        let (status, recorded) = rest(&app, "POST", "/requests", "clerk", Some(body.clone())).await;
        assert_eq!(status, StatusCode::CREATED, "{recorded}");
        assert_eq!((recorded["data"]["channel"].as_str(), recorded["data"]["user_id"].as_str()), (Some("paper"), Some(id.as_str())));

        // Người dùng: token không phát (đăng nhập để gửi).
        let user = Uuid::from_u128(super::ADA).to_string();
        rest(&app, "POST", "/subjects/resolve", "dpo", Some(json!({"kind": "user", "value": user}))).await;
        let (status, problem) = rest(&app, "GET", &format!("/subjects/{user}/request-token"), "dpo", None).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::CONFLICT, Some("privacy.subject_is_user")));

        let (status, _) = super::erase_subject(&app, "dpo", &id).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let gone = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        assert_eq!(code(&gone), (StatusCode::NOT_FOUND, Some("privacy.subject_not_found")));
    })
    .await
    .unwrap();
}

/// Xoá chủ thể không tài khoản đóng yêu cầu còn mở của họ (xoá `completed` kèm bằng chứng, còn lại `cancelled`) và xoá
/// nội dung tự do, như khi tài khoản bị xoá.
#[tokio::test]
async fn xoa_chu_the_dong_yeu_cau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = resolve(&app, "dpo", EMAIL).await;
        let token = request_token(&app, "dpo", &id).await;
        for kind in ["access", "delete"] {
            let body = json!({"token": token, "kind": kind, "details": "My name is Walk In."});
            assert_eq!(submit(&app, None, body).await.0, StatusCode::CREATED);
        }
        let (status, _) = super::erase_subject(&app, "dpo", &id).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, listed) =
            rest(&app, "GET", &format!("/requests?user_id={id}&order=asc"), "dpo", None).await;
        let rows = listed["data"].as_array().unwrap();
        let statuses: Vec<&str> = rows.iter().map(|row| row["status"].as_str().unwrap()).collect();
        assert_eq!(statuses, ["cancelled", "completed"]);
        assert!(
            rows.iter().all(|row| row["details"] == "" && row["subject_deleted_at"].is_string()),
            "{listed}"
        );
        assert_eq!(
            rows[1]["evidence"]["subject_erased"]["by"],
            Uuid::from_u128(super::DPO).to_string()
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_mcp_yeu_cau_cua_chu_the() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = resolve(&app, "dpo", EMAIL).await;
        let dpo = app.mcp("dpo").await.unwrap();
        let call = async |name: &str, input: Value| {
            let result = dpo.call_tool(tool(&format!("privacy.{name}"), input)).await.unwrap();
            result.structured_content.unwrap_or(Value::Null)
        };
        let token = call("get_subject_request_token", json!({"id": id})).await;
        let token = token["data"]["token"].as_str().unwrap().to_owned();
        assert_eq!(
            submit(&app, None, json!({"token": token, "kind": "access"})).await.0,
            StatusCode::CREATED
        );
        let recorded = call(
            "record_privacy_request",
            json!({"user_id": id, "kind": "rectify", "channel": "paper", "details": "In person."}),
        )
        .await;
        assert_eq!(recorded["data"]["channel"], "paper", "{recorded}");
        // Không có quyền: tool từ chối như REST.
        let ada = app.mcp("ada").await.unwrap();
        let denied =
            ada.call_tool(tool("privacy.get_subject_request_token", json!({"id": id}))).await;
        assert!(denied.is_err() || denied.unwrap().is_error == Some(true));
    })
    .await
    .unwrap();
}

/// Gửi đồng thời: 4 yêu cầu đã mở, 10 lần gửi cùng lúc — đúng 1 lần được nhận (trần 5), còn lại 429.
#[tokio::test]
async fn tran_yeu_cau_mo_khi_gui_dong_thoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = resolve(&app, "dpo", EMAIL).await;
        let token = request_token(&app, "dpo", &id).await;
        for _ in 0..4 {
            let (status, _) = submit(&app, None, json!({"token": token, "kind": "protect"})).await;
            assert_eq!(status, StatusCode::CREATED);
        }
        let body = json!({"token": token, "kind": "access"});
        let send = || submit(&app, None, body.clone());
        let (a, b, c, d, e, f, g, h, i, j) = tokio::join!(
            send(),
            send(),
            send(),
            send(),
            send(),
            send(),
            send(),
            send(),
            send(),
            send()
        );
        let answers = [a, b, c, d, e, f, g, h, i, j];
        let created = answers.iter().filter(|(status, _)| *status == StatusCode::CREATED).count();
        let limited = answers
            .iter()
            .filter(|answer| {
                code(answer)
                    == (StatusCode::TOO_MANY_REQUESTS, Some("privacy.too_many_open_requests"))
            })
            .count();
        assert_eq!((created, limited), (1, 9), "{answers:?}");
        let (_, listed) = rest(&app, "GET", &format!("/requests?user_id={id}"), "dpo", None).await;
        assert_eq!(listed["data"].as_array().unwrap().len(), 5);
    })
    .await
    .unwrap();
}

/// Xoá chủ thể cùng lúc với các lần gửi: sau khi xong, không còn yêu cầu mở nào của chủ thể đã xoá (lần gửi trước lúc
/// xoá bị đóng theo, lần gửi sau bị từ chối như token sai).
#[tokio::test]
async fn xoa_chu_the_dong_thoi_voi_gui_yeu_cau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = resolve(&app, "dpo", EMAIL).await;
        let token = request_token(&app, "dpo", &id).await;
        let body = json!({"token": token, "kind": "access"});
        let erase = format!("/subjects/{id}/erase");
        let (one, two, erased, three, four) = tokio::join!(
            submit(&app, None, body.clone()),
            submit(&app, None, body.clone()),
            rest(&app, "POST", &erase, "dpo", Some(json!({"skip_modules": true}))),
            submit(&app, None, body.clone()),
            submit(&app, None, body.clone()),
        );
        assert_eq!(erased.0, StatusCode::NO_CONTENT, "{erased:?}");
        for answer in [&one, &two, &three, &four] {
            let ok = answer.0 == StatusCode::CREATED
                || code(answer) == (StatusCode::BAD_REQUEST, Some("privacy.invalid_request_token"));
            assert!(ok, "{answer:?}");
        }
        let (_, listed) = rest(&app, "GET", &format!("/requests?user_id={id}"), "dpo", None).await;
        let rows = listed["data"].as_array().unwrap();
        assert!(
            rows.iter().all(|row| row["closed_at"].is_string() && row["status"] == "cancelled"),
            "{listed}"
        );
    })
    .await
    .unwrap();
}
