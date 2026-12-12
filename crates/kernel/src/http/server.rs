//! Runs the server and shuts down gracefully.

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::Request;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tower::ServiceExt as _;

/// How the server stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shutdown {
    /// Every in-flight request finished before stopping.
    Graceful,
    /// The wait timed out: the unfinished requests were cut off.
    TimedOut,
}

// Client phải gửi xong header của request trong khoảng này, không thì kết nối bị đóng. `axum::serve`
// không gắn timer cho hyper nên hyper bỏ qua timeout này: một client mở hàng nghìn kết nối, mỗi
// kết nối nhỏ giọt một byte header, giữ hết file descriptor mà rate limiting không thấy request nào
// (slowloris; rà soát bảo mật 2026-11). 30 giây là mặc định của hyper.
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(30);
// HTTP/2: ping kết nối im lặng, không trả lời trong `KEEP_ALIVE_TIMEOUT` thì đóng.
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(60);
const KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(20);
// Bộ đệm đọc / ghi tối đa của một kết nối HTTP/1 (mặc định của hyper ~400 KiB). Header của một request phải vừa
// trong đó, không thì 431. 32 KiB như tổng bộ đệm header mặc định của nginx (4 × 8k): đủ cho cookie và token dài,
// mà mỗi kết nối chưa gửi xong header chỉ giữ tối đa chừng ấy bộ nhớ.
const HTTP1_MAX_BUF_SIZE: usize = 32 * 1024;

/// Serves `router` on `listener` until `shutdown` completes.
///
/// When `shutdown` completes: stops accepting new connections and waits for in-flight requests
/// to finish - but no longer than `grace`. This way, when deploying a new version, in-flight requests
/// are not cut off midway, and the process also does not hang forever because of one stuck request.
///
/// A client must send its first bytes and then a request's headers within 30 seconds, and a connection with
/// no request in progress (HTTP/1 between requests, HTTP/2 with no open stream) is closed after 30 seconds, so
/// slow or silent clients cannot hold connections open forever. Request headers of HTTP/1 must fit in 32 KiB
/// (`431` otherwise). There is no limit on the number of open connections; [`serve_with_limit`] sets one.
pub async fn serve<F>(
    listener: TcpListener,
    router: super::AppRouter,
    shutdown: F,
    grace: Duration,
) -> std::io::Result<Shutdown>
where
    F: Future<Output = ()> + Send + 'static,
{
    serve_with(listener, router.0, shutdown, grace, HEADER_READ_TIMEOUT, 0).await
}

/// Like [`serve`], but keeps at most `max_connections` connections open at once (`0`: no limit,
/// like [`serve`]); `AUTOXIDE_HTTP_MAX_CONNECTIONS` configures it for the API port.
///
/// At the limit the server stops accepting until a connection closes: new connections wait in the
/// operating system's accept queue rather than being refused, and nothing blocks a thread.
pub async fn serve_with_limit<F>(
    listener: TcpListener,
    router: super::AppRouter,
    shutdown: F,
    grace: Duration,
    max_connections: usize,
) -> std::io::Result<Shutdown>
where
    F: Future<Output = ()> + Send + 'static,
{
    serve_with(listener, router.0, shutdown, grace, HEADER_READ_TIMEOUT, max_connections).await
}

