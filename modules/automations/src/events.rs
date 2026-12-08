//! Event module `automations` phát. Ghi CÙNG transaction với thay đổi.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use crate::permissions::AUTOMATIONS_READ;

/// An automation rule.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct RuleSnapshot {
    /// The rule.
    pub id: Uuid,
    /// The organization unit that owns it.
    pub org_id: Uuid,
    /// The name of the rule.
    pub name: String,
    /// `active`, `disabled` or `paused`.
    pub status: String,
    /// Why the rule paused itself; `null` when it did not.
    pub status_reason: Option<String>,
    /// What starts a run of the rule.
    pub trigger: Value,
    /// The conditions a run checks before it acts.
    pub conditions: Value,
    /// The steps a run takes.
    pub actions: Value,
    /// The user the rule runs as.
    pub run_as: Uuid,
    /// The version of the rule; goes up with each change.
    pub version: i32,
}

/// A run that failed.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct RunFailure {
    /// The run.
    pub run_id: Uuid,
    /// The rule it belongs to.
    pub rule_id: Uuid,
    /// The organization unit that owns the rule.
    pub org_id: Uuid,
    /// The stable code of the error; `null` when the run kept none.
    pub error_code: Option<String>,
    /// The message of the error; `null` when the run kept none.
    pub error_message: Option<String>,
}

pub(crate) const RULE_CHANGED: EventInfo = EventInfo::of::<RuleChanged>(
    "An automation rule was created, changed, enabled, disabled or deleted.",
)
.about_unit()
.activity("{actor} changed the automation rule {name}", AUTOMATIONS_READ.permission());
pub(crate) const RUN_FAILED: EventInfo =
    EventInfo::of::<RunFailed>("A run of an automation rule failed at a step.").about_unit();
pub(crate) const RULE_PAUSED: EventInfo = EventInfo::of::<RulePaused>(
    "An automation rule stopped by itself: it ran too often, or its author lost a permission it \
     needs.",
)
.about_unit();

macro_rules! event {
    ($kind:ident, $payload:ty, $name:literal) => {
        /// Payload of this event.
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $kind(pub $payload);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

event!(RuleChanged, Change<RuleSnapshot>, "automations.rule_changed");
event!(RunFailed, Change<RunFailure>, "automations.run_failed");
event!(RulePaused, Change<RuleSnapshot>, "automations.rule_paused");

pub(crate) fn all() -> Vec<EventInfo> {
    vec![RULE_CHANGED, RUN_FAILED, RULE_PAUSED]
}

/// Chủ thể của event về luật `id`.
pub(crate) fn rule_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("automations.rule:{id}"))
}
