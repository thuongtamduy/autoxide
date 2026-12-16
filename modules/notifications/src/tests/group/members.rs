//! Gửi theo nhóm thành viên đơn vị (`members: true`, `HolderGroup::members`) và chống trùng giữa các nhóm cùng khoá.
//! Đồ dùng chung (ứng dụng thử, đơn vị, người giữ quyền giả) ở `super` (`tests/group.rs`).

use super::*;

fn join(
    holders: &FakeHolders,
    tenant: TenantId,
    unit: OrgId,
    users: impl IntoIterator<Item = u128>,
) {
    for n in users {
        holders.join(tenant, unit, Uuid::from_u128(n), HolderKind::Person);
    }
}

fn members_body(unit: OrgId, key: &str) -> Value {
    json!({"kind": WAITING.key(), "members": true, "unit_id": unit.as_uuid(), "dedupe_key": key})
}

/// Tin của lần gửi khoá `key` tới nhóm `group` (loại WAITING), theo người nhận.
fn sent_to(inbox: &[Message], key: &str, group: &HolderGroup) -> Vec<Uuid> {
    let prefix = &member_key(&send_id(WAITING.key(), key, group), Uuid::nil())[..40];
    let mut users: Vec<Uuid> = inbox
        .iter()
        .filter(|row| row.dedupe_key.starts_with(prefix))
        .filter_map(|row| row.user_id)
        .collect();
    users.sort();
    users
}

