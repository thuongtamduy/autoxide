//! Lưu luật: kiểm một lần mọi lỗi, quyền của mọi tool, luật của agent chờ duyệt, phạm vi theo nút.

use autoxide_kernel::access::{ActorKind, Scope};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::TestDatabase;
use serde_json::json;
use uuid::Uuid;

use super::{Harness, on_order, person};
use crate::service::rules::{ACTIVE, NewRule, PENDING_APPROVAL, RuleFilter};
use crate::service::validate::RawBody;

#[tokio::test]
async fn luu_luat_kiem_quyen_moi_tool() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        // Người chỉ có quyền quản lý luật, không có quyền của tool trong luật.
        let manager = person(2, &["automations.read", "automations.manage"]);
        let error = harness
            .rule_by(
                &manager,
                json!({"type": "event", "event": "shop.no_such_event"}),
                json!({"field": "event.total", "op": "gt", "value": 1}),
                json!([
                    {"tool": "shop.tag_order", "arguments": {"order_id": "{{ event.code }}", "tag": "vip"}},
                    {"tool": "shop.nothing"},
                    {"tool": "automations.create_rule"}
                ]),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "validation_failed");
        let problems: Vec<(String, String)> =
            error.fields().iter().map(|field| (field.field.clone(), field.code.clone())).collect();
        // Mọi lỗi báo một lần: event lạ, tool thiếu quyền, tool lạ, tool của chính module.
        assert_eq!(
            problems,
            vec![
                ("trigger.event".to_owned(), "automations.trigger_unknown".to_owned()),
                ("actions.0.tool".to_owned(), "automations.permission_missing".to_owned()),
                ("actions.1.tool".to_owned(), "automations.tool_unknown".to_owned()),
                ("actions.2.tool".to_owned(), "automations.tool_not_allowed".to_owned()),
            ]
        );
        // Người có quyền: tham số sai schema của tool cũng bị báo, mẫu dùng biến lạ cũng vậy.
        let error = harness
            .rule_by(
                &harness.owner,
                on_order(),
                json!(null),
                json!([{"tool": "shop.tag_order", "arguments": {"tag": "a-very-long-tag-name-over-20", "x": "{{ secret }}"}}]),
            )
            .await
            .unwrap_err();
        let fields: Vec<&str> = error.fields().iter().map(|field| field.field.as_str()).collect();
        assert!(fields.contains(&"actions.0.arguments.order_id"), "{fields:?}");
        assert!(fields.contains(&"actions.0.arguments.tag"), "{fields:?}");
        assert!(fields.contains(&"actions.0.arguments.x"), "{fields:?}");
        // Luật đúng thì lưu được, chạy với quyền người tạo.
        let rule = harness
            .rule(on_order(), json!({}), json!([{"tool": "shop.tag_order", "arguments": {"order_id": "{{ event.code }}", "tag": "vip"}}]))
            .await;
        assert_eq!(rule.status, ACTIVE);
        assert_eq!(rule.run_as, harness.owner.user_id());
        assert_eq!(rule.trigger_ref.as_deref(), Some("shop.order_placed"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn agent_tao_luat_thi_cho_duyet() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let agent = harness.owner.clone().with_actor_kind(ActorKind::Agent);
        let actions =
            json!([{"tool": "shop.tag_order", "arguments": {"order_id": "1", "tag": "x"}}]);
        let rule = harness.rule_by(&agent, on_order(), json!(null), actions).await.unwrap();
        assert_eq!(rule.status, PENDING_APPROVAL);
        // Luật chờ duyệt không chạy.
        harness.shop.place(&harness.tenant, 100).await;
        harness.settle().await;
        assert!(harness.runs(rule.id).await.is_empty());
        // Agent không tự bật được.
        let error =
            harness.service.enable_rule(&harness.tenant, &agent, rule.id, None).await.unwrap_err();
        assert_eq!(error.code(), "automations.human_required");
        // Người bật: luật chạy với quyền của người đó.
        let human = super::person(3, &super::OWNER);
        harness.people.set(human.clone());
        let enabled =
            harness.service.enable_rule(&harness.tenant, &human, rule.id, None).await.unwrap();
        assert_eq!(enabled.status, ACTIVE);
        assert_eq!(enabled.run_as, human.user_id());
        // Agent sửa thân luật: lại chờ duyệt.
        let changes = crate::service::rules::RuleChanges {
            actions: Some(
                json!([{"tool": "shop.tag_order", "arguments": {"order_id": "2", "tag": "y"}}]),
            ),
            ..Default::default()
        };
        let changed = harness
            .service
            .update_rule(&harness.tenant, &agent, rule.id, changes, None)
            .await
            .unwrap();
        assert_eq!(changed.status, PENDING_APPROVAL);
        assert_eq!(changed.version, enabled.version + 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn luat_cua_nut_khac_khong_thay() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let root = root_of(DEFAULT_TENANT);
        let (a, b) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let write =
            autoxide_testkit::all_tenants(harness.app.database()).begin_write().await.unwrap();
        let inserted_root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a, inserted_root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, b, inserted_root, 8).await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(inserted_root, root);
        let input = NewRule {
            name: "Branch A".to_owned(),
            description: None,
            org_id: Some(a.as_uuid()),
            body: RawBody {
                trigger: json!({"type": "manual"}),
                conditions: json!(null),
                actions: json!([{"wait": {"minutes": 1}}]),
            },
            enabled: true,
        };
        let rule =
            harness.service.create_rule(&harness.tenant, &harness.owner, input).await.unwrap();
        let grants = |org: OrgId| {
            autoxide_kernel::access::Principal::with_grants(
                Uuid::from_u128(9),
                [(
                    "automations.read".to_owned(),
                    autoxide_kernel::access::Grant::new(org, Scope::Subtree),
                )],
            )
        };
        let page = PageRequest::first(50, Order::Desc);
        let filter = RuleFilter::default();
        // Người của nhánh B không thấy luật của nhánh A, đọc thẳng thì như không có.
        let south = grants(b);
        let listed =
            harness.service.list_rules(&harness.tenant, &south, &filter, &page).await.unwrap();
        assert!(listed.data.is_empty());
        let error = harness.service.get_rule(&harness.tenant, &south, rule.id).await.unwrap_err();
        assert_eq!(error.code(), "automations.rule_not_found");
        // Người của nhánh A thấy.
        let north = grants(a);
        let listed =
            harness.service.list_rules(&harness.tenant, &north, &filter, &page).await.unwrap();
        assert_eq!(listed.data.len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_lan_sua_dong_thoi_moi_lan_mot_phien_ban() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let actions =
            json!([{"tool": "shop.tag_order", "arguments": {"order_id": "1", "tag": "x"}}]);
        let rule = harness.rule_by(&harness.owner, on_order(), json!(null), actions).await.unwrap();
        let rename = |name: &str| crate::service::rules::RuleChanges {
            name: Some(name.to_owned()),
            ..Default::default()
        };
        // Hai lần sửa cùng lúc: Postgres từng cho cả hai cùng đọc phiên bản cũ và cùng ghi
        // `version + 1` — hai nội dung khác nhau mang cùng một số phiên bản.
        let (first, second) = tokio::join!(
            harness.service.update_rule(
                &harness.tenant,
                &harness.owner,
                rule.id,
                rename("A"),
                None
            ),
            harness.service.update_rule(
                &harness.tenant,
                &harness.owner,
                rule.id,
                rename("B"),
                None
            ),
        );
        let mut versions = [first.unwrap().version, second.unwrap().version];
        versions.sort_unstable();
        assert_eq!(versions, [rule.version + 1, rule.version + 2]);
    })
    .await
    .unwrap();
}

