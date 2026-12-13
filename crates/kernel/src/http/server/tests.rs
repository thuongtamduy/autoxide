// Test của `serve_with`: timeout đọc header, giới hạn kết nối, HTTP/2, chỉ HTTP/1.1, tắt êm.

use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// Rà soát bảo mật 2026-11: client gửi header nhỏ giọt bị đóng kết nối sau timeout; request
// bình thường vẫn được trả lời.
// Cả hai cách phục vụ (tự nhận HTTP/1 hay HTTP/2, và chỉ HTTP/1.1): builder HTTP/1 riêng phải giữ cùng giới hạn.
#[tokio::test]
async fn client_gui_header_qua_cham_bi_dong_ket_noi() {
    for http2 in [true, false] {
        client_gui_header_qua_cham_bi_dong_ket_noi_khi(http2).await;
    }
}

async fn client_gui_header_qua_cham_bi_dong_ket_noi_khi(http2: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new().route("/", axum::routing::get(|| async { "ok" }));
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(serve_with(
        listener,
        router,
        async move {
            let _ = stopped.await;
        },
        Duration::from_secs(5),
        Duration::from_millis(300),
        0,
        http2,
    ));

    let mut normal = tokio::net::TcpStream::connect(address).await.unwrap();
    normal.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await.unwrap();
    let mut answer = String::new();
    normal.read_to_string(&mut answer).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 200") && answer.ends_with("ok"), "{answer}");

    let mut slow = tokio::net::TcpStream::connect(address).await.unwrap();
    slow.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n").await.unwrap();
    let mut buffer = Vec::new();
    // Máy chủ đóng kết nối (có thể kèm 408) thay vì treo: đọc kết thúc trước 5 giây.
    let closed = tokio::time::timeout(Duration::from_secs(5), slow.read_to_end(&mut buffer)).await;
    assert!(closed.is_ok(), "the server closes a connection whose headers never finish");

    stop.send(()).unwrap();
    assert_eq!(server.await.unwrap().unwrap(), Shutdown::Graceful);
}

// Kết nối mở mà không gửi byte nào cũng bị đóng sau timeout (trước đây nằm mãi, vì
// hyper-util chờ byte đầu để chọn HTTP/1 hay HTTP/2 mà không có timeout).
// Cả hai cách phục vụ (tự nhận HTTP/1 hay HTTP/2, và chỉ HTTP/1.1): builder HTTP/1 riêng phải giữ cùng giới hạn.
#[tokio::test]
async fn ket_noi_im_lang_khong_gui_byte_nao_bi_dong() {
    for http2 in [true, false] {
        ket_noi_im_lang_khong_gui_byte_nao_bi_dong_khi(http2).await;
    }
}

async fn ket_noi_im_lang_khong_gui_byte_nao_bi_dong_khi(http2: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new().route("/", axum::routing::get(|| async { "ok" }));
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(serve_with(
        listener,
        router,
        async move {
            let _ = stopped.await;
        },
        Duration::from_secs(5),
        Duration::from_millis(300),
        0,
        http2,
    ));

    let mut silent = TcpStream::connect(address).await.unwrap();
    let mut buffer = Vec::new();
    let closed =
        tokio::time::timeout(Duration::from_secs(5), silent.read_to_end(&mut buffer)).await;
    assert!(closed.is_ok(), "the server closes a connection that never sends a byte");

    stop.send(()).unwrap();
    assert_eq!(server.await.unwrap().unwrap(), Shutdown::Graceful);
}

