//! Vòng đời của lượt tách / gộp: chạy lại sau khi "chết" ở mỗi bước, khách nguồn giữa `switch` và `clean`, dọn file của
//! khách đã gộp, REST chỉ cho nhân sự nền tảng (khách chỉ gửi yêu cầu), hook bước chuyển lỗi, lượt thất bại chạy lại,
//! gắn lại bản ghi lạc cây.

use super::*;

#[tokio::test]
async fn split_resume_after_failure_in_each_state() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        // Mỗi bước một bên chạy khác ("chết" sau mỗi bước, lease đã trả): bên mới chạy tiếp.
        let mut states = Vec::new();
        for attempt in 0..10 {
            let step = service.step(started.id, &format!("runner-{attempt}")).await.unwrap();
            states.push(step.state.clone());
            if step.state == "done" {
                break;
            }
            // Trong lúc khoá: chỉ khách `a` trả 503, khách `b` vẫn chạy.
            if step.state == "frozen" {
                let a = app.get("/api/v1/kernel/tenant").token("token-a").send().await.unwrap();
                assert_eq!(a.status_code(), 503);
                assert_eq!(a.json()["code"], json!("tenant_maintenance"));
                let b = app.get("/api/v1/kernel/tenant").token("token-b").send().await.unwrap();
                assert_eq!(b.status_code(), 200, "{}", b.text());
            }
            // Bước chép chạy lại hai lần: lần sau xoá bản của lần trước rồi chép lại.
            if step.state == "copied" && attempt < 4 {
                let row = service.get(started.id).await.unwrap();
                assert_eq!(row.tables.iter().find(|t| t.table == "shop_items").unwrap().rows, 2);
            }
        }
        assert_eq!(
            states,
            ["frozen", "copied", "verified", "switched", "cleaned", "done"],
            "{states:?}"
        );
        let north = tenant(&app, "a-north").await;
        assert_eq!(count(north.database(), "shop_items", north.id()).await, 2);
        // Lượt đã xong: chạy lại không làm gì.
        assert_eq!(service.run(started.id, "again").await.unwrap().state, "done");
    })
    .await
    .unwrap();
}

/// Tách: giữa bước `switched` và `cleaned` khách nguồn vẫn `moving` (phần đã đi chưa xoá ở nguồn): request của nó trả
/// 503, không đổi trạng thái tay được (`tenant_moving`), không xoá hẳn được (`tenant_erase_moving`); xong bước dọn thì
/// phục vụ lại.
#[tokio::test]
async fn khach_nguon_tach_con_moving_giua_switch_va_clean() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        let mut state = String::new();
        while state != "switched" {
            state = service.step(started.id, "runner").await.unwrap().state;
            assert_ne!(state, "done");
        }
        let a = tenant(&app, "a").await;
        assert_eq!(a.status().as_str(), "moving");
        let answer = app.get("/api/v1/kernel/tenant").token("token-a").send().await.unwrap();
        assert_eq!(answer.status_code(), 503);
        assert_eq!(answer.json()["code"], json!("tenant_maintenance"));
        let path = format!("/api/v1/kernel/tenants/{}", a.id().as_uuid());
        for body in [json!({"status": "active"}), json!({"status": "suspended"})] {
            let answer =
                app.patch(&path).token("operator").json(body.clone()).send().await.unwrap();
            assert_eq!(answer.status_code(), 409, "{body}: {}", answer.text());
            assert_eq!(answer.json()["code"], json!("tenant_moving"), "{body}");
        }
        let erase = json!({"confirm": "a", "reason": "Closing"});
        let answer =
            app.post(&format!("{path}/erase")).token("operator").json(erase).send().await.unwrap();
        assert_eq!(answer.status_code(), 409, "{}", answer.text());
        assert_eq!(answer.json()["code"], json!("tenant_not_suspended"));

        assert_eq!(service.step(started.id, "runner").await.unwrap().state, "cleaned");
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
        let answer = app.get("/api/v1/kernel/tenant").token("token-a").send().await.unwrap();
        assert_eq!(answer.status_code(), 200, "{}", answer.text());
        assert_eq!(service.run(started.id, "runner").await.unwrap().state, "done");
    })
    .await
    .unwrap();
}

