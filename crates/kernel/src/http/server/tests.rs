// Test của `serve_with`: timeout đọc header, giới hạn kết nối, HTTP/2, chỉ HTTP/1.1, tắt êm.

use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// Giới hạn cho test: byte đầu chờ bằng timeout đọc header, không giới hạn theo mạng nguồn.
fn limits(
    grace: Duration,
    header_timeout: Duration,
    max_connections: usize,
    http2: bool,
) -> Limits {
    Limits {
        grace,
        header_timeout,
        first_byte_timeout: header_timeout,
        max_connections,
        max_per_ip: 0,
        trusted_proxies: Vec::new(),
        http2,
    }
}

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
        limits(Duration::from_secs(5), Duration::from_millis(300), 0, http2),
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
        limits(Duration::from_secs(5), Duration::from_millis(300), 0, http2),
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
        limits(Duration::from_secs(5), Duration::from_secs(30), 1, http2),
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
        limits(Duration::from_secs(5), header_timeout, 0, http2),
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
        limits(Duration::from_secs(10), Duration::from_secs(30), 0, http2),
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

// Nối từ địa chỉ nguồn `source` (loopback) tới `address`.
async fn connect_from(source: &str, address: std::net::SocketAddr) -> TcpStream {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind(format!("{source}:0").parse().unwrap()).unwrap();
    socket.connect(address).await.unwrap()
}

// Test xâm nhập 0.0.5: một IP mở hàng nghìn kết nối im lặng giữ hết chỗ của giới hạn chung. Giờ một mạng nguồn quá
// `max_per_ip` thì kết nối mới bị đóng ngay, còn IP khác vẫn được phục vụ; đóng bớt thì IP đó nối lại được.
// Chỉ Linux: cần nối từ 127.0.0.2 (cả dải 127.0.0.0/8 là loopback trên Linux, macOS mặc định chỉ có 127.0.0.1).
#[cfg(target_os = "linux")]
#[tokio::test]
async fn mot_ip_qua_tran_bi_tu_choi_ip_khac_van_vao() {
    for http2 in [true, false] {
        mot_ip_qua_tran_bi_tu_choi_ip_khac_van_vao_khi(http2).await;
    }
}

#[cfg(target_os = "linux")]
async fn mot_ip_qua_tran_bi_tu_choi_ip_khac_van_vao_khi(http2: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new().route("/", axum::routing::get(|| async { "ok" }));
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let mut limits = limits(Duration::from_secs(5), Duration::from_secs(30), 100, http2);
    limits.max_per_ip = 2;
    let server = tokio::spawn(serve_with(
        listener,
        router,
        async move {
            let _ = stopped.await;
        },
        limits,
    ));

    // Hai kết nối im lặng từ 127.0.0.1 giữ đủ phần của IP này.
    let first = connect_from("127.0.0.1", address).await;
    let _second = connect_from("127.0.0.1", address).await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Kết nối thứ ba từ cùng IP bị đóng ngay, không được trả lời.
    let mut over = connect_from("127.0.0.1", address).await;
    let _ = over.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await;
    let mut answer = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(5), over.read_to_end(&mut answer)).await;
    assert!(read.is_ok(), "the server closes a connection over the per-address limit");
    assert!(answer.is_empty(), "no answer over the per-address limit");

    // IP khác vẫn vào.
    let mut other = connect_from("127.0.0.2", address).await;
    let answer = tokio::time::timeout(Duration::from_secs(5), ask(&mut other)).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 200") && answer.ends_with("ok"), "{answer}");

    // Đóng một kết nối thì IP đầu nối lại được (chỗ trả khi socket đóng; chờ máy chủ thấy kết nối đóng).
    drop(first);
    let mut served = None;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut again = connect_from("127.0.0.1", address).await;
        if let Ok(Ok(answer)) = tokio::time::timeout(Duration::from_secs(5), async {
            again.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await?;
            let mut answer = String::new();
            again.read_to_string(&mut answer).await.map(|_| answer)
        })
        .await
            && !answer.is_empty()
        {
            served = Some(answer);
            break;
        }
    }
    let served = served.expect("the address is served again once one of its connections closes");
    assert!(served.starts_with("HTTP/1.1 200"), "{served}");

    stop.send(()).unwrap();
    assert_eq!(server.await.unwrap().unwrap(), Shutdown::Graceful);
}

