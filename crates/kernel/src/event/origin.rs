//! Where the request that recorded an event came from ([`RequestOrigin`]): the HTTP layer (REST, GraphQL, MCP)
//! sets it for the whole handling of each request, [`Outbox::record`](super::Outbox::record) stores it with the event,
//! and the dispatcher hands it back in [`Delivered::origin`](super::Delivered::origin).

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::net::IpAddr;
use std::sync::{OnceLock, PoisonError, RwLock};

/// Longest request id stored with an event (column `request_id`); a longer one is cut.
pub(crate) const MAX_REQUEST_ID: usize = 64;

/// The request that caused an event: its id (`x-request-id`), and the client's IP address and source port as the
/// server resolved them (behind trusted proxies, per `AUTOXIDE_HTTP_CLIENT_IP_HEADER` /
/// `AUTOXIDE_HTTP_TRUSTED_PROXIES`). Events recorded outside a request (a background job, a CLI command, another
/// event's handler) have none.
///
/// The address and port are personal data: a receiver that keeps them (the audit log) keeps them only as long as it
/// must, and never sends them to a third party.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RequestOrigin {
    /// The request id (`x-request-id`), at most 64 characters: the client's own when it sent a valid one, so it links
    /// the event to the request's log lines but proves nothing by itself.
    pub request_id: String,
    /// The client's IP address; `None` when unknown.
    pub client_ip: Option<IpAddr>,
    /// The client's source port: the connection's port when the client connected directly; behind proxies, the port
    /// in the same header element that gave the address (`Forwarded: for="<ip>:<port>"` with
    /// `AUTOXIDE_HTTP_CLIENT_IP_HEADER=Forwarded`, or an `X-Forwarded-For` element `<ip>:<port>`); `None` otherwise.
    pub client_port: Option<u16>,
}

impl RequestOrigin {
    /// The origin of request `request_id` (cut to 64 characters) from `client_ip`, `client_port`.
    pub fn new(
        request_id: impl Into<String>,
        client_ip: Option<IpAddr>,
        client_port: Option<u16>,
    ) -> Self {
        let mut request_id = request_id.into();
        // Cắt theo ký tự, không cắt giữa một ký tự nhiều byte (id do client gửi chỉ có ASCII, nhưng hàm này công khai).
        if let Some((end, _)) = request_id.char_indices().nth(MAX_REQUEST_ID) {
            request_id.truncate(end);
        }
        RequestOrigin { request_id, client_ip: client_ip.map(|ip| ip.to_canonical()), client_port }
    }
}

tokio::task_local! {
    // Nguồn của request đang xử lý. `task_local`: gắn vào task xử lý request (đi theo cả khi đổi thread giữa các
    // `await`), không lọt sang task khác — job, bộ phát event chạy ở task riêng nên không có nguồn.
    static CURRENT: RequestOrigin;
}

/// Runs `future` with `origin` as the current request's origin. An inner call of the same request (a GraphQL field,
/// a command of a sync batch) keeps the outer origin: the outer request is the one the client sent.
pub(crate) async fn scope<F: Future>(origin: RequestOrigin, future: F) -> F::Output {
    if current().is_some() { future.await } else { CURRENT.scope(origin, future).await }
}

/// The origin of the request being handled, if any.
pub(crate) fn current() -> Option<RequestOrigin> {
    CURRENT.try_with(Clone::clone).ok()
}

/// `future` with the current origin, to run in a task of its own that still acts for the request (a write command
/// the idempotency layer detaches).
pub(crate) fn carry<F: Future>(future: F) -> impl Future<Output = F::Output> {
    let origin = current();
    async move {
        match origin {
            Some(origin) => CURRENT.scope(origin, future).await,
            None => future.await,
        }
    }
}

// Sổ cột → các bảng event có cột đó, cho các cột do bước nâng cấp bảng phụ thêm; đọc từ schema thật ở
// `Modules::check_records` (sau migration), chỉ thêm. Bước `h…` thêm cột ngay sau lần tạo bảng ĐẦU TIÊN; module (có thể ở
// repo khác) bỏ rồi tạo lại bảng event ở migration sau thì bảng mới không có cột — kernel khi đó không ghi, không đọc
// chúng: không làm hỏng việc giao event, chỉ mất nguồn request và dấu "qua MCP" (như `traceparent`).
type Tables = BTreeMap<&'static str, BTreeSet<String>>;

static ADDED_COLUMNS: OnceLock<RwLock<Tables>> = OnceLock::new();

// `client_port` là cột cuối bước `h0002` thêm: có nó thì có đủ ba cột nguồn.
const MARKERS: [&str; 2] = [super::migration::CLIENT_PORT, super::migration::VIA_MCP];

fn added_columns() -> &'static RwLock<Tables> {
    ADDED_COLUMNS.get_or_init(|| RwLock::new(Tables::new()))
}

fn carries(table: &str, column: &str) -> bool {
    let known = added_columns().read().unwrap_or_else(PoisonError::into_inner);
    known.get(column).is_some_and(|tables| tables.contains(table))
}

/// Whether the event table `table` has the origin columns (per the live schema read at startup).
pub(crate) fn carries_origin(table: &str) -> bool {
    carries(table, super::migration::CLIENT_PORT)
}

