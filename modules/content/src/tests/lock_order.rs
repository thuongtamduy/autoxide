//! Test CHẠY THỬ đồng thời (không phải test bảo vệ thứ tự khoá): các lệnh khoá cây / nút / dòng mục của module — đăng
//! và gỡ, tạo trang con, dời trang, chuyển hướng, gắn term (`lock_for_links`), đặt và huỷ lịch đăng — chạy song song
//! cùng một lệnh đổi cây tổ chức (khoá nút độc quyền); mọi lệnh phải xong, không lệnh nào bị huỷ vì deadlock (Postgres)
//! hay hết chờ khoá, kết quả đúng. Thứ tự khoá chung (`publishing::paths`: cây → nút → dòng) KHÔNG phân biệt được ở
//! đây: khoá nút là khoá chia sẻ (`FOR SHARE`), và trên Postgres một khoá chia sẻ mới không xếp hàng sau người đang
//! chờ khoá độc quyền, nên đảo thứ tự cây / nút không tạo được vòng chờ để test bắt. SQLite chỉ có một người ghi.

use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;

use super::*;
use crate::publishing::redirects::RedirectInput;

const ROUNDS: usize = 12;

#[tokio::test]
async fn chay_thu_dong_thoi_lenh_khoa_cay_nut_dong() {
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
        let mover = content.create(&tenant, &ada, at_unit(page("Mover", None))).await.unwrap();
        let later = content.create(&tenant, &ada, at_unit(post("Later"))).await.unwrap();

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
        // Dời trang qua lại giữa gốc và trang cha: khoá cây, nút, dòng mục.
        let moves = {
            let (content, tenant, ada) = (content.clone(), tenant.clone(), ada.clone());
            tokio::spawn(async move {
                for n in 0..ROUNDS {
                    let to = (n % 2 == 0).then_some(parent.id);
                    content.move_page(&tenant, &ada, mover.id, to, None).await?;
                }
                Ok(())
            })
        };
        // Gắn term vào mục đang đăng / gỡ: nút trước, rồi khoá dòng mục (`lock_for_links`).
        let terms = {
            let (content, tenant, ada) = (content.clone(), tenant.clone(), ada.clone());
            tokio::spawn(async move {
                for _ in 0..ROUNDS {
                    content.set_entry_terms(&tenant, &ada, flipping.id, Vec::new()).await?;
                }
                Ok(())
            })
        };
        // Đặt rồi huỷ lịch đăng: nút trước, rồi khoá dòng mục.
        let schedules = {
            let (content, tenant, ada) = (content.clone(), tenant.clone(), ada.clone());
            tokio::spawn(async move {
                let action = crate::publishing::schedules::Action::Publish;
                for _ in 0..ROUNDS {
                    let at = autoxide_kernel::time::Timestamp::now()
                        + autoxide_kernel::time::Duration::from_hours(1);
                    let made =
                        content.create_schedule(&tenant, &ada, later.id, action, at, None).await?;
                    content.cancel_schedule(&tenant, &ada, made.id).await?;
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
        for (name, task) in [
            ("publish", publish),
            ("children", children),
            ("redirects", redirects),
            ("moves", moves),
            ("terms", terms),
            ("schedules", schedules),
            ("tree", tree),
        ] {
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
