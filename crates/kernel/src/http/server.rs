//! Runs the server and shuts down gracefully.

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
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
// PING xếp sau dữ liệu đang chờ gửi: trên mạng vài KiB/giây, câu trả lời tới sau cả phần đó, nên không để ngắn. Kết nối nằm
// không đã có luật riêng (`idle`).
const KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(120);
// Bộ đệm đọc / ghi tối đa của một kết nối HTTP/1 (mặc định của hyper ~400 KiB). Header của một request phải vừa
// trong đó, không thì 431. 32 KiB như tổng bộ đệm header mặc định của nginx (4 × 8k): đủ cho cookie và token dài,
// mà mỗi kết nối chưa gửi xong header chỉ giữ tối đa chừng ấy bộ nhớ.
const HTTP1_MAX_BUF_SIZE: usize = 32 * 1024;
// Tổng header một request HTTP/2 được gửi, cùng mức với HTTP/1.
const HTTP2_MAX_HEADER_LIST_SIZE: u32 = 32 * 1024;
// Bộ nhớ HTTP/2 mỗi kết nối (mặc định của hyper: cửa sổ nhận 1 MiB cho kết nối và cho mỗi stream, 200 stream, bộ đệm
// gửi 400 KiB mỗi stream). Cửa sổ nhận là số byte client được gửi trước khi máy chủ đọc: 256 KiB mỗi stream, 512 KiB
// cả kết nối vẫn đủ cho upload bình thường (thân request mặc định giới hạn 1 MiB, cửa sổ mở lại ngay khi handler đọc)
// mà một kết nối không đọc chỉ giữ được nửa MiB. 100 stream đồng thời là mức tối thiểu RFC 9113 khuyên. Bộ đệm gửi
// 64 KiB mỗi stream: thân response lớn chờ client đọc chứ không dồn vào bộ nhớ máy chủ. Trường hợp xấu nhất mỗi
// kết nối: nhận 512 KiB + gửi 64 KiB × 100 stream ≈ 6,4 MiB (mặc định của hyper: 1 MiB + 400 KiB × 200 ≈ 80 MiB).
const HTTP2_STREAM_WINDOW: u32 = 256 * 1024;
const HTTP2_CONNECTION_WINDOW: u32 = 512 * 1024;
const HTTP2_MAX_STREAMS: u32 = 100;
const HTTP2_MAX_SEND_BUF: usize = 64 * 1024;

/// Serves `router` on `listener` until `shutdown` completes.
///
/// When `shutdown` completes: stops accepting new connections and waits for in-flight requests
/// to finish - but no longer than `grace`. This way, when deploying a new version, in-flight requests
/// are not cut off midway, and the process also does not hang forever because of one stuck request.
///
/// A client must send its first bytes and then a request's headers within 30 seconds. A connection where no
/// handler is running and no response body has sent data for 30 seconds (HTTP/1 between requests, HTTP/2 with
/// no open stream, or a client that stopped reading) is closed gracefully: HTTP/2 sends `GOAWAY` and drops
/// streams it cannot send on at once, HTTP/1 lets the current response finish. A connection still open and
/// stalled 30 seconds later is dropped. After a response body of 64 KiB or more the first of these waits is 2 minutes:
/// on a very slow network that much stays in buffers for a while. A response that keeps sending (a download, an event stream with its
/// keep-alive comments) is not cut. Request headers must fit in 32 KiB, for HTTP/1 (`431` otherwise) and HTTP/2.
///
/// A running handler keeps its connection open: `serve` does not limit how long a handler runs. The router's
/// request timeout (`AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`) bounds that. There is no limit on the number of open
/// connections; [`serve_with_config`] sets one.
pub async fn serve<F>(
    listener: TcpListener,
    router: super::AppRouter,
    shutdown: F,
    grace: Duration,
) -> std::io::Result<Shutdown>
where
    F: Future<Output = ()> + Send + 'static,
{
    let limits = Limits {
        grace,
        header_timeout: HEADER_READ_TIMEOUT,
        first_byte_timeout: HEADER_READ_TIMEOUT,
        max_connections: 0,
        max_per_ip: 0,
        trusted_proxies: Vec::new(),
        http2: true,
    };
    serve_with(listener, router.0, shutdown, limits).await
}