#[tokio::test]
async fn gui_thanh_vien_don_vi_quyen_va_nhanh_duoi() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let fx = group_app(test, people(10), Some(holders.clone()), "1000").await;
        join(&holders, DEFAULT_TENANT, fx.units.a, 10..13);
        join(&holders, DEFAULT_TENANT, fx.units.b, 13..15);
        // Người giữ quyền ở A không phải thành viên: không nhận tin gửi thành viên.
        hold(&holders, DEFAULT_TENANT, fx.units.a, 15..16);
        // Tài khoản dịch vụ thành viên không bao giờ nhận.
        holders.join(DEFAULT_TENANT, fx.units.a, Uuid::from_u128(2), HolderKind::Service);
        // Không có `send_group` hay không có `send`: 403 trước mọi tra cứu.
        for who in ["sender", "group_only", "alice"] {
            let (status, answer) =
                call(&fx.app, "POST", "/messages/group", who, Some(members_body(fx.units.a, "x")))
                    .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{who}: {answer}");
        }
        // Quyền ở A: không gửi được tới thành viên B, không kèm nhánh dưới; không lộ số người.
        let (status, answer) =
            call(&fx.app, "POST", "/messages/group", "branch", Some(members_body(fx.units.b, "b")))
                .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
        assert_eq!(answer["code"], "org_out_of_scope", "{answer}");
        assert!(answer.get("data").is_none(), "{answer}");
        let mut below = members_body(fx.units.a, "below");
        below["include_below"] = json!(true);
        let (status, answer) =
            call(&fx.app, "POST", "/messages/group", "branch", Some(below.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
        // Đơn vị không có, đơn vị thật của khách khác, gốc của khách khác: cả người có quyền cả khách lẫn người có
        // quyền ở A đều bị từ chối ở bước kiểm quyền (trước khi tra người), không có số người nào.
        let other = fx.app.tenant("other").await.unwrap();
        let foreign = OrgId::from_uuid(Uuid::now_v7());
        let write = all_tenants(fx.app.database()).begin_write().await.unwrap();
        let other_root = OrgTree::insert_root(&write, other.id()).await.unwrap();
        OrgTree::insert(&write, other.id(), foreign, other_root, 8).await.unwrap();
        write.commit().await.unwrap();
        join(&holders, other.id(), foreign, 20..22);
        join(&holders, DEFAULT_TENANT, foreign, 20..22);
        let ghost = OrgId::from_uuid(Uuid::now_v7());
        for unit in [ghost, foreign, other_root] {
            for who in ["boss", "branch"] {
                let (status, answer) = call(
                    &fx.app,
                    "POST",
                    "/messages/group",
                    who,
                    Some(members_body(unit, "ghost")),
                )
                .await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{who} {unit:?}: {answer}");
                assert!(answer.get("data").is_none(), "{answer}");
            }
        }
        assert_eq!(holders.last_member_query(), None, "không tra người trước khi kiểm quyền");
        let (status, answer) =
            call(&fx.app, "POST", "/messages/group", "branch", Some(members_body(fx.units.a, "a")))
                .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        assert_eq!(answer["data"], json!({"queued": true}), "{answer}");
        assert!(!answer.to_string().contains(&Uuid::from_u128(10).to_string()));
        assert_eq!(holders.last_member_query(), Some(MemberQuery::new(fx.units.a)));
        // Quyền ở gốc: kèm nhánh dưới, câu hỏi tới bên tra mang `including_below`.
        let (status, answer) = call(&fx.app, "POST", "/messages/group", "boss", Some(below)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        assert_eq!(answer["data"], json!({"queued": true}), "{answer}");
        assert_eq!(
            holders.last_member_query(),
            Some(MemberQuery::new(fx.units.a).including_below())
        );
        // Tool MCP: cùng quyền, cùng kết quả; người có quyền ở A không với tới khách khác.
        let client = fx.app.mcp("branch").await.unwrap();
        let foreign_tool = client
            .call_tool(autoxide_testkit::tool(
                "notifications.send_group_notification",
                members_body(foreign, "tf"),
            ))
            .await
            .unwrap();
        assert_eq!(foreign_tool.is_error, Some(true), "{foreign_tool:?}");
        let refused = client
            .call_tool(autoxide_testkit::tool(
                "notifications.send_group_notification",
                members_body(fx.units.b, "tb"),
            ))
            .await
            .unwrap();
        assert_eq!(refused.is_error, Some(true), "{refused:?}");
        assert_eq!(refused.structured_content.unwrap()["code"], "org_out_of_scope");
        let sent = client
            .call_tool(autoxide_testkit::tool(
                "notifications.send_group_notification",
                members_body(fx.units.a, "ta"),
            ))
            .await
            .unwrap();
        assert_ne!(sent.is_error, Some(true), "{sent:?}");
        assert_eq!(sent.structured_content.unwrap()["data"], json!({"queued": true}));
        drain(&fx.app).await;
        let inbox = rows(&fx.app.default_tenant(), WAITING.key(), Channel::InApp).await;
        let a: Vec<Uuid> = (10..13).map(Uuid::from_u128).collect();
        let (at_a, at_b) = (
            HolderGroup::members(fx.units.a.as_uuid()),
            HolderGroup::members(fx.units.b.as_uuid()),
        );
        assert_eq!(sent_to(&inbox, "a", &at_a), a);
        assert_eq!(sent_to(&inbox, "ta", &at_a), a);
        assert!(sent_to(&inbox, "b", &at_b).is_empty() && sent_to(&inbox, "tb", &at_b).is_empty());
        assert_eq!(sent_to(&inbox, "below", &at_a.clone().including_below()), a);
        // Thành viên của đơn vị khách khác / đơn vị bị từ chối không nhận gì.
        assert!(
            inbox.iter().all(|row| ![20, 21]
                .map(Uuid::from_u128)
                .contains(&row.user_id.unwrap_or_default()))
        );
        assert!(inbox.iter().all(|row| row.user_id != Some(Uuid::from_u128(2))));
        assert!(inbox.iter().all(|row| row.user_id != Some(Uuid::from_u128(15))));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gui_thanh_vien_chon_nhom_sai_tran_va_hai_khach() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let fx = group_app(test, people(80), Some(holders.clone()), "60").await;
        let other = fx.app.tenant("other").await.unwrap();
        // Thiếu cả hai, có cả hai, `include_inherited` với `members`: 422, mọi lỗi một lần.
        let mut both = members_body(fx.units.a, "both");
        both["permission"] = json!(HELD);
        both["include_inherited"] = json!(false);
        both["dedupe_key"] = json!("~both");
        // Người không có quyền: 403, không biết gì về lỗi của thân yêu cầu.
        let (status, answer) =
            call(&fx.app, "POST", "/messages/group", "sender", Some(both.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
        let (status, answer) = call(&fx.app, "POST", "/messages/group", "boss", Some(both)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        let fields: Vec<&str> = answer["errors"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["field"].as_str())
            .collect();
        assert_eq!(fields, vec!["include_inherited", "permission", "dedupe_key"], "{answer}");
        let mut neither = members_body(fx.units.a, "neither");
        neither["members"] = json!(false);
        let (status, answer) =
            call(&fx.app, "POST", "/messages/group", "boss", Some(neither)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        assert_eq!(answer["errors"][0]["field"], "permission", "{answer}");
        assert_eq!(answer["errors"][0]["code"], "required", "{answer}");
        // Rust: cờ `members` đặt tay cùng một permission → lỗi rõ, không lặng lẽ bỏ permission.
        let mut mixed = HolderGroup::members(fx.units.a.as_uuid());
        mixed.permission = HELD.to_owned();
        let error = fx
            .notifier
            .notify(
                DEFAULT_TENANT,
                Notification::new(WAITING.key(), Recipient::Holders(mixed), json!({}), "mixed"),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "validation_failed");
        // Vượt trần lúc xếp hàng.
        join(&holders, DEFAULT_TENANT, fx.units.a, 10..71);
        let (status, answer) =
            call(&fx.app, "POST", "/messages/group", "boss", Some(members_body(fx.units.a, "big")))
                .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        assert_eq!(answer["code"], "notifications.group_too_large", "{answer}");
        // Nhóm lớn lên sau lúc xếp hàng: job dừng ở trần.
        holders.forget(DEFAULT_TENANT, Uuid::from_u128(70));
        let group = Recipient::Holders(HolderGroup::members(fx.units.a.as_uuid()));
        fx.notifier
            .notify(
                DEFAULT_TENANT,
                Notification::new(WAITING.key(), group.clone(), json!({"code": "1"}), "grow"),
            )
            .await
            .unwrap();
        join(&holders, DEFAULT_TENANT, fx.units.a, 70..90);
        drain(&fx.app).await;
        let tenant = fx.app.default_tenant();
        assert_eq!(
            sent_to(
                &rows(&tenant, WAITING.key(), Channel::InApp).await,
                "grow",
                &HolderGroup::members(fx.units.a.as_uuid())
            )
            .len(),
            60
        );
        // Hai khách: thành viên cùng id đơn vị ở khách kia không nhận tin của khách này, và ngược lại.
        join(&holders, other.id(), fx.units.b, 71..73);
        join(&holders, DEFAULT_TENANT, fx.units.b, 73..74);
        fx.notifier
            .notify(
                DEFAULT_TENANT,
                Notification::new(
                    WAITING.key(),
                    Recipient::Holders(HolderGroup::members(fx.units.b.as_uuid())),
                    json!({"code": "2"}),
                    "t",
                ),
            )
            .await
            .unwrap();
        drain(&fx.app).await;
        assert_eq!(
            sent_to(
                &rows(&tenant, WAITING.key(), Channel::InApp).await,
                "t",
                &HolderGroup::members(fx.units.b.as_uuid())
            ),
            vec![Uuid::from_u128(73)]
        );
        assert!(rows(&other, WAITING.key(), Channel::InApp).await.is_empty());
    })
    .await
    .unwrap();
}

/// Cùng loại + khoá tới nhóm khác (đơn vị khác, permission khác, thành viên thay người giữ quyền): một lần gửi mới, tới
/// đúng nhóm mới — `queued: false` không lộ là đã có ai dùng khoá đó cho nhóm nào. Gọi lại đúng yêu cầu cũ: không gửi
/// thêm.
#[tokio::test]
async fn cung_khoa_nhom_khac_khong_do_duoc() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let fx = group_app(test, people(10), Some(holders.clone()), "1000").await;
        hold(&holders, DEFAULT_TENANT, fx.units.a, 10..12);
        hold(&holders, DEFAULT_TENANT, fx.units.b, 12..13);
        join(&holders, DEFAULT_TENANT, fx.units.a, 13..14);
        holders.hold(
            DEFAULT_TENANT,
            &crate::permissions::SEND,
            fx.units.a,
            Uuid::from_u128(14),
            HolderKind::Person,
        );
        let holders_at = |unit: OrgId| {
            json!({"kind": WAITING.key(), "permission": HELD, "unit_id": unit.as_uuid(), "dedupe_key": "k"})
        };
        // Phản hồi không nêu số người (chỉ `queued`); số người mỗi lần gửi kiểm qua hộp thư sau khi chạy job.
        let mut sends =
            vec![holders_at(fx.units.a), holders_at(fx.units.b), members_body(fx.units.a, "k")];
        let mut not_inherited = holders_at(fx.units.a);
        not_inherited["include_inherited"] = json!(false);
        sends.push(not_inherited);
        let mut below = holders_at(fx.units.a);
        below["include_below"] = json!(true);
        sends.push(below);
        let mut other_permission = holders_at(fx.units.a);
        other_permission["permission"] = json!("notifications.send");
        sends.push(other_permission);
        for body in &sends {
            let (status, answer) =
                call(&fx.app, "POST", "/messages/group", "boss", Some(body.clone())).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
            assert_eq!(answer["data"], json!({"queued": true}), "{body} {answer}");
        }
        // Đúng yêu cầu cũ: không xếp thêm.
        let (_, again) = call(&fx.app, "POST", "/messages/group", "boss", Some(holders_at(fx.units.b))).await;
        assert_eq!(again["data"]["queued"], false, "{again}");
        drain(&fx.app).await;
        let inbox = rows(&fx.app.default_tenant(), WAITING.key(), Channel::InApp).await;
        let mut users: Vec<Uuid> = inbox.iter().filter_map(|row| row.user_id).collect();
        users.sort();
        // 10, 11 nhận ba lần (ba cách chọn khác nhau ở A), 12, 13, 14 mỗi người một lần.
        let expected: Vec<Uuid> = [10, 10, 10, 11, 11, 11, 12, 13, 14].map(Uuid::from_u128).to_vec();
        assert_eq!(users, expected);
    })
    .await
    .unwrap();
}