/// Luật tạo bằng API key mang quyền của key, không phải mọi quyền của chủ key; key bị thu hồi thì
/// luật tạm dừng.
#[tokio::test]
async fn luat_tao_bang_api_key_mang_quyen_cua_key() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let key = Uuid::now_v7();
        // Key chỉ có một phần quyền của chủ: không có `automations.run` (`shop.read` thì cần: luật
        // theo event `shop.order_placed` đòi quyền xem event đó).
        let by_key = harness
            .owner
            .clone()
            .only(["automations.read", "automations.manage", "shop.write", "shop.read"])
            .via_api_key(key);
        let actions =
            json!([{"tool": "shop.tag_order", "arguments": {"order_id": "1", "tag": "x"}}]);
        let rule =
            harness.rule_by(&by_key, on_order(), json!(null), actions.clone()).await.unwrap();
        assert_eq!(rule.status, ACTIVE);
        assert_eq!(rule.run_as_api_key, Some(key));
        let runner = harness.service.rule_principal(&harness.tenant, &rule).await.unwrap().unwrap();
        assert!(runner.allows("shop.write"));
        assert!(!runner.allows("automations.run"), "the rule never gets more than the key had");
        assert_eq!(runner.api_key_id(), Some(key));
        // Luật của người đăng nhập: quyền hiện tại của người đó, không gắn key.
        let own = harness.rule(on_order(), json!(null), actions).await;
        assert_eq!(own.run_as_api_key, None);
        let runner = harness.service.rule_principal(&harness.tenant, &own).await.unwrap().unwrap();
        assert!(runner.allows("automations.run"));

        // Key bị thu hồi: luật của key tạm dừng (nhận lại event không đổi gì), luật kia vẫn chạy.
        for _ in 0..2 {
            harness.service.credential_revoked(&harness.tenant, key).await.unwrap();
        }
        let paused = harness.reload(rule.id).await;
        assert_eq!(paused.status, crate::service::rules::PAUSED);
        assert_eq!(paused.status_reason.as_deref(), Some("credential_revoked"));
        assert_eq!(harness.reload(own.id).await.status, ACTIVE);
    })
    .await
    .unwrap();
}

