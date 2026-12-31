//! Gửi nội dung file qua mạng chậm tới máy chủ thật (kết nối TCP), khi file lưu trên ổ đĩa. Cả hai database.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

/// Hạn của request, giây. Rộng để máy CI bận vẫn kịp mở lượt tải lên và trả lời sau khi nhận đủ thân.
const LIMIT: usize = 10;
/// Số mảnh 1 KiB của phần chạy đều, mỗi giây một mảnh.
const PIECES: usize = 13;
// Chỉ lúc nghỉ giữa các mảnh đã dài hơn hạn, máy nhanh hay chậm: không có hạn riêng cho thân chậm thì chắc chắn bị cắt.
const _: () = assert!(PIECES > LIMIT);

/// Mạng chậm: một phần tới đều nhưng lâu hơn hạn của request vẫn được nhận, qua kết nối TCP thật của máy chủ (mọi
/// hạn trên đường đi). Nhỏ giọt thì bị cắt, không để lại phần nào hay file tạm nào.
#[tokio::test]
async fn phan_toi_cham_qua_ket_noi_that() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
            .setting("AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS", &LIMIT.to_string())
            .user("ada", 0xada, &["files.upload"])
            .module(autoxide_files::module())
            .build()
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(autoxide_host::http::serve(
            listener,
            app.router(),
            async { drop(stopped.await) },
            std::time::Duration::from_secs(5),
        ));
        let size = PIECES * 1024;
        let start = json!({"name": "slow.bin", "content_type": "application/octet-stream", "size": size});
        let begin = async || {
            let answer = app.post("/api/v1/files/uploads").token("ada").json(start.clone());
            let answer = answer.send().await.unwrap();
            assert!(answer.status_code().is_success(), "{}", answer.text());
            let answer = answer.json()["data"].clone();
            let url = answer["target"]["url"].as_str().unwrap().to_owned();
            (answer["id"].as_str().unwrap().to_owned(), url)
        };
        // Gửi `pieces` mảnh `piece` byte, mỗi mảnh cách nhau một giây; trả mọi thứ máy chủ gửi về.
        let send = async |url: &str, piece: usize, pieces: usize| {
            let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
            let head = format!(
                "PUT {url} HTTP/1.1\r\nhost: test\r\nconnection: close\r\ncontent-length: {size}\r\n\r\n"
            );
            stream.write_all(head.as_bytes()).await.unwrap();
            let (mut read, mut write) = stream.split();
            let sending = async {
                for _ in 0..pieces {
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                    // Máy chủ đã cắt thì ghi hỏng: đọc câu trả lời.
                    if write.write_all(&vec![7; piece]).await.is_err() {
                        break;
                    }
                }
                std::future::pending::<()>().await
            };
            let mut answer = Vec::new();
            tokio::select! {
                _ = read.read_to_end(&mut answer) => {}
                () = sending => {}
            }
            String::from_utf8_lossy(&answer).into_owned()
        };
        let ((good, good_url), (bad, bad_url)) = (begin().await, begin().await);
        let (flowing, trickle) =
            tokio::join!(send(&good_url, 1024, PIECES), send(&bad_url, 1, size));
        assert!(flowing.starts_with("HTTP/1.1 200"), "{flowing}");
        assert!(trickle.contains("503") && trickle.contains("request_body_too_slow"), "{trickle}");
        let complete = async |id: &str| {
            let path = format!("/api/v1/files/uploads/{id}/complete");
            app.post(&path).token("ada").send().await.unwrap()
        };
        let completed = complete(&good).await;
        assert_eq!(completed.status_code(), StatusCode::OK, "{}", completed.text());
        assert_eq!(complete(&bad).await.json()["code"], "files.upload_incomplete");
        let left = dir.join("files-parts").join(&bad);
        assert_eq!(std::fs::read_dir(left).unwrap().count(), 0);
        stop.send(()).unwrap();
        server.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}
