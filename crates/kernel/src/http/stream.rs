//! `GET /api/v1/kernel/events/stream`: Server-Sent Events of the events the caller may
//! see. The logic is in [`StreamHub`](crate::event::StreamHub); the handler only takes input, calls the hub
//! and builds the response.
//!
//! The shared timeout layer does not cut the stream: it only waits until the handler returns the response
//! (headers); the stream body flows afterwards. Graceful shutdown closes streams through
//! `StreamHub::close`.

use std::convert::Infallible;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::HeaderValue;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt as _;
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::access::Principal;
use crate::error::Error;
use crate::event::StreamHub;
use crate::event::stream::{Frame, Holder, disabled, parse_last_event_id};
use crate::tenancy::TenantContext;

/// Sends `: ping` this often: so proxies do not close a "silent" connection and the client knows the
/// connection is alive.
const PING: Duration = Duration::from_secs(15);
/// The client reconnects after this long when the connection is lost (SSE `retry:`).
const RETRY: Duration = Duration::from_secs(3);

pub(crate) fn routes(hub: StreamHub) -> OpenApiRouter {
    OpenApiRouter::new().routes(routes!(stream_events)).with_state(hub)
}

/// What to stream.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct StreamQuery {
    /// Event names, comma-separated: `module.event`, or `module.*` for every streamable event of
    /// the module you may see. The module catalog lists each event's `stream_permission`.
    #[param(example = "notes.note_created,organizations.*")]
    names: String,
    /// Resume after this event id, for clients that cannot set the `Last-Event-ID` header.
    last_event_id: Option<String>,
}

/// Stream events in real time (Server-Sent Events).
///
/// Requires sign-in, and for each event the permission its module declares (see
/// `stream_permission` in `GET /api/v1/kernel/modules`): the same permission as reading the record
/// over REST. Only events of your tenant are sent; with a permission narrower than the whole
/// tenant you receive only the events you caused yourself, and through an API key bound to an
/// organization unit only events about a unit of its branch. Events marked `stream_audience` also
/// reach, without the permission, the users they name (e.g. the end user and the assigned agent of
/// a conversation). Events marked `stream_recipient` (e.g. `notifications.inbox_received`) need no
/// permission and reach only the person they are for: you receive your own, never anyone else's.
/// Only events a module declares streamable are sent — never raw table changes.
///
/// Each event is one frame: `id: <event id>`, `event: <event name>`, `data: {"id", "name",
/// "occurred_at", "subject", "actor_kind", "payload"}`. A `: ping` comment comes every 15 s.
/// Delivery is **at least once**: after a reconnect you may receive an event again — skip ids you
/// already have. Reconnect with the `Last-Event-ID` header (browsers' `EventSource` does it for
/// you) or `last_event_id` to receive what you missed; events are kept 7 days, and when the id is
/// older — or is not an event you may see — the stream sends `event: reset` first: reload your
/// data over REST. The server closes a stream after 30 minutes and when it shuts down; reconnect
/// the same way. Every `AUTOXIDE_EVENTS_RECHECK_SECONDS` (10 s by default) the server checks your
/// credentials and permissions again: when your token was revoked or your account locked, or you
/// may receive none of the named events any more, it closes the stream (reconnecting then answers
/// 401 or 403) without sending what was still waiting; when your permissions narrowed, it stops
/// sending what you may no longer see. When the server itself cannot check (database trouble), it
/// keeps your last permissions through at most two failed checks in a row and closes the stream at
/// the third. When you missed more than 10000 events (1000 when you fell behind while
/// connected), you receive what was read up to there,
/// then `event: reset`. A client that reads nothing for
/// `AUTOXIDE_EVENTS_STREAM_SLOW_CLIENT_SECONDS` (30 s by default) while events wait for it is cut
/// off with `event: closed` (`data` holds `code` `kernel.stream_slow_client` and `message`);
/// reconnect with your last id. Disabled unless the server sets `AUTOXIDE_EVENTS_STREAM=true`.
#[utoipa::path(
    get,
    path = "/events/stream",
    operation_id = "stream_events",
    // Permission tuỳ event được nêu (`stream_permission` của từng event): ai đăng nhập cũng gọi được.
    extensions(("x-permissions" = json!([]))),
    security(("bearer" = [])),
    params(
        StreamQuery,
        ("Last-Event-ID" = Option<String>, Header, description = "The `id` of the last event you received; the stream resumes after it."),
    ),
    responses(
        (status = 200, description = "The stream, as `text/event-stream`; it stays open.", content_type = "text/event-stream", body = String),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = crate::response::Problem),
        (status = 403, description = "You may not receive an event you named (code `permission_denied`, naming the permission), or any of them.", body = crate::response::Problem),
        (status = 404, description = "Streaming is disabled on this server; code `kernel.stream_disabled`.", body = crate::response::Problem),
        (status = 422, description = "An event does not exist or is not streamable (code `kernel.stream_unknown_event`), or `names` / `last_event_id` is invalid (see `errors`).", body = crate::response::Problem),
        (status = 429, description = "Too many streams are open (for you or this API key, for your tenant, or on this server — end users and staff have separate limits); code `kernel.stream_too_many`.", body = crate::response::Problem),
        (status = 503, description = "The server is shutting down; connect again; code `shutting_down`.", body = crate::response::Problem),
    )
)]
async fn stream_events(
    State(hub): State<StreamHub>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<StreamQuery>,
    parts: axum::http::request::Parts,
) -> Result<Response, Error> {
    if !hub.enabled() {
        return Err(disabled());
    }
    let filter = hub.filter(&tenant, &principal, &query.names).await?;
    let headers = &parts.headers;
    let header = headers.get("last-event-id").and_then(|value| value.to_str().ok());
    let last = header
        .or(query.last_event_id.as_deref())
        .filter(|raw| !raw.trim().is_empty())
        .map(parse_last_event_id)
        .transpose()?;
    let recheck = recheck(hub.clone(), tenant.clone(), parts.clone(), query.names.clone());
    let receiver = hub.open(&tenant, Holder::of(&principal), filter, last, recheck)?;
    // Khung đầu tiên đặt `retry:`; mỗi event một khung `id` / `event` / `data`.
    let first =
        futures_util::stream::once(async { Ok(Event::default().retry(RETRY).comment("open")) });
    let frames = futures_util::stream::unfold(receiver, |mut receiver| async move {
        let frame = receiver.recv().await?;
        Some((Ok::<Event, Infallible>(sse_event(&frame)), receiver))
    });
    let sse =
        Sse::new(first.chain(frames)).keep_alive(KeepAlive::new().interval(PING).text("ping"));
    let mut response = sse.into_response();
    // Nginx và một số proxy đệm thân response: tắt để event tới ngay.
    response.headers_mut().insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(response)
}