/// Key / grant bị thu hồi mà event thu hồi chưa tới (hay vào dead letter): lần chạy kiểm lại credential, không chạy
/// hành động, tạm dừng luật với lý do `credential_revoked`; luật của người đăng nhập vẫn chạy.
#[tokio::test]
async fn credential_thu_hoi_khong_can_event_van_dung_luat() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let actions =
            json!([{"tool": "shop.tag_order", "arguments": {"order_id": "1", "tag": "x"}}]);
        let mut rules = Vec::new();
        for credential in [Uuid::now_v7(), Uuid::now_v7()] {
            let by_key = harness
                .owner
                .clone()
                .only(["automations.read", "automations.manage", "shop.write", "shop.read"])
                .via_api_key(credential);
            let rule =
                harness.rule_by(&by_key, on_order(), json!(null), actions.clone()).await.unwrap();
            rules.push((credential, rule));
        }
        let own = harness.rule(on_order(), json!(null), actions).await;
        // Thu hồi key đầu, không phát event.
        let (revoked, by_revoked) = &rules[0];
        harness.people.revoke(*revoked);
        assert!(
            harness.service.rule_principal(&harness.tenant, by_revoked).await.unwrap().is_none(),
            "nothing reads data with a revoked credential (metrics, dry runs)"
        );
        harness.shop.place(&harness.tenant, 100).await;
        harness.settle().await;
        let run = harness.runs(by_revoked.id).await.remove(0);
        assert_eq!(run.status, "failed");
        assert_eq!(run.error_code.as_deref(), Some("automations.credential_revoked"));
        let paused = harness.reload(by_revoked.id).await;
        assert_eq!(paused.status, crate::service::rules::PAUSED);
        assert_eq!(paused.status_reason.as_deref(), Some("credential_revoked"));
        assert_eq!(harness.runs(rules[1].1.id).await.remove(0).status, "succeeded");
        assert_eq!(harness.runs(own.id).await.remove(0).status, "succeeded");
        assert_eq!(harness.reload(own.id).await.status, ACTIVE);
    })
    .await
    .unwrap();
}

/// Luật tạo qua client OAuth: lưu ID grant để tạm dừng khi grant bị thu hồi, chạy đúng loại
/// credential (grant, loại `agent` — không thành API key), và event của lần chạy vẫn mang đường vào `automation` (chốt
/// chống lặp giữ nguyên).
#[tokio::test]
async fn luat_tao_qua_client_oauth_giu_loai_credential() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let grant = Uuid::now_v7();
        let by_client = harness
            .owner
            .clone()
            .only(["automations.read", "automations.manage", "shop.write", "shop.read"])
            .with_oauth(autoxide_kernel::unstable::access::OAuthAccess::new(
                grant,
                "https://client.example/app.json",
                "https://api.example.com/mcp",
            ));
        let actions =
            json!([{"tool": "shop.tag_order", "arguments": {"order_id": "1", "tag": "x"}}]);
        let rule = harness.rule_by(&by_client, on_order(), json!(null), actions).await.unwrap();
        assert_eq!(rule.run_as_api_key, Some(grant));
        let runner = harness.service.rule_principal(&harness.tenant, &rule).await.unwrap().unwrap();
        assert_eq!(
            runner.credential(),
            autoxide_kernel::unstable::access::Credential::OAuthGrant(grant)
        );
        assert_eq!(runner.api_key_id(), None);
        assert_eq!(runner.actor_kind(), ActorKind::Agent);
        let run = Uuid::now_v7();
        let actor = autoxide_kernel::event::Actor::from(
            &runner.with_access(autoxide_kernel::access::AccessPath::Automation(run)),
        );
        assert_eq!(actor.access, autoxide_kernel::access::AccessPath::Automation(run));
    })
    .await
    .unwrap();
}