/// Gộp xong (bước `cleaned`), khách nguồn `merged` không còn file nào dưới `tenants/<id>/`: file của dòng đã đi sang
/// khách nhận (chép trước khi xoá), file còn lại (bản xuất, file của bảng không đi theo) bị dọn như khi xoá hẳn khách;
/// file của khách nhận không bị chạm.
#[tokio::test]
async fn gop_xong_don_file_con_lai_cua_khach_nguon() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::unstable::storage::Storage;
        let shared = std::sync::Arc::new(autoxide_testkit::MemoryStorage::new());
        let api: std::sync::Arc<dyn Storage> = shared.clone();
        let app =
            app_built(TestApp::builder(test).provide::<dyn Storage>(api), Shop::default()).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        assert_eq!(service.run(started.id, "test").await.unwrap().state, "done");
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let north = tenant(&app, "a-north").await;
        let item = Uuid::now_v7();
        let body = |text: &'static str| -> autoxide_kernel::stream::ByteStream {
            Box::pin(futures_util::stream::iter([Ok(bytes::Bytes::from_static(text.as_bytes()))]))
        };
        let prefix = format!("tenants/{}/", north.id());
        shared.put(&format!("{prefix}shop/{item}/photo.jpg"), body("photo")).await.unwrap();
        shared.put(&format!("{prefix}exports/old.zip"), body("export")).await.unwrap();
        assert_eq!(shared.keys_with_prefix(&prefix).await.unwrap().len(), 2);
        let receiving = format!("tenants/{}/", tenant(&app, "a").await.id());
        let own = format!("{receiving}shop/{}/keep.jpg", Uuid::now_v7());
        shared.put(&own, body("own")).await.unwrap();

        let root = OrgId::from_uuid(tenant(&app, "a").await.id().as_uuid());
        let started = service.start(Actor::system(), &merge(root), None, false).await.unwrap();
        assert_eq!(service.run(started.id, "test").await.unwrap().state, "done");
        assert_eq!(tenant(&app, "a-north").await.status().as_str(), "merged");
        assert_eq!(shared.keys_with_prefix(&prefix).await.unwrap(), Vec::<String>::new());
        let mut kept = shared.keys_with_prefix(&receiving).await.unwrap();
        kept.sort();
        let mut wanted = vec![own, format!("{receiving}shop/{item}/photo.jpg")];
        wanted.sort();
        assert_eq!(kept, wanted, "the moved file was copied, the receiving tenant's own file kept");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn relocation_api_chi_nhan_su_nen_tang_mac_dinh_dry_run_khach_chi_gui_yeu_cau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let body = json!({
            "kind": "split",
            "tenant": "a",
            "org_id": seeded.north.as_uuid(),
            "slug": "a-north",
            "name": "A North",
            "placement": "spare",
            "reason": "contract",
        });
        // Người của khách (không phải nhân sự nền tảng): bị từ chối.
        let refused =
            app.post("/api/v1/kernel/relocations").token("token-a").json(body.clone()).send().await.unwrap();
        assert_eq!(refused.status_code(), 403);
        // Khách chỉ gửi yêu cầu: không đổi gì, vào hộp việc của nhân sự nền tảng.
        let ask = json!({"kind": "split", "org_id": seeded.north.as_uuid(), "slug": "a-north", "name": "A North", "reason": "contract"});
        let asked = app
            .post("/api/v1/kernel/tenant/relocation-requests")
            .token("token-a")
            .header("autoxide-tenant", "a")
            .json(ask)
            .send()
            .await
            .unwrap();
        assert_eq!(asked.status_code(), 201, "{}", asked.text());
        let request = asked.json()["data"].clone();
        assert_eq!(request["state"], json!("requested"));
        let request_id = request["id"].as_str().unwrap().to_owned();
        let other = app
            .get(&format!("/api/v1/kernel/tenant/relocation-requests/{request_id}"))
            .token("token-b")
            .header("autoxide-tenant", "b")
            .send()
            .await
            .unwrap();
        assert_eq!(other.status_code(), 404);
        // Trần của nguồn do testkit đặt rộng (`AUTOXIDE_SOURCE_TIMEOUT_MS`): đọc một lần là đủ.
        let work = app.get("/api/v1/kernel/work").token("platform").send().await.unwrap();
        assert_eq!(work.status_code(), 200, "{}", work.text());
        assert!(work.text().contains(&request_id), "{}", work.text());
        let counts = app.get("/api/v1/kernel/work/counts").token("platform").send().await.unwrap();
        let counts = counts.json()["data"]["counts"].clone();
        assert_eq!(counts["kernel.relocation_requests"], json!(1), "{counts}");

        // Nhân sự nền tảng: dry-run mặc định, không đổi gì.
        let planned =
            app.post("/api/v1/kernel/relocations").token("platform").json(body.clone()).send().await.unwrap();
        assert_eq!(planned.status_code(), 200, "{}", planned.text());
        assert_eq!(planned.json()["data"]["ready"], json!(true));
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
        // Chạy thật theo yêu cầu: job nền làm.
        let mut run = body.clone();
        run["dry_run"] = json!(false);
        run["request_id"] = json!(request_id);
        let started = app.post("/api/v1/kernel/relocations").token("platform").json(run).send().await.unwrap();
        assert_eq!(started.status_code(), 201, "{}", started.text());
        let location = started.header("location").to_owned();
        assert!(location.ends_with(&request_id), "{location}");
        // Tới khi hết việc: job theo lịch của kernel (chế độ `multi`) có thể chiếm hết lượt đầu.
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let path = format!("/api/v1/kernel/relocations/{request_id}");
        let status = app.get(&path).token("platform").send().await.unwrap();
        assert_eq!(status.json()["data"]["state"], json!("done"), "{}", status.text());
        let mine = app
            .get(&format!("/api/v1/kernel/tenant/relocation-requests/{request_id}"))
            .token("token-a")
            .header("autoxide-tenant", "a")
            .send()
            .await
            .unwrap();
        assert_eq!(mine.json()["data"]["state"], json!("done"));
        let north = tenant(&app, "a-north").await;
        assert_eq!(count(north.database(), "shop_items", north.id()).await, 2);
    })
    .await
    .unwrap();
}

