//! Thay đổi hành vi của đợt chuyển G20 B4a: độ sâu `own` chỉ tới cuộc trò chuyện giao cho chính mình, và job hạn lưu
//! không còn xoá bộ đếm "số cuộc gọi mỗi ngày".

use super::*;

/// Nhân viên độ sâu `own` ở nút gốc.
const MINE: u128 = 0xa9;

/// Cuộc chưa giao ai không phải "của mình": trước đây `require_at` coi nó như loại không có chủ nên người độ sâu
/// `own` mở / nhận được qua ID, dù danh sách đã không hiện nó. Giao cho họ thì họ làm được.
#[tokio::test]
async fn do_sau_own_chi_toi_cuoc_giao_cho_minh() {
    TestDatabase::run(async |test| {
        // `publish_users`: quản lý giao người khác thì module hỏi quyền của người đó qua `dyn Authenticator`.
        let h = harness_with(test, false, |builder| {
            builder.publish_users().member(
                "mine",
                MINE,
                root_of(DEFAULT_TENANT),
                &[("conversations.read", Scope::Own), ("conversations.reply", Scope::Own)],
            )
        })
        .await;
        let id = start(&h.app, "buyer", "Xin chào").await;
        let (status, _) = call(&h.app, "GET", &format!("/threads/{id}"), "mine", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let take = json!({"assignee_user_id": Uuid::from_u128(MINE)});
        let (status, body) =
            call(&h.app, "POST", &format!("/threads/{id}/assign"), "mine", Some(take.clone()))
                .await;
        assert!(status.is_client_error(), "{status} {body}");
        let (_, listed) = call(&h.app, "GET", "/threads", "mine", None).await;
        assert_eq!(listed["data"].as_array().map(Vec::len), Some(0), "{listed}");

        // Quản lý giao cho họ: thấy và trả lời được.
        let (status, body) =
            call(&h.app, "POST", &format!("/threads/{id}/assign"), "agent", Some(take)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, _) = call(&h.app, "GET", &format!("/threads/{id}"), "mine", None).await;
        assert_eq!(status, StatusCode::OK);
        reply(&h.app, "mine", &id, "Chào bạn").await;
    })
    .await
    .unwrap();
}

/// Job hạn lưu chạy giữa ngày không đặt lại hạn mức gọi của người mua (cửa sổ 24 giờ): trước đây nó xoá mọi dòng của
/// bảng giới hạn có cửa sổ bắt đầu quá một giờ.
#[tokio::test]
async fn job_han_luu_khong_dat_lai_han_muc_goi() {
    TestDatabase::run(async |test| {
        let h = harness(test).await;
        let tenant = h.app.default_tenant();
        let service = service_of();
        let buyer = Uuid::from_u128(BUYER);
        // Đã gọi 3 / 5 lượt hôm nay (chưa bị khoá: dòng bị khoá thì việc dọn nào cũng giữ).
        for _ in 0..3 {
            service.count_call(&tenant, buyer).await.unwrap();
        }
        let all = autoxide_testkit::all_tenants(h.app.database());
        service.purge(&all, crate::service::now() + Duration::from_hours(2)).await.unwrap();
        // Còn đúng 2 lượt, không phải 5.
        for _ in 0..2 {
            service.count_call(&tenant, buyer).await.unwrap();
        }
        let limited = service.count_call(&tenant, buyer).await.unwrap_err();
        assert_eq!(limited.code(), "conversations.calls_too_many");
    })
    .await
    .unwrap();
}

/// Cuộc vừa chuyển từ `mine` sang người khác mà bản sao đọc còn ghi `mine`: `mine` không đóng, không trả lời được nữa
/// — quyền ghi xét trên bản vừa commit, không trên bản sao trễ.
#[tokio::test]
async fn ban_sao_tre_khong_giu_quyen_cua_nguoi_duoc_giao_cu() {
    TestDatabase::run(async |test| {
        let h = harness_with(test, false, |builder| {
            builder.publish_users().member(
                "mine",
                MINE,
                root_of(DEFAULT_TENANT),
                &[("conversations.read", Scope::Own), ("conversations.reply", Scope::Own)],
            )
        })
        .await;
        let id = start(&h.app, "buyer", "Xin chào").await;
        let assign = |user: u128| json!({"assignee_user_id": Uuid::from_u128(user)});
        let uri = format!("/threads/{id}/assign");
        let (status, body) = call(&h.app, "POST", &uri, "agent", Some(assign(MINE))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        test.freeze_reads(h.app.database()).await.unwrap();
        let (status, body) = call(&h.app, "POST", &uri, "agent", Some(assign(AGENT2))).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let message = json!({"body": "Còn mình đây", "client_id": "r-stale"});
        let (status, body) =
            call(&h.app, "POST", &format!("/threads/{id}/messages"), "mine", Some(message)).await;
        assert!(status.is_client_error(), "{status} {body}");
        let (status, body) =
            call(&h.app, "POST", &format!("/threads/{id}/close"), "mine", None).await;
        assert!(status.is_client_error(), "{status} {body}");
        // Người đang được giao vẫn làm được.
        reply(&h.app, "agent2", &id, "Mình nhận nhé").await;
    })
    .await
    .unwrap();
}