/// Rà soát bảo mật 2026-11: lưu luật gọi tool có permission `money` cần phiên vừa xác nhận lại như
/// gọi REST — token cũ không lưu được luật để làm hộ việc REST đòi xác nhận.
#[tokio::test]
async fn luu_luat_tool_nhay_cam_doi_xac_nhan_lai() {
    use autoxide_kernel::time::{Duration, Timestamp};
    use autoxide_kernel::unstable::access::StepUp;

    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let mut permissions = super::OWNER.to_vec();
        permissions.push("shop.refund");
        let window = Duration::from_mins(15);
        let stale = person(4, &permissions)
            .with_step_up(StepUp::new(Some(Timestamp::now() - Duration::from_mins(60)), window));
        let actions = json!([{"tool": "shop.refund"}]);
        let error =
            harness.rule_by(&stale, on_order(), json!(null), actions.clone()).await.unwrap_err();
        assert_eq!(error.code(), "step_up_required");
        let fresh =
            person(4, &permissions).with_step_up(StepUp::new(Some(Timestamp::now()), window));
        let rule = harness.rule_by(&fresh, on_order(), json!(null), actions).await.unwrap();
        assert_eq!(rule.status, ACTIVE);
    })
    .await
    .unwrap();
}

/// Rà soát bảo mật 2026-11: luật kích hoạt bằng event đòi quyền xem event đó qua luồng event (như
/// webhook) — không thì đọc được event qua ngữ cảnh của lần chạy.
#[tokio::test]
async fn luat_theo_event_doi_quyen_xem_event() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let blind = person(5, &["automations.read", "automations.manage", "shop.write"]);
        let error = harness
            .rule_by(
                &blind,
                on_order(),
                json!(null),
                json!([{"tool": "shop.tag_order", "arguments": {"order_id": "x", "tag": "vip"}}]),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "permission_denied", "{error:?}");

        // Event mang dữ liệu cá nhân (`EventInfo::personal`): lần chạy giữ payload (có email) nên người lưu luật còn
        // phải có quyền đọc không che của module.
        let joined = json!({"type": "event", "event": "shop.customer_joined"});
        let actions =
            json!([{"tool": "shop.tag_order", "arguments": {"order_id": "x", "tag": "vip"}}]);
        let reader =
            person(6, &["automations.read", "automations.manage", "shop.write", "shop.read"]);
        let error = harness
            .rule_by(&reader, joined.clone(), json!(null), actions.clone())
            .await
            .unwrap_err();
        assert_eq!(
            (error.code(), error.to_string().contains("shop.read_personal")),
            ("permission_denied", true),
            "{error:?}"
        );
        let allowed = person(
            6,
            &[
                "automations.read",
                "automations.manage",
                "shop.write",
                "shop.read",
                "shop.read_personal",
            ],
        );
        harness.rule_by(&allowed, joined, json!(null), actions).await.unwrap();
    })
    .await
    .unwrap();
}

/// mọi cửa vào tài khoản `run_as` bị cắt (khoá vì bị chiếm, lấy lại bằng mail,
/// khoá hẳn, xoá — event `auth.access_revoked`) thì luật của họ tạm dừng tới khi một người bật lại; luật tạo qua phiên
/// đăng nhập không bao giờ có hơn quyền lúc tạo, kể cả khi tài khoản được thêm quyền sau.
#[tokio::test]
async fn luat_dung_khi_tai_khoan_run_as_bi_cat_quyen_vao() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let actions =
            json!([{"tool": "shop.tag_order", "arguments": {"order_id": "1", "tag": "x"}}]);
        let mine = harness.rule(on_order(), json!(null), actions.clone()).await;
        let other = person(7, &super::OWNER);
        harness.people.set(other.clone());
        let theirs = harness.rule_by(&other, on_order(), json!(null), actions).await.unwrap();

        // Tài khoản được thêm quyền sau khi tạo luật: luật không có quyền mới.
        let mut wider = super::OWNER.to_vec();
        wider.push("shop.refund");
        harness.people.set(person(1, &wider));
        let runner = harness.service.rule_principal(&harness.tenant, &mine).await.unwrap().unwrap();
        assert!(runner.allows("shop.write"));
        assert!(!runner.allows("shop.refund"), "the rule never gets more than at creation");

        // Cửa vào của chủ luật bị cắt: luật của họ tạm dừng (nhận lại event không đổi gì), luật người khác chạy.
        for _ in 0..2 {
            harness.service.owner_revoked(&harness.tenant, harness.owner.user_id()).await.unwrap();
        }
        let paused = harness.reload(mine.id).await;
        assert_eq!(paused.status, crate::service::rules::PAUSED);
        assert_eq!(paused.status_reason.as_deref(), Some("owner_access_revoked"));
        assert_eq!(harness.reload(theirs.id).await.status, ACTIVE);
    })
    .await
    .unwrap();
}

