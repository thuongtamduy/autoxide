//! Contract of the `notifications` module for other modules. Other modules obtain
//! `context.optional::<dyn Notifier>()` at startup (declared with `Manifest::optional::<dyn Notifier>()`, so the kernel
//! starts `notifications` first), declare their notification kinds with [`Notifier::declare`] right in `Module::start`, then send with
//! [`Notifier::notify`] from an event handler or job — NOT inside their own write transaction.
//!
//! Each kind belongs to exactly one [`Category`] group: security messages always go out, transactional ones
//! follow the recipient's preferences. A transactional kind whose sending needs the recipient's consent (e.g.
//! product news) names the `privacy` purpose with [`NotificationKind::requires_consent`]: it reaches only users
//! whose consent counts when each message is sent. Advertising is still not a notification: this module adds no
//! unsubscribe link or advertising label, so a module that sends advertising needs its own channel that meets
//! the anti-spam rules (Decree 91/2020/ND-CP).

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::Schema;
pub use autoxide_kernel::template::Variable;
use autoxide_kernel::tenancy::TenantId;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

// Tài liệu ở đầu file `testing.rs`: thêm `///` ở đây thì link trong đó được dò từ `api`, thành link hỏng.
// Không sau feature, như `autoxide_address::api::testing`: chỉ là dữ liệu trong bộ nhớ, không kéo thêm thư viện, binary không gọi thì linker bỏ.
pub mod testing;
mod units;
pub use units::{HolderUnits, MAX_UNITS, UnitShare};

// Nội dung tin của người với tới đúng các đơn vị `reached`, cho job gửi (`crate::group_units`).
pub(super) fn units_content(
    to: &HolderUnits,
    reached: &[Uuid],
    params: &Value,
    link: Option<&str>,
) -> Option<(Value, Option<String>)> {
    to.content_for(reached, params, link)
}

/// Group of a notification kind: decides whether preferences apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
#[schema(as = NotificationCategory)]
#[non_exhaustive]
pub enum Category {
    /// Account security (sign-in, password, MFA): always sent, cannot be turned off.
    Security,
    /// Caused by something the person did or asked for (order, booking, invoice): on unless the
    /// person turns it off.
    Transactional,
}

impl Category {
    pub fn as_str(self) -> &'static str {
        match self {
            Category::Security => "security",
            Category::Transactional => "transactional",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        [Category::Security, Category::Transactional]
            .into_iter()
            .find(|category| category.as_str() == raw)
    }
}

/// Why the person received a notification (shown in the inbox, used to filter it).
///
/// The sender may set it with [`Notification::reason`]; when it does not, it follows from the kind and the
/// recipient: `security` for security kinds, `role` for
/// [`Recipient::TenantAdmins`], [`Recipient::Holders`] and [`Recipient::HoldersAcross`], `activity` otherwise. Messages sent by hand (`POST /messages`) are `manual`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
#[schema(as = NotificationReason)]
#[non_exhaustive]
pub enum Reason {
    /// About the security of your account.
    Security,
    /// About something you did or asked for (an order, a booking, an invoice).
    Activity,
    /// Something was assigned to you.
    Assigned,
    /// Someone mentioned you.
    Mentioned,
    /// You subscribed to receive it.
    Subscribed,
    /// Sent to you because of your role (e.g. every administrator of the tenant).
    Role,
    /// Sent by hand by someone allowed to send notifications.
    Manual,
}

impl Reason {
    /// Every reason.
    pub const ALL: &'static [Reason] = &[
        Reason::Security,
        Reason::Activity,
        Reason::Assigned,
        Reason::Mentioned,
        Reason::Subscribed,
        Reason::Role,
        Reason::Manual,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Security => "security",
            Reason::Activity => "activity",
            Reason::Assigned => "assigned",
            Reason::Mentioned => "mentioned",
            Reason::Subscribed => "subscribed",
            Reason::Role => "role",
            Reason::Manual => "manual",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Reason::ALL.iter().copied().find(|reason| reason.as_str() == raw)
    }
}

