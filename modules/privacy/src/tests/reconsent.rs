//! Đồng ý chỉ tính khi còn hiệu lực: theo phiên bản thông báo chưa bị thay bởi thay đổi trọng yếu, mục đích đang bật,
//! chưa rút. `has_consent` (module khác), REST và MCP luôn trả lời như nhau.

use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ADA, app, purpose, rest};
use crate::api::Consents;

/// Câu trả lời của ba đường cho `ada` với mục đích `key` (`id`): `has_consent`, REST `/me/consents`, tool MCP
/// `list_my_consents` — `(has_consent, effective REST, reconsent_required REST)`; MCP phải khớp REST.
async fn answers(app: &TestApp, key: &str, id: &str) -> (bool, bool, bool) {
    let consents = app.api::<dyn Consents>().unwrap();
    let has = consents.has_consent(&app.default_tenant(), Uuid::from_u128(ADA), key).await.unwrap();
    let (status, mine) = rest(app, "GET", "/me/consents", "ada", None).await;
    assert_eq!(status, StatusCode::OK, "{mine}");
    let item = only(&mine, id);
    let client = app.mcp("ada").await.unwrap();
    let listed = client.call_tool(tool("privacy.list_my_consents", json!({}))).await.unwrap();
    let listed = listed.structured_content.unwrap();
    client.cancel().await.unwrap();
    assert_eq!(only(&listed, id), item, "MCP và REST phải trả cùng trạng thái");
    // Nhân sự xem trạng thái của người đó: cùng câu trả lời.
    let (status, staff) =
        rest(app, "GET", &format!("/users/{}/consents", Uuid::from_u128(ADA)), "dpo", None).await;
    assert_eq!(status, StatusCode::OK, "{staff}");
    assert_eq!(only(&staff, id), item);
    let effective = item["effective"].as_bool().unwrap();
    assert_eq!(has, effective, "has_consent phải đúng bằng `effective`: {item}");
    (has, effective, item["reconsent_required"].as_bool().unwrap())
}