/// Hook của bước chuyển lỗi thì khách mới KHÔNG mở (vẫn `provisioning`), khách nguồn vẫn khoá, lượt
/// đứng ở `verified`; hết lỗi thì chạy tiếp và hook thấy đúng loại, nguồn, đích.
#[tokio::test]
async fn hook_buoc_chuyen_loi_thi_khach_moi_khong_mo() {
    TestDatabase::run(async |test| {
        let gate = std::sync::Arc::new(Gate::default());
        gate.fail.store(true, std::sync::atomic::Ordering::SeqCst);
        let shop = Shop { hook: Some(gate.clone()) };
        let app = app_with(test, shop).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        let mut state = String::new();
        for attempt in 0..3 {
            state = service.step(started.id, &format!("runner-{attempt}")).await.unwrap().state;
        }
        assert_eq!(state, "verified");
        let error = service.step(started.id, "runner-switch").await;
        assert!(error.is_err(), "hook lỗi thì bước chuyển lỗi");
        let status = |slug: &'static str| {
            let control = app.database().clone();
            async move {
                let select = Query::select()
                    .column(Alias::new("status"))
                    .from(Alias::new("kernel_tenants"))
                    .and_where(Expr::col(Alias::new("slug")).eq(slug))
                    .to_owned();
                let row = control.write().query_one(&select).await.unwrap().unwrap();
                row.try_get::<String>("", "status").unwrap()
            }
        };
        assert_eq!(status("a-north").await, "provisioning", "khách mới chưa mở");
        assert_eq!(service.get(started.id).await.unwrap().state, "verified");
        assert!(gate.seen.lock().unwrap().is_empty());
        let switched = async || -> Vec<(uuid::Uuid,)> {
            autoxide_testkit::all_tenants(app.database())
                .read()
                .sql("SELECT tenant_id FROM shop_settings WHERE key = 'switched'")
                .all()
                .await
                .unwrap()
        };
        assert!(switched().await.is_empty(), "dòng hook ghi bị gỡ cùng bước chuyển lỗi");

        gate.fail.store(false, std::sync::atomic::Ordering::SeqCst);
        let step = service.step(started.id, "runner-again").await.unwrap();
        assert_eq!(step.state, "switched");
        assert_eq!(status("a-north").await, "active");
        let a = tenant(&app, "a").await;
        let north = tenant(&app, "a-north").await;
        assert_eq!(*gate.seen.lock().unwrap(), [(RelocationKind::Split, a.id(), north.id())]);
        assert_eq!(switched().await, [(north.id().as_uuid(),)]);
    })
    .await
    .unwrap();
}