/// Where a notification goes.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Schema,
)]
#[serde(rename_all = "snake_case")]
#[schema(as = NotificationChannel)]
#[non_exhaustive]
pub enum Channel {
    Email,
    Sms,
    /// Browser push (RFC 8030).
    WebPush,
    /// The in-app inbox (`GET /api/v1/notifications/me/inbox`).
    InApp,
    /// Push to a mobile app (FCM, APNs).
    MobilePush,
}

impl Channel {
    /// Every channel.
    pub const ALL: &'static [Channel] =
        &[Channel::Email, Channel::Sms, Channel::WebPush, Channel::InApp, Channel::MobilePush];

    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Email => "email",
            Channel::Sms => "sms",
            Channel::WebPush => "web_push",
            Channel::InApp => "in_app",
            Channel::MobilePush => "mobile_push",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Channel::ALL.iter().copied().find(|channel| channel.as_str() == raw)
    }
}

/// Default template of a notification kind: the English text in code (placeholders `{name}`); the translation
/// lives in the declaring crate's `locales/<language>.json` under the keys `<key>.title`, `<key>.body`,
/// `<key>.short` (`cargo xtask check` verifies completeness). `short` is for SMS and push notifications
/// (no HTML).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct NotificationTemplate {
    pub key: &'static str,
    pub title: &'static str,
    pub body: &'static str,
    pub short: &'static str,
}

impl NotificationTemplate {
    /// `key`: `<module>.<kind>`, also the key of the notification kind.
    pub const fn new(
        key: &'static str,
        title: &'static str,
        body: &'static str,
        short: &'static str,
    ) -> Self {
        NotificationTemplate { key, title, body, short }
    }
}

/// A notification kind declared by a module.
///
/// ```
/// use autoxide_notifications::api::{Category, Channel, NotificationKind, NotificationTemplate};
///
/// const SHIPPED: NotificationKind = NotificationKind::new(
///     Category::Transactional,
///     &[Channel::Email, Channel::InApp],
///     NotificationTemplate::new(
///         "orders.order_shipped",
///         "Order {code} is on its way",
///         "Your order {code} was handed to the carrier.",
///         "Order {code} shipped",
///     ),
/// );
/// assert_eq!(SHIPPED.key(), "orders.order_shipped");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct NotificationKind {
    pub category: Category,
    pub channels: &'static [Channel],
    pub template: NotificationTemplate,
    /// Variable schema for tenant-authored templates: the template variables that may be used
    /// (`{{ code }}`). Empty → derived from the `{name}` placeholders of the default template (all optional),
    /// plus `link`.
    pub variables: &'static [Variable],
    /// Sample data for preview (JSON object); `None` → generated from the schema (`"[name]"`).
    pub sample: Option<&'static str>,
    /// Key of the `privacy` purpose the recipient must consent to (`marketing.email`); `None`: no consent needed.
    pub consent: Option<&'static str>,
    // Đặt bằng `server_only()`; đọc bằng `is_server_only()` (tin bảo mật luôn là loại chỉ máy chủ gửi).
    server_only: bool,
}

impl NotificationKind {
    pub const fn new(
        category: Category,
        channels: &'static [Channel],
        template: NotificationTemplate,
    ) -> Self {
        NotificationKind {
            category,
            channels,
            template,
            variables: &[],
            sample: None,
            consent: None,
            server_only: false,
        }
    }

    /// Only the server sends this kind (your module calls `Notifier::notify` when the event happens): the manual send
    /// endpoints (`POST /messages`, `POST /messages/email`) and MCP tools refuse it with 422, error `automatic` on
    /// `kind`. Use it for any kind whose text speaks for the system ("your password was changed"), so a holder of
    /// `notifications.send` cannot send that text with their own link. Every [`Category::Security`] kind is
    /// server-only without calling this.
    #[must_use]
    pub const fn server_only(mut self) -> Self {
        self.server_only = true;
        self
    }

