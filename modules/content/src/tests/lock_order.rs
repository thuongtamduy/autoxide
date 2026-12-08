//! Thứ tự khoá trong transaction ghi (`publishing::paths`): khoá cây → khoá nút của luật ghi → dòng mục. Chạy đồng
//! thời các lệnh khoá cây (đăng / gỡ, tạo trang con, chuyển hướng) cùng một lệnh đổi cây tổ chức (khoá nút độc
//! quyền): mọi lệnh phải xong, không lệnh nào bị huỷ vì deadlock (Postgres) hay hết chờ khoá. SQLite chỉ có một người
//! ghi: test vẫn chạy để kiểm kết quả.

use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;

use super::*;
use crate::publishing::redirects::RedirectInput;

const ROUNDS: usize = 12;

#[tokio::test]
async fn khoa_cay_truoc_khoa_nut_khong_deadlock() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let unit = OrgId::from_uuid(Uuid::now_v7());
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, unit, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let ada = editor();
        let at_unit = move |mut input: crate::entries::NewEntry| {
            input.org_id = Some(unit.as_uuid());
            input
        };
        let parent = content.create(&tenant, &ada, at_unit(page("Parent", None))).await.unwrap();
        content.publish(&tenant, &ada, parent.id, None, None, false).await.unwrap();
        let flipping = content.create(&tenant, &ada, at_unit(post("Flip"))).await.unwrap();

        // Đăng / gỡ: khoá cây, rồi nút, rồi dòng mục.
        let publish = {
            let (content, tenant, ada) = (content.clone(), tenant.clone(), ada.clone());
            tokio::spawn(async move {
                for _ in 0..ROUNDS {
                    content.publish(&tenant, &ada, flipping.id, None, None, false).await?;
                    content.unpublish(&tenant, &ada, flipping.id, None).await?;
                }
                Ok::<_, autoxide_kernel::error::Error>(())
            })
        };
        // Tạo trang con: khoá cây (kiểm trang cha) và nút của mục mới.
        let children = {
            let (content, tenant, ada) = (content.clone(), tenant.clone(), ada.clone());
            tokio::spawn(async move {
                for n in 0..ROUNDS {
                    let child = at_unit(page(&format!("Child {n}"), Some(parent.id)));
                    content.create(&tenant, &ada, child).await?;
                }
                Ok(())
            })
        };
        // Chuyển hướng: khoá cây (kiểm vòng lặp) và nút của chuyển hướng.
        let redirects = {
            let (content, tenant, ada) = (content.clone(), tenant.clone(), ada.clone());
            tokio::spawn(async move {
                for n in 0..ROUNDS {
                    let input = RedirectInput {
                        org_id: Some(unit.as_uuid()),
                        locale: None,
                        from_path: format!("/old-{n}"),
                        to_entry_id: None,
                        to_url: Some("https://example.com/".to_owned()),
                        status_code: 301,
                    };
                    content.create_redirect(&tenant, &ada, input).await?;
                }
                Ok(())
            })
        };
        // Đổi cây tổ chức: khoá độc quyền gốc rồi nút (như lệnh khoá / mở một nút).
        let tree = {
            let database = database.clone();
            tokio::spawn(async move {
                for _ in 0..ROUNDS * 3 {
                    let write = autoxide_testkit::all_tenants(&database).begin_write().await?;
                    OrgTree::set_writable(&write, DEFAULT_TENANT, unit, true).await?;
                    write.commit().await?;
                    tokio::task::yield_now().await;
                }
                Ok(())
            })
        };
        for (name, task) in
            [("publish", publish), ("children", children), ("redirects", redirects), ("tree", tree)]
        {
            let outcome: Result<(), autoxide_kernel::error::Error> = task.await.unwrap();
            assert!(outcome.is_ok(), "{name}: {outcome:?}");
        }
        let children: i64 = tenant
            .db()
            .read()
            .find::<crate::entries::Entry>()
            .filter(crate::entries::Entry::PARENT_ID.eq(Some(parent.id)))
            .count()
            .await
            .unwrap();
        assert_eq!(children, i64::try_from(ROUNDS).unwrap());
    })
    .await
    .unwrap();
}