// Timeout chờ byte đầu tách khỏi timeout đọc header: kết nối im lặng bị đóng sau `first_byte_timeout`, còn kết nối đã
// gửi một phần header vẫn còn được chờ (tới `header_timeout`).
#[tokio::test]
async fn ket_noi_im_lang_bi_dong_sau_timeout_byte_dau() {
    for http2 in [true, false] {
        ket_noi_im_lang_bi_dong_sau_timeout_byte_dau_khi(http2).await;
    }
}

async fn ket_noi_im_lang_bi_dong_sau_timeout_byte_dau_khi(http2: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new().route("/", axum::routing::get(|| async { "ok" }));
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let mut limits = limits(Duration::from_secs(5), Duration::from_secs(30), 0, http2);
    limits.first_byte_timeout = Duration::from_millis(300);
    let server = tokio::spawn(serve_with(
        listener,
        router,
        async move {
            let _ = stopped.await;
        },
        limits,
    ));

    let mut started = TcpStream::connect(address).await.unwrap();
    started.write_all(b"GET / HTTP/1.1\r\n").await.unwrap();
    let mut silent = TcpStream::connect(address).await.unwrap();
    let mut buffer = Vec::new();
    let closed =
        tokio::time::timeout(Duration::from_secs(5), silent.read_to_end(&mut buffer)).await;
    assert!(
        closed.is_ok(),
        "a connection that sends nothing is closed after the first-byte timeout"
    );

    // Kết nối đã bắt đầu gửi header vẫn mở (timeout đọc header 30 s): gửi nốt thì được trả lời.
    started.write_all(b"Host: x\r\nConnection: close\r\n\r\n").await.unwrap();
    let mut answer = String::new();
    tokio::time::timeout(Duration::from_secs(5), started.read_to_string(&mut answer))
        .await
        .unwrap()
        .unwrap();
    assert!(answer.starts_with("HTTP/1.1 200") && answer.ends_with("ok"), "{answer}");

    stop.send(()).unwrap();
    assert_eq!(server.await.unwrap().unwrap(), Shutdown::Graceful);
}

// Một khung lớn được gửi thành nhiều mảnh nhỏ, mỗi mảnh là một lần tiến triển: client đọc chậm mà đều không bị coi là bỏ
// đọc. Độ dài khai không đổi.
#[tokio::test]
async fn khung_lon_duoc_gui_thanh_manh_nho() {
    use axum::body::HttpBody as _;
    use http_body_util::BodyExt as _;

    let content: Vec<u8> = (0..100_000u32).map(|byte| byte as u8).collect();
    let activity = Arc::new(Activity::new());
    let body = Body::from(content.clone());
    let mut tracked =
        Tracked { body, rest: bytes::Bytes::new(), given: 0, activity: activity.clone() };
    let timeout = Duration::from_secs(30);
    let mut read = Vec::new();
    while !tracked.is_end_stream() {
        assert_eq!(tracked.size_hint().exact(), Some((content.len() - read.len()) as u64));
        let piece = tracked.frame().await.unwrap().unwrap().into_data().unwrap();
        assert!(!piece.is_empty() && piece.len() <= LARGEST_PIECE, "{}", piece.len());
        read.extend(piece);
        // Đã đưa ra một lượng lớn thì được chờ lâu hơn: mạng chậm còn đang chuyển nó.
        let wanted = if read.len() >= LARGE_BODY { timeout * PATIENCE } else { timeout };
        assert_eq!(activity.patience(timeout), wanted, "{}", read.len());
    }
    assert_eq!(read, content);
    assert!(tracked.frame().await.is_none());
}