    /// `true` when only the server sends this kind: declared with [`NotificationKind::server_only`], or a
    /// [`Category::Security`] kind.
    pub const fn is_server_only(&self) -> bool {
        self.server_only || matches!(self.category, Category::Security)
    }

    /// Sends only to users whose consent to the `privacy` purpose `purpose` counts (`Consents::has_consent`),
    /// checked when the notification is recorded and again right before each message goes out (consent can be
    /// withdrawn while it waits). Otherwise every channel is skipped with [`SkipReason::NoConsent`]: no answer, a
    /// withdrawal, a purpose the tenant has not declared or turned off, a raw email address or phone number (no
    /// account to hold a consent), or no `privacy` module on the server. Only for [`Category::Transactional`]
    /// kinds: declaring it on a security kind is an error.
    #[must_use]
    pub const fn requires_consent(mut self, purpose: &'static str) -> Self {
        self.consent = Some(purpose);
        self
    }

    /// Declares the variable schema for tenant-authored templates, e.g. `Variable::required("link", "…")`.
    #[must_use]
    pub const fn variables(mut self, variables: &'static [Variable]) -> Self {
        self.variables = variables;
        self
    }

    /// Sample data (JSON object) for preview and test sends.
    #[must_use]
    pub const fn sample(mut self, sample: &'static str) -> Self {
        self.sample = Some(sample);
        self
    }

    pub const fn key(&self) -> &'static str {
        self.template.key
    }
}

/// Recipient.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Recipient {
    /// A tenant user: email from the account, in-app, push.
    User(Uuid),
    /// An email address that has no account (or none yet).
    Email(String),
    /// A phone number in E.164 (`+84912345678`).
    Phone(String),
    /// Every active administrator of the tenant (platform notifications to the tenant).
    TenantAdmins,
    /// Every person who holds a permission at a unit of the organization tree ("everyone who approves orders at
    /// branch A"), or every member of a unit ([`HolderGroup::members`]: "everyone in department B"). Expanded in a background job, page by page, when the messages are written — `notify` returns an
    /// empty [`Outcome`] at once. Each person gets their own messages (under a key the server makes, so no caller can set it) and goes
    /// through the same preferences, quiet hours and consent as a [`Recipient::User`]. More holders than
    /// `AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS` → `notifications.group_too_large`; a server without a module
    /// that lists permission holders (`auth`) → `notifications.group_unavailable`.
    Holders(HolderGroup),
    /// The same people for something that concerns several units at once ("orders wait at 12 branches"): one message per
    /// person, whose numbers add up exactly the units that person reaches ([`HolderUnits`]). Sent in the background with
    /// the same errors and limits as [`Holders`](Self::Holders); a person's message counts once towards the hourly limit.
    HoldersAcross(HolderUnits),
}

/// The people a [`Recipient::Holders`] notification goes to: the holders of a permission at a unit
/// ([`HolderGroup::new`]), or the members of a unit ([`HolderGroup::members`]), with the same options as the kernel's
/// `PermissionHolders` queries (`HolderQuery`, `MemberQuery`). Service accounts are never included.
///
/// ```
/// use autoxide_notifications::api::HolderGroup;
///
/// let branch = uuid::Uuid::now_v7();
/// let group = HolderGroup::new("orders.approve", branch).not_inherited();
/// assert!(!group.inherited);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct HolderGroup {
    /// A permission some enabled module declares (`orders.approve`).
    pub permission: String,
    /// The unit of the organization tree (the tenant's root unit for the whole tenant).
    pub unit: Uuid,
    /// Grants inherited from the unit's ancestors (depth `subtree` / `tenant`) count. Default `true`.
    pub inherited: bool,
    /// Grants held at units below `unit` count too (for [`members`](Self::members): memberships at units below
    /// count too). Default `false`.
    pub below: bool,
    /// The group is every member of `unit` (an account with a membership there), not the holders of
    /// `permission`. Set by [`HolderGroup::members`]; with `members`, a non-empty `permission` is refused
    /// (validation error, `invalid` on `permission`) and `inherited` is unused.
    pub members: bool,
}