fn only(page: &Value, purpose_id: &str) -> Value {
    let items: Vec<&Value> = page["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["purpose_id"] == purpose_id)
        .collect();
    assert_eq!(items.len(), 1, "{page}");
    items[0].clone()
}

async fn publish(app: &TestApp, id: &str, body: Value) -> (StatusCode, Value) {
    rest(app, "POST", &format!("/purposes/{id}/notices"), "dpo", Some(body)).await
}

async fn grant(app: &TestApp, id: &str, version: i64) -> Value {
    let body = json!({"granted": true, "notice_version": version});
    let (status, state) = rest(app, "PUT", &format!("/me/consents/{id}"), "ada", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    state["data"].clone()
}

#[tokio::test]
async fn dong_y_ban_cu_het_tinh_khi_thong_bao_doi_trong_yeu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let created = purpose(&app, "marketing.sms").await;
        let id = created["id"].as_str().unwrap().to_owned();
        assert_eq!(created["consent_from_version"], 1);
        assert_eq!(created["notice"]["reconsent"], false);

        let state = grant(&app, &id, 1).await;
        assert_eq!((state["effective"].as_bool(), state["reconsent_required"].as_bool()), (Some(true), Some(false)));
        assert_eq!(answers(&app, "marketing.sms", &id).await, (true, true, false));

        // Sửa câu chữ (`reconsent: false`): đồng ý cũ vẫn tính.
        let fix = json!({"text": "We send offers to your email (typo fixed).", "data_kinds": ["email"], "reconsent": false});
        let (status, fixed) = publish(&app, &id, fix).await;
        assert_eq!(status, StatusCode::CREATED, "{fixed}");
        assert_eq!(fixed["data"]["notice"]["version"], 2);
        assert_eq!(fixed["data"]["notice"]["reconsent"], false);
        assert_eq!(fixed["data"]["consent_from_version"], 1);
        assert_eq!(answers(&app, "marketing.sms", &id).await, (true, true, false));

        // Thêm loại dữ liệu, thêm dữ liệu nhạy cảm: không được đánh dấu "chỉ sửa câu chữ"; không đổi gì.
        for (body, why) in [
            (json!({"text": "Also by phone.", "data_kinds": ["email", "phone"], "reconsent": false}), "kinds"),
            (
                json!({"text": "Also health.", "data_kinds": ["email"], "sensitive": true, "reconsent": false}),
                "sensitive",
            ),
        ] {
            let (status, problem) = publish(&app, &id, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
            assert_eq!(problem["errors"][0]["field"], "reconsent", "{problem}");
            assert!(problem["errors"][0]["detail"].as_str().unwrap().contains(why), "{problem}");
        }
        let (_, same) = rest(&app, "GET", &format!("/purposes/{id}"), "ada", None).await;
        assert_eq!(same["data"]["notice"]["version"], 2);

        // Thông báo mới mặc định đòi xin lại: đồng ý theo bản cũ thôi tính ở mọi đường.
        let (status, changed) =
            publish(&app, &id, json!({"text": "Also by phone.", "data_kinds": ["email", "phone"]})).await;
        assert_eq!(status, StatusCode::CREATED, "{changed}");
        assert_eq!(changed["data"]["notice"]["reconsent"], true);
        assert_eq!(changed["data"]["consent_from_version"], 3);
        assert_eq!(answers(&app, "marketing.sms", &id).await, (false, false, true));
        let (_, mine) = rest(&app, "GET", "/me/consents", "ada", None).await;
        // Câu trả lời gần nhất vẫn là đồng ý (bản 1): chỉ không còn tính.
        assert_eq!((only(&mine, &id)["granted"].as_bool(), only(&mine, &id)["notice_version"].as_i64()), (Some(true), Some(1)));

        // Đồng ý lại theo bản đang dùng: tính lại.
        let state = grant(&app, &id, 3).await;
        assert_eq!(state["effective"], true);
        assert_eq!(answers(&app, "marketing.sms", &id).await, (true, true, false));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn muc_dich_tat_hay_rut_dong_y_thi_khong_tinh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = purpose(&app, "profiling").await["id"].as_str().unwrap().to_owned();
        grant(&app, &id, 1).await;
        assert_eq!(answers(&app, "profiling", &id).await, (true, true, false));

        // Tắt mục đích: không tính, cũng không cần hỏi lại (mục đích không nhận đồng ý mới).
        let uri = format!("/purposes/{id}");
        let (status, _) = rest(&app, "PATCH", &uri, "dpo", Some(json!({"active": false}))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(answers(&app, "profiling", &id).await, (false, false, false));
        // Bật lại: đồng ý chưa rút, theo thông báo chưa bị thay — tính lại.
        let (status, _) = rest(&app, "PATCH", &uri, "dpo", Some(json!({"active": true}))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(answers(&app, "profiling", &id).await, (true, true, false));

        // Rút đồng ý (qua MCP): không tính ở mọi đường.
        let client = app.mcp("ada").await.unwrap();
        let withdraw = json!({"purpose_id": id, "granted": false, "notice_version": 1});
        let state = client.call_tool(tool("privacy.set_my_consent", withdraw)).await.unwrap();
        let state = state.structured_content.unwrap();
        client.cancel().await.unwrap();
        assert_eq!(
            (state["data"]["effective"].as_bool(), state["data"]["reconsent_required"].as_bool()),
            (Some(false), Some(false)),
            "{state}"
        );
        assert_eq!(answers(&app, "profiling", &id).await, (false, false, false));

        // Nhân sự ghi thay một đồng ý trên giấy: câu trả lời mang `effective`.
        let body =
            json!({"granted": true, "notice_version": 1, "channel": "paper", "evidence": "Form 7"});
        let uri = format!("/users/{}/consents/{id}", Uuid::from_u128(ADA));
        let (status, state) = rest(&app, "PUT", &uri, "dpo", Some(body)).await;
        assert_eq!(
            (status, state["data"]["effective"].as_bool()),
            (StatusCode::OK, Some(true)),
            "{state}"
        );
        assert_eq!(answers(&app, "profiling", &id).await, (true, true, false));
    })
    .await
    .unwrap();
}

/// Đồng ý theo bản 1 chạy cùng lúc với lệnh đăng bản 2 đòi xin lại: dù lệnh nào xong trước, kết cục không bao giờ là
/// "đồng ý theo bản cũ mà vẫn tính" — trên cả hai database.
#[tokio::test]
async fn dong_y_va_dang_thong_bao_dong_thoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for round in 0..4 {
            let key = format!("race.{round}");
            let id = purpose(&app, &key).await["id"].as_str().unwrap().to_owned();
            let shared = &app;
            let calls = [
                (
                    "PUT",
                    format!("/me/consents/{id}"),
                    "ada",
                    json!({"granted": true, "notice_version": 1}),
                ),
                (
                    "POST",
                    format!("/purposes/{id}/notices"),
                    "dpo",
                    json!({"text": "v2", "data_kinds": ["email"]}),
                ),
            ]
            .map(|(method, uri, who, body)| async move {
                rest(shared, method, &uri, who, Some(body)).await
            });
            let [consent, notice] = super::requests::futures_join(calls).await.try_into().unwrap();
            assert_eq!(notice.0, StatusCode::CREATED, "{notice:?}");
            match consent.0 {
                // Đồng ý ghi trước: bản 2 làm nó hết tính.
                StatusCode::OK => assert_eq!(answers(&app, &key, &id).await, (false, false, true)),
                // Bản 2 đăng trước: đồng ý theo bản 1 bị từ chối.
                StatusCode::CONFLICT => {
                    assert_eq!(consent.1["code"], "privacy.notice_outdated");
                    let consents = app.api::<dyn Consents>().unwrap();
                    let tenant = app.default_tenant();
                    let has = consents.has_consent(&tenant, Uuid::from_u128(ADA), &key).await;
                    assert!(!has.unwrap());
                }
                other => panic!("unexpected {other}: {consent:?}"),
            }
        }
    })
    .await
    .unwrap();
}