async fn ask(stream: &mut TcpStream) -> String {
    stream.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

// Quá `max_connections` kết nối thì kết nối mới chờ (không bị từ chối), và được phục vụ
// ngay khi một kết nối đóng.
// Cả hai cách phục vụ (tự nhận HTTP/1 hay HTTP/2, và chỉ HTTP/1.1): builder HTTP/1 riêng phải giữ cùng giới hạn.
#[tokio::test]
async fn qua_gioi_han_ket_noi_thi_ket_noi_moi_cho() {
    for http2 in [true, false] {
        qua_gioi_han_ket_noi_thi_ket_noi_moi_cho_khi(http2).await;
    }
}

async fn qua_gioi_han_ket_noi_thi_ket_noi_moi_cho_khi(http2: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new().route("/", axum::routing::get(|| async { "ok" }));
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(serve_with(
        listener,
        router,
        async move {
            let _ = stopped.await;
        },
        Duration::from_secs(5),
        Duration::from_secs(30),
        1,
        http2,
    ));

    // Kết nối đầu giữ chỗ duy nhất: gửi nửa header rồi im.
    let mut holder = TcpStream::connect(address).await.unwrap();
    holder.write_all(b"GET / HTTP/1.1\r\n").await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Kết nối thứ hai vẫn nối được (hàng đợi của hệ điều hành) nhưng chưa được trả lời.
    let mut waiting = TcpStream::connect(address).await.unwrap();
    let early = tokio::time::timeout(Duration::from_millis(500), ask(&mut waiting)).await;
    assert!(early.is_err(), "a connection over the limit is not served yet");

    // Kết nối đầu đóng thì kết nối thứ hai được phục vụ.
    drop(holder);
    let mut answer = String::new();
    tokio::time::timeout(Duration::from_secs(5), waiting.read_to_string(&mut answer))
        .await
        .unwrap()
        .unwrap();
    assert!(answer.starts_with("HTTP/1.1 200") && answer.ends_with("ok"), "{answer}");

    stop.send(()).unwrap();
    assert_eq!(server.await.unwrap().unwrap(), Shutdown::Graceful);
}

// Lời mở đầu HTTP/2 (prior knowledge, h2c) kèm khung SETTINGS rỗng.
const H2_PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\x00\x00\x00\x04\x00\x00\x00\x00\x00";

async fn start(
    router: Router,
    header_timeout: Duration,
) -> (
    std::net::SocketAddr,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<std::io::Result<Shutdown>>,
) {
    start_with(router, header_timeout, true).await
}

async fn start_with(
    router: Router,
    header_timeout: Duration,
    http2: bool,
) -> (
    std::net::SocketAddr,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<std::io::Result<Shutdown>>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(serve_with(
        listener,
        router,
        async move {
            let _ = stopped.await;
        },
        Duration::from_secs(5),
        header_timeout,
        0,
        http2,
    ));
    (address, stop, server)
}

// Kết nối HTTP/2 không mở stream nào bị đóng sau timeout, như kết nối HTTP/1 nằm không.
#[tokio::test]
async fn ket_noi_http2_khong_mo_stream_bi_dong() {
    let router = Router::new().route("/", axum::routing::get(|| async { "ok" }));
    let (address, stop, server) = start(router, Duration::from_millis(300)).await;

    let mut empty = TcpStream::connect(address).await.unwrap();
    empty.write_all(H2_PREFACE).await.unwrap();
    let mut buffer = Vec::new();
    let closed = tokio::time::timeout(Duration::from_secs(5), empty.read_to_end(&mut buffer)).await;
    assert!(closed.is_ok(), "the server closes an HTTP/2 connection with no stream");
    // Không kiểm có khung GOAWAY: máy chủ đóng êm trước, nhưng client không trả PING nên kết nối có thể bị cắt
    // ngay sau đó, và hệ điều hành có thể bỏ phần chưa đọc khi socket bị reset — chỉ việc đóng là chắc chắn.

    stop.send(()).unwrap();
    assert_eq!(server.await.unwrap().unwrap(), Shutdown::Graceful);
}

// Request HTTP/2 chạy lâu hơn timeout nằm không vẫn được trả lời đủ: kết nối chỉ đóng khi không còn request.
#[tokio::test]
async fn request_http2_chay_lau_khong_bi_cat() {
    let router = Router::new().route(
        "/",
        axum::routing::get(|| async {
            tokio::time::sleep(Duration::from_millis(900)).await;
            "ok"
        }),
    );
    let (address, stop, server) = start(router, Duration::from_millis(300)).await;

    let stream = TcpStream::connect(address).await.unwrap();
    let (mut sender, connection) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(stream))
            .await
            .unwrap();
    let driver = tokio::spawn(connection);
    let request = Request::get(format!("http://{address}/"))
        .body(http_body_util::Empty::<bytes::Bytes>::new())
        .unwrap();
    let response = sender.send_request(request).await.unwrap();
    assert_eq!(response.status(), 200);
    let body = http_body_util::BodyExt::collect(response.into_body()).await.unwrap();
    assert_eq!(body.to_bytes(), "ok");
    // Hết request thì kết nối nằm không và bị đóng.
    let ended = tokio::time::timeout(Duration::from_secs(5), driver).await;
    assert!(ended.is_ok(), "the idle HTTP/2 connection is closed after the request");

    stop.send(()).unwrap();
    assert_eq!(server.await.unwrap().unwrap(), Shutdown::Graceful);
}