impl HolderGroup {
    /// Everyone for whom the check of `permission` at `unit` passes.
    pub fn new(permission: impl Into<String>, unit: Uuid) -> Self {
        HolderGroup {
            permission: permission.into(),
            unit,
            inherited: true,
            below: false,
            members: false,
        }
    }

    /// Every member of `unit`: each account given a role at the unit itself (whatever the role grants); add
    /// [`including_below`](Self::including_below) for the whole branch.
    ///
    /// ```
    /// use autoxide_notifications::api::HolderGroup;
    ///
    /// let department = uuid::Uuid::now_v7();
    /// let group = HolderGroup::members(department).including_below();
    /// assert!(group.members && group.below);
    /// ```
    pub fn members(unit: Uuid) -> Self {
        HolderGroup {
            permission: String::new(),
            unit,
            inherited: false,
            below: false,
            members: true,
        }
    }

    /// Only grants that come from a membership at the unit itself.
    #[must_use]
    pub fn not_inherited(mut self) -> Self {
        self.inherited = false;
        self
    }

    /// Also grants that come from a membership at any unit below the unit.
    #[must_use]
    pub fn including_below(mut self) -> Self {
        self.below = true;
        self
    }
}

/// A notification to send.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Notification {
    /// Key of the declared kind (`orders.order_shipped`).
    pub kind: String,
    pub recipient: Recipient,
    /// Values to fill into the template (`{"code": "DH001"}`): a JSON object (or `null`) of at most 10 000 bytes —
    /// display text only, no sensitive data.
    pub params: Value,
    /// Link opened on click (a page of the UI): a clean path starting with `/` (joined with the site address in email,
    /// digest, SMS and push), or an https URL on the site host or a host in `AUTOXIDE_NOTIFICATIONS_LINK_HOSTS`; anything else is rejected. At most 2 000 characters. Only the
    /// path is checked (ASCII, no `.`/`..` segments, no `%25`, `%2f`, `%5c`, `%80`+); the query is passed through, so
    /// the UI must not redirect on a query parameter without its own check.
    pub link: Option<String>,
    /// Language (`vi`, `en`); `None`: the user's preferred language, English if none.
    pub locale: Option<String>,
    /// Required (1 to 160 bytes), unique within the kind and the recipient: calling again with the same kind, recipient and key does
    /// not create a second message (e.g. the ID of the event that caused it); the same key with another kind or
    /// another recipient (for [`Recipient::Holders`]: another group) is a new notification. For
    /// [`Recipient::HoldersAcross`] the recipient is the permission or `members` with its options, **not** the units: a
    /// repeated call whose units or numbers changed meanwhile sends nothing, so use one key per send. Keys starting
    /// with `~` are reserved.
    pub dedupe_key: String,
    /// Why the recipient gets it; `None`: derived from the kind and the recipient (see [`Reason`]).
    pub reason: Option<Reason>,
}

impl Notification {
    pub fn new(
        kind: impl Into<String>,
        recipient: Recipient,
        params: Value,
        dedupe_key: impl Into<String>,
    ) -> Self {
        Notification {
            kind: kind.into(),
            recipient,
            params,
            link: None,
            locale: None,
            dedupe_key: dedupe_key.into(),
            reason: None,
        }
    }

    /// Sets why the recipient gets it, e.g. `Reason::Assigned`.
    #[must_use]
    pub fn reason(mut self, reason: Reason) -> Self {
        self.reason = Some(reason);
        self
    }

    #[must_use]
    pub fn link(mut self, link: impl Into<String>) -> Self {
        self.link = Some(link.into());
        self
    }

    #[must_use]
    pub fn locale(mut self, locale: impl Into<String>) -> Self {
        self.locale = Some(locale.into());
        self
    }