// `serve` với timeout đọc header `header_timeout` (test dùng số nhỏ; cũng là thời gian tối đa một kết nối nằm không
// có request nào) và giới hạn số kết nối `max_connections` (0: không giới hạn).
async fn serve_with<F>(
    listener: TcpListener,
    router: Router,
    shutdown: F,
    grace: Duration,
    header_timeout: Duration,
    max_connections: usize,
) -> std::io::Result<Shutdown>
where
    F: Future<Output = ()> + Send + 'static,
{
    // Giới hạn số kết nối mở (rà soát bảo mật 2026-11): mỗi kết nối giữ một "vé" của
    // `Semaphore` tới khi đóng. Hết vé thì vòng lặp CHỜ (async, không chặn thread) trước khi gọi
    // `accept` — kết nối mới nằm trong hàng đợi của hệ điều hành chứ không bị từ chối, và process
    // không bao giờ dùng hết file descriptor vì kết nối rỗi. `None`: không giới hạn.
    let permits =
        (max_connections > 0).then(|| std::sync::Arc::new(Semaphore::new(max_connections)));
    // Hai kênh `watch` dùng như chuông (cách `axum::serve` làm): `stop` — bên nhận bị bỏ khi bắt đầu
    // tắt, mỗi kết nối thấy `closed()` thì đóng êm; `alive` — mỗi kết nối giữ một bên nhận, bỏ khi
    // xong, nên `closed()` của bên gửi là "mọi kết nối đã xong".
    let (stop_tx, stop_rx) = watch::channel(());
    let (alive_tx, alive_rx) = watch::channel(());
    let mut builder = Builder::new(TokioExecutor::new());
    builder
        .http1()
        .timer(TokioTimer::new())
        .header_read_timeout(header_timeout)
        .max_buf_size(HTTP1_MAX_BUF_SIZE);
    builder
        .http2()
        .timer(TokioTimer::new())
        .keep_alive_interval(KEEP_ALIVE_INTERVAL)
        .keep_alive_timeout(KEEP_ALIVE_TIMEOUT)
        // WebSocket qua HTTP/2 (RFC 8441), như `axum::serve`.
        .enable_connect_protocol();

    let mut shutdown = std::pin::pin!(shutdown);
    loop {
        // `acquire_owned` chỉ lỗi khi semaphore bị đóng — ở đây không bao giờ đóng; lỡ có thì phục vụ
        // không giới hạn thay vì dừng máy chủ.
        let permit = match &permits {
            Some(permits) => tokio::select! {
                () = &mut shutdown => break,
                permit = permits.clone().acquire_owned() => permit.ok(),
            },
            None => None,
        };
        tokio::select! {
            () = &mut shutdown => break,
            accepted = listener.accept() => {
                let (stream, remote) = match accepted {
                    Ok(accepted) => accepted,
                    Err(error) => {
                        // Lỗi của một kết nối (client bỏ giữa chừng) thì nhận tiếp ngay; lỗi khác (hết
                        // file descriptor…) thì chờ một chút để không quay vòng ăn CPU.
                        if !is_connection_error(&error) {
                            tracing::error!(error = %error, "cannot accept a connection");
                            tokio::time::sleep(Duration::from_secs(1)).await;
                        }
                        continue;
                    }
                };
                // `TCP_NODELAY`: gửi ngay từng mảnh của câu trả lời. Không bật thì header và thân
                // (vd file tải xuống) gửi thành hai mảnh vướng thuật toán Nagle + delayed ACK của
                // TCP, mỗi request chờ thêm ~40 ms dù máy chủ rảnh (đo được khi chạy tải).
                if let Err(error) = stream.set_nodelay(true) {
                    tracing::warn!(error = %error, "cannot set TCP_NODELAY on a connection");
                }
                let router = router.clone();
                // Số request đang chạy trên kết nối này (tính tới khi gửi xong thân response), để đóng kết nối nằm
                // không quá lâu — xem `idle` bên dưới.
                let (activity, mut idle_watch) = watch::channel(0usize);
                let activity = std::sync::Arc::new(activity);
                // Mỗi request mang địa chỉ của kết nối (`ConnectInfo`), để rate limiting biết
                // client là ai — như `into_make_service_with_connect_info`.
                let service = hyper::service::service_fn(move |request: Request<hyper::body::Incoming>| {
                    let busy = Busy::start(&activity);
                    let mut request = request.map(Body::new);
                    request.extensions_mut().insert(ConnectInfo(remote));
                    let router = router.clone();
                    async move {
                        let response =
                            router.oneshot(request).await.map_err(|never: Infallible| never)?;
                        Ok::<_, Infallible>(response.map(|body| Body::new(Tracked { body, _busy: busy })))
                    }
                });
                let builder = builder.clone();
                let stop_tx = stop_tx.clone();
                let alive_rx = alive_rx.clone();
                tokio::spawn(async move {
                    // Kết nối chưa gửi byte nào: hyper-util còn chờ byte đầu để biết HTTP/1 hay HTTP/2, và
                    // timeout đọc header của hyper chưa chạy, nên kết nối im lặng nằm đó mãi. Chờ byte
                    // đầu tối đa `header_timeout`; không có (hay client đã đóng), hoặc máy chủ bắt đầu tắt, thì
                    // bỏ kết nối — không để kết nối im lặng giữ graceful shutdown.
                    let arrived = tokio::select! {
                        arrived = first_bytes_arrive(&stream, header_timeout) => arrived,
                        () = stop_tx.closed() => false,
                    };
                    if !arrived {
                        drop(alive_rx);
                        return;
                    }
                    // Vé đi cùng socket (`Counted`), không cùng task này: nâng cấp lên WebSocket thì hyper trao
                    // chính socket cho task của WebSocket, vé vẫn giữ tới khi socket đóng.
                    let stream = Counted { stream, _permit: permit };
                    let connection =
                        builder.serve_connection_with_upgrades(TokioIo::new(stream), service);
                    let mut connection = std::pin::pin!(connection);
                    let mut stopping = std::pin::pin!(stop_tx.closed());
                    let mut stopped = false;
                    // Đã báo đóng êm vì nằm không: HTTP/2 chờ client trả PING của lần đóng êm, client không trả thì kết
                    // nối vẫn nằm đó; nằm không thêm một lần `header_timeout` nữa thì cắt hẳn.
                    let mut closing = false;
                    loop {
                        tokio::select! {
                            result = connection.as_mut() => {
                                if let Err(error) = result {
                                    tracing::trace!(error = %error, "connection ended with an error");
                                }
                                break;
                            }
                            () = &mut stopping, if !stopped => {
                                stopped = true;
                                connection.as_mut().graceful_shutdown();
                            }
                            // HTTP/1 tự đóng kết nối nằm không (timeout đọc header chạy cả khi chờ request kế), HTTP/2
                            // thì không: kết nối không mở stream nào, chỉ trả PING, nằm mãi và giữ một chỗ của giới
                            // hạn kết nối. Không request nào quá `header_timeout` thì đóng êm (GOAWAY), cho cả hai.
                            () = idle(&mut idle_watch, header_timeout), if !stopped || closing => {
                                if closing {
                                    break;
                                }
                                stopped = true;
                                closing = true;
                                connection.as_mut().graceful_shutdown();
                            }
                        }
                    }
                    drop(alive_rx);
                });
            }
        }
    }

    // Ngừng nhận kết nối mới, báo các kết nối đang mở đóng êm, rồi chờ chúng xong — tối đa `grace`.
    drop(listener);
    drop(stop_rx);
    drop(alive_rx);
    tokio::select! {
        () = alive_tx.closed() => Ok(Shutdown::Graceful),
        () = tokio::time::sleep(grace) => Ok(Shutdown::TimedOut),
    }
}

