//! `GET /api/v1/kernel/events/ws` (step 69 P3): real-time events over WebSocket, for
//! apps that need two-way communication (chat, delivery person location). Shares the [`StreamHub`] and the
//! permission filter of SSE: the same events, the same permissions, the same reconnection
//! (`last_event_id`), the same connection limit - one WebSocket session is one connection no matter how many
//! times its subscriptions change.
//!
//! The client can send only CONTROL COMMANDS: subscribe / unsubscribe to events, acknowledge receipt, join /
//! leave a topic and report "typing" (ephemeral signals, not stored - [`crate::event::signals`]). Writing
//! data still goes through REST: one way to do each thing.
//!
//! Authentication is like REST at the handshake; after that, every `AUTOXIDE_EVENTS_RECHECK_SECONDS`
//! seconds the credentials and permissions are re-checked, as for SSE: if the token was revoked or has expired or
//! the account is locked the server closes with code 4401; when no named event may be received any more, with
//! 4403; when permissions changed otherwise, the stream continues with the new filter. Each joined topic is asked
//! again too: a topic the caller may no longer be in is left (an error, then `left`; the others see `offline`).

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc};
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::Principal;
use crate::error::{Error, ErrorKind};
use crate::event::StreamHub;
use crate::event::signals::SignalTopicsSlot;
use crate::event::stream::{Frame, StreamedEvent, Ticket, disabled, parse_last_event_id};
use crate::tenancy::TenantContext;

/// Close code: the credentials are no longer usable (token expired, account locked...).
const CLOSE_UNAUTHENTICATED: u16 = 4401;
/// Close code: no permission remains to see any subscribed event.
const CLOSE_FORBIDDEN: u16 = 4403;
/// Standard close code (RFC 6455): the server is restarting / shutting down - reconnect, another server
/// answers.
const CLOSE_RESTART: u16 = 1012;
/// A client message body is at most this many bytes.
const MAX_MESSAGE_BYTES: usize = 16 * 1024;
/// A connection may report "typing" on a topic at most once in this interval; more frequent reports are
/// dropped.
const TYPING_EVERY: Duration = Duration::from_secs(2);
/// Least time between two subscription changes that open a new hub stream: each one reads the missed events back
/// from the database, so a client sending `subscribe` / `unsubscribe` in a loop waits instead of making
/// the server read the backlog again and again.
const RESUBSCRIBE_EVERY: Duration = Duration::from_secs(1);
/// Sent events are remembered this long so they are not resent when subscriptions change.
const REMEMBER_SENT: Duration = Duration::from_secs(60);
/// A connection may join at most this many topics.
const MAX_TOPICS: usize = 20;

/// Shared state of the endpoint.
pub(crate) struct WsState {
    hub: StreamHub,
    topics: SignalTopicsSlot,
    /// Ephemeral signals between connections of this process.
    signals: broadcast::Sender<Arc<Signal>>,
    /// Who is on which topic: (tenant, topic) -> connection -> user.
    present: Mutex<HashMap<(Uuid, String), HashMap<Uuid, Uuid>>>,
}

pub(crate) fn routes(hub: StreamHub, topics: SignalTopicsSlot) -> OpenApiRouter {
    let (signals, _) = broadcast::channel(1024);
    let state = Arc::new(WsState { hub, topics, signals, present: Mutex::new(HashMap::new()) });
    OpenApiRouter::new().routes(routes!(events_ws)).with_state(state)
}

/// What to receive first.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct WsQuery {
    /// Event names, comma-separated: `module.event`, or `module.*` for every streamable event of
    /// the module you may see. Change them later with `subscribe` / `unsubscribe` messages.
    #[param(example = "content.entry_published,comments.*")]
    names: String,
    /// Resume after this event id: the `id` of the last event you received.
    last_event_id: Option<String>,
}