    // Lỗi giá trị kiểm được mà không cần cấu hình máy chủ (link thì cần): module thật và bản giả dùng chung.
    pub(super) fn problems(&self) -> Vec<FieldError> {
        let mut problems = Vec::new();
        if self.dedupe_key.trim().is_empty() || self.dedupe_key.len() > 160 {
            problems.push(FieldError::new("dedupe_key", "length", "must be 1 to 160 bytes"));
        }
        // `~…`: khoá máy chủ tự dựng (tin từng người của lần gửi theo nhóm), người gọi không được đặt.
        if self.dedupe_key.starts_with('~') {
            problems.push(FieldError::new(
                "dedupe_key",
                "reserved",
                "must not start with `~` (kept for keys the server makes)",
            ));
        }
        if let Recipient::HoldersAcross(to) = &self.recipient {
            problems.extend(to.problems(&self.params));
        }
        if !(self.params.is_object() || self.params.is_null())
            || self.params.to_string().len() > units::MAX_PARAMS_BYTES
        {
            problems.push(FieldError::new(
                "params",
                "invalid",
                "must be an object of at most 10000 bytes",
            ));
        }
        problems
    }
}

/// Why a channel was not used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
#[schema(as = NotificationSkipReason)]
#[non_exhaustive]
pub enum SkipReason {
    /// The person turned this kind or channel off.
    PreferenceOff,
    /// No address on this channel (no verified email, phone number, push subscription…).
    NoAddress,
    /// The channel is turned off: no module on this server provides a sender for it (SMS, web push and
    /// mobile push need a connector module), the tenant's plan does not include that
    /// module, or the tenant has not set up its account at the provider (`provider.not_configured`). Not an error, and not retried.
    ChannelDisabled,
    /// Too many notifications to this recipient in the last hour.
    Throttled,
    /// The kind needs the recipient's consent to a purpose ([`NotificationKind::requires_consent`]) and it does
    /// not count: never given, withdrawn (also after the message was queued), or cannot be checked.
    NoConsent,
}

impl SkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            SkipReason::PreferenceOff => "preference_off",
            SkipReason::NoAddress => "no_address",
            SkipReason::ChannelDisabled => "channel_disabled",
            SkipReason::Throttled => "throttled",
            SkipReason::NoConsent => "no_consent",
        }
    }
}

/// A channel that was not used, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[schema(as = NotificationSkipped)]
#[non_exhaustive]
pub struct Skipped {
    pub channel: Channel,
    pub reason: SkipReason,
}

impl Skipped {
    /// `channel` not used because of `reason` (for a `Notifier` of your own in a test).
    pub fn new(channel: Channel, reason: SkipReason) -> Self {
        Skipped { channel, reason }
    }
}

/// What `notify` did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[schema(as = NotificationOutcome)]
#[non_exhaustive]
pub struct Outcome {
    /// Messages queued for delivery (or already queued with the same kind, recipient and `dedupe_key`).
    pub message_ids: Vec<Uuid>,
    /// Channels not used.
    pub skipped: Vec<Skipped>,
}

/// Sends a notification. The `notifications` module publishes `dyn Notifier`; tests use `testing::FakeNotifier`. A function
/// added later has a default body, so an implementation of your own keeps compiling.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[autoxide_kernel::async_trait]
pub trait Notifier: Send + Sync {
    /// Declares a notification kind; call in `Module::start`. Error on a duplicate key, a key without the
    /// module prefix, or no channels.
    fn declare(&self, kind: NotificationKind) -> Result<(), Error>;

    /// Records the messages (one row per channel) + the send job in `notifications`' own transaction. Do NOT
    /// call inside another module's write transaction. The same kind, recipient and `dedupe_key` → returns
    /// the existing messages and creates no more (the key is unique within a kind and a recipient only). A
    /// [`Recipient::Holders`] or [`Recipient::HoldersAcross`] group is expanded in the background: the outcome is always empty. A kind not declared → `notifications.kind_unknown`.
    async fn notify(&self, tenant: TenantId, notification: Notification) -> Result<Outcome, Error>;
}