/// Like [`serve`], configured by `config` (the `AUTOXIDE_HTTP_*` settings): waits at most `shutdown_grace` for
/// in-flight requests, keeps at most `max_connections` connections open at once (`0`: no limit) and at most
/// `max_connections_per_ip` from one IPv4 address or IPv6 /56 block (`0`: no limit; `trusted_proxies` not counted),
/// closes a connection that sends nothing within `first_byte_timeout`, and serves HTTP/1.1 only when `http2` is off.
///
/// At the connection limit the server stops accepting until a connection closes: new connections wait in the
/// operating system's accept queue rather than being refused, and nothing blocks a thread. A connection over the
/// per-address limit is closed at once and counted in `http_connections_refused_total`.
pub async fn serve_with_config<F>(
    listener: TcpListener,
    router: super::AppRouter,
    shutdown: F,
    config: &crate::config::HttpConfig,
) -> std::io::Result<Shutdown>
where
    F: Future<Output = ()> + Send + 'static,
{
    let limits = Limits {
        grace: config.shutdown_grace,
        header_timeout: HEADER_READ_TIMEOUT,
        first_byte_timeout: config.first_byte_timeout,
        max_connections: config.max_connections,
        max_per_ip: config.max_connections_per_ip,
        trusted_proxies: config.trusted_proxies.clone(),
        http2: config.http2,
    };
    serve_with(listener, router.0, shutdown, limits).await
}

// Giới hạn của `serve_with` (test dùng số nhỏ).
struct Limits {
    // Chờ request đang chạy tối đa bao lâu khi tắt.
    grace: Duration,
    // Timeout đọc header; cũng là thời gian tối đa một kết nối nằm không có request nào.
    header_timeout: Duration,
    // Kết nối mới phải gửi byte đầu trong khoảng này.
    first_byte_timeout: Duration,
    // Số kết nối mở tối đa (0: không giới hạn).
    max_connections: usize,
    // Số kết nối mở tối đa từ một mạng nguồn (0: không giới hạn), trừ `trusted_proxies`.
    max_per_ip: usize,
    trusted_proxies: Vec<crate::config::IpRange>,
    // Tắt thì chỉ HTTP/1.1.
    http2: bool,
}