/// Whether the event table `table` has the "through MCP" column (per the live schema read at startup).
pub(crate) fn carries_via_mcp(table: &str) -> bool {
    carries(table, super::migration::VIA_MCP)
}

/// Registers every event table of the live schema of `database` that has the columns added by helper upgrades
/// (request origin, "through MCP"). Called by `Modules::check_records`, after the migrations.
pub(crate) async fn register_live_columns(
    database: &crate::database::Database,
) -> Result<(), String> {
    use sea_orm::ConnectionTrait as _;
    // Database chính (`fresh_connection`), không pool đọc: bản sao đọc trễ chưa có cột vừa thêm, mà sổ chỉ đọc một lần.
    let connection = database.fresh_connection();
    let backend = connection.get_database_backend();
    for column in MARKERS {
        // Tên cột là hằng của kernel, không do người dùng nhập.
        let sql = match backend {
            sea_orm::DbBackend::Postgres => format!(
                "SELECT table_name::text AS name FROM information_schema.columns \
                 WHERE table_schema = current_schema() AND column_name = '{column}'"
            ),
            _ => format!(
                "SELECT m.name AS name FROM sqlite_master m JOIN pragma_table_info(m.name) p \
                 WHERE m.type = 'table' AND p.name = '{column}'"
            ),
        };
        let rows = connection
            .query_all_raw(crate::database::statement(backend, &sql, Vec::<sea_orm::Value>::new()))
            .await
            .map_err(|error| error.to_string())?;
        let mut known = added_columns().write().unwrap_or_else(PoisonError::into_inner);
        for row in &rows {
            let name: String = row.try_get("", "name").map_err(|error| error.to_string())?;
            if name.ends_with("_events") {
                known.entry(column).or_default().insert(name);
            }
        }
    }
    Ok(())
}

/// The request that recorded an event, from the three origin columns of its row; `None` when it has no request id
/// (or the table has no such column). An address or port that does not read back (a row changed by hand) is left out
/// rather than failing the delivery.
pub(crate) fn read(
    row: &sea_orm::QueryResult,
) -> Result<Option<RequestOrigin>, crate::error::Error> {
    use super::migration::{CLIENT_IP, CLIENT_PORT, REQUEST_ID};
    let Ok(Some(request_id)) = row.try_get::<Option<String>>("", REQUEST_ID) else {
        return Ok(None);
    };
    let client_ip =
        row.try_get::<Option<String>>("", CLIENT_IP)?.and_then(|ip| ip.parse::<IpAddr>().ok());
    let client_port =
        row.try_get::<Option<i32>>("", CLIENT_PORT)?.and_then(|port| u16::try_from(port).ok());
    Ok(Some(RequestOrigin::new(request_id, client_ip, client_port)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cat_request_id_dai() {
        let origin = RequestOrigin::new("a".repeat(100), None, None);
        assert_eq!(origin.request_id.len(), MAX_REQUEST_ID);
        let mapped: IpAddr = "::ffff:203.0.113.9".parse().unwrap();
        let origin = RequestOrigin::new("ổn", Some(mapped), Some(4711));
        assert_eq!(origin.request_id, "ổn");
        assert_eq!(origin.client_ip, Some("203.0.113.9".parse().unwrap()));
    }

    // Bảng event bị tạo lại sau `h0002` (thiếu cột nguồn): không vào sổ, nên outbox / bộ phát không đụng ba cột đó.
    #[tokio::test]
    async fn so_bang_chi_gom_bang_event_co_cot_nguon() {
        use sea_orm::ConnectionTrait as _;
        autoxide_testkit::TestDatabase::run(async |test| {
            let source = crate::config::ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let mut reader = crate::config::ConfigReader::new(&source);
            let config = crate::config::DatabaseConfig::read(&mut reader);
            let database = crate::database::Database::connect(&reader.finish(config).unwrap().0)
                .await
                .unwrap();
            for sql in [
                "CREATE TABLE origin_absent_events (id INTEGER)",
                "CREATE TABLE origin_present_events (id INTEGER, request_id VARCHAR(64), \
                 client_ip VARCHAR(45), client_port INTEGER)",
                "CREATE TABLE origin_other (client_port INTEGER)",
                "CREATE TABLE channel_present_events (id INTEGER, actor_via_mcp BOOLEAN)",
            ] {
                database.write().execute_unprepared(sql).await.unwrap();
            }
            register_live_columns(&database).await.unwrap();
            assert!(carries_origin("origin_present_events"));
            assert!(!carries_origin("origin_absent_events"));
            assert!(!carries_origin("origin_other"));
            assert!(carries_via_mcp("channel_present_events"));
            assert!(!carries_via_mcp("origin_present_events"));
            assert!(!carries_origin("channel_present_events"));
            database.close().await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn nguon_giu_ben_ngoai_va_di_theo_task_tach() {
        assert_eq!(current(), None);
        let outer = RequestOrigin::new("outer", None, Some(1));
        let (inner, carried, plain) = scope(outer.clone(), async {
            let inner = scope(RequestOrigin::new("inner", None, None), async { current() }).await;
            let carried = tokio::spawn(carry(async { current() })).await.unwrap();
            let plain = tokio::spawn(async { current() }).await.unwrap();
            (inner, carried, plain)
        })
        .await;
        assert_eq!(inner, Some(outer.clone()));
        assert_eq!(carried, Some(outer));
        assert_eq!(plain, None);
    }
}
