//! Cách ly tải giữa các endpoint (`load`): giới hạn đồng thời mỗi endpoint, backoff theo endpoint, endpoint treo không
//! làm trễ endpoint khác — trên cả SQLite và Postgres.

use std::sync::atomic::{AtomicUsize, Ordering};

use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::job::Deferred;

use super::*;
use crate::load::{self, Limits};

/// Máy nhận đếm số kết nối đang mở cùng lúc (cao nhất từng thấy). `answer`: trả 200 sau ngần này; `None`: không bao
/// giờ trả lời (bên gửi hết giờ chờ rồi đóng kết nối).
#[derive(Clone, Default)]
struct Counting {
    open: Arc<AtomicUsize>,
    peak: Arc<AtomicUsize>,
    /// Số request đã nhận.
    seen: Arc<AtomicUsize>,
}

impl Counting {
    async fn start(&self, answer: Option<std::time::Duration>) -> String {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/hook", listener.local_addr().unwrap());
        let counting = self.clone();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let counting = counting.clone();
                tokio::spawn(async move {
                    let now = counting.open.fetch_add(1, Ordering::SeqCst) + 1;
                    counting.peak.fetch_max(now, Ordering::SeqCst);
                    counting.seen.fetch_add(1, Ordering::SeqCst);
                    let mut buffer = [0u8; 8192];
                    match answer {
                        Some(delay) => {
                            // Đọc phần đầu request (đủ cho test: thân nhỏ), chờ rồi trả 200.
                            let _ = socket.read(&mut buffer).await;
                            tokio::time::sleep(delay).await;
                            let reply =
                                "HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
                            let _ = socket.write_all(reply.as_bytes()).await;
                            let _ = socket.shutdown().await;
                        }
                        // Không trả lời: đọc tới khi bên gửi đóng kết nối (hết giờ chờ).
                        None => while socket.read(&mut buffer).await.is_ok_and(|read| read > 0) {},
                    }
                    counting.open.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        url
    }
}

/// Endpoint tới `url`, nhận mọi event.
async fn endpoint_to(setup: &Setup, url: String) -> Uuid {
    let input = NewEndpoint {
        org_id: None,
        headers: Default::default(),
        url,
        description: String::new(),
        events: vec!["*".to_owned()],
    };
    setup.service.create(&setup.tenant, &admin(), input).await.unwrap().endpoint.id
}

/// `count` lần gửi mới tới endpoint `endpoint`, kèm job; trả id theo thứ tự tạo.
async fn queue_many(tenant: &TenantContext, endpoint: Uuid, count: usize) -> Vec<Uuid> {
    let transaction = tenant.db().begin_write().await.unwrap();
    let mut ids = Vec::new();
    for _ in 0..count {
        let row = crate::delivery::queue(
            &transaction,
            tenant,
            endpoint,
            Uuid::now_v7(),
            DEMO_EVENT,
            "{}",
            crate::delivery::Decided::default(),
        )
        .await
        .unwrap()
        .unwrap();
        ids.push(row.id);
    }
    transaction.commit().await.unwrap();
    ids
}

/// Nhiều lần lấy chỗ cùng lúc tới một endpoint: đúng `limit` lần được; trả một chỗ thì lấy lại được; chỗ của tiến
/// trình đã chết (quá hạn) được lấy lại.
#[tokio::test]
async fn lay_cho_dong_thoi_dung_gioi_han() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let endpoint = endpoint_to(&setup, "https://example.com/hook".to_owned()).await;
        let other = endpoint_to(&setup, "https://example.com/other".to_owned()).await;
        let limits = Limits::new(3, std::time::Duration::from_secs(5));
        let tries: Vec<_> = (0..10)
            .map(|_| {
                let tenant = setup.tenant.clone();
                tokio::spawn(async move { load::acquire(&tenant, endpoint, limits).await.unwrap() })
            })
            .collect();
        let mut held = Vec::new();
        for attempt in tries {
            held.extend(attempt.await.unwrap());
        }
        assert_eq!(held.len(), 3, "exactly the limit");
        // Endpoint khác không bị ảnh hưởng.
        assert!(load::acquire(&setup.tenant, other, limits).await.unwrap().is_some());
        assert!(load::acquire(&setup.tenant, endpoint, limits).await.unwrap().is_none());
        held.pop().unwrap().release(&setup.tenant).await;
        let again = load::acquire(&setup.tenant, endpoint, limits).await.unwrap();
        assert!(again.is_some(), "a freed slot is taken again");
        assert!(load::acquire(&setup.tenant, endpoint, limits).await.unwrap().is_none());

        // Người giữ chết giữa chừng (chỗ quá hạn): chỗ được lấy lại; người giữ cũ trả muộn không xoá chỗ của người mới.
        let past = Timestamp::now() - Duration::from_secs(1);
        let transaction = setup.tenant.db().begin_write().await.unwrap();
        transaction
            .update::<crate::entity::SlotRow>()
            .set(crate::entity::SlotRow::HELD_UNTIL, past)
            .filter(crate::entity::SlotRow::ENDPOINT_ID.eq(endpoint))
            .filter(crate::entity::SlotRow::SLOT.eq(held[0].number()))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let reclaimed = load::acquire(&setup.tenant, endpoint, limits).await.unwrap();
        assert!(reclaimed.is_some(), "an expired slot is reclaimed");
        for slot in held {
            slot.release(&setup.tenant).await;
        }
        let slots =
            count_rows(&setup.database, "SELECT COUNT(*) AS n FROM webhooks_send_slot").await;
        // Còn: chỗ của endpoint khác, `again`, `reclaimed` (chỗ của `held[0]` bị lấy lại: người giữ cũ không xoá được).
        assert_eq!(slots, 3);
    })
    .await
    .unwrap();
}

