//! Tên miền chỉ phân giải ra địa chỉ mạng riêng: bộ lọc chặn lúc kết nối, lần gửi hỏng hẳn ngay (không thử lại), ghi lý
//! do rõ và báo `health` như mọi lần hỏng hẳn. Chạy trên SQLite và Postgres.

use super::*;

/// Bộ phân giải giả: mọi tên miền như trỏ vào mạng riêng — trả đúng lỗi mà bộ lọc thật (`PublicOnly`) trả, không cần
/// DNS thật trong test.
struct OnlyPrivate;

impl reqwest::dns::Resolve for OnlyPrivate {
    fn resolve(&self, _name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async {
            Err(Box::new(crate::network::PrivateAddress)
                as Box<dyn std::error::Error + Send + Sync>)
        })
    }
}

#[tokio::test]
async fn ten_mien_tro_vao_mang_rieng_hong_ngay_khong_thu_lai() {
    TestDatabase::run(async |test| {
        let mut setup = setup(test, false).await;
        setup.sender.client =
            reqwest::Client::builder().no_proxy().dns_resolver(OnlyPrivate).build().unwrap();
        let input = NewEndpoint {
            org_id: None,
            headers: Default::default(),
            url: "https://hooks.example.com/in".to_owned(),
            description: String::new(),
            events: vec!["*".to_owned()],
        };
        let endpoint = setup.service.create(&setup.tenant, &admin(), input).await.unwrap().endpoint;
        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        let rows = deliveries(&setup.database).await;

        // Lần thử đầu: `Ok` — job không bị xếp thử lại.
        setup.sender.run(&job(&setup.database, rows[0].id, 1)).await.unwrap();
        let row = find_delivery(&setup.database, rows[0].id).await.unwrap().unwrap();
        assert_eq!(row.status, "failed");
        assert_eq!(row.attempts, 1);
        let reason = row.last_error.unwrap();
        assert!(reason.contains("resolves only to private"), "{reason}");
        assert!(reason.contains("Not retried"), "{reason}");

        // Hỏng hẳn được báo `health` (đếm cho luật tạm dừng), không tính vào chuỗi lỗi của bên nhận.
        let stored = all_tenants(&setup.database)
            .read()
            .find::<EndpointRow>()
            .filter(EndpointRow::ID.eq(endpoint.id))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert!(stored.failing_since.is_some());
        assert_eq!(stored.failures, 0);

        // Job chạy lại (vd giao lại) không gửi thêm: lần gửi đã xong.
        setup.sender.run(&job(&setup.database, rows[0].id, 2)).await.unwrap();
        let again = find_delivery(&setup.database, rows[0].id).await.unwrap().unwrap();
        assert_eq!(again.attempts, 1);
    })
    .await
    .unwrap();
}