/// Bỏ một loại dữ liệu rồi thêm lại, đều đánh dấu "chỉ sửa câu chữ": lần thêm lại bị từ chối — so với bản đang dùng.
#[tokio::test]
async fn bo_roi_them_lai_loai_du_lieu_van_phai_xin_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = purpose(&app, "chain").await["id"].as_str().unwrap().to_owned();
        let (status, _) = publish(
            &app,
            &id,
            json!({"text": "Email and phone.", "data_kinds": ["email", "phone"]}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        grant(&app, &id, 2).await;
        let narrower = json!({"text": "Email only.", "data_kinds": ["email"], "reconsent": false});
        let (status, _) = publish(&app, &id, narrower).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(answers(&app, "chain", &id).await, (true, true, false));
        let back = json!({"text": "Email and phone.", "data_kinds": ["email", "phone"], "reconsent": false});
        let (status, problem) = publish(&app, &id, back).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "reconsent");
    })
    .await
    .unwrap();
}

/// Đổi khoá (để gỡ trùng khi gộp khách) rồi bật lại: đồng ý cho khoá cũ không tự tính cho khoá mới; phải đăng thông
/// báo mới rồi mới xin được đồng ý.
#[tokio::test]
async fn doi_khoa_cham_dut_dong_y() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = purpose(&app, "analytics").await["id"].as_str().unwrap().to_owned();
        grant(&app, &id, 1).await;
        let uri = format!("/purposes/{id}");
        let renamed = json!({"key": "marketing.partners", "active": false});
        let (status, body) = rest(&app, "PATCH", &uri, "dpo", Some(renamed)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["consent_from_version"], 2);
        let (status, _) = rest(&app, "PATCH", &uri, "dpo", Some(json!({"active": true}))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(answers(&app, "marketing.partners", &id).await, (false, false, true));

        // Chưa có thông báo mới: không nhận đồng ý.
        let body = json!({"granted": true, "notice_version": 1});
        let (status, problem) =
            rest(&app, "PUT", &format!("/me/consents/{id}"), "ada", Some(body)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.notice_required"))
        );
        // Thông báo mới, kể cả chỉ sửa câu chữ: đồng ý theo bản 2 tính.
        let fix =
            json!({"text": "Partner marketing.", "data_kinds": ["email"], "reconsent": false});
        let (status, published) = publish(&app, &id, fix).await;
        assert_eq!(status, StatusCode::CREATED, "{published}");
        assert_eq!(published["data"]["consent_from_version"], 2);
        // Đồng ý cũ đã thôi tính từ lần đổi khoá: bản lưu nói đúng điều đó.
        assert_eq!(published["data"]["notice"]["reconsent"], true);
        assert_eq!(answers(&app, "marketing.partners", &id).await, (false, false, true));
        grant(&app, &id, 2).await;
        assert_eq!(answers(&app, "marketing.partners", &id).await, (true, true, false));
    })
    .await
    .unwrap();
}