// Mạng chậm (cửa sổ nhận nhỏ, đọc đều): thân lớn hơn nhiều so với bộ đệm của hệ điều hành vẫn được gửi tiếp sau nhiều lần
// `header_timeout`. Không có `TCP_NOTSENT_LOWAT` thì hệ điều hành nhận trước vài MB và kết nối bị coi là bỏ đọc.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn client_doc_cham_ma_deu_khong_bi_cat() {
    let http1 = b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n".to_vec();
    let mut http2 = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_vec();
    // SETTINGS: INITIAL_WINDOW_SIZE (0x4) lớn nhất; WINDOW_UPDATE cho cả kết nối: chỉ tốc độ đọc giữ máy chủ lại.
    http2.extend_from_slice(&[0, 0, 6, 0x04, 0, 0, 0, 0, 0, 0, 0x04, 0x7F, 0xFF, 0xFF, 0xFF]);
    http2.extend_from_slice(&[0, 0, 4, 0x08, 0, 0, 0, 0, 0, 0x7F, 0, 0, 0]);
    // HEADERS stream 1: GET http://x/.
    http2.extend_from_slice(&[0, 0, 6, 0x01, 0x05, 0, 0, 0, 1, 0x82, 0x84, 0x86, 0x41, 0x01, b'x']);
    tokio::join!(doc_cham(&http1), doc_cham(&http2));
}

#[cfg(target_os = "linux")]
async fn doc_cham(request: &[u8]) {
    const SIZE: usize = 64 * 1024 * 1024;
    let router = Router::new()
        .route("/", axum::routing::get(|| async { bytes::Bytes::from(vec![b'a'; SIZE]) }));
    let (address, stop, server) = start(router, Duration::from_millis(400)).await;

    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(32 * 1024).unwrap();
    let mut stream = socket.connect(address).await.unwrap();
    stream.write_all(request).await.unwrap();
    let mut buffer = vec![0; 16 * 1024];
    let mut read = 0;
    // 120 lần đọc cách nhau 25 ms: hơn bảy lần `header_timeout`, chưa tới 2 MB.
    for _ in 0..120 {
        tokio::time::sleep(Duration::from_millis(25)).await;
        read += stream.read(&mut buffer).await.expect("still open");
    }
    // Còn mở thì đọc nhanh phần còn lại là đủ cả thân.
    let mut rest = Vec::new();
    stream.read_to_end(&mut rest).await.unwrap();
    assert!(read + rest.len() > SIZE, "cut after {} bytes", read + rest.len());

    stop.send(()).unwrap();
    assert_eq!(server.await.unwrap().unwrap(), Shutdown::Graceful);
}

// Client HTTP/2 chỉ gửi PING dồn dập: câu trả lời PING không phải tiến triển, kết nối vẫn bị đóng.
#[tokio::test]
async fn http2_chi_gui_ping_van_bi_dong() {
    let router = Router::new().route("/", axum::routing::get(|| async { "ok" }));
    let (address, stop, server) = start(router, Duration::from_millis(300)).await;
    let stream = TcpStream::connect(address).await.unwrap();
    let (mut read, mut write) = stream.into_split();
    write.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\0\0\0\x04\0\0\0\0\0").await.unwrap();
    let ping = async {
        loop {
            if write.write_all(b"\0\0\x08\x06\0\0\0\0\0pingping").await.is_err() {
                std::future::pending::<()>().await;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    let mut answers = Vec::new();
    // Đóng hay ngắt đều được: máy chủ bỏ kết nối trong lúc client còn gửi.
    let ended = async { drop(read.read_to_end(&mut answers).await) };
    let closed = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::select! { () = ended => {} () = ping => {} }
    });
    assert!(closed.await.is_ok(), "the server drops a connection that only pings");
    assert!(answers.len() > 1000, "the pings were answered");

    stop.send(()).unwrap();
    assert_eq!(server.await.unwrap().unwrap(), Shutdown::Graceful);
}

// Đã báo đóng êm mà kết nối không tự xong: được thêm đúng một hạn nữa rồi mới bị cắt.
#[tokio::test]
async fn dong_em_roi_cho_them_mot_han() {
    let (stop, _open) = watch::channel(());
    let activity = Activity::new();
    let asked = std::cell::Cell::new(0);
    let connection = std::pin::pin!(std::future::pending::<Result<(), std::io::Error>>());
    let timeout = Duration::from_millis(50);
    drive(connection, |_| asked.set(asked.get() + 1), &stop, &activity, timeout).await;
    assert_eq!(asked.get(), 1);
    // Mốc tiến triển được đặt lại lúc báo đóng êm, tức sau hạn thứ nhất.
    assert!(activity.last.load(Ordering::Relaxed) >= 50);
}