/// Nhiều job gửi tới một endpoint chậm chạy cùng lúc: không bao giờ quá giới hạn kết nối cùng lúc; job không có chỗ
/// được hoãn (`Deferred`, không tính lần thử, không gửi); chạy lại thì mọi lần gửi tới nơi.
#[tokio::test]
async fn gui_song_song_khong_qua_gioi_han_moi_endpoint() {
    TestDatabase::run(async |test| {
        let setup = Arc::new(setup(test, true).await);
        let receiver = Counting::default();
        let url = receiver.start(Some(std::time::Duration::from_millis(300))).await;
        let endpoint = endpoint_to(&setup, url).await;
        let mut waiting = queue_many(&setup.tenant, endpoint, 8).await;
        let mut rounds = 0;
        while !waiting.is_empty() {
            rounds += 1;
            assert!(rounds < 20, "deliveries never finished");
            let runs: Vec<_> = waiting
                .iter()
                .map(|id| {
                    let (setup, id) = (setup.clone(), *id);
                    tokio::spawn(async move {
                        (id, setup.sender.run(&job(&setup.database, id, 1)).await)
                    })
                })
                .collect();
            let mut deferred = Vec::new();
            for run in runs {
                let (id, outcome) = run.await.unwrap();
                match outcome {
                    Ok(()) => {}
                    Err(error) => {
                        assert!(Deferred::of(&error).is_some(), "only put off: {error:?}");
                        deferred.push(id);
                    }
                }
            }
            if rounds == 1 {
                assert!(!deferred.is_empty(), "8 at once to a limit of 2: some wait");
            }
            waiting = deferred;
        }
        assert!(
            receiver.peak.load(Ordering::SeqCst) <= 2,
            "peak {}",
            receiver.peak.load(Ordering::SeqCst)
        );
        assert_eq!(receiver.seen.load(Ordering::SeqCst), 8, "each delivery sent once");
        for row in deliveries(&setup.database).await {
            // Lần hoãn không tính lần thử.
            assert_eq!((row.status.as_str(), row.attempts), ("succeeded", 1));
        }
        let slots =
            count_rows(&setup.database, "SELECT COUNT(*) AS n FROM webhooks_send_slot").await;
        assert_eq!(slots, 0, "every slot freed");
    })
    .await
    .unwrap();
}

