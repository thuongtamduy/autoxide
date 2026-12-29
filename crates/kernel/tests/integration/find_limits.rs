//! `GET /api/v1/kernel/find` từ chối câu tìm quá dài bằng lỗi kiểm dữ liệu (rà soát bảo mật 2026-11):
//! câu dài vô hạn thành mẫu `LIKE` chạy trên mọi nguồn.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_testkit::{TestApp, TestDatabase};

#[tokio::test]
async fn cau_tim_qua_dai_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).user("ada", 1, &[]).build().await.unwrap();
        let long = "a".repeat(201);
        let answer = app
            .get(&format!("/api/v1/kernel/find?q={long}"))
            .token("ada")
            .unchecked()
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code().as_u16(), 422);
        let body = answer.json();
        assert_eq!(body["errors"][0]["field"], "q", "{body}");
        assert_eq!(body["errors"][0]["code"], "length", "{body}");
        let ok = app.get("/api/v1/kernel/find?q=ab").token("ada").send().await.unwrap();
        assert_eq!(ok.status_code().as_u16(), 200);
    })
    .await
    .unwrap();
}

mod song_song {
    //! Tìm xuyên module hỏi tối đa hai nguồn cùng lúc (mỗi nguồn giữ một kết nối đọc), giữ thứ tự nguồn, và chỉ hỏi
    //! nguồn người gọi có quyền — kiểm quyền một lần cho mỗi permission.

    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use autoxide_kernel::access::Permission;
    use autoxide_kernel::error::Error;
    use autoxide_kernel::find::{FinderSource, Found, SearchQuery};
    use autoxide_kernel::module::Manifest;
    use autoxide_kernel::module::{Module, StartContext};
    use autoxide_kernel::tenancy::CallerScope;
    use autoxide_testkit::{TestApp, TestDatabase};

    const READ: Permission = Permission::new("shop.read", "Read the shop.");
    const SECRET: Permission = Permission::new("shop.secret.read", "Read secret things.");

    /// Đếm số nguồn đang chạy cùng lúc và mức cao nhất.
    #[derive(Default)]
    struct Gauge {
        now: AtomicUsize,
        peak: AtomicUsize,
        asked: AtomicUsize,
    }

    struct Source {
        kind: &'static str,
        permission: Permission,
        gauge: Arc<Gauge>,
    }

    #[async_trait::async_trait]
    impl FinderSource for Source {
        fn kind(&self) -> &'static str {
            self.kind
        }

        fn permission(&self) -> Permission {
            self.permission
        }

        async fn find(
            &self,
            _: &CallerScope<'_>,
            query: &SearchQuery,
        ) -> Result<Vec<Found>, Error> {
            let now = self.gauge.now.fetch_add(1, Ordering::SeqCst) + 1;
            self.gauge.peak.fetch_max(now, Ordering::SeqCst);
            self.gauge.asked.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(40)).await;
            self.gauge.now.fetch_sub(1, Ordering::SeqCst);
            Ok(vec![Found::new(self.kind, format!("{} in {}", query.text, self.kind))])
        }
    }

    struct Shop(Arc<Gauge>);

    impl Module for Shop {
        fn manifest(&self) -> Manifest {
            Manifest::new("shop", "").permissions([READ, SECRET])
        }

        fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
            for (kind, permission) in [
                ("shop.a", READ),
                ("shop.b", READ),
                ("shop.hidden", SECRET),
                ("shop.c", READ),
                ("shop.d", READ),
            ] {
                context.contribute::<dyn autoxide_kernel::find::FinderSource>(Arc::new(
                    Source { kind, permission, gauge: self.0.clone() },
                ))?;
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn toi_da_hai_nguon_cung_luc_giu_thu_tu_va_quyen() {
        TestDatabase::run(async |test| {
            let gauge = Arc::new(Gauge::default());
            let app = TestApp::builder(test)
                .user("clerk", 1, &["shop.read"])
                .module(Shop(gauge.clone()))
                .build()
                .await
                .unwrap();
            let body =
                app.get("/api/v1/kernel/find?q=lamp").token("clerk").send().await.unwrap().json();
            let kinds: Vec<&str> = body["data"]["groups"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|group| group["kind"].as_str())
                .filter(|kind| kind.starts_with("shop."))
                .collect();
            // Nguồn cần `shop.secret.read` không được hỏi; các nguồn còn lại theo thứ tự đăng ký.
            assert_eq!(kinds, ["shop.a", "shop.b", "shop.c", "shop.d"], "{body}");
            assert_eq!(gauge.asked.load(Ordering::SeqCst), 4);
            assert_eq!(gauge.peak.load(Ordering::SeqCst), 2, "at most two sources at once");
            assert!(body["data"]["incomplete"].as_array().unwrap().is_empty(), "{body}");
        })
        .await
        .unwrap();
    }

    // Kiểm quyền ở đơn vị dưới nhánh được cấp đọc cây tổ chức trong database: tìm qua năm nguồn (bốn chung
    // `shop.read`) tốn đúng số câu đọc cây như qua một nguồn — chi phí kiểm quyền không tăng theo số nguồn (kiểm mỗi
    // permission một lần trong `find`, và người gọi nhớ đơn vị đã tra).
    #[tokio::test]
    async fn kiem_quyen_khong_tang_theo_so_nguon() {
        use autoxide_kernel::access::Scope;
        use autoxide_kernel::tenancy::{OrgId, OrgTree};
        use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
        TestDatabase::run(async |test| {
            let branch = OrgId::from_uuid(uuid::Uuid::now_v7());
            let shop = OrgId::from_uuid(uuid::Uuid::now_v7());
            let gauge = Arc::new(Gauge::default());
            let app = TestApp::builder(test)
                // Hai người cùng quyền: mỗi lần đo một người (người gọi giữ sẵn kết quả tra cây đã biết).
                .member("north", 1, branch, &[("shop.read", Scope::Subtree)])
                .member("east", 2, branch, &[("shop.read", Scope::Subtree)])
                .module(Shop(gauge.clone()))
                .build()
                .await
                .unwrap();
            let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
            let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
            OrgTree::insert(&write, DEFAULT_TENANT, branch, root, 8).await.unwrap();
            OrgTree::insert(&write, DEFAULT_TENANT, shop, branch, 8).await.unwrap();
            write.commit().await.unwrap();
            // Tìm ở cửa hàng dưới nhánh được cấp: mỗi lần kiểm `shop.read` tra cây xem cửa hàng có trong nhánh không.
            let org_reads = async |query: &str, who: &str| {
                let path = format!("/api/v1/kernel/find?q={query}&org_id={}", shop.as_uuid());
                let (answer, statements) = app.statements(app.get(&path).token(who).send()).await;
                assert_eq!(answer.unwrap().status_code().as_u16(), 200);
                statements.iter().filter(|sql| sql.contains("kernel_org")).count()
            };
            // Một nguồn (`is:a`): một permission được kiểm.
            let one = org_reads("lamp%20is:a", "north").await;
            assert!(one > 0, "kiểm quyền ở nhánh phải đọc cây tổ chức");
            // Năm nguồn (bốn chung `shop.read`, một cần `shop.secret.read` người gọi không có — không cần tra cây):
            // vẫn chừng ấy câu.
            let all = org_reads("lamp", "east").await;
            assert_eq!(all, one, "{all} câu đọc cây cho 5 nguồn, {one} cho 1 nguồn");
            assert_eq!(gauge.asked.load(Ordering::SeqCst), 1 + 4);
        })
        .await
        .unwrap();
    }
}