/// Mẫu luật (bước 70 P9): một trang theo `id`, theo `next_cursor` tới hết không trùng
/// không sót, `order=desc` ngược lại; mẫu dùng tool người gọi không có quyền (`shop.refund`) không có mặt.
#[tokio::test]
async fn mau_luat_phan_trang_theo_id() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let expected = ["shop.tag_big", "shop.tag_gift", "shop.tag_new", "shop.tag_vip"];
        for (order, expected) in
            [("asc", expected.to_vec()), ("desc", expected.iter().rev().copied().collect())]
        {
            let mut seen = Vec::new();
            let first = format!("/api/v1/automations/templates?limit=3&order={order}");
            let mut uri = first.clone();
            loop {
                let answer = harness.app.get(&uri).token("1").send().await.unwrap();
                assert_eq!(
                    answer.status_code(),
                    autoxide_testkit::http::StatusCode::OK,
                    "{}",
                    answer.json()
                );
                let body = answer.json();
                let page = body["data"].as_array().unwrap();
                assert!(page.len() <= 3);
                seen.extend(page.iter().map(|item| item["id"].as_str().unwrap().to_owned()));
                match body["pagination"]["next_cursor"].as_str() {
                    Some(cursor) => uri = format!("{first}&cursor={cursor}"),
                    None => break,
                }
            }
            assert_eq!(seen, expected, "{order}");
        }
        let wrong = harness.app.get("/api/v1/automations/templates?cursor=x").token("1");
        let wrong = wrong.send().await.unwrap();
        assert_eq!(wrong.status_code(), autoxide_testkit::http::StatusCode::UNPROCESSABLE_ENTITY);
    })
    .await
    .unwrap();
}

/// Luật thuộc người tạo: độ sâu `own` chỉ thấy / sửa luật mình tạo (G20 B5b, `OrgTarget::owned`).
#[tokio::test]
async fn do_sau_own_chi_toi_luat_minh_tao() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let root = root_of(DEFAULT_TENANT);
        let write =
            autoxide_testkit::all_tenants(harness.app.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        write.commit().await.unwrap();
        let input = |name: &str| NewRule {
            name: name.to_owned(),
            description: None,
            org_id: Some(root.as_uuid()),
            body: RawBody {
                trigger: json!({"type": "manual"}),
                conditions: json!(null),
                actions: json!([{"wait": {"minutes": 1}}]),
            },
            enabled: true,
        };
        // Luật của người 1 (đủ quyền cho cả khách).
        let theirs = harness
            .service
            .create_rule(&harness.tenant, &harness.owner, input("Theirs"))
            .await
            .unwrap();
        // Người 9 có quyền ở độ sâu `own` tại gốc.
        let own = |id: u128| {
            autoxide_kernel::access::Principal::with_grants(
                Uuid::from_u128(id),
                ["automations.read", "automations.manage"].map(|permission| {
                    (permission.to_owned(), autoxide_kernel::access::Grant::new(root, Scope::Own))
                }),
            )
        };
        let nine = own(9);
        let page = PageRequest::first(50, Order::Desc);
        let filter = RuleFilter::default();
        let listed =
            harness.service.list_rules(&harness.tenant, &nine, &filter, &page).await.unwrap();
        assert!(listed.data.is_empty(), "a rule of someone else is not listed");
        let error = harness.service.get_rule(&harness.tenant, &nine, theirs.id).await.unwrap_err();
        assert_eq!(error.code(), "automations.rule_not_found");
        let error = harness
            .service
            .disable_rule(&harness.tenant, &nine, theirs.id, None)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "automations.rule_not_found");
        // Lần chạy của luật người khác cũng không tới (chủ của lần chạy là người tạo luật).
        let run = harness
            .service
            .run_rule(&harness.tenant, &harness.owner, theirs.id, json!({}))
            .await
            .unwrap();
        let error = harness.service.get_run(&harness.tenant, &nine, run.id).await.unwrap_err();
        assert_eq!(error.code(), "automations.run_not_found");
        // Luật người 9 tự tạo: thấy, đọc được.
        let mine =
            harness.service.create_rule(&harness.tenant, &nine, input("Mine")).await.unwrap();
        let listed =
            harness.service.list_rules(&harness.tenant, &nine, &filter, &page).await.unwrap();
        assert_eq!(listed.data.iter().map(|rule| rule.id).collect::<Vec<_>>(), [mine.id]);
        harness.service.get_rule(&harness.tenant, &nine, mine.id).await.unwrap();
    })
    .await
    .unwrap();
}