/// Endpoint lỗi liên tiếp tới ngưỡng thì chờ: lần gửi khác tới nó hoãn mà không gửi; hết cửa sổ thử mà vẫn chờ thì lần
/// gửi hỏng hẳn; một lần thành công (dò sau mốc) đưa endpoint về bình thường.
#[tokio::test]
async fn endpoint_loi_lien_tiep_thi_cho() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let receiver = Receiver::default();
        receiver.answers.lock().unwrap().extend([500; 3]);
        let url = receiver.start().await;
        let endpoint = endpoint_to(&setup, url).await;
        let ids = queue_many(&setup.tenant, endpoint, 5).await;
        for id in &ids[..3] {
            let error = setup.sender.run(&job(&setup.database, *id, 1)).await.unwrap_err();
            assert!(Deferred::of(&error).is_none(), "a real failure: {error:?}");
        }
        let row = endpoint_row(&setup.database, endpoint).await;
        assert_eq!(row.failures, crate::load::BACKOFF_AFTER);
        let until = row.retry_after.expect("the endpoint waits");
        assert!(until > Timestamp::now());

        // Lần gửi khác: hoãn tới sau mốc, không gửi, không tính lần thử.
        let error = setup.sender.run(&job(&setup.database, ids[3], 1)).await.unwrap_err();
        let deferred = Deferred::of(&error).expect("put off");
        assert!(deferred.at() >= until);
        assert_eq!(receiver.requests.lock().unwrap().len(), 3);
        let row = find_delivery(&setup.database, ids[3]).await.unwrap().unwrap();
        assert_eq!((row.status.as_str(), row.attempts), ("pending", 0));

        // Lần gửi đã chờ quá cửa sổ thử (bắt đầu từ hai ngày trước) mà endpoint vẫn chờ: hỏng hẳn, không gửi.
        age(&setup.tenant, ids[4], Duration::from_hours(48)).await;
        setup.sender.run(&job(&setup.database, ids[4], 2)).await.unwrap();
        let row = find_delivery(&setup.database, ids[4]).await.unwrap().unwrap();
        assert_eq!(row.status, "failed");
        assert!(row.last_error.unwrap().contains("retry window"));
        assert_eq!(receiver.requests.lock().unwrap().len(), 3);
        // Đưa job về từ dead-letter queue (`autoxide jobs retry`, lại lần thử 1): cửa sổ bắt đầu lại, lưu trên lần gửi
        // — lần chạy sau (hoãn rồi quay lại, không còn là lần mở lại) vẫn chờ endpoint, không hỏng ngay.
        for _ in 0..2 {
            let error = setup.sender.run(&job(&setup.database, ids[4], 1)).await.unwrap_err();
            assert!(Deferred::of(&error).is_some(), "waits again: {error:?}");
        }
        let row = find_delivery(&setup.database, ids[4]).await.unwrap().unwrap();
        assert_eq!(row.status, "pending");
        assert!(row.retry_from.unwrap() > Timestamp::now() - Duration::from_mins(1));

        // Hết mốc chờ: lần dò thành công đưa endpoint về bình thường.
        let transaction = setup.tenant.db().begin_write().await.unwrap();
        transaction
            .update::<EndpointRow>()
            .set(EndpointRow::RETRY_AFTER, Some(Timestamp::now() - Duration::from_secs(1)))
            .filter(EndpointRow::ID.eq(endpoint))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        setup.sender.run(&job(&setup.database, ids[3], 1)).await.unwrap();
        let row = endpoint_row(&setup.database, endpoint).await;
        assert_eq!((row.failures, row.retry_after), (0, None));
        setup.sender.run(&job(&setup.database, ids[0], 2)).await.unwrap();
        assert_eq!(receiver.requests.lock().unwrap().len(), 5);
    })
    .await
    .unwrap();
}