/// Bản sao đọc trễ (đóng băng): `has_consent` và danh sách trạng thái vẫn thấy ngay lần rút đồng ý, thông báo đòi xin
/// lại và lần tắt mục đích.
#[tokio::test]
async fn ban_sao_doc_tre_van_thay_thay_doi_moi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let first = purpose(&app, "frozen.a").await["id"].as_str().unwrap().to_owned();
        let second = purpose(&app, "frozen.b").await["id"].as_str().unwrap().to_owned();
        let third = purpose(&app, "frozen.c").await["id"].as_str().unwrap().to_owned();
        for id in [&first, &second, &third] {
            grant(&app, id, 1).await;
        }
        test.freeze_reads(app.database()).await.unwrap();

        let withdraw = json!({"granted": false, "notice_version": 1});
        let (status, _) =
            rest(&app, "PUT", &format!("/me/consents/{first}"), "ada", Some(withdraw)).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) =
            publish(&app, &second, json!({"text": "v2", "data_kinds": ["email"]})).await;
        assert_eq!(status, StatusCode::CREATED);
        let off = json!({"active": false});
        let (status, _) =
            rest(&app, "PATCH", &format!("/purposes/{third}"), "dpo", Some(off)).await;
        assert_eq!(status, StatusCode::OK);

        assert_eq!(answers(&app, "frozen.a", &first).await, (false, false, false));
        assert_eq!(answers(&app, "frozen.b", &second).await, (false, false, true));
        assert_eq!(answers(&app, "frozen.c", &third).await, (false, false, false));
    })
    .await
    .unwrap();
}

/// Tắt mục đích cùng lúc với một lần đồng ý: dù lệnh nào xong trước, kết cục không tính — trên cả hai database.
#[tokio::test]
async fn dong_y_va_tat_muc_dich_dong_thoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for round in 0..4 {
            let key = format!("toggle.{round}");
            let id = purpose(&app, &key).await["id"].as_str().unwrap().to_owned();
            let shared = &app;
            let calls = [
                (
                    "PUT",
                    format!("/me/consents/{id}"),
                    "ada",
                    json!({"granted": true, "notice_version": 1}),
                ),
                ("PATCH", format!("/purposes/{id}"), "dpo", json!({"active": false})),
            ]
            .map(|(method, uri, who, body)| async move {
                rest(shared, method, &uri, who, Some(body)).await
            });
            let [consent, off] = super::requests::futures_join(calls).await.try_into().unwrap();
            assert_eq!(off.0, StatusCode::OK, "{off:?}");
            match consent.0 {
                StatusCode::OK => assert_eq!(answers(&app, &key, &id).await, (false, false, false)),
                StatusCode::CONFLICT => assert_eq!(consent.1["code"], "privacy.purpose_inactive"),
                other => panic!("unexpected {other}: {consent:?}"),
            }
            let consents = app.api::<dyn Consents>().unwrap();
            let tenant = app.default_tenant();
            assert!(!consents.has_consent(&tenant, Uuid::from_u128(ADA), &key).await.unwrap());
        }
    })
    .await
    .unwrap();
}