/// Receive events and send live signals over a WebSocket.
///
/// The two-way companion of `GET /api/v1/kernel/events/stream` (Server-Sent Events, still the
/// choice for browsers): the same events, permissions and resuming. Sign in as for REST (a bearer
/// token or an API key in `Authorization`); the handshake answers the same errors as the event
/// stream. Every message is a JSON text frame.
///
/// From the server: `{"type": "event", "event": {"id", "name", "occurred_at", "subject",
/// "actor_kind", "payload"}}`; `{"type": "reset"}` (what you missed is no longer kept: reload your
/// data over REST); `{"type": "subscribed", "names": […]}`; `{"type": "joined", "topic", "online":
/// [user ids]}`, `{"type": "left", "topic"}`; `{"type": "signal", "topic", "user_id", "signal":
/// "online" | "offline" | "typing"}`; `{"type": "pong"}`; `{"type": "error", "code", "message"}`.
///
/// From you — control messages only; writing data stays with REST: `{"type": "subscribe" |
/// "unsubscribe", "names": "a.b,c.*"}`, `{"type": "ack", "id"}` (the last event you processed),
/// `{"type": "join" | "leave" | "typing", "topic": "<kind>:<id>"}` (live signals in a topic a module
/// opens, e.g. a conversation; not stored), `{"type": "ping"}`.
///
/// Delivery is at least once: skip event ids you already have. Close codes: `4401` your
/// credentials no longer hold (token expired: sign in and reconnect), `4403` you may no longer
/// receive any event you named, `1012` the server restarts (reconnect with `last_event_id`).
/// Disabled unless the server sets `AUTOXIDE_EVENTS_STREAM=true`.
#[utoipa::path(
    get,
    path = "/events/ws",
    operation_id = "events_websocket",
    // Permission tuỳ event được nêu (`stream_permission` của từng event), như SSE.
    extensions(("x-permissions" = json!([]))),
    security(("bearer" = [])),
    params(WsQuery),
    responses(
        (status = 101, description = "Switched to the WebSocket protocol."),
        (status = 400, description = "Not a WebSocket handshake; code `bad_request`.", body = crate::response::Problem),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = crate::response::Problem),
        (status = 403, description = "You may not receive an event you named (code `permission_denied`, naming the permission), or any of them; or the page's `Origin` is neither listed in AUTOXIDE_HTTP_CORS_ORIGINS nor a verified domain of a tenant (code `kernel.ws_origin_not_allowed`).", body = crate::response::Problem),
        (status = 404, description = "Streaming is disabled on this server; code `kernel.stream_disabled`.", body = crate::response::Problem),
        (status = 422, description = "An event does not exist or is not streamable (code `kernel.stream_unknown_event`), or `names` / `last_event_id` is invalid (see `errors`).", body = crate::response::Problem),
        (status = 429, description = "Too many streams are open (per user, per tenant or on this server); code `kernel.stream_too_many`.", body = crate::response::Problem),
        (status = 503, description = "The server is shutting down; connect again; code `shutting_down`.", body = crate::response::Problem),
    )
)]
async fn events_ws(
    State(state): State<Arc<WsState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<WsQuery>,
    parts: Parts,
    // Nhận cả lỗi bắt tay thay vì để axum từ chối ngay: client biết trước máy chủ tắt stream (404),
    // thiếu đăng nhập (401) hay sai `names` (422) — cùng thứ tự lỗi với SSE — rồi mới tới lỗi bắt tay.
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, Error> {
    if !state.hub.enabled() {
        return Err(disabled());
    }
    // Chống cross-site WebSocket hijacking: trình duyệt luôn gửi `Origin` khi mở WebSocket, và WebSocket không qua
    // CORS — nên kiểm như MCP, cùng một nguồn sự thật (`OriginGrant` của `http::cors::classify`): origin không được
    // phép thì không có grant. Máy gọi máy không gửi `Origin` thì không bị chặn (P16).
    if parts.headers.contains_key(axum::http::header::ORIGIN)
        && parts.extensions.get::<crate::http::OriginGrant>().is_none()
    {
        return Err(origin_not_allowed());
    }
    let names = patterns(&query.names);
    let filter = state.hub.filter(&tenant, &principal, &join(&names))?;
    let last = query
        .last_event_id
        .as_deref()
        .filter(|raw| !raw.trim().is_empty())
        .map(parse_last_event_id)
        .transpose()?;
    let upgrade = match upgrade {
        Ok(upgrade) => upgrade,
        Err(rejection) => return Ok(rejection.into_response()),
    };
    // Giữ chỗ trước khi đổi giao thức: vượt giới hạn thì trả 429 như SSE.
    let ticket = state.hub.session(&tenant, principal.user_id())?;
    let receiver = state.hub.connect(&tenant, filter.clone(), last, None);
    let session = Session {
        id: Uuid::now_v7(),
        signals: state.signals.subscribe(),
        state,
        tenant,
        principal,
        parts,
        names,
        receiver: Some(receiver),
        filter: Some(filter),
        last,
        // Event cuối máy khách báo đã có: luồng mới sau khi đổi đăng ký không gửi lại nó.
        sent: last.map(|id| (id, Instant::now())).into_iter().collect(),
        topics: HashMap::new(),
        resubscribed: None,
        recheck_failures: 0,
        _ticket: ticket,
    };
    // Cả cỡ frame: thư viện đọc trọn một frame (mặc định tới 16 MiB) rồi mới so cỡ tin nhắn.
    Ok(upgrade
        .max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| session.run(socket)))
}