// Socket kèm vé của giới hạn số kết nối: vé trả lại khi đối tượng này bị bỏ, tức khi socket đóng — kể cả
// socket đã nâng cấp lên WebSocket, vì hyper chuyển chính đối tượng này sang task của WebSocket. Các hàm đọc /
// ghi chỉ chuyển tiếp cho `TcpStream` (nó là `Unpin`, nên lấy `&mut` qua `Pin::get_mut` là an toàn, không `unsafe`).
struct Counted {
    stream: TcpStream,
    _permit: Option<OwnedSemaphorePermit>,
}

impl AsyncRead for Counted {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Counted {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}

// Một request đang chạy trên kết nối: đếm lên khi tạo, đếm xuống khi bỏ (khi thân response đã gửi xong hay bị huỷ).
struct Busy(std::sync::Arc<watch::Sender<usize>>);

impl Busy {
    fn start(activity: &std::sync::Arc<watch::Sender<usize>>) -> Self {
        activity.send_modify(|count| *count += 1);
        Busy(activity.clone())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.send_modify(|count| *count = count.saturating_sub(1));
    }
}

// Thân response mang `Busy`: request còn tính là đang chạy tới khi hyper gửi xong (hay bỏ) thân — tải file dài hay
// stream event không bị coi là kết nối nằm không. Chỉ chuyển tiếp cho `Body` (là `Unpin`, nên `get_mut` an toàn).
struct Tracked {
    body: Body,
    _busy: Busy,
}

impl axum::body::HttpBody for Tracked {
    type Data = bytes::Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        Pin::new(&mut self.get_mut().body).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.body.size_hint()
    }
}