// Client HTTP/2 đặt cửa sổ nhận bằng 0 (máy chủ không gửi được thân response) rồi không bao giờ mở lại: kết nối
// vẫn bị đóng thay vì nằm mãi.
#[tokio::test]
async fn http2_client_khong_nhan_than_response_bi_dong() {
    let router = Router::new().route("/", axum::routing::get(|| async { "ok" }));
    let (address, stop, server) = start(router, Duration::from_millis(300)).await;

    let mut stream = TcpStream::connect(address).await.unwrap();
    let mut bytes = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_vec();
    // SETTINGS: INITIAL_WINDOW_SIZE (0x4) = 0.
    bytes.extend_from_slice(&[0, 0, 6, 0x04, 0, 0, 0, 0, 0, 0, 0x04, 0, 0, 0, 0]);
    // HEADERS stream 1, END_STREAM | END_HEADERS: GET http://x/ (bảng tĩnh HPACK + `:authority` "x").
    bytes.extend_from_slice(&[0, 0, 6, 0x01, 0x05, 0, 0, 0, 1, 0x82, 0x84, 0x86, 0x41, 0x01, b'x']);
    stream.write_all(&bytes).await.unwrap();
    let mut buffer = Vec::new();
    let closed =
        tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut buffer)).await;
    assert!(closed.is_ok(), "the server drops a connection whose response cannot be sent");

    stop.send(()).unwrap();
    assert_eq!(server.await.unwrap().unwrap(), Shutdown::Graceful);
}

// Client HTTP/1 không đọc response lớn: máy chủ cắt kết nối thay vì giữ mãi.
// Cả hai cách phục vụ (tự nhận HTTP/1 hay HTTP/2, và chỉ HTTP/1.1): builder HTTP/1 riêng phải giữ cùng giới hạn.
#[tokio::test]
async fn http1_client_khong_doc_response_bi_cat() {
    for http2 in [true, false] {
        http1_client_khong_doc_response_bi_cat_khi(http2).await;
    }
}

async fn http1_client_khong_doc_response_bi_cat_khi(http2: bool) {
    const SIZE: usize = 32 * 1024 * 1024;
    let router = Router::new()
        .route("/", axum::routing::get(|| async { bytes::Bytes::from(vec![b'a'; SIZE]) }));
    let (address, stop, server) = start_with(router, Duration::from_millis(300), http2).await;

    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await.unwrap();
    // Không đọc gì trong lúc máy chủ chờ (bộ đệm socket đầy, thân đứng yên).
    tokio::time::sleep(Duration::from_secs(2)).await;
    let mut buffer = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut buffer)).await;
    assert!(read.is_ok(), "the connection ends");
    assert!(buffer.len() < SIZE, "the stalled response was cut ({} bytes read)", buffer.len());

    stop.send(()).unwrap();
    assert_eq!(server.await.unwrap().unwrap(), Shutdown::Graceful);
}

// Thân response gửi đều (như stream event có comment giữ kết nối) không bị cắt dù tổng thời gian dài hơn timeout.
// Cả hai cách phục vụ (tự nhận HTTP/1 hay HTTP/2, và chỉ HTTP/1.1): builder HTTP/1 riêng phải giữ cùng giới hạn.
#[tokio::test]
async fn than_response_gui_deu_khong_bi_cat() {
    for http2 in [true, false] {
        than_response_gui_deu_khong_bi_cat_khi(http2).await;
    }
}

