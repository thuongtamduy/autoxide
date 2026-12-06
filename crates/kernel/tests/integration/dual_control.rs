//! Lệnh hai người và cặp quyền xung đột (bước 54 P7), trên cả SQLite và Postgres: module khai qua `Manifest`; dưới
//! ngưỡng (dữ liệu theo khách, có ngày hiệu lực) thì một người; trên ngưỡng thì yêu cầu duyệt, người xin không tự
//! duyệt, duyệt chỉ cho đúng lần chạy đó một lần.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::money::Currency;
use autoxide_kernel::unstable::access::{DualControl, PermissionConflict};
use autoxide_kernel::unstable::approvals::{SecondPerson, SecondPersonCheck, second_person};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

const REFUND: Permission = Permission::new("shop.refund", "Refund orders.");
const APPROVE: Permission = Permission::new("shop.approve_refund", "Approve large refunds.");
const SUPPLIERS: Permission = Permission::new("shop.suppliers", "Create suppliers.");

struct Shop;

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        Manifest::new("shop", "Test shop.")
            .permissions([REFUND, APPROVE, SUPPLIERS])
            .conflicts([PermissionConflict::new(
                &SUPPLIERS,
                &APPROVE,
                "One person could create a fake supplier and approve paying it.",
            )])
            .dual_control([
                DualControl::new("shop.refund", "Refund an order.", &APPROVE).above_threshold()
            ])
    }
}

