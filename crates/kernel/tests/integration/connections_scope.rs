//! Thử kết nối đối tác (`POST /kernel/settings/{name}/test`) dùng secret của cả khách và ghi trạng thái chung: cần
//! `kernel.settings.manage` ở nút gốc như khi đổi cấu hình đó (rà core K4) — grant ở một nhánh không đủ.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::tenancy::{OrgId, root_of};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

#[tokio::test]
async fn thu_ket_noi_can_quyen_o_nut_goc() {
    TestDatabase::run(async |test| {
        let branch = OrgId::from_uuid(Uuid::now_v7());
        let at = |org| {
            Principal::with_grants(
                Uuid::from_u128(5),
                [("kernel.settings.manage".to_owned(), Grant::new(org, Scope::Tenant))],
            )
        };
        let app = TestApp::builder(test)
            .principal("branch", at(branch))
            .principal("root", at(root_of(DEFAULT_TENANT)))
            .build()
            .await
            .unwrap();
        let path = "/api/v1/kernel/settings/mail.connection.smtp.url/test";
        let refused = app.post(path).token("branch").unchecked().send().await.unwrap();
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{}", refused.text());
        assert_eq!(refused.json()["code"], "org_out_of_scope");
        // Ở nút gốc: qua kiểm quyền (không có bộ thử nào ở app này: 404).
        let allowed = app.post(path).token("root").unchecked().send().await.unwrap();
        assert_eq!(allowed.status_code(), StatusCode::NOT_FOUND, "{}", allowed.text());
        assert_eq!(allowed.json()["code"], "kernel.connection_untestable");
    })
    .await
    .unwrap();
}