// Xong khi kết nối không có request nào suốt `timeout`. Kênh `watch` báo mỗi lần số request đổi; bên gửi nằm trong
// service của kết nối, nên chỉ đóng khi kết nối đã xong — lúc đó chờ mãi (vòng ngoài đã thoát).
async fn idle(activity: &mut watch::Receiver<usize>, timeout: Duration) {
    loop {
        if activity.wait_for(|count| *count == 0).await.is_err() {
            return std::future::pending().await;
        }
        tokio::select! {
            () = tokio::time::sleep(timeout) => return,
            changed = activity.changed() => {
                if changed.is_err() {
                    return std::future::pending().await;
                }
            }
        }
    }
}

// Có byte đầu tiên đến trong `timeout` không. `peek` không lấy byte khỏi socket, hyper vẫn đọc đủ.
async fn first_bytes_arrive(stream: &TcpStream, timeout: Duration) -> bool {
    let mut byte = [0u8; 1];
    matches!(tokio::time::timeout(timeout, stream.peek(&mut byte)).await, Ok(Ok(read)) if read > 0)
}

// Lỗi chỉ của một kết nối (không phải của listener).
fn is_connection_error(error: &std::io::Error) -> bool {
    use std::io::ErrorKind;
    matches!(
        error.kind(),
        ErrorKind::ConnectionRefused | ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset
    )
}

/// Completes when the process receives a stop signal: Ctrl-C, or SIGTERM (the signal
/// Docker and systemd send when stopping a service).
pub async fn shutdown_signal() {
    let interrupt = async {
        // Không đăng ký được tín hiệu thì coi như không bao giờ nhận: chờ mãi.
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = interrupt => {},
        () = terminate => {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // Rà soát bảo mật 2026-11: client gửi header nhỏ giọt bị đóng kết nối sau timeout; request
    // bình thường vẫn được trả lời.
    #[tokio::test]
    async fn client_gui_header_qua_cham_bi_dong_ket_noi() {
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
        let closed =
            tokio::time::timeout(Duration::from_secs(5), slow.read_to_end(&mut buffer)).await;
        assert!(closed.is_ok(), "the server closes a connection whose headers never finish");

        stop.send(()).unwrap();
        assert_eq!(server.await.unwrap().unwrap(), Shutdown::Graceful);
    }

    // Kết nối mở mà không gửi byte nào cũng bị đóng sau timeout (trước đây nằm mãi, vì
    // hyper-util chờ byte đầu để chọn HTTP/1 hay HTTP/2 mà không có timeout).
    #[tokio::test]
    async fn ket_noi_im_lang_khong_gui_byte_nao_bi_dong() {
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
    #[tokio::test]
    async fn qua_gioi_han_ket_noi_thi_ket_noi_moi_cho() {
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
    const H2_PREFACE: &[u8] =
        b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\x00\x00\x00\x04\x00\x00\x00\x00\x00";

    async fn start(
        router: Router,
        header_timeout: Duration,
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
        let closed =
            tokio::time::timeout(Duration::from_secs(5), empty.read_to_end(&mut buffer)).await;
        assert!(closed.is_ok(), "the server closes an HTTP/2 connection with no stream");
        // Máy chủ báo GOAWAY (loại 0x7) trước khi đóng.
        let mut kinds = Vec::new();
        let mut at = 0;
        while at + 9 <= buffer.len() {
            let length = usize::from(buffer[at]) << 16
                | usize::from(buffer[at + 1]) << 8
                | usize::from(buffer[at + 2]);
            kinds.push(buffer[at + 3]);
            at += 9 + length;
        }
        assert!(kinds.contains(&0x07), "frames: {kinds:?}");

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

    // Header HTTP/1 vừa bộ đệm thì được phục vụ; vượt bộ đệm thì bị từ chối (431), không giữ thêm bộ nhớ.
    #[tokio::test]
    async fn header_http1_qua_lon_bi_tu_choi() {
        let router = Router::new().route("/", axum::routing::get(|| async { "ok" }));
        let (address, stop, server) = start(router, Duration::from_secs(5)).await;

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
    #[tokio::test]
    async fn ket_noi_im_lang_khong_lam_cham_tat_may_chu() {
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
        ));
        let _silent = TcpStream::connect(address).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;

        let started = std::time::Instant::now();
        stop.send(()).unwrap();
        assert_eq!(server.await.unwrap().unwrap(), Shutdown::Graceful);
        assert!(started.elapsed() < Duration::from_secs(2), "stopped in {:?}", started.elapsed());
    }
}
