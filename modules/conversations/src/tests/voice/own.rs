//! Độ sâu `own` với yêu cầu gọi lại và cuộc gọi (G20 B4a): chỉ tới bản ghi có chủ là chính người gọi. Yêu cầu chưa
//! giao, cuộc gọi chưa có nhân viên không phải "của mình" — mở bằng ID trả 404 như danh sách đã không hiện chúng.

use super::*;

/// Nhân viên độ sâu `own` ở nút gốc, mọi permission thoại.
const MINE: u128 = 0xa9;

fn own_staff(builder: TestAppBuilder<'_>) -> TestAppBuilder<'_> {
    builder.member(
        "mine",
        MINE,
        root_of(DEFAULT_TENANT),
        &[
            ("conversations.read", Scope::Own),
            ("conversations.call", Scope::Own),
            ("conversations.recordings.read", Scope::Own),
            ("conversations.voice.manage", Scope::Own),
        ],
    )
}

#[tokio::test]
async fn do_sau_own_khong_toi_yeu_cau_goi_lai_chua_giao() {
    TestDatabase::run(async |test| {
        let v = voice_with(test, true, false, own_staff).await;
        let id = start(&v.h.app, "buyer", "Gọi lại giúp mình").await;
        let (status, made) = request(&v.h.app, "buyer", &id, "cb-1", false).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let cb = made["data"]["id"].as_str().unwrap().to_owned();

        let (status, body) = call_back(&v.h.app, "mine", &cb, "k-own").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert!(v.fake.calls().is_empty());
        let (status, body) =
            call(&v.h.app, "POST", &format!("/callbacks/{cb}/close"), "mine", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        // Người có quyền cả khách vẫn đóng được: yêu cầu còn nguyên sau hai lần trên.
        let (status, body) =
            call(&v.h.app, "POST", &format!("/callbacks/{cb}/close"), "agent", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn do_sau_own_chi_toi_ban_ghi_cuoc_goi_cua_minh() {
    TestDatabase::run(async |test| {
        let v = voice_with(test, true, true, own_staff).await;
        let (_, call_id) = recorded_call(&v).await;
        let set_agent = async |agent: Option<Uuid>| {
            let transaction = v.h.app.default_tenant().db().begin_write().await.unwrap();
            transaction
                .update::<call_entity::Model>()
                .set(call_entity::Model::AGENT_USER_ID, agent)
                .filter(call_entity::Model::ID.eq(call_id))
                .exec()
                .await
                .unwrap();
            transaction.commit().await.unwrap();
        };
        let uri = format!("/calls/{call_id}/recording");

        // Cuộc gọi không còn nhân viên: không phải của ai.
        set_agent(None).await;
        let (status, body) = call(&v.h.app, "GET", &uri, "mine", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        let (status, body) = call(&v.h.app, "DELETE", &uri, "mine", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(recordings(&v).await.len(), 1, "still stored");

        // Của mình: nghe được.
        set_agent(Some(Uuid::from_u128(MINE))).await;
        let response = v.h.app.get(&format!("/api/v1/conversations{uri}")).token("mine").send();
        let response = response.await.unwrap();
        assert_eq!(response.status_code(), StatusCode::OK);
        assert_eq!(response.body(), FAKE_RECORDING);
    })
    .await
    .unwrap();
}