/// Cửa sổ thử của lần gửi `id` bắt đầu từ `ago` trước.
async fn age(tenant: &TenantContext, id: Uuid, ago: Duration) {
    let transaction = tenant.db().begin_write().await.unwrap();
    transaction
        .update::<DeliveryRow>()
        .set(DeliveryRow::RETRY_FROM, Some(Timestamp::now() - ago))
        .filter(DeliveryRow::ID.eq(id))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

/// Hết chỗ gửi: lần gửi mới hoãn ngắn; lần gửi đã quá cửa sổ thử thì hỏng hẳn thay vì hoãn mãi.
#[tokio::test]
async fn het_cho_thi_hoan_co_han() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let receiver = Receiver::default();
        let url = receiver.start().await;
        let endpoint = endpoint_to(&setup, url).await;
        let ids = queue_many(&setup.tenant, endpoint, 2).await;
        // Hai chỗ (giới hạn của bộ gửi trong test) bị giữ.
        let limits = Limits::new(2, std::time::Duration::from_secs(5));
        let first = load::acquire(&setup.tenant, endpoint, limits).await.unwrap().unwrap();
        let second = load::acquire(&setup.tenant, endpoint, limits).await.unwrap().unwrap();
        let error = setup.sender.run(&job(&setup.database, ids[0], 1)).await.unwrap_err();
        let deferred = Deferred::of(&error).expect("put off");
        assert!(deferred.at() <= Timestamp::now() + Duration::from_secs(2));
        age(&setup.tenant, ids[1], Duration::from_hours(48)).await;
        setup.sender.run(&job(&setup.database, ids[1], 1)).await.unwrap();
        let row = find_delivery(&setup.database, ids[1]).await.unwrap().unwrap();
        assert_eq!((row.status.as_str(), row.attempts), ("failed", 1));
        assert!(row.last_error.unwrap().contains("retry window"));
        assert!(receiver.requests.lock().unwrap().is_empty());
        // Chưa có lần gửi nào tới endpoint: lần không gửi không tính vào chuỗi lỗi.
        assert_eq!(endpoint_row(&setup.database, endpoint).await.failures, 0);
        first.release(&setup.tenant).await;
        second.release(&setup.tenant).await;
        setup.sender.run(&job(&setup.database, ids[0], 1)).await.unwrap();
        assert_eq!(receiver.requests.lock().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

async fn endpoint_row(database: &Database, id: Uuid) -> EndpointRow {
    all_tenants(database)
        .read()
        .find::<EndpointRow>()
        .filter(EndpointRow::ID.eq(id))
        .one()
        .await
        .unwrap()
        .unwrap()
}

/// Worker thật (4 job cùng lúc cho module): endpoint A treo (không bao giờ trả lời) có nhiều lần gửi xếp trước; endpoint
/// B lành có một lần gửi xếp sau. B vẫn tới nơi nhanh — không phải chờ A chiếm hết worker tới hết giờ — và A không bao
/// giờ có quá 2 kết nối cùng lúc.
#[tokio::test]
async fn endpoint_treo_khong_lam_tre_endpoint_khac() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("admin", 1, &["webhooks.manage"])
            .setting("AUTOXIDE_WEBHOOKS_ALLOW_HTTP", "true")
            .setting("AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS", "true")
            .setting("AUTOXIDE_WEBHOOKS_TIMEOUT_SECONDS", "3")
            .module(Demo)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (hung, healthy) = (Counting::default(), Counting::default());
        let hung_url = hung.start(None).await;
        let healthy_url = healthy.start(Some(std::time::Duration::ZERO)).await;
        let mut ids = Vec::new();
        for url in [hung_url, healthy_url] {
            let body = json!({"url": url, "events": [DEMO_EVENT]});
            let answer =
                app.post("/api/v1/webhooks").token("admin").json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
            ids.push(answer.json()["data"]["id"].as_str().unwrap().parse::<Uuid>().unwrap());
        }
        let tenant = app.default_tenant();
        // 12 lần gửi tới A xếp trước: không cách ly thì 4 worker bận với A suốt 3 × 3 giây rồi mới tới B.
        queue_many(&tenant, ids[0], 12).await;
        let late = queue_many(&tenant, ids[1], 1).await[0];

        let worker = app.modules().worker(4).unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let running = tokio::spawn(worker.run(
            async move {
                let _ = stopped.await;
            },
            std::future::ready(()),
        ));
        let started = std::time::Instant::now();
        let delivered = loop {
            let row = find_delivery(app.database(), late).await.unwrap().unwrap();
            if row.status == "succeeded" {
                break started.elapsed();
            }
            assert!(
                started.elapsed() < std::time::Duration::from_secs(8),
                "B still waits: {row:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        };
        assert!(delivered < std::time::Duration::from_secs(3), "B took {delivered:?}");
        assert!(
            hung.peak.load(Ordering::SeqCst) <= 2,
            "A peak {}",
            hung.peak.load(Ordering::SeqCst)
        );
        assert!(hung.seen.load(Ordering::SeqCst) >= 1);
        stop.send(()).unwrap();
        running.await.unwrap();
    })
    .await
    .unwrap();
}

/// Một event tới nhiều endpoint hơn một lô ghi: mỗi endpoint đúng một lần gửi và một job; event giao lại không tạo
/// thêm (lần gửi đã có bị bỏ qua trong cùng transaction, không làm hỏng các lần gửi khác của lô).
#[tokio::test]
async fn mot_event_nhieu_endpoint_ghi_theo_lo_khong_trung() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        for index in 0..150 {
            endpoint_to(&setup, format!("https://example.com/hook/{index}")).await;
        }
        let happened = event(&setup.database, DEMO_EVENT);
        setup.fanout.handle(&happened).await.unwrap();
        assert_eq!(deliveries(&setup.database).await.len(), 150);
        // Giao lại sau khi một phần đã có (xoá vài lần gửi): chỉ tạo lại phần thiếu.
        let some = deliveries(&setup.database).await.into_iter().take(3).map(|row| row.id);
        let transaction = all_tenants(&setup.database).begin_write().await.unwrap();
        transaction
            .delete::<DeliveryRow>()
            .filter(DeliveryRow::ID.is_in(some))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        setup.fanout.handle(&happened).await.unwrap();
        assert_eq!(deliveries(&setup.database).await.len(), 150);
        let jobs = count_rows(&setup.database, "SELECT COUNT(*) AS n FROM webhooks_jobs").await;
        assert_eq!(jobs, 153, "one job per delivery written");
    })
    .await
    .unwrap();
}

