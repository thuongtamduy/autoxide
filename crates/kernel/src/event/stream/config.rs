//! Configuration of the real-time event stream (`AUTOXIDE_EVENTS_STREAM…`), read in the `kernel` module's
//! `configure`.

use std::time::Duration;

use crate::config::{ConfigReader, Invalid, Setting, parse_bool, parse_in_range};

pub(crate) const STREAM: Setting = Setting::new(
    "AUTOXIDE_EVENTS_STREAM",
    "`true`: serve `GET /api/v1/kernel/events/stream`, a Server-Sent Events stream of the events \
     modules declare streamable. `false`: the endpoint answers 404 `kernel.stream_disabled`.",
)
.with_default("false");

pub(crate) const POLL_MS: Setting = Setting::new(
    "AUTOXIDE_EVENTS_STREAM_POLL_MS",
    "How often (milliseconds, 100 to 60000) each server reads new events from the database for \
     its open streams. One query per database and module, shared by every stream of the server.",
)
.with_default("1000");

pub(crate) const MAX_CONNECTIONS: Setting = Setting::new(
    "AUTOXIDE_EVENTS_STREAM_MAX_CONNECTIONS",
    "Most event streams one server keeps open at once (1 to 100000); more are answered with 429.",
)
.with_default("1000");

pub(crate) const END_USER_PERCENT: Setting = Setting::new(
    "AUTOXIDE_EVENTS_STREAM_END_USER_PERCENT",
    "Share (percent, 0 to 90) of `AUTOXIDE_EVENTS_STREAM_MAX_CONNECTIONS` that end users' streams \
     may take on one server; the rest stays free for staff. `0`: end users cannot open streams.",
)
.with_default("60");

pub(crate) const MAX_PER_TENANT: Setting = Setting::new(
    "AUTOXIDE_EVENTS_STREAM_MAX_PER_TENANT",
    "Most event streams of staff one server keeps open for one tenant (1 to 100000); more are \
     answered with 429. End users have their own limit \
     (`AUTOXIDE_EVENTS_STREAM_MAX_END_USERS_PER_TENANT`) and never take these.",
)
.with_default("200");

pub(crate) const MAX_END_USERS_PER_TENANT: Setting = Setting::new(
    "AUTOXIDE_EVENTS_STREAM_MAX_END_USERS_PER_TENANT",
    "Most event streams of end users one server keeps open for one tenant (0 to 100000); more are \
     answered with 429.",
)
.with_default("100");

pub(crate) const MAX_PER_USER: Setting = Setting::new(
    "AUTOXIDE_EVENTS_STREAM_MAX_PER_USER",
    "Most event streams one server keeps open for one person's sign-in sessions together, and \
     as many again for all their API keys together (1 to 1000); more are answered with 429.",
)
.with_default("5");

pub(crate) const RECHECK_SECONDS: Setting = Setting::new(
    "AUTOXIDE_EVENTS_RECHECK_SECONDS",
    "How often (seconds, 1 to 3600) an open event stream (SSE `GET /api/v1/kernel/events/stream`) \
     checks its credentials and permissions again: a \
     revoked or expired token, a locked account, a role or permission taken away or a membership \
     condition that stops holding takes effect within this time. Credentials that no longer hold \
     close the stream, and so does a caller who may receive none of the named events any more; \
     narrower permissions stop the events no longer allowed. Each check authenticates the caller \
     once (about one database read per open stream), so 1000 open streams at 10 seconds cost about \
     100 reads per second.",
)
.with_default("10");

pub(crate) const SLOW_CLIENT_SECONDS: Setting = Setting::new(
    "AUTOXIDE_EVENTS_STREAM_SLOW_CLIENT_SECONDS",
    "How long (seconds, 1 to 600) an event stream waits for a client that reads nothing while \
     events are waiting for it (at most 256 per stream). Then the server drops what was waiting, \
     sends `event: closed` with code `kernel.stream_slow_client` and ends the stream; the client \
     reconnects with `Last-Event-ID` and misses nothing.",
)
.with_default("30");

/// Stream configuration (read in the `kernel` module's `configure`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StreamConfig {
    pub enabled: bool,
    pub poll: Duration,
    pub max_connections: usize,
    /// Percent of `max_connections` end users' streams may take.
    pub end_user_percent: usize,
    /// Streams of staff per tenant.
    pub max_per_tenant: usize,
    pub max_end_users_per_tenant: usize,
    /// Streams per person (sign-in sessions together), and as many again for their API keys together.
    pub max_per_user: usize,
    /// Open streams re-evaluate credentials and permissions every this interval.
    pub recheck: Duration,
    /// A client that takes no frame for this long while frames wait is cut off.
    pub slow_client: Duration,
}

impl Default for StreamConfig {
    fn default() -> Self {
        StreamConfig {
            enabled: false,
            poll: Duration::from_millis(1000),
            max_connections: 1000,
            end_user_percent: 60,
            max_per_tenant: 200,
            max_end_users_per_tenant: 100,
            max_per_user: 5,
            recheck: Duration::from_secs(10),
            slow_client: Duration::from_secs(30),
        }
    }
}

impl StreamConfig {
    pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<Self, Invalid> {
        let enabled = reader.get_with(&STREAM, parse_bool);
        let poll = reader.get_with(&POLL_MS, |raw| parse_in_range(raw, 100u64, 60_000));
        let total = reader.get_with(&MAX_CONNECTIONS, |raw| parse_in_range(raw, 1usize, 100_000));
        let percent = reader.get_with(&END_USER_PERCENT, |raw| parse_in_range(raw, 0usize, 90));
        let tenant = reader.get_with(&MAX_PER_TENANT, |raw| parse_in_range(raw, 1usize, 100_000));
        let end_users =
            reader.get_with(&MAX_END_USERS_PER_TENANT, |raw| parse_in_range(raw, 0usize, 100_000));
        let user = reader.get_with(&MAX_PER_USER, |raw| parse_in_range(raw, 1usize, 1000));
        let recheck = reader.get_with(&RECHECK_SECONDS, |raw| parse_in_range(raw, 1u64, 3600));
        let slow = reader.get_with(&SLOW_CLIENT_SECONDS, |raw| parse_in_range(raw, 1u64, 600));
        Ok(StreamConfig {
            enabled: enabled?,
            poll: Duration::from_millis(poll?),
            max_connections: total?,
            end_user_percent: percent?,
            max_per_tenant: tenant?,
            max_end_users_per_tenant: end_users?,
            max_per_user: user?,
            recheck: Duration::from_secs(recheck?),
            slow_client: Duration::from_secs(slow?),
        })
    }
}

impl StreamConfig {
    /// Most streams of end users on one server: their share of `max_connections`, rounded down.
    pub(crate) fn end_user_connections(&self) -> usize {
        self.max_connections * self.end_user_percent / 100
    }
}