/// Event names from the string `a,b,c`, ignoring blanks and duplicates.
fn patterns(names: &str) -> BTreeSet<String> {
    names.split(',').map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned).collect()
}

fn join(names: &BTreeSet<String>) -> String {
    names.iter().map(String::as_str).collect::<Vec<_>>().join(",")
}

/// An ephemeral signal.
#[derive(Debug, Clone, Serialize)]
struct Signal {
    #[serde(skip)]
    tenant: Uuid,
    /// The sending connection (not sent back to itself).
    #[serde(skip)]
    from: Uuid,
    topic: String,
    user_id: Uuid,
    signal: &'static str,
}

/// A message the client sends.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Subscribe { names: String },
    Unsubscribe { names: String },
    Ack { id: String },
    Join { topic: String },
    Leave { topic: String },
    Typing { topic: String },
    Ping,
}

/// A message the server sends.
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Reply<'a> {
    Event { event: &'a StreamedEvent },
    Reset,
    Subscribed { names: Vec<&'a str> },
    Joined { topic: &'a str, online: Vec<Uuid> },
    Left { topic: &'a str },
    Signal(&'a Signal),
    Pong,
    Error { code: &'a str, message: String },
}

/// A WebSocket session.
struct Session {
    id: Uuid,
    state: Arc<WsState>,
    tenant: TenantContext,
    principal: Principal,
    /// The handshake part of the request: re-checks credentials through the same path as REST.
    parts: Parts,
    names: BTreeSet<String>,
    /// The frame stream from the hub; `None` when no event is subscribed.
    receiver: Option<mpsc::Receiver<Frame>>,
    /// The filter of `receiver`: a re-check that computes the same filter keeps the stream.
    filter: Option<crate::event::stream::StreamFilter>,
    /// The last event sent (or acknowledged by the client): reconnects from here when subscriptions change.
    last: Option<Uuid>,
    signals: broadcast::Receiver<Arc<Signal>>,
    /// Events sent recently -> time sent: a new stream after a subscription change backfills a few seconds
    /// back, without resending events the session already sent.
    sent: HashMap<Uuid, Instant>,
    /// Rechecks that failed for a passing reason in a row (`event::stream::transient`).
    recheck_failures: u32,
    /// Topics joined -> time of the most recent "typing" report.
    topics: HashMap<String, Option<Instant>>,
    /// When a subscription change last opened a new hub stream ([`RESUBSCRIBE_EVERY`]).
    resubscribed: Option<Instant>,
    _ticket: Ticket,
}

/// How the session ended.
enum End {
    /// The client closed or lost the connection.
    Gone,
    /// The server closes with a code and reason.
    Close(u16, String),
}

impl Session {
    async fn run(mut self, mut socket: WebSocket) {
        let end = self.serve(&mut socket).await;
        self.leave_all();
        if let End::Close(code, reason) = end {
            let frame = CloseFrame { code, reason: Utf8Bytes::from(reason) };
            let _ = socket.send(Message::Close(Some(frame))).await;
        }
    }

    async fn serve(&mut self, socket: &mut WebSocket) -> End {
        let names: Vec<&str> = self.names.iter().map(String::as_str).collect();
        let subscribed = text(&Reply::Subscribed { names });
        if socket.send(subscribed).await.is_err() {
            return End::Gone;
        }
        let recheck = self.state.hub.recheck();
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + recheck, recheck);
        loop {
            tokio::select! {
                frame = next_frame(&mut self.receiver) => {
                    let message = match frame {
                        Some(Frame::Event(event)) => {
                            if !self.fresh(event.id) {
                                continue;
                            }
                            self.last = Some(event.id);
                            text(&Reply::Event { event: &event })
                        }
                        Some(Frame::Reset) => text(&Reply::Reset),
                        // Hub đóng luồng: hết đời kết nối (xét lại quyền rồi nối tiếp) hay tắt.
                        None => match self.reconnect().await {
                            Ok(()) => continue,
                            Err(end) => return end,
                        },
                    };
                    if socket.send(message).await.is_err() {
                        return End::Gone;
                    }
                }
                received = socket.recv() => {
                    let message = match received {
                        Some(Ok(Message::Text(body))) => body,
                        Some(Ok(Message::Close(_)) | Err(_)) | None => return End::Gone,
                        // Ping / pong do thư viện trả lời; khung nhị phân không có nghĩa: bỏ qua.
                        Some(Ok(_)) => continue,
                    };
                    let replies = self.command(message.as_str()).await;
                    for reply in replies {
                        if socket.send(reply).await.is_err() {
                            return End::Gone;
                        }
                    }
                }
                signal = self.signals.recv() => {
                    let Ok(signal) = signal else { continue };
                    if signal.tenant != self.tenant.id().as_uuid()
                        || signal.from == self.id
                        || !self.topics.contains_key(&signal.topic)
                    {
                        continue;
                    }
                    if socket.send(text(&Reply::Signal(&signal))).await.is_err() {
                        return End::Gone;
                    }
                }
                _ = tick.tick() => {
                    if let Err(end) = self.recheck().await {
                        return end;
                    }
                    for reply in self.recheck_topics().await {
                        if socket.send(reply).await.is_err() {
                            return End::Gone;
                        }
                    }
                }
            }
        }
    }

    /// `id` has not been sent in the session (it is recorded as sent). Remembered for only a minute: enough
    /// for the backfill interval.
    fn fresh(&mut self, id: Uuid) -> bool {
        if self.sent.len() > 1000 {
            self.sent.retain(|_, at| at.elapsed() < REMEMBER_SENT);
        }
        self.sent.insert(id, Instant::now()).is_none()
    }

    /// Re-checks the credentials of the handshake (token still valid, account still usable).
    async fn authenticate(&mut self) -> Result<(), Error> {
        self.principal = crate::tenancy::request::authenticate_again(&self.parts).await?;
        Ok(())
    }

    /// Re-checks credentials AND permissions (roles, membership conditions): broken credentials close with 4401,
    /// nothing left to receive with 4403; a changed filter replaces the hub stream (resuming after the last event
    /// sent), an unchanged one keeps it.
    async fn recheck(&mut self) -> Result<(), End> {
        match self.authenticate().await {
            Ok(()) => self.recheck_failures = 0,
            // Lỗi máy chủ tạm (database trục trặc): giữ quyền đang có, xét lại ở nhịp sau — không đóng 4401 oan; có
            // trần số lần liền. 429 không phải lỗi tạm (người gọi tự gây được để giữ quyền đã bị gỡ).
            Err(error)
                if crate::event::stream::transient(&error)
                    && self.recheck_failures < crate::event::stream::MAX_TRANSIENT_FAILURES =>
            {
                self.recheck_failures += 1;
                tracing::warn!(
                    code = error.code(),
                    "event socket recheck failed; retried next time"
                );
                return Ok(());
            }
            Err(error) => return Err(End::Close(CLOSE_UNAUTHENTICATED, error.code().to_owned())),
        }
        if self.names.is_empty() || self.receiver.is_none() {
            return Ok(());
        }
        match self.state.hub.filter(&self.tenant, &self.principal, &join(&self.names)) {
            Ok(filter) if Some(&filter) == self.filter.as_ref() => Ok(()),
            Ok(filter) => {
                self.attach(filter);
                Ok(())
            }
            Err(error) => Err(End::Close(CLOSE_FORBIDDEN, error.code().to_owned())),
        }
    }

    /// A new hub stream with `filter`, resuming after the last event sent.
    fn attach(&mut self, filter: crate::event::stream::StreamFilter) {
        self.receiver = Some(self.state.hub.connect(&self.tenant, filter.clone(), self.last, None));
        self.filter = Some(filter);
    }

    /// Reconnects the hub stream after it closed, re-evaluating permissions.
    async fn reconnect(&mut self) -> Result<(), End> {
        self.receiver = None;
        if self.state.hub.is_closed() {
            return Err(End::Close(CLOSE_RESTART, "shutting_down".to_owned()));
        }
        if let Err(error) = self.authenticate().await {
            return Err(End::Close(CLOSE_UNAUTHENTICATED, error.code().to_owned()));
        }
        self.recheck_failures = 0;
        match self.state.hub.filter(&self.tenant, &self.principal, &join(&self.names)) {
            Ok(filter) => {
                self.attach(filter);
                Ok(())
            }
            Err(error) => Err(End::Close(CLOSE_FORBIDDEN, error.code().to_owned())),
        }
    }

    /// Handles one client command; returns the messages that need to be sent back.
    async fn command(&mut self, body: &str) -> Vec<Message> {
        let command = match serde_json::from_str::<Command>(body) {
            Ok(command) => command,
            Err(_) => return vec![error(&unknown_command())],
        };
        match command {
            Command::Subscribe { names } | Command::Unsubscribe { names }
                if patterns(&names).is_empty() =>
            {
                vec![error(&Error::validation(vec![crate::error::FieldError::new(
                    "names",
                    "required",
                    "is required",
                )]))]
            }
            Command::Subscribe { names } => {
                let mut wanted = self.names.clone();
                wanted.extend(patterns(&names));
                self.resubscribe(wanted).await
            }
            Command::Unsubscribe { names } => {
                let mut wanted = self.names.clone();
                for name in patterns(&names) {
                    wanted.remove(&name);
                }
                self.resubscribe(wanted).await
            }
            Command::Ack { id } => match parse_last_event_id(&id) {
                Ok(id) => {
                    self.last = Some(id);
                    Vec::new()
                }
                Err(problem) => vec![error(&problem)],
            },
            Command::Join { topic } => self.join(topic).await,
            Command::Leave { topic } => {
                if self.topics.remove(&topic).is_some() {
                    self.announce(&topic, "offline");
                }
                vec![text(&Reply::Left { topic: &topic })]
            }
            Command::Typing { topic } => {
                match self.topics.get_mut(&topic) {
                    None => return vec![error(&not_joined(&topic))],
                    Some(last) if last.is_some_and(|at| at.elapsed() < TYPING_EVERY) => {}
                    Some(last) => {
                        *last = Some(Instant::now());
                        self.announce(&topic, "typing");
                    }
                }
                Vec::new()
            }
            Command::Ping => vec![text(&Reply::Pong)],
        }
    }

    /// Changes the set of subscribed events: checks permissions against the new set (if wrong, keeps the old
    /// set), then reconnects the stream from the last event sent - no event slips through between the two
    /// streams.
    ///
    /// The same filter keeps the current stream (nothing to read back); a new stream opens at most once per
    /// [`RESUBSCRIBE_EVERY`] — a faster client waits.
    async fn resubscribe(&mut self, wanted: BTreeSet<String>) -> Vec<Message> {
        if wanted.is_empty() {
            self.names = wanted;
            self.receiver = None;
            self.filter = None;
        } else {
            match self.state.hub.filter(&self.tenant, &self.principal, &join(&wanted)) {
                Ok(filter) if self.receiver.is_some() && Some(&filter) == self.filter.as_ref() => {
                    self.names = wanted;
                }
                Ok(filter) => {
                    if let Some(wait) = self
                        .resubscribed
                        .and_then(|at| RESUBSCRIBE_EVERY.checked_sub(at.elapsed()))
                    {
                        tokio::time::sleep(wait).await;
                    }
                    self.resubscribed = Some(Instant::now());
                    self.names = wanted;
                    self.attach(filter);
                }
                Err(problem) => return vec![error(&problem)],
            }
        }
        let names: Vec<&str> = self.names.iter().map(String::as_str).collect();
        vec![text(&Reply::Subscribed { names })]
    }

    /// Joins topic `topic` (`<kind>:<id>`) if the module of that kind allows it.
    async fn join(&mut self, topic: String) -> Vec<Message> {
        if self.topics.contains_key(&topic) {
            return vec![self.joined(&topic)];
        }
        if self.topics.len() >= MAX_TOPICS {
            return vec![error(&too_many_topics())];
        }
        if let Err(problem) = self.topic_allowed(&topic).await {
            return vec![error(&problem)];
        }
        self.topics.insert(topic.clone(), None);
        self.announce(&topic, "online");
        vec![self.joined(&topic)]
    }

    /// Whether the module of `topic` lets the caller be there now.
    async fn topic_allowed(&self, topic: &str) -> Result<(), Error> {
        let Some((topics, id)) = topic
            .split_once(':')
            .and_then(|(kind, id)| self.state.topics.find(kind).map(|topics| (topics, id)))
        else {
            return Err(unknown_topic(topic));
        };
        match topics.allows(&self.tenant, &self.principal, id).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(topic_denied(topic)),
            Err(problem) => Err(problem),
        }
    }

    /// Asks again, at every recheck, whether the caller may stay in each joined topic (as the event filter is
    /// recomputed): a topic now refused is left (others see `offline`) and the client gets the error and `left`.
    async fn recheck_topics(&mut self) -> Vec<Message> {
        // Quyền vào chủ đề chỉ xét lúc `join` thì người bị gỡ quyền vẫn thấy ai đang online / đang gõ tới khi ngắt.
        let joined: Vec<String> = self.topics.keys().cloned().collect();
        let mut replies = Vec::new();
        for topic in joined {
            match self.topic_allowed(&topic).await {
                Ok(()) => {}
                // Lỗi máy chủ tạm: giữ chủ đề, xét lại ở nhịp sau (như quyền của luồng event).
                Err(problem) if crate::event::stream::transient(&problem) => {}
                Err(problem) => {
                    self.topics.remove(&topic);
                    self.announce(&topic, "offline");
                    replies.push(error(&problem));
                    replies.push(text(&Reply::Left { topic: &topic }));
                }
            }
        }
        replies
    }

    fn joined(&self, topic: &str) -> Message {
        let key = (self.tenant.id().as_uuid(), topic.to_owned());
        let present = lock(&self.state.present);
        let mut online: Vec<Uuid> =
            present.get(&key).map(|users| users.values().copied().collect()).unwrap_or_default();
        online.sort();
        online.dedup();
        text(&Reply::Joined { topic, online })
    }

    /// Sends this user's signal `signal` on `topic` to the other connections; updates the presence ledger.
    fn announce(&self, topic: &str, signal: &'static str) {
        // Người vào chỉ đọc hay giữ kín với khách (bước 54): xem được, không phát "đang online / đang gõ" tới người của
        // khách — đó cũng là một kiểu ghi, và lộ danh tính nhân sự.
        if self.principal.is_read_only() || self.principal.is_concealed() {
            return;
        }
        let key = (self.tenant.id().as_uuid(), topic.to_owned());
        {
            let mut present = lock(&self.state.present);
            match signal {
                "online" => {
                    present.entry(key).or_default().insert(self.id, self.principal.user_id());
                }
                "offline" => {
                    if let Some(users) = present.get_mut(&key) {
                        users.remove(&self.id);
                        if users.is_empty() {
                            present.remove(&key);
                        }
                    }
                }
                _ => {}
            }
        }
        let signal = Signal {
            tenant: self.tenant.id().as_uuid(),
            from: self.id,
            topic: topic.to_owned(),
            user_id: self.principal.user_id(),
            signal,
        };
        // Không ai nghe thì `send` báo lỗi: bỏ qua.
        let _ = self.state.signals.send(Arc::new(signal));
    }

    /// Leaves every topic when the session ends.
    fn leave_all(&mut self) {
        let topics: Vec<String> = self.topics.drain().map(|(topic, _)| topic).collect();
        for topic in topics {
            self.announce(&topic, "offline");
        }
    }
}

/// The next frame of the hub stream; with no stream, waits forever (another `select!` branch runs).
async fn next_frame(receiver: &mut Option<mpsc::Receiver<Frame>>) -> Option<Frame> {
    match receiver {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

fn text(reply: &Reply<'_>) -> Message {
    Message::text(serde_json::to_string(reply).unwrap_or_else(|_| "{}".to_owned()))
}

/// An error message: the stable code and the English sentence with values filled in.
fn error(problem: &Error) -> Message {
    let mut message = problem.message();
    for field in problem.fields() {
        message.push_str(&format!(" `{}` {}.", field.field, field.message));
    }
    text(&Reply::Error { code: problem.code(), message })
}

fn origin_not_allowed() -> Error {
    Error::forbidden(
        "kernel.ws_origin_not_allowed",
        "This page's origin may not open the event WebSocket. Open it from an origin listed in \
         AUTOXIDE_HTTP_CORS_ORIGINS or from a verified domain of the tenant.",
    )
}

fn unknown_command() -> Error {
    Error::new(
        ErrorKind::Validation,
        "kernel.ws_unknown_command",
        "Unknown message. Send JSON with `type`: `subscribe`, `unsubscribe`, `ack`, `join`, \
         `leave`, `typing` or `ping`. Data is written over REST, not over this socket.",
    )
}

fn unknown_topic(topic: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "kernel.ws_unknown_topic",
        "No module opens live signals for `{topic}`. Topics look like `<kind>:<id>`.",
    )
    .with_param("topic", topic)
}

fn topic_denied(topic: &str) -> Error {
    Error::forbidden("kernel.ws_topic_denied", "You may not join `{topic}`.")
        .with_param("topic", topic)
}

fn not_joined(topic: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "kernel.ws_not_joined",
        "Join `{topic}` (a `join` message) before sending signals there.",
    )
    .with_param("topic", topic)
}

fn too_many_topics() -> Error {
    Error::new(
        ErrorKind::TooManyRequests,
        "kernel.ws_too_many_topics",
        "One connection joins at most {max} topics. Leave one first.",
    )
    .with_param("max", MAX_TOPICS)
}

/// A "poisoned" mutex is still used: inside it is only the ledger of who is present.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
