// Tests của hợp đồng provider: trả lời webhook, đọc thân phản hồi, so sánh chữ ký.

use super::*;

mod webhook_reply {
    use super::*;
    use axum::response::IntoResponse as _;

    #[test]
    fn tra_loi_theo_doi_tac_hay_phong_bi_chuan() {
        let ack = WebhookReply::new(Some(WebhookAck::no_content()), 1).into_response();
        assert_eq!(ack.status().as_u16(), 204);
        let data = WebhookReply::<i32>::new(None, 7).into_response();
        assert_eq!(data.status().as_u16(), 200);
        let partner = WebhookReply::new(Some(WebhookAck::json(200, r#"{"success":true}"#)), 1)
            .into_response();
        assert_eq!(
            partner.headers().get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/json")
        );
    }
}

mod response_body {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // Máy chủ giả trả `head` rồi `body_len` byte `x` (chia mảnh 64 KiB), cho mỗi kết nối.
    async fn answering(head: String, body_len: usize) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let head = head.clone();
                tokio::spawn(async move {
                    let mut request = [0u8; 4096];
                    let _ = stream.read(&mut request).await;
                    let _ = stream.write_all(head.as_bytes()).await;
                    let chunk = vec![b'x'; 64 * 1024];
                    let mut left = body_len;
                    while left > 0 {
                        let size = left.min(chunk.len());
                        if stream.write_all(&chunk[..size]).await.is_err() {
                            return;
                        }
                        left -= size;
                    }
                });
            }
        });
        format!("http://{address}/")
    }

    async fn read(url: &str, max: usize) -> Result<bytes::Bytes, BodyError> {
        let client = http_client(Duration::from_secs(10), Target::Fixed).unwrap();
        read_body(client.get(url).send().await.unwrap(), max).await
    }

    // Rà soát bảo mật 2026-11: câu trả lời của nhà cung cấp lớn hơn giới hạn không được đọc hết vào
    // bộ nhớ — cả khi khai `Content-Length`, lẫn khi không khai (đọc tới đâu đếm tới đó).
    #[tokio::test]
    async fn cau_tra_loi_qua_lon_bi_bo() {
        let declared =
            answering("HTTP/1.1 200 OK\r\nContent-Length: 5000000\r\n\r\n".to_owned(), 5_000_000)
                .await;
        assert!(matches!(read(&declared, 1024 * 1024).await, Err(BodyError::TooLarge)));
        assert_eq!(read(&declared, 8 * 1024 * 1024).await.unwrap().len(), 5_000_000);

        let undeclared =
            answering("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_owned(), 5_000_000).await;
        assert!(matches!(read(&undeclared, 1024 * 1024).await, Err(BodyError::TooLarge)));
        assert_eq!(read(&undeclared, 5_000_000).await.unwrap().len(), 5_000_000);
    }

    #[test]
    fn gioi_han_mac_dinh_va_cau_hinh() {
        let source = crate::config::ConfigSource::default();
        let mut reader = crate::config::ConfigReader::new(&source);
        let bytes = read_setting(&mut reader);
        assert_eq!(reader.finish(bytes).unwrap().0, DEFAULT_MAX_RESPONSE_BYTES);
        let source = crate::config::ConfigSource::from_pairs([(
            "AUTOXIDE_PROVIDER_MAX_RESPONSE_BYTES",
            "1000",
        )]);
        let mut reader = crate::config::ConfigReader::new(&source);
        let bytes = read_setting(&mut reader);
        assert!(reader.finish(bytes).is_err(), "below 64 KiB is refused");
    }

    #[test]
    fn hmac_theo_vector_rfc_4231() {
        // RFC 4231, test case 2.
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(hex(&mac), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    }

    #[test]
    fn moi_truong_cua_tai_khoan() {
        assert_eq!(Environment::parse(None), Some(Environment::Production));
        assert_eq!(Environment::parse(Some(" sandbox ")), Some(Environment::Sandbox));
        assert_eq!(Environment::parse(Some("test")), None);
        assert!(Environment::check("production").is_ok() && Environment::check("prod").is_err());
        assert_eq!(Environment::Sandbox.pick("https://a", "https://b"), "https://b");
        assert_eq!(Environment::default().as_str(), "production");
    }

    #[test]
    fn so_sanh_thoi_gian_hang() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }

    #[test]
    fn ack_chi_tra_ma_thanh_cong() {
        use axum::response::IntoResponse;
        assert_eq!(WebhookAck::json(201, "{}").into_response().status(), 201);
        assert_eq!(WebhookAck::json(500, "{}").into_response().status(), 200);
        assert_eq!(WebhookAck::no_content().into_response().status(), 204);
    }
}

// Thử phá hàm so chữ ký.
mod properties {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn so_sanh_thoi_gian_hang_giong_so_sanh_thuong(
            a in proptest::collection::vec(any::<u8>(), 0..64),
            b in proptest::collection::vec(any::<u8>(), 0..64),
        ) {
            prop_assert_eq!(constant_time_eq(&a, &b), a == b);
            prop_assert!(constant_time_eq(&a, &a.clone()));
        }

        #[test]
        fn hex_dai_gap_doi_va_chi_co_chu_thuong(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let text = hex(&bytes);
            prop_assert_eq!(text.len(), bytes.len() * 2);
            prop_assert!(text.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')));
        }
    }
}