/// Trần số endpoint của máy chủ (`AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS`) áp cho khách không có hạn mức; xoá một thì tạo lại được.
#[tokio::test]
async fn tran_so_endpoint_cua_may_chu() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let service = WebhookService::new(
            autoxide_kernel::secret::SecretKey::new(setup.database.clone(), None),
            Outbox::standalone("webhooks", crate::events::all()),
            EventCatalog::new(vec![
                ("demo", vec![EventInfo::new(DEMO_EVENT, "Something happened.")]),
                ("webhooks", crate::events::all()),
            ])
            .unwrap(),
            true,
            true,
        )
        .with_max_endpoints(2);
        let new = |index: usize| NewEndpoint {
            org_id: None,
            headers: Default::default(),
            url: format!("https://example.com/hook/{index}"),
            description: String::new(),
            events: vec!["*".to_owned()],
        };
        let first = service.create(&setup.tenant, &admin(), new(0)).await.unwrap().endpoint;
        service.create(&setup.tenant, &admin(), new(1)).await.unwrap();
        let error = service.create(&setup.tenant, &admin(), new(2)).await.unwrap_err();
        assert_eq!(error.code(), "webhooks.endpoint_cap_reached");
        service.delete(&setup.tenant, &admin(), first.id, None).await.unwrap();
        service.create(&setup.tenant, &admin(), new(3)).await.unwrap();
    })
    .await
    .unwrap();
}