async fn serve_with<F>(
    listener: TcpListener,
    router: Router,
    shutdown: F,
    limits: Limits,
) -> std::io::Result<Shutdown>
where
    F: Future<Output = ()> + Send + 'static,
{
    let Limits {
        grace,
        header_timeout,
        first_byte_timeout,
        max_connections,
        max_per_ip,
        trusted_proxies,
        http2,
    } = limits;
    // Giới hạn số kết nối mở (rà soát bảo mật 2026-11): mỗi kết nối giữ một "vé" của
    // `Semaphore` tới khi đóng. Hết vé thì vòng lặp CHỜ (async, không chặn thread) trước khi gọi
    // `accept` — kết nối mới nằm trong hàng đợi của hệ điều hành chứ không bị từ chối, và process
    // không bao giờ dùng hết file descriptor vì kết nối rỗi. `None`: không giới hạn.
    let permits =
        (max_connections > 0).then(|| std::sync::Arc::new(Semaphore::new(max_connections)));
    // Giới hạn theo mạng nguồn (`per_ip.rs`): không có nó, một IP giữ hết vé ở trên bằng kết nối im lặng.
    let per_ip = per_ip::PerIp::new(max_per_ip, trusted_proxies);
    // Hai kênh `watch` dùng như chuông (cách `axum::serve` làm): `stop` — bên nhận bị bỏ khi bắt đầu
    // tắt, mỗi kết nối thấy `closed()` thì đóng êm; `alive` — mỗi kết nối giữ một bên nhận, bỏ khi
    // xong, nên `closed()` của bên gửi là "mọi kết nối đã xong".
    let (stop_tx, stop_rx) = watch::channel(());
    let (alive_tx, alive_rx) = watch::channel(());
    let mut http1 = hyper::server::conn::http1::Builder::new();
    http1
        .timer(TokioTimer::new())
        .header_read_timeout(header_timeout)
        .max_buf_size(HTTP1_MAX_BUF_SIZE);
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
        .max_header_list_size(HTTP2_MAX_HEADER_LIST_SIZE)
        .initial_stream_window_size(HTTP2_STREAM_WINDOW)
        .initial_connection_window_size(HTTP2_CONNECTION_WINDOW)
        .max_concurrent_streams(HTTP2_MAX_STREAMS)
        .max_send_buf_size(HTTP2_MAX_SEND_BUF);
    let builders = if http2 { Builders::Auto(builder) } else { Builders::Http1(http1) };
    // Không bật WebSocket qua HTTP/2 (RFC 8441, `enable_connect_protocol`): core không có WebSocket, và stream đã
    // nâng cấp không gửi thân response nên bị coi là nằm không và bị cắt. WebSocket qua HTTP/1 (`Upgrade`) vẫn chạy —
    // trình duyệt tự dùng cách này khi máy chủ không khai RFC 8441.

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
                // Mạng nguồn đã đủ kết nối: đóng ngay (bỏ `stream`), trả vé chung, không đọc byte nào.
                let slot = match &per_ip {
                    Some(per_ip) => match per_ip.take(remote.ip()) {
                        Ok(slot) => slot,
                        Err(()) => {
                            metrics::counter!("http_connections_refused_total").increment(1);
                            tracing::debug!(
                                "a connection was refused: its address is at AUTOXIDE_HTTP_MAX_CONNECTIONS_PER_IP"
                            );
                            continue;
                        }
                    },
                    None => None,
                };
                // `TCP_NODELAY`: gửi ngay từng mảnh của câu trả lời. Không bật thì header và thân
                // (vd file tải xuống) gửi thành hai mảnh vướng thuật toán Nagle + delayed ACK của
                // TCP, mỗi request chờ thêm ~40 ms dù máy chủ rảnh (đo được khi chạy tải).
                if let Err(error) = stream.set_nodelay(true) {
                    tracing::warn!(error = %error, "cannot set TCP_NODELAY on a connection");
                }
                #[cfg(any(target_os = "linux", target_os = "android"))]
                if let Err(error) = socket2::SockRef::from(&stream).set_tcp_notsent_lowat(UNSENT_MAX) {
                    // Không có thì mạng rất chậm có thể bị cắt giữa một lần tải lớn; mọi thứ khác như thường.
                    tracing::debug!(error = %error, "cannot set TCP_NOTSENT_LOWAT on a connection");
                }
                let router = router.clone();
                // Handler đang chạy và lần gần nhất thân response gửi được dữ liệu trên kết nối này, để đóng kết nối
                // nằm không hay bị client bỏ đọc — xem `idle` bên dưới.
                let activity = std::sync::Arc::new(Activity::new());
                let watched = activity.clone();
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
                        // Handler xong (`busy` bỏ ở đây); từ giờ thân response tự báo tiến triển.
                        let activity = busy.finish();
                        Ok::<_, Infallible>(response.map(|body| Body::new(Tracked { body, rest: bytes::Bytes::new(), given: 0, activity })))
                    }
                });
                let builders = builders.clone();
                let stop_tx = stop_tx.clone();
                let alive_rx = alive_rx.clone();
                tokio::spawn(async move {
                    // Kết nối chưa gửi byte nào: hyper-util còn chờ byte đầu để biết HTTP/1 hay HTTP/2, và
                    // timeout đọc header của hyper chưa chạy, nên kết nối im lặng nằm đó mãi. Chờ byte
                    // đầu tối đa `first_byte_timeout` (ngắn hơn timeout đọc header: kết nối im lặng giữ một chỗ của
                    // giới hạn kết nối mà không tốn gì của client); không có (hay client đã đóng), hoặc máy chủ bắt đầu tắt, thì
                    // bỏ kết nối — không để kết nối im lặng giữ graceful shutdown.
                    let arrived = tokio::select! {
                        arrived = first_bytes_arrive(&stream, first_byte_timeout) => arrived,
                        () = stop_tx.closed() => false,
                    };
                    if !arrived {
                        drop(alive_rx);
                        return;
                    }
                    // Vé và chỗ theo mạng nguồn đi cùng socket (`Counted`), không cùng task này: nâng cấp lên WebSocket thì hyper trao
                    // chính socket cho task của WebSocket, vé vẫn giữ tới khi socket đóng.
                    let stream = Counted { stream, _permit: permit, _slot: slot };
                    let io = TokioIo::new(stream);
                    // Hai kiểu kết nối khác nhau của hyper, cùng một vòng phục vụ (`drive`): tự nhận HTTP/1 hay HTTP/2,
                    // hay chỉ HTTP/1.1 (`AUTOXIDE_HTTP_HTTP2=false`) — `http1_only` của hyper-util không áp cho kết nối
                    // có nâng cấp (WebSocket), nên chỉ HTTP/1.1 dùng thẳng builder HTTP/1 của hyper.
                    match &builders {
                        Builders::Auto(builder) => {
                            let connection = builder.serve_connection_with_upgrades(io, service);
                            drive(
                                std::pin::pin!(connection),
                                |c| c.graceful_shutdown(),
                                &stop_tx,
                                &watched,
                                header_timeout,
                            )
                            .await;
                        }
                        Builders::Http1(builder) => {
                            let connection = builder.serve_connection(io, service).with_upgrades();
                            drive(
                                std::pin::pin!(connection),
                                |c| c.graceful_shutdown(),
                                &stop_tx,
                                &watched,
                                header_timeout,
                            )
                            .await;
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

// Phục vụ một kết nối tới khi xong: đóng êm khi máy chủ bắt đầu tắt, hay khi kết nối nằm không (xem `idle`).
// `shutdown` là `graceful_shutdown` của đúng kiểu kết nối (hyper không có trait chung cho kết nối có nâng cấp).
async fn drive<C, E>(
    mut connection: Pin<&mut C>,
    shutdown: impl Fn(Pin<&mut C>),
    stop_tx: &watch::Sender<()>,
    watched: &Activity,
    header_timeout: Duration,
) where
    C: Future<Output = Result<(), E>>,
    E: std::fmt::Display,
{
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
                shutdown(connection.as_mut());
            }
            // HTTP/2 không tự đóng kết nối nằm không (chỉ trả PING), và thân response mà client không
            // đọc (cửa sổ HTTP/2 bằng 0, HTTP/1 đọc chậm) treo cả hai bản: kết nối nằm mãi, giữ một chỗ
            // của giới hạn kết nối. Không handler nào chạy và không thân nào gửi được dữ liệu quá
            // `header_timeout` thì đóng êm (GOAWAY); vẫn vậy thêm một lần nữa thì cắt hẳn.
            () = idle(watched, header_timeout, closing), if !stopped || closing => {
                if closing {
                    break;
                }
                stopped = true;
                closing = true;
                watched.touch();
                shutdown(connection.as_mut());
            }
        }
    }
}

// Builder của kết nối: tự nhận HTTP/1 hay HTTP/2, hay chỉ HTTP/1.1.
#[derive(Clone)]
enum Builders {
    Auto(Builder<TokioExecutor>),
    Http1(hyper::server::conn::http1::Builder),
}

// Socket kèm vé của giới hạn số kết nối: vé trả lại khi đối tượng này bị bỏ, tức khi socket đóng — kể cả
// socket đã nâng cấp lên WebSocket, vì hyper chuyển chính đối tượng này sang task của WebSocket. Các hàm đọc /
// ghi chỉ chuyển tiếp cho `TcpStream` (nó là `Unpin`, nên lấy `&mut` qua `Pin::get_mut` là an toàn, không `unsafe`).
struct Counted {
    stream: TcpStream,
    _permit: Option<OwnedSemaphorePermit>,
    _slot: Option<per_ip::Slot>,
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

// Hoạt động của một kết nối: số handler đang chạy và thời điểm (mili giây từ lúc mở) lần gần nhất có tiến triển —
// handler bắt đầu / xong, hay thân response gửi được một khung. Biến nguyên tử (atomic) thay vì kênh: thân response
// báo tiến triển ở mỗi khung, rẻ hơn đánh thức task của kết nối mỗi lần; `idle` tự xem lại khi tới hạn.
struct Activity {
    opened: tokio::time::Instant,
    running: AtomicUsize,
    last: AtomicU64,
    // Kết nối đã có một thân lớn (`LARGE_BODY`).
    large: AtomicBool,
}

impl Activity {
    fn new() -> Self {
        Activity {
            opened: tokio::time::Instant::now(),
            running: AtomicUsize::new(0),
            last: AtomicU64::new(0),
            large: AtomicBool::new(false),
        }
    }

    fn touch(&self) {
        let now = u64::try_from(self.opened.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last.store(now, Ordering::Relaxed);
    }

    // Không tiến triển bao lâu thì coi là nằm không.
    fn patience(&self, timeout: Duration) -> Duration {
        if self.large.load(Ordering::Relaxed) { timeout.saturating_mul(PATIENCE) } else { timeout }
    }

    // Đã bao lâu không có tiến triển.
    fn quiet_for(&self) -> Duration {
        let last = Duration::from_millis(self.last.load(Ordering::Relaxed));
        self.opened.elapsed().saturating_sub(last)
    }
}

// Một handler đang chạy: đếm lên khi tạo, đếm xuống khi bỏ (handler trả response, hay request bị huỷ giữa chừng).
struct Busy(Arc<Activity>);

impl Busy {
    fn start(activity: &Arc<Activity>) -> Self {
        activity.running.fetch_add(1, Ordering::Relaxed);
        activity.touch();
        Busy(activity.clone())
    }

    // Handler xong: trả lại `Activity` cho thân response dùng tiếp (`Drop` đếm xuống).
    fn finish(self) -> Arc<Activity> {
        self.0.clone()
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        // Mỗi `Busy` đếm lên đúng một lần khi tạo, nên không bao giờ xuống dưới 0.
        self.0.running.fetch_sub(1, Ordering::Relaxed);
        self.0.touch();
    }
}

// Thân response báo tiến triển mỗi khi gửi được một khung. hyper chỉ lấy khung kế khi còn chỗ gửi (cửa sổ HTTP/2, bộ
// đệm ghi HTTP/1), nên client không đọc thì thân đứng yên và kết nối bị coi là nằm không; tải file dài hay stream
// event (có comment giữ kết nối) vẫn tiến triển nên không bị cắt. Chỉ chuyển tiếp cho `Body` (là `Unpin`, nên
// `get_mut` an toàn).
struct Tracked {
    body: Body,
    // Phần chưa gửi của một mảnh lớn.
    rest: bytes::Bytes,
    // Số byte đã đưa ra.
    given: usize,
    activity: Arc<Activity>,
}

// Mảnh lớn được cắt nhỏ trước khi gửi: một mảnh chỉ tính là tiến triển khi được lấy, nên mảnh vài trăm KiB (nguồn S3 hay
// đưa) làm mạng chậm mà vẫn nhận đều bị coi là bỏ đọc. Đi cùng `UNSENT_MAX`: không có nó thì hệ điều hành nhận trước cả MB.
const LARGEST_PIECE: usize = 32 * 1024;
// Số byte chưa gửi hệ điều hành được giữ cho một kết nối (`TCP_NOTSENT_LOWAT`). Mặc định bộ đệm gửi tự lớn tới vài MB: máy
// chủ đổ đầy nó trong nháy mắt rồi không thấy tiến triển nào trong nhiều phút trên mạng chậm. Chỉ giới hạn phần CHƯA gửi;
// phần đang bay trên mạng vẫn tự lớn theo đường truyền, nên mạng nhanh không chậm đi.
#[cfg(any(target_os = "linux", target_os = "android"))]
const UNSENT_MAX: u32 = 64 * 1024;
// Thân đã đưa ra chừng này byte là một lần tải lớn: trên mạng rất chậm, phần đã đưa còn nằm nhiều chục giây ở bộ đệm của
// hyper và của hệ điều hành (kể cả phần đang bay) trước khi có chỗ cho mảnh kế. Từ đó kết nối được chờ lâu gấp `PATIENCE`
// trước khi bị coi là bỏ đọc: 120 giây đủ cho vài trăm KiB ở 2 KiB/giây.
const LARGE_BODY: usize = 64 * 1024;
const PATIENCE: u32 = 4;

impl axum::body::HttpBody for Tracked {
    type Data = bytes::Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        if this.rest.is_empty() {
            let frame = match std::task::ready!(Pin::new(&mut this.body).poll_frame(cx)) {
                Some(Ok(frame)) => frame,
                other => {
                    this.activity.touch();
                    return Poll::Ready(other);
                }
            };
            match frame.into_data() {
                Ok(data) => this.rest = data,
                // Trailer: gửi nguyên.
                Err(frame) => {
                    this.activity.touch();
                    return Poll::Ready(Some(Ok(frame)));
                }
            }
        }
        this.activity.touch();
        let piece = this.rest.split_to(this.rest.len().min(LARGEST_PIECE));
        this.given = this.given.saturating_add(piece.len());
        if this.given >= LARGE_BODY {
            this.activity.large.store(true, Ordering::Relaxed);
        }
        Poll::Ready(Some(Ok(hyper::body::Frame::data(piece))))
    }

    fn is_end_stream(&self) -> bool {
        self.rest.is_empty() && self.body.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        let left = self.rest.len() as u64;
        let inner = self.body.size_hint();
        let mut hint = hyper::body::SizeHint::new();
        // Cận trên đặt trước: `set_lower` đòi không vượt cận trên.
        if let Some(upper) = inner.upper() {
            hint.set_upper(upper.saturating_add(left));
        }
        hint.set_lower(inner.lower().saturating_add(left));
        hint
    }
}

// Xong khi kết nối không có handler nào chạy và không có tiến triển suốt `timeout`. Không có kênh báo, nên ngủ tới
// hạn rồi xem lại (handler đang chạy thì xem lại sau một `timeout`).
// `closing`: đã báo đóng êm, không chờ thêm cho lần tải lớn nữa.
async fn idle(activity: &Activity, timeout: Duration, closing: bool) {
    loop {
        // Tính lại mỗi vòng: thân có thể vừa thành lớn.
        let timeout = if closing { timeout } else { activity.patience(timeout) };
        let quiet = activity.quiet_for();
        let running = activity.running.load(Ordering::Relaxed) > 0;
        if !running && quiet >= timeout {
            return;
        }
        let wait = if running { timeout } else { timeout.saturating_sub(quiet) };
        tokio::time::sleep(wait).await;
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

mod per_ip;

// Test của máy chủ (timeout, giới hạn kết nối, HTTP/2, tắt êm): file riêng cho `server.rs` ngắn.
#[cfg(test)]
mod tests;