/// Re-evaluates the caller of an open stream (`AUTOXIDE_EVENTS_RECHECK_SECONDS`): authenticates the request again and
/// rebuilds the filter — a revoked token or locked account closes the stream, changed permissions or membership
/// conditions change what it sends.
fn recheck(
    hub: StreamHub,
    tenant: TenantContext,
    parts: axum::http::request::Parts,
    names: String,
) -> crate::event::stream::Recheck {
    Box::new(move || {
        let (hub, tenant, parts, names) =
            (hub.clone(), tenant.clone(), parts.clone(), names.clone());
        Box::pin(async move {
            let principal = crate::tenancy::request::authenticate_again(&parts).await?;
            hub.filter(&tenant, &principal, &names).await
        })
    })
}

/// Why a stream was cut off: the client took no frame for `AUTOXIDE_EVENTS_STREAM_SLOW_CLIENT_SECONDS`.
fn too_slow() -> Error {
    Error::unavailable(
        "kernel.stream_slow_client",
        "The stream was closed because your client did not read events fast enough. Reconnect with \
         `Last-Event-ID` set to the last event you received.",
    )
}

fn sse_event(frame: &Frame) -> Event {
    match frame {
        Frame::Event(event) => {
            let data = serde_json::to_string(event.as_ref()).unwrap_or_else(|_| "{}".to_owned());
            Event::default().id(event.id.to_string()).event(event.name.clone()).data(data)
        }
        Frame::Reset => Event::default().event("reset").data("{}"),
        // Khung cuối trước khi máy chủ đóng stream của client đọc quá chậm.
        Frame::TooSlow => {
            let error = too_slow();
            let data = serde_json::json!({ "code": error.code(), "message": error.message() });
            Event::default().event("closed").data(data.to_string())
        }
    }
}
