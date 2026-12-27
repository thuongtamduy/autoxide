//! Chủ thể không có tài khoản: tra / đăng ký theo email (chuẩn hoá), đồng ý / rút / hỏi, link rút đồng ý, không lộ
//! email thô, hai khách tách biệt, xuất / xoá, ghi đồng thời — trên database gate đang chọn.

use autoxide_kernel::privacy::{ConsentChannel, Subject, SubjectConsent, SubjectConsents};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ALL, app, events, purpose, rest};
use crate::api::Subjects;

const EMAIL: &str = "guest.buyer@example.com";

/// Đăng ký (hay tra) chủ thể email; trả ID.
async fn resolve(app: &TestApp, who: &str, value: &str) -> String {
    let body = json!({"kind": "email", "value": value});
    let (status, found) = rest(app, "POST", "/subjects/resolve", who, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    found["data"]["id"].as_str().unwrap().to_owned()
}

/// Rút qua link (không đăng nhập), ở khách `tenant`.
async fn withdraw(app: &TestApp, tenant: Option<&str>, token: &str) -> (StatusCode, Value) {
    let mut request =
        app.request(Method::POST, "/api/v1/privacy/withdrawals").json(json!({"token": token}));
    if let Some(tenant) = tenant {
        request = request.header("autoxide-tenant", tenant);
    }
    let answer = request.send().await.unwrap();
    (answer.status_code(), answer.json())
}

#[tokio::test]
async fn dong_y_rut_va_hoi_cho_nguoi_khong_tai_khoan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let created = purpose(&app, "newsletter").await;
        let purpose_id = created["id"].as_str().unwrap().to_owned();

        // Chuẩn hoá: hoa thường, khoảng trắng hai đầu — cùng một chủ thể.
        let id = resolve(&app, "dpo", EMAIL).await;
        assert_eq!(resolve(&app, "dpo", "  Guest.Buyer@EXAMPLE.com \n").await, id);
        let (status, problem) = rest(
            &app,
            "POST",
            "/subjects/resolve",
            "dpo",
            Some(json!({"kind": "email", "value": "not-an-email"})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "value");

        let consents = app.api::<dyn SubjectConsents>().unwrap();
        let tenant = app.default_tenant();
        let guest = Subject::Email(" GUEST.buyer@example.com".to_owned());
        assert!(!consents.has_subject_consent(&tenant, &guest, "newsletter").await.unwrap());

        let grant = json!({"granted": true, "notice_version": 1, "channel": "paper", "evidence": "form 12"});
        let uri = format!("/subjects/{id}/consents/{purpose_id}");
        let (status, state) = rest(&app, "PUT", &uri, "dpo", Some(grant)).await;
        assert_eq!(status, StatusCode::OK, "{state}");
        assert_eq!((state["data"]["effective"].as_bool(), state["data"]["requires"].as_str()), (Some(true), Some("subject")));
        assert!(consents.has_subject_consent(&tenant, &guest, "newsletter").await.unwrap());
        // Người dùng cùng ID không có: ID chủ thể khác ID người dùng.
        let (_, listed) = rest(&app, "GET", &format!("/subjects/{id}/consents"), "dpo", None).await;
        assert_eq!(listed["data"].as_array().unwrap().len(), 1, "{listed}");

        // Link rút: chỉ rút được; gọi lại an toàn; token sai bị từ chối.
        let (_, token) = rest(
            &app,
            "GET",
            &format!("/subjects/{id}/withdrawal-token?purpose_id={purpose_id}"),
            "dpo",
            None,
        )
        .await;
        let token = token["data"]["token"].as_str().unwrap().to_owned();
        let module_token =
            consents.withdrawal_token(&tenant, &guest, "newsletter").await.unwrap();
        assert_eq!(token, module_token, "cùng chủ thể, cùng mục đích: cùng token");
        let (status, done) = withdraw(&app, None, &token).await;
        assert_eq!(status, StatusCode::OK, "{done}");
        assert_eq!(done["data"]["purpose_key"], "newsletter");
        assert!(!consents.has_subject_consent(&tenant, &guest, "newsletter").await.unwrap());
        assert_eq!(withdraw(&app, None, &token).await.0, StatusCode::OK);
        let mut forged = token.clone();
        forged.replace_range(forged.len() - 1.., if token.ends_with('0') { "1" } else { "0" });
        let (status, problem) = withdraw(&app, None, &forged).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::BAD_REQUEST, Some("privacy.invalid_withdrawal_token")));

        let (_, history) =
            rest(&app, "GET", &format!("/subjects/{id}/consents/history?order=asc"), "dpo", None).await;
        let channels: Vec<&str> =
            history["data"].as_array().unwrap().iter().map(|row| row["channel"].as_str().unwrap()).collect();
        assert_eq!(channels, ["paper", "link"]);
        assert!(events(app.database()).await.iter().any(|name| name == "privacy.subject_registered"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_lo_email_tho_va_can_quyen() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let created = purpose(&app, "newsletter").await;
        let purpose_id = created["id"].as_str().unwrap().to_owned();
        let id = resolve(&app, "dpo", EMAIL).await;
        let grant = json!({"granted": true, "notice_version": 1, "channel": "email"});
        rest(&app, "PUT", &format!("/subjects/{id}/consents/{purpose_id}"), "dpo", Some(grant))
            .await;

        // Người không có quyền: bị từ chối ở mọi đường.
        for (method, uri) in [
            ("POST", "/subjects/resolve".to_owned()),
            ("GET", format!("/subjects/{id}")),
            ("GET", format!("/subjects/{id}/consents")),
            ("POST", format!("/subjects/{id}/export")),
            ("POST", format!("/subjects/{id}/erase")),
        ] {
            let body = match uri.rsplit('/').next() {
                Some("resolve") => Some(json!({"kind": "email", "value": EMAIL})),
                Some("export" | "erase") => Some(json!({"value": EMAIL})),
                _ => None,
            };
            let (status, _) = rest(&app, method, &uri, "ada", body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}");
        }
        // Người có quyền cũng không bao giờ thấy email: module không giữ bản thô.
        let mut seen = String::new();
        for uri in [
            format!("/subjects/{id}"),
            format!("/subjects/{id}/consents"),
            format!("/subjects/{id}/consents/history"),
        ] {
            let (status, body) = rest(&app, "GET", &uri, "dpo", None).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            seen.push_str(&body.to_string());
        }
        let export = format!("/subjects/{id}/export");
        let (status, body) =
            rest(&app, "POST", &export, "dpo", Some(json!({"value": EMAIL}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        seen.push_str(&body.to_string());
        // Bảng và event cũng không.
        let rows: Vec<(String,)> = {
            use autoxide_kernel::unstable::db::SqlQueries as _;
            autoxide_testkit::all_tenants(app.database())
                .read()
                .sql("SELECT payload FROM privacy_events")
                .all()
                .await
                .unwrap()
        };
        seen.extend(rows.into_iter().map(|(payload,)| payload));
        let stored: Vec<(String,)> = {
            use autoxide_kernel::unstable::db::SqlQueries as _;
            autoxide_testkit::all_tenants(app.database())
                .read()
                .sql("SELECT lookup_hash FROM privacy_subject")
                .all()
                .await
                .unwrap()
        };
        seen.extend(stored.into_iter().map(|(hash,)| hash));
        assert!(!seen.to_lowercase().contains("guest.buyer"), "{seen}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_khach_tach_biet() {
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
        let notice = "We send offers to your email. Controller: Example Co.";
        let mut purposes = Vec::new();
        for dpo in ["dpo-one", "dpo-two"] {
            let body = json!({"key": "newsletter", "name": "Offers", "notice": notice});
            let (_, made) = rest(&app, "POST", "/purposes", dpo, Some(body)).await;
            purposes.push(made["data"]["id"].as_str().unwrap().to_owned());
        }
        let one_id = resolve(&app, "dpo-one", EMAIL).await;
        let two_id = resolve(&app, "dpo-two", EMAIL).await;
        assert_ne!(one_id, two_id, "cùng email ở hai khách: hai chủ thể");
        let grant = json!({"granted": true, "notice_version": 1, "channel": "email"});
        let uri = format!("/subjects/{one_id}/consents/{}", purposes[0]);
        assert_eq!(rest(&app, "PUT", &uri, "dpo-one", Some(grant)).await.0, StatusCode::OK);

        let consents = app.api::<dyn SubjectConsents>().unwrap();
        let (one, two) = (app.tenant("one").await.unwrap(), app.tenant("two").await.unwrap());
        let guest = Subject::Email(EMAIL.to_owned());
        assert!(consents.has_subject_consent(&one, &guest, "newsletter").await.unwrap());
        assert!(!consents.has_subject_consent(&two, &guest, "newsletter").await.unwrap());
        // Khách kia không đọc được chủ thể của khách này.
        let (status, _) = rest(&app, "GET", &format!("/subjects/{one_id}"), "dpo-two", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // Token của khách này không dùng được ở khách kia.
        let token = consents.withdrawal_token(&one, &guest, "newsletter").await.unwrap();
        let (status, _) = withdraw(&app, Some("two"), &token).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(consents.has_subject_consent(&one, &guest, "newsletter").await.unwrap());
        assert_eq!(withdraw(&app, Some("one"), &token).await.0, StatusCode::OK);
        assert!(!consents.has_subject_consent(&one, &guest, "newsletter").await.unwrap());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xuat_va_xoa_theo_chu_the() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        purpose(&app, "newsletter").await;
        let consents = app.api::<dyn SubjectConsents>().unwrap();
        let subjects = app.api::<dyn Subjects>().unwrap();
        let tenant = app.default_tenant();
        let guest = Subject::Phone("+84 912 345 678".to_owned());
        let consent =
            SubjectConsent::grant("newsletter", 1, ConsentChannel::Web).evidence("signup 7");
        assert!(consents.record_subject_consent(&tenant, &guest, consent).await.unwrap());
        let id = subjects.subject_id(&tenant, &guest).await.unwrap();
        assert_eq!(
            id,
            subjects.subject_id(&tenant, &Subject::Phone("0084912345678".into())).await.unwrap()
        );

        let (status, exported) = rest(
            &app,
            "POST",
            &format!("/subjects/{id}/export"),
            "dpo",
            Some(json!({"value": "+84912345678"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{exported}");
        assert_eq!(exported["data"]["subject"]["kind"], "phone");
        assert_eq!(exported["data"]["consents"][0]["channel"], "web");
        assert!(!exported.to_string().contains("912345678"));

        let (status, _) = super::erase_subject(&app, "dpo", &id).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(!consents.has_subject_consent(&tenant, &guest, "newsletter").await.unwrap());
        let (status, problem) = rest(&app, "GET", &format!("/subjects/{id}"), "dpo", None).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("privacy.subject_not_found"))
        );
        // Sổ đồng ý giữ dưới ID trần làm bằng chứng; số điện thoại giờ ra chủ thể mới.
        let (_, history) =
            rest(&app, "GET", &format!("/subjects/{id}/consents/history"), "dpo", None).await;
        assert_eq!(history["data"].as_array().unwrap().len(), 1);
        assert_ne!(subjects.subject_id(&tenant, &guest).await.unwrap(), id);
        assert!(events(app.database()).await.iter().any(|name| name == "privacy.subject_erased"));

        // Người dùng: xuất / xoá qua tài khoản.
        let body = json!({"kind": "user", "value": Uuid::from_u128(super::ADA).to_string()});
        let (_, user) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
        assert_eq!(user["data"]["id"], Uuid::from_u128(super::ADA).to_string());
        let uri = format!("/subjects/{}/erase", Uuid::from_u128(super::ADA));
        let (status, problem) =
            rest(&app, "POST", &uri, "dpo", Some(json!({"skip_modules": true}))).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.subject_is_user"))
        );
    })
    .await
    .unwrap();
}

/// Ghi đồng thời: nhiều lệnh đăng ký cùng một email ra MỘT chủ thể; nhiều lần đồng ý / rút cùng lúc cho cùng chủ thể
/// để lại trạng thái khớp dòng sổ cuối cùng.
#[tokio::test]
async fn ghi_dong_thoi_cho_cung_chu_the() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let created = purpose(&app, "newsletter").await;
        let purpose_id = created["id"].as_str().unwrap().to_owned();
        let (a, b, c, d) = tokio::join!(
            resolve(&app, "dpo", EMAIL),
            resolve(&app, "dpo", "GUEST.BUYER@example.com"),
            resolve(&app, "dpo", EMAIL),
            resolve(&app, "dpo", " guest.buyer@example.com"),
        );
        assert!([&b, &c, &d].iter().all(|id| **id == a), "{a} {b} {c} {d}");

        let uri = format!("/subjects/{a}/consents/{purpose_id}");
        let body =
            |granted: bool| json!({"granted": granted, "notice_version": 1, "channel": "call"});
        let answers = tokio::join!(
            rest(&app, "PUT", &uri, "dpo", Some(body(true))),
            rest(&app, "PUT", &uri, "dpo", Some(body(false))),
            rest(&app, "PUT", &uri, "dpo", Some(body(true))),
            rest(&app, "PUT", &uri, "dpo", Some(body(false))),
        );
        for (status, answer) in [answers.0, answers.1, answers.2, answers.3] {
            assert_eq!(status, StatusCode::OK, "{answer}");
        }
        let (_, history) =
            rest(&app, "GET", &format!("/subjects/{a}/consents/history"), "dpo", None).await;
        let rows = history["data"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        let (_, listed) = rest(&app, "GET", &format!("/subjects/{a}/consents"), "dpo", None).await;
        assert_eq!(listed["data"].as_array().unwrap().len(), 1);
        assert_eq!(
            listed["data"][0]["granted"], rows[0]["granted"],
            "trạng thái = dòng sổ mới nhất"
        );
        let consents = app.api::<dyn SubjectConsents>().unwrap();
        let counts = consents
            .has_subject_consent(&app.default_tenant(), &Subject::Email(EMAIL.into()), "newsletter")
            .await
            .unwrap();
        assert_eq!(Some(counts), rows[0]["granted"].as_bool());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_mcp_chu_the() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let created = purpose(&app, "newsletter").await;
        let purpose_id = created["id"].as_str().unwrap().to_owned();
        let dpo = app.mcp("dpo").await.unwrap();
        let call = async |name: &str, input: Value| {
            let result = dpo.call_tool(tool(&format!("privacy.{name}"), input)).await.unwrap();
            result.structured_content.unwrap_or(Value::Null)
        };
        let found = call("resolve_subject", json!({"kind": "email", "value": EMAIL})).await;
        let id = found["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(id, resolve(&app, "dpo", EMAIL).await);
        let got = call("get_subject", json!({"id": id})).await;
        assert_eq!(got["data"]["kind"], "email", "{got}");
        let birth = call("set_subject_birth_date", json!({"id": id, "birth_date": "2000-01-01"})).await;
        assert_eq!(birth["data"]["requires"], "subject", "{birth}");
        let recorded = call(
            "record_subject_consent",
            json!({"id": id, "purpose_id": purpose_id, "granted": false, "notice_version": 1, "channel": "sms"}),
        )
        .await;
        assert_eq!(recorded["data"]["granted"], false, "{recorded}");
        let listed = call("list_subject_consents", json!({"id": id})).await;
        assert_eq!(listed["data"].as_array().unwrap().len(), 1, "{listed}");
        let history = call("list_subject_consent_history", json!({"id": id})).await;
        assert_eq!(history["data"][0]["channel"], "sms");
        let token = call("get_subject_withdrawal_token", json!({"id": id, "purpose_id": purpose_id})).await;
        assert!(token["data"]["token"].as_str().unwrap().starts_with("v1."), "{token}");
        let exported = call("export_subject", json!({"id": id, "value": EMAIL})).await;
        assert_eq!(exported["data"]["subject"]["kind"], "email", "{exported}");
        call("erase_subject", json!({"id": id, "value": EMAIL})).await;
        let (status, _) = rest(&app, "GET", &format!("/subjects/{id}"), "dpo", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Chủ thể đã xoá: link rút cũ trả OK mà không ghi gì; nhân sự không ghi được đồng ý cho ID trần; ID chưa đăng ký cũng
/// không. Bấm lại link không thêm dòng sổ hay event.
#[tokio::test]
async fn chu_the_da_xoa_khong_song_lai_va_link_bam_lai_khong_ghi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let created = purpose(&app, "newsletter").await;
        let purpose_id = created["id"].as_str().unwrap().to_owned();
        let id = resolve(&app, "dpo", EMAIL).await;
        let grant = json!({"granted": true, "notice_version": 1, "channel": "email"});
        let uri = format!("/subjects/{id}/consents/{purpose_id}");
        assert_eq!(rest(&app, "PUT", &uri, "dpo", Some(grant.clone())).await.0, StatusCode::OK);
        let consents = app.api::<dyn SubjectConsents>().unwrap();
        let subjects = app.api::<dyn Subjects>().unwrap();
        let tenant = app.default_tenant();
        let guest = Subject::Email(EMAIL.to_owned());
        let token = consents.withdrawal_token(&tenant, &guest, "newsletter").await.unwrap();

        // Bấm link ba lần: một dòng rút, một event.
        let before = events(app.database()).await.len();
        for _ in 0..3 {
            assert_eq!(withdraw(&app, None, &token).await.0, StatusCode::OK);
        }
        let added: Vec<String> = events(app.database()).await.split_off(before);
        assert_eq!(added, ["privacy.consent_recorded"]);

        assert_eq!(rest(&app, "PUT", &uri, "dpo", Some(grant.clone())).await.0, StatusCode::OK);
        assert_eq!(super::erase_subject(&app, "dpo", &id).await.0, StatusCode::NO_CONTENT);
        // Link cũ: OK, không ghi gì, không tạo lại trạng thái.
        let before = events(app.database()).await.len();
        assert_eq!(withdraw(&app, None, &token).await.0, StatusCode::OK);
        assert_eq!(events(app.database()).await.len(), before);
        let (_, listed) = rest(&app, "GET", &format!("/subjects/{id}/consents"), "dpo", None).await;
        assert_eq!(listed["data"].as_array().unwrap().len(), 0, "{listed}");
        // Nhân sự ghi cho ID đã xoá, hay cho ID chưa đăng ký: 404.
        let (status, problem) = rest(&app, "PUT", &uri, "dpo", Some(grant.clone())).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("privacy.subject_not_found"))
        );
        let unknown = format!("/subjects/{}/consents/{purpose_id}", Uuid::now_v7());
        assert_eq!(rest(&app, "PUT", &unknown, "dpo", Some(grant)).await.0, StatusCode::NOT_FOUND);
        // Module ghi qua trait sau khi xoá: chủ thể MỚI (email tra ra dòng mới), không phải ID đã xoá.
        let consent = SubjectConsent::grant("newsletter", 1, ConsentChannel::Web);
        assert!(consents.record_subject_consent(&tenant, &guest, consent).await.unwrap());
        assert_ne!(subjects.subject_id(&tenant, &guest).await.unwrap().to_string(), id);
    })
    .await
    .unwrap();
}

/// Khách khác nêu ID người dùng của khách này: không chiếm được, không 500, không lộ ID có tồn tại hay không.
#[tokio::test]
async fn khach_khac_khong_chiem_id_nguoi_dung() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("one")
            .tenant("two")
            .user_in("one", "dpo-one", 0xd1, &ALL)
            .user_in("two", "dpo-two", 0xd2, &ALL)
            .user_in("two", "kid-two", 0x4b1d, &[])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let kid = Uuid::from_u128(0x4b1d).to_string();
        let body = json!({"kind": "user", "value": kid});
        let (status, first) =
            rest(&app, "POST", "/subjects/resolve", "dpo-one", Some(body.clone())).await;
        assert_eq!(status, StatusCode::OK, "{first}");
        let (status, own) = rest(&app, "POST", "/subjects/resolve", "dpo-two", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{own}");
        assert_eq!(own["data"]["id"], kid);
        let date = json!({"birth_date": super::born_years_ago(4)});
        let (status, set) =
            rest(&app, "PUT", &format!("/subjects/{kid}/birth-date"), "dpo-two", Some(date)).await;
        assert_eq!((status, set["data"]["requires"].as_str()), (StatusCode::OK, Some("guardian")));
        // Khách "one" không thấy ngày sinh khách "two" ghi.
        let (_, other) = rest(&app, "GET", &format!("/subjects/{kid}"), "dpo-one", None).await;
        assert_eq!(other["data"]["birth_date"], serde_json::Value::Null, "{other}");
        // Trong cùng khách: ID người dùng trùng ID một chủ thể email → 409, không 500.
        let email = resolve(&app, "dpo-two", EMAIL).await;
        let body = json!({"kind": "user", "value": email});
        let (status, problem) =
            rest(&app, "POST", "/subjects/resolve", "dpo-two", Some(body)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.subject_id_taken"))
        );
    })
    .await
    .unwrap();
}