/// Lượt tách dừng vì hàng đợi của khách không rỗng kịp (`tenancy.relocation_drain_timeout`): lượt chạy ghi
/// `failed` kèm lỗi (một câu UPDATE, không gán cột `error` hai lần — Postgres từ chối) và khách phục vụ lại.
#[tokio::test]
async fn tach_that_bai_ghi_loi_va_khach_chay_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        // Một job tới hạn của khách `a` không ai chạy: bước rút hàng đợi hết giờ.
        #[derive(serde::Serialize)]
        struct Waiting;
        impl autoxide_kernel::job::Job for Waiting {
            const KIND: &'static str = "kernel.waiting_test";
        }
        let a = tenant(&app, "a").await;
        let write = autoxide_testkit::all_tenants(a.database()).begin_write().await.unwrap();
        {
            let options = autoxide_kernel::job::EnqueueOptions::default();
            autoxide_kernel::job::JobQueue::new("kernel")
                .enqueue(&write, &a, &Waiting, options)
                .await
                .unwrap();
        }
        write.commit().await.unwrap();
        let service = app.api::<TenantRelocations>().unwrap();
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        let ended = service.run(started.id, "test").await.unwrap();
        assert_eq!(ended.state, "failed", "{ended:?}");
        let error = ended.error.clone().unwrap_or_default();
        assert!(error.contains("relocation_drain_timeout"), "{ended:?}");
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
        // Khách không thấy số việc chờ (gồm job ẩn khỏi nhân sự của khách) hay bảng hàng đợi nào; câu chung bảo chạy
        // lại sau. Nhân sự nền tảng thấy đủ.
        let own = service.get_own(&a, started.id).await.unwrap();
        let own_error = own.error.clone().unwrap_or_default();
        assert!(!own_error.contains("relocation_drain_timeout"), "{own:?}");
        assert!(own_error.contains("try again later"), "{own:?}");
        let queues = |relocation: &autoxide_kernel::unstable::tenancy::TenantRelocation| {
            relocation
                .plan
                .as_ref()
                .unwrap()
                .tables
                .iter()
                .any(|table| table.policy == "must_be_empty")
        };
        assert!(queues(&ended) && !queues(&own), "{own:?}");
    })
    .await
    .unwrap();
}

/// Gắn lại bản ghi lạc cây (`attach_stray_units`): đổi đúng dòng ngoài cây, ghi MỘT event vận hành cùng transaction với
/// thay đổi, và từ chối (409 `tenant_moving`) khi khách đang dời — không đổi dòng nào, không ghi event.
#[tokio::test]
async fn gan_lai_ban_ghi_lac_cay_ghi_event_va_tu_choi_khi_khach_dang_doi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let a = tenant(&app, "a").await;
        let made_up = Uuid::now_v7();
        let set_org = Query::update()
            .table(Alias::new("shop_items"))
            .value(Alias::new("org_id"), made_up)
            .and_where(Expr::col(Alias::new("name")).eq("cup"))
            .to_owned();
        a.database().write().execute(&set_org).await.unwrap();
        let service = app.api::<TenantRelocations>().unwrap();
        let stray = service.stray_units(a.id()).await.unwrap();
        assert_eq!(stray.len(), 1, "{stray:?}");
        let tables = ["shop_items".to_owned()];
        let events = || async {
            let select = Query::select()
                .column(Alias::new("payload"))
                .from(Alias::new("kernel_events"))
                .and_where(Expr::col(Alias::new("tenant_id")).eq(a.id().as_uuid()))
                .and_where(Expr::col(Alias::new("name")).eq("kernel.stray_units_attached"))
                .to_owned();
            let rows = a.database().write().query_all(&select).await.unwrap();
            rows.iter().map(|row| row.try_get::<String>("", "payload").unwrap()).collect::<Vec<_>>()
        };

        // Khách đang dời: từ chối, dòng lạc còn nguyên, không event.
        let moving = Query::update()
            .table(Alias::new("kernel_tenants"))
            .value(Alias::new("status"), "moving")
            .and_where(Expr::col(Alias::new("id")).eq(a.id().as_uuid()))
            .to_owned();
        app.database().write().execute(&moving).await.unwrap();
        app.registry().invalidate(a.id());
        let error = service.attach_stray_units(a.id(), seeded.south, &tables).await.unwrap_err();
        assert_eq!(error.code(), "tenant_moving");
        assert_eq!(service.stray_units(a.id()).await.unwrap().len(), 1);
        assert!(events().await.is_empty());

        // Khách hoạt động lại: gắn được, một event nói rõ bảng, đơn vị đích và số dòng.
        let active = Query::update()
            .table(Alias::new("kernel_tenants"))
            .value(Alias::new("status"), "active")
            .and_where(Expr::col(Alias::new("id")).eq(a.id().as_uuid()))
            .to_owned();
        app.database().write().execute(&active).await.unwrap();
        app.registry().invalidate(a.id());
        let attached = service.attach_stray_units(a.id(), seeded.south, &tables).await.unwrap();
        assert_eq!(attached.len(), 1);
        assert!(service.stray_units(a.id()).await.unwrap().is_empty());
        let recorded = events().await;
        assert_eq!(recorded.len(), 1, "{recorded:?}");
        let payload: Value = serde_json::from_str(&recorded[0]).unwrap();
        assert_eq!(payload["table"], "shop_items", "{payload}");
        assert_eq!(payload["org_id"], json!(seeded.south.as_uuid()), "{payload}");
        assert_eq!(payload["rows"], 1, "{payload}");
    })
    .await
    .unwrap();
}
