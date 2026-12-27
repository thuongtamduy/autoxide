// Tests của hợp đồng provider: đọc thân phản hồi, giới hạn, môi trường của tài khoản.

use super::*;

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
    fn moi_truong_cua_tai_khoan() {
        assert_eq!(Environment::parse(None), Some(Environment::Production));
        assert_eq!(Environment::parse(Some(" sandbox ")), Some(Environment::Sandbox));
        assert_eq!(Environment::parse(Some("test")), None);
        assert!(Environment::check("production").is_ok() && Environment::check("prod").is_err());
        assert_eq!(Environment::Sandbox.pick("https://a", "https://b"), "https://b");
        assert_eq!(Environment::default().as_str(), "production");
    }
}