async fn than_response_gui_deu_khong_bi_cat_khi(http2: bool) {
    let router = Router::new().route(
        "/",
        axum::routing::get(|| async {
            let chunks = futures_util::stream::unfold(0u8, async |index| {
                if index == 8 {
                    return None;
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
                Some((Ok::<_, Infallible>(bytes::Bytes::from_static(b"x")), index + 1))
            });
            Body::from_stream(chunks)
        }),
    );
    let (address, stop, server) = start_with(router, Duration::from_millis(300), http2).await;

    let mut stream = TcpStream::connect(address).await.unwrap();
    let answer = tokio::time::timeout(Duration::from_secs(5), ask(&mut stream)).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let body = answer.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    assert_eq!(body.matches('x').count(), 8, "{answer}");

    stop.send(()).unwrap();
    assert_eq!(server.await.unwrap().unwrap(), Shutdown::Graceful);
}

// Header HTTP/1 vừa bộ đệm thì được phục vụ; vượt bộ đệm thì bị từ chối (431), không giữ thêm bộ nhớ.
// Cả hai cách phục vụ (tự nhận HTTP/1 hay HTTP/2, và chỉ HTTP/1.1): builder HTTP/1 riêng phải giữ cùng giới hạn.
#[tokio::test]
async fn header_http1_qua_lon_bi_tu_choi() {
    for http2 in [true, false] {
        header_http1_qua_lon_bi_tu_choi_khi(http2).await;
    }
}

async fn header_http1_qua_lon_bi_tu_choi_khi(http2: bool) {
    let router = Router::new().route("/", axum::routing::get(|| async { "ok" }));
    let (address, stop, server) = start_with(router, Duration::from_secs(5), http2).await;

    let send = async |size: usize| {
        let mut stream = TcpStream::connect(address).await.unwrap();
        let request = format!(
            "GET / HTTP/1.1\r\nHost: x\r\nX-Big: {}\r\nConnection: close\r\n\r\n",
            "a".repeat(size)
        );
        // Máy chủ có thể đóng trước khi đọc hết: lỗi ghi không quan trọng, chỉ xem câu trả lời.
        let _ = stream.write_all(request.as_bytes()).await;
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer).await;
        String::from_utf8_lossy(&answer).into_owned()
    };
    let fits = send(16 * 1024).await;
    assert!(fits.starts_with("HTTP/1.1 200"), "{fits}");
    let too_large = send(64 * 1024).await;
    assert!(too_large.starts_with("HTTP/1.1 431") || too_large.is_empty(), "{too_large}");

    stop.send(()).unwrap();
    assert_eq!(server.await.unwrap().unwrap(), Shutdown::Graceful);
}

// Kết nối mới mở mà im lặng không giữ graceful shutdown tới hết timeout đọc header.
// Cả hai cách phục vụ (tự nhận HTTP/1 hay HTTP/2, và chỉ HTTP/1.1): builder HTTP/1 riêng phải giữ cùng giới hạn.
#[tokio::test]
async fn ket_noi_im_lang_khong_lam_cham_tat_may_chu() {
    for http2 in [true, false] {
        ket_noi_im_lang_khong_lam_cham_tat_may_chu_khi(http2).await;
    }
}

async fn ket_noi_im_lang_khong_lam_cham_tat_may_chu_khi(http2: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new().route("/", axum::routing::get(|| async { "ok" }));
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(serve_with(
        listener,
        router,
        async move {
            let _ = stopped.await;
        },
        Duration::from_secs(10),
        Duration::from_secs(30),
        0,
        http2,
    ));
    let _silent = TcpStream::connect(address).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    let started = std::time::Instant::now();
    stop.send(()).unwrap();
    assert_eq!(server.await.unwrap().unwrap(), Shutdown::Graceful);
    assert!(started.elapsed() < Duration::from_secs(2), "stopped in {:?}", started.elapsed());
}

// `AUTOXIDE_HTTP_HTTP2=false`: chỉ HTTP/1.1 — client HTTP/2 (prior knowledge) không bắt tay được, HTTP/1.1 vẫn chạy.
#[tokio::test]
async fn tat_http2_chi_phuc_vu_http1() {
    let router = Router::new().route("/", axum::routing::get(|| async { "ok" }));
    let (address, stop, server) = start_with(router, Duration::from_secs(5), false).await;

    let stream = TcpStream::connect(address).await.unwrap();
    let handshake =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(stream)).await;
    let refused = match handshake {
        Err(_) => true,
        Ok((mut sender, connection)) => {
            tokio::spawn(connection);
            let request = Request::get(format!("http://{address}/"))
                .body(http_body_util::Empty::<bytes::Bytes>::new())
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), sender.send_request(request))
                .await
                .unwrap()
                .is_err()
        }
    };
    assert!(refused, "an HTTP/2 request is not served when HTTP/2 is off");

    let mut http1 = TcpStream::connect(address).await.unwrap();
    http1.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await.unwrap();
    let mut answer = String::new();
    tokio::time::timeout(Duration::from_secs(5), http1.read_to_string(&mut answer))
        .await
        .unwrap()
        .unwrap();
    assert!(answer.starts_with("HTTP/1.1 200") && answer.ends_with("ok"), "{answer}");

    stop.send(()).unwrap();
    assert_eq!(server.await.unwrap().unwrap(), Shutdown::Graceful);
}