/// Nhiều lần tạo đồng thời không vượt trần của máy chủ: đếm-rồi-chèn chạy dưới khoá theo tên của khách (Postgres:
/// advisory lock; SQLite: transaction ghi vốn giữ cả database), nên lần tạo sau thấy endpoint lần trước vừa commit.
#[tokio::test]
async fn tao_dong_thoi_khong_vuot_tran_cua_may_chu() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let service = WebhookService::new(
            autoxide_kernel::secret::SecretKey::new(setup.database.clone(), None),
            Outbox::standalone("webhooks", crate::events::all()),
            EventCatalog::new(vec![
                ("demo", vec![EventInfo::new(DEMO_EVENT, "Something happened.")]),
                ("webhooks", crate::events::all()),
            ])
            .unwrap(),
            true,
            true,
        )
        .with_max_endpoints(3);
        let principal = admin();
        // Khách thứ hai tạo cùng lúc: khoá theo tên mang tiền tố khách, nên nó không chờ khách đầu và đủ trần riêng.
        let other = TenantContext::new(
            autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::now_v7()),
            "other",
            "Other",
            autoxide_kernel::unstable::tenancy::TenantStatus::Active,
            autoxide_kernel::unstable::tenancy::MAIN_PLACEMENT,
            setup.database.clone(),
        );
        // Người gọi luôn thuộc khách của lệnh (như phiên thật): người quản trị của khách thứ hai.
        let other_admin = admin().in_tenant(other.id());
        let create = |tenant: &'static str, index: usize| {
            let (tenant, principal) =
                if tenant == "main" { (&setup.tenant, &principal) } else { (&other, &other_admin) };
            service.create(
                tenant,
                principal,
                NewEndpoint {
                    org_id: None,
                    headers: Default::default(),
                    url: format!("https://example.com/hook/{index}"),
                    description: String::new(),
                    events: vec!["*".to_owned()],
                },
            )
        };
        // Một vòng đủ lộ lỗi trên Postgres (không khoá: cả 8 lần tạo đều qua); lặp vài vòng cho ổn định.
        for round in 0..3 {
            let base = round * 8;
            let (a, b, c, d, e, f, g, h, (x, y, z)) = tokio::join!(
                create("main", base),
                create("main", base + 1),
                create("main", base + 2),
                create("main", base + 3),
                create("main", base + 4),
                create("main", base + 5),
                create("main", base + 6),
                create("main", base + 7),
                async {
                    tokio::join!(
                        create("other", base),
                        create("other", base + 1),
                        create("other", base + 2)
                    )
                },
            );
            for answer in [x, y, z] {
                answer.unwrap();
            }
            let answers = [a, b, c, d, e, f, g, h];
            let created = answers.iter().filter(|answer| answer.is_ok()).count();
            for answer in &answers {
                if let Err(error) = answer {
                    assert_eq!(error.code(), "webhooks.endpoint_cap_reached", "{error}");
                }
            }
            let kept = setup.tenant.db().read_latest().find::<EndpointRow>().count().await.unwrap();
            assert_eq!(kept, 3, "round {round}: {created} created");
            // Xoá hết (cả khách thứ hai) để vòng sau lại đua từ số 0.
            for (tenant, principal) in [(&setup.tenant, &principal), (&other, &other_admin)] {
                let ids: Vec<Uuid> = tenant
                    .db()
                    .read_latest()
                    .find::<EndpointRow>()
                    .all()
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|row| row.id)
                    .collect();
                assert_eq!(ids.len(), 3, "round {round}");
                for id in ids {
                    service.delete(tenant, principal, id, None).await.unwrap();
                }
            }
        }
    })
    .await
    .unwrap();
}