#[tokio::test]
async fn lenh_hai_nguoi_theo_nguong_va_cap_quyen_xung_dot() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module(Shop)
            .user("clerk", 1, &["shop.refund"])
            .user("boss", 2, &["shop.approve_refund", "kernel.settings.manage"])
            .principal(
                "branch",
                Principal::with_grants(
                    Uuid::from_u128(3),
                    [(
                        "kernel.settings.manage".to_owned(),
                        autoxide_kernel::access::Grant::new(
                            autoxide_kernel::tenancy::OrgId::from_uuid(Uuid::now_v7()),
                            autoxide_kernel::access::Scope::Subtree,
                        ),
                    )],
                ),
            )
            .build()
            .await
            .unwrap();
        let catalog = app.modules().permissions().clone();
        let conflicts = catalog.conflicts_among(|name| name.starts_with("shop."));
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].first(), "shop.suppliers");
        let tenant = app.default_tenant();
        let clerk = Principal::new(Uuid::from_u128(1), ["shop.refund".to_owned()]);
        let run = |minor: i64, approval: Option<Uuid>| {
            SecondPersonCheck::new(
                "shop.refund",
                format!("order-7:{minor}"),
                format!("Refund {minor} VND"),
            )
            .amount(minor, Currency::VND)
            .approvals(approval)
        };
        let check = |minor: i64, approval: Option<Uuid>| {
            let (tenant, catalog, clerk) = (tenant.clone(), catalog.clone(), clerk.clone());
            async move {
                let write = tenant.db().begin_write().await.unwrap();
                let decided =
                    second_person(&write, &tenant, &catalog, &clerk, run(minor, approval)).await;
                write.commit().await.unwrap();
                decided
            }
        };
        // Chưa đặt ngưỡng: một người.
        assert_eq!(check(5_000_000, None).await.unwrap(), SecondPerson::NotNeeded);
        let set = json!({"command": "shop.refund", "currency": "VND", "amount_minor": 1_000_000});
        let answer = app
            .put("/api/v1/kernel/dual-control/thresholds")
            .token("boss")
            .json(set)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        assert_eq!(answer.json()["data"]["thresholds"][0]["amount_minor"], 1_000_000);
        let listed = app.get("/api/v1/kernel/dual-control").token("boss").send().await.unwrap();
        assert_eq!(listed.json()["data"][0]["command"], "shop.refund", "{}", listed.json());
        let refused = app
            .put("/api/v1/kernel/dual-control/thresholds")
            .token("boss")
            .json(json!({"command": "shop.nothing", "currency": "XYZ", "amount_minor": -1}))
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(refused.json()["errors"].as_array().unwrap().len(), 3, "{}", refused.json());

        // Người chỉ có quyền ở một nhánh không đặt ngưỡng cho cả khách.
        let branch = app
            .put("/api/v1/kernel/dual-control/thresholds")
            .token("branch")
            .json(json!({"command": "shop.refund", "currency": "VND", "amount_minor": 1}))
            .send()
            .await
            .unwrap();
        assert_eq!(branch.status_code(), StatusCode::FORBIDDEN, "{}", branch.json());
        // Nâng ngưỡng (bớt kiểm soát) phải hẹn sau ít nhất 24 giờ.
        let raise = json!({"command": "shop.refund", "currency": "VND", "amount_minor": 9_000_000});
        let soon =
            app.put("/api/v1/kernel/dual-control/thresholds").token("boss").json(raise).send().await.unwrap();
        assert_eq!(soon.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", soon.json());
        let later = (autoxide_kernel::time::Timestamp::now()
            + autoxide_kernel::time::Duration::from_hours(25))
        .to_rfc3339();
        let raise = json!({"command": "shop.refund", "currency": "VND", "amount_minor": 9_000_000, "effective_from": later});
        let scheduled =
            app.put("/api/v1/kernel/dual-control/thresholds").token("boss").json(raise).send().await.unwrap();
        assert_eq!(scheduled.status_code(), StatusCode::OK, "{}", scheduled.json());
        // Đã hẹn siết (500 nghìn sau 1 giờ): đặt lại mức hiện tại ngay sau đó là xoá tác dụng của lần siết — cũng là nới.
        let at = |hours: i64| {
            (autoxide_kernel::time::Timestamp::now() + autoxide_kernel::time::Duration::from_hours(hours))
                .to_rfc3339()
        };
        let tighten = json!({"command": "shop.refund", "currency": "VND", "amount_minor": 500_000, "effective_from": at(1)});
        let tightened =
            app.put("/api/v1/kernel/dual-control/thresholds").token("boss").json(tighten).send().await.unwrap();
        assert_eq!(tightened.status_code(), StatusCode::OK, "{}", tightened.json());
        let undo = json!({"command": "shop.refund", "currency": "VND", "amount_minor": 1_000_000, "effective_from": at(2)});
        let undone =
            app.put("/api/v1/kernel/dual-control/thresholds").token("boss").json(undo).send().await.unwrap();
        assert_eq!(undone.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", undone.json());

        // Dưới ngưỡng (đang hiệu lực: 1 triệu): một người. Từ ngưỡng: chờ người thứ hai.
        assert_eq!(check(999_999, None).await.unwrap(), SecondPerson::NotNeeded);
        let SecondPerson::Pending(id) = check(1_000_000, None).await.unwrap() else {
            panic!("trên ngưỡng phải chờ duyệt")
        };
        // Chưa duyệt: vẫn chờ đúng yêu cầu đó (gửi lại không tạo yêu cầu thứ hai), không chạy.
        assert_eq!(check(1_000_000, Some(id)).await.unwrap(), SecondPerson::Pending(id));
        assert_eq!(check(1_000_000, None).await.unwrap(), SecondPerson::Pending(id));
        // Người xin không tự duyệt.
        let own = app
            .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
            .token("clerk")
            .send()
            .await
            .unwrap();
        assert_eq!(own.status_code(), StatusCode::FORBIDDEN, "{}", own.json());
        assert_eq!(own.json()["code"], "kernel.approval_self");
        let approved = app
            .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
            .token("boss")
            .send()
            .await
            .unwrap();
        assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.json());
        assert_eq!(approved.json()["data"]["kind"], "kernel.dual_control");
        // Duyệt chỉ cho đúng lần chạy đó (số tiền khác: không), một lần.
        assert_eq!(check(2_000_000, Some(id)).await.unwrap_err().code(), "kernel.approval_invalid");
        // Hai lần dùng cùng bản duyệt cùng lúc: đúng một lần qua.
        let (first, second) = tokio::join!(check(1_000_000, Some(id)), check(1_000_000, Some(id)));
        let approved = [&first, &second]
            .iter()
            .filter(|outcome| matches!(outcome, Ok(SecondPerson::Approved)))
            .count();
        assert_eq!(approved, 1, "{first:?} {second:?}");
        assert_eq!(check(1_000_000, Some(id)).await.unwrap_err().code(), "kernel.approval_invalid");
    })
    .await
    .unwrap();
}
