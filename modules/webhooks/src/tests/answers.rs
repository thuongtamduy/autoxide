//! Câu trả lời đặc biệt của bên nhận: 429 / 503 kèm `Retry-After` (chờ đúng ngần đó trước lần gửi kế), 410 Gone
//! (endpoint tạm dừng, không thử lại) — trên cả SQLite và Postgres.

use autoxide_kernel::unstable::job::Deferred;

use super::*;

/// Endpoint của cả khách tới `url`, nhận mọi event; phát một event và trả id lần gửi.
async fn one_delivery(setup: &Setup, url: String) -> (Uuid, Uuid) {
    let input = NewEndpoint {
        org_id: None,
        url,
        description: String::new(),
        events: vec!["*".to_owned()],
        headers: Default::default(),
    };
    let endpoint = setup.service.create(&setup.tenant, &admin(), input).await.unwrap().endpoint.id;
    setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
    let delivery = deliveries(&setup.database).await[0].id;
    (endpoint, delivery)
}

async fn endpoint_row(database: &Database, id: Uuid) -> EndpointRow {
    let read = all_tenants(database).read();
    read.find::<EndpointRow>().filter(EndpointRow::ID.eq(id)).one().await.unwrap().unwrap()
}

#[tokio::test]
async fn retry_after_cua_429_giu_lan_gui_ke() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let receiver = Receiver::default();
        receiver.answers.lock().unwrap().push(429);
        *receiver.head.lock().unwrap() = "retry-after: 120\r\n".to_owned();
        let url = receiver.start().await;
        let (endpoint, delivery) = one_delivery(&setup, url).await;

        let before = Timestamp::now();
        let first = setup.sender.run(&job(&setup.database, delivery, 1)).await;
        assert!(first.is_err(), "429 is retried");
        // Lỗi đầu tiên (dưới ngưỡng backoff) vẫn giữ endpoint tới mốc bên nhận xin.
        let until = endpoint_row(&setup.database, endpoint).await.retry_after.unwrap();
        assert!(until >= before + Duration::from_secs(120), "{until:?}");
        // Một lần thử song song lỗi với lần chờ ngắn hơn: không rút ngắn lần chờ bên nhận xin.
        let transaction = setup.tenant.db().begin_write().await.unwrap();
        let short = Some(Duration::from_secs(5));
        crate::load::failed(&transaction, endpoint, Timestamp::now(), short).await.unwrap();
        transaction.commit().await.unwrap();
        assert_eq!(endpoint_row(&setup.database, endpoint).await.retry_after, Some(until));

        // Job queue thử lại sau vài giây: lần thử không gửi, hoãn tới mốc (không tính lần thử).
        let second = setup.sender.run(&job(&setup.database, delivery, 2)).await.unwrap_err();
        let deferred = Deferred::of(&second).expect("deferred until the receiver is ready");
        assert!(deferred.at() >= until, "{:?} < {until:?}", deferred.at());
        assert_eq!(receiver.requests.lock().unwrap().len(), 1);
        let row = find_delivery(&setup.database, delivery).await.unwrap().unwrap();
        assert_eq!((row.status.as_str(), row.attempts), ("pending", 1));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn loi_khong_xin_cho_thi_backoff_nhu_cu() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let receiver = Receiver::default();
        // 500 kèm `Retry-After`: không theo (chỉ 429 / 503).
        receiver.answers.lock().unwrap().push(500);
        *receiver.head.lock().unwrap() = "retry-after: 120\r\n".to_owned();
        let url = receiver.start().await;
        let (endpoint, delivery) = one_delivery(&setup, url).await;
        assert!(setup.sender.run(&job(&setup.database, delivery, 1)).await.is_err());
        assert_eq!(endpoint_row(&setup.database, endpoint).await.retry_after, None);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gone_410_tam_dung_endpoint_khong_thu_lai() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let receiver = Receiver::default();
        receiver.answers.lock().unwrap().push(410);
        let url = receiver.start().await;
        let (endpoint, delivery) = one_delivery(&setup, url).await;

        // Job xong (không lỗi): không thử lại.
        setup.sender.run(&job(&setup.database, delivery, 1)).await.unwrap();
        let row = find_delivery(&setup.database, delivery).await.unwrap().unwrap();
        assert_eq!((row.status.as_str(), row.response_status), ("failed", Some(410)));
        assert!(row.last_error.unwrap().starts_with("endpoint_gone:"));
        let endpoint = endpoint_row(&setup.database, endpoint).await;
        assert!(endpoint.disabled_at.is_some());
        assert_eq!(endpoint.paused_reason.as_deref(), Some(crate::health::ENDPOINT_GONE));
        let paused = count_rows(
            &setup.database,
            "SELECT COUNT(*) FROM webhooks_events WHERE name = 'webhooks.endpoint_paused'",
        )
        .await;
        assert_eq!(paused, 1);
    })
    .await
    .unwrap();
}

/// `<module>.*`: mọi event của module đó (kể cả event thêm về sau), không event của module khác; tên module không có
/// event nào thì báo lỗi như tên event sai.
#[tokio::test]
async fn mau_module_sao_chi_nhan_event_cua_module() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let with = |events: &[&str]| NewEndpoint {
            org_id: None,
            url: "https://example.com/hook".to_owned(),
            description: String::new(),
            events: events.iter().map(|event| (*event).to_owned()).collect(),
            headers: Default::default(),
        };
        for wrong in ["nope.*", "dem*", "demo.thing*"] {
            let error =
                setup.service.create(&setup.tenant, &admin(), with(&[wrong])).await.unwrap_err();
            let fields: Vec<(&str, &str)> =
                error.fields().iter().map(|e| (e.field.as_str(), e.code.as_str())).collect();
            assert_eq!(fields, [("events[0]", "unknown")], "{wrong}");
        }
        let created = setup.service.create(&setup.tenant, &admin(), with(&["demo.*"])).await;
        let endpoint = created.unwrap().endpoint;
        assert_eq!(endpoint.events, ["demo.*"]);

        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        setup.fanout.handle(&event(&setup.database, PRIVATE_EVENT)).await.unwrap();
        setup.fanout.handle(&event(&setup.database, "webhooks.endpoint_created")).await.unwrap();
        let mut names: Vec<String> =
            deliveries(&setup.database).await.into_iter().map(|row| row.event_name).collect();
        names.sort();
        assert_eq!(names, [PRIVATE_EVENT, DEMO_EVENT]);
    })
    .await
    .unwrap();
}