/// Quy tắc thuần, không qua database: điều kiện bên kiểm soát (mục đích chuyển sang từ khách đã gộp) và lỗi
/// `reconsent` khi đổi bên kiểm soát — trường hợp REST chỉ dựng được qua lần gộp khách.
#[test]
fn quy_tac_ben_kiem_soat() {
    use autoxide_kernel::db::TenantKey;
    use autoxide_kernel::time::Timestamp;
    use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;

    use crate::children::Requires;
    use crate::consent::counts_for;
    use crate::entity::{ConsentState, Notice, Purpose};
    use crate::purposes::material_change;

    let at = Timestamp::now();
    let tenant_key = TenantKey::new(DEFAULT_TENANT);
    let mut purpose = Purpose {
        id: Uuid::now_v7(),
        tenant_id: tenant_key,
        key: "inherited".to_owned(),
        name: "x".to_owned(),
        description: String::new(),
        version: 1,
        consent_from_version: 1,
        active: true,
        controller_id: DEFAULT_TENANT.as_uuid(),
        created_at: at,
        updated_at: at,
        legal_basis: "consent".to_owned(),
    };
    let state = ConsentState {
        id: Uuid::now_v7(),
        tenant_id: tenant_key,
        user_id: Uuid::from_u128(ADA),
        purpose_id: purpose.id,
        granted: true,
        notice_version: 1,
        channel: "web".to_owned(),
        updated_at: at,
        guardian_granted: false,
        guardian_notice_version: None,
        guardian_updated_at: None,
        refused_at: None,
    };
    assert!(counts_for(&purpose, &state, Requires::Subject));
    purpose.controller_id = Uuid::now_v7();
    assert!(!counts_for(&purpose, &state, Requires::Subject), "thông báo của bên kiểm soát khác");

    let notice = Notice {
        id: Uuid::now_v7(),
        tenant_id: tenant_key,
        purpose_id: purpose.id,
        version: 1,
        text: "x".to_owned(),
        data_kinds: "email".to_owned(),
        sensitive: false,
        reconsent: false,
        created_at: at,
        created_by: None,
        legal_basis: "consent".to_owned(),
        basis_detail: None,
    };
    assert!(material_change(&notice, "email", false, false, false).is_none());
    assert!(material_change(&notice, "email", false, false, true).is_some(), "đổi căn cứ");
    let problem = material_change(&notice, "email", false, true, false).unwrap();
    assert_eq!(
        (problem.field.as_str(), problem.message.as_str()),
        ("reconsent", "must be true: the new version names another controller")
    );
}

/// Mục đích có thông báo của bên kiểm soát khác (như sau khi gộp khách): đồng ý không tính ở mọi đường, và không xin
/// lại được cho tới khi khách đăng thông báo của mình (bắt buộc `reconsent`).
#[tokio::test]
async fn thong_bao_cua_ben_kiem_soat_khac() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = purpose(&app, "merged").await["id"].as_str().unwrap().to_owned();
        grant(&app, &id, 1).await;
        let tx = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE privacy_purpose SET controller_id = :other WHERE id = :id")
            .bind("other", Uuid::now_v7())
            .bind("id", Uuid::parse_str(&id).unwrap())
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let (_, got) = rest(&app, "GET", &format!("/purposes/{id}"), "ada", None).await;
        assert_eq!(got["data"]["inherited"], true);
        assert_eq!(answers(&app, "merged", &id).await, (false, false, true));
        let body = json!({"granted": true, "notice_version": 1});
        let (status, problem) =
            rest(&app, "PUT", &format!("/me/consents/{id}"), "ada", Some(body)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.notice_of_other_controller"))
        );

        let fix = json!({"text": "Our own notice.", "data_kinds": ["email"], "reconsent": false});
        let (status, problem) = publish(&app, &id, fix).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "reconsent");
        let (status, own) =
            publish(&app, &id, json!({"text": "Our own notice.", "data_kinds": ["email"]})).await;
        assert_eq!(status, StatusCode::CREATED, "{own}");
        assert_eq!(answers(&app, "merged", &id).await, (false, false, true));
        grant(&app, &id, 2).await;
        assert_eq!(answers(&app, "merged", &id).await, (true, true, false));
    })
    .await
    .unwrap();
}
