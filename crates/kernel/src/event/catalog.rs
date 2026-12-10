//! The catalog of every kind of event in the program (experimental: `autoxide_kernel::unstable::event`).

use std::collections::BTreeSet;
use std::sync::Arc;

use super::{EventInfo, EventScope};
use crate::module::is_identifier;

/// Every kind of event in the program, in name order.
#[derive(Debug, Clone, Default)]
pub struct EventCatalog {
    events: Arc<Vec<(&'static str, EventInfo)>>,
}

impl EventCatalog {
    /// Validates and collects the modules' events (`(module name, its events)`).
    pub fn new(modules: Vec<(&'static str, Vec<EventInfo>)>) -> Result<Self, Vec<String>> {
        let mut problems = Vec::new();
        let mut seen = BTreeSet::new();
        let mut events = Vec::new();
        for (module, declared) in modules {
            for event in declared {
                if !has_module_prefix(module, event.name) {
                    problems.push(format!(
                        "event `{}` of module `{module}` must be named `{module}.<what_happened>`, \
                         in lowercase letters, digits and `_` (e.g. `{module}.item_created`)",
                        event.name
                    ));
                }
                if event.description.trim().is_empty() {
                    problems.push(format!("event `{}` has no description", event.name));
                }
                if !seen.insert(event.name) {
                    problems.push(format!("event `{}` is declared twice", event.name));
                }
                if event.is_for_recipient()
                    && (event.stream_permission().is_some()
                        || event.has_audience()
                        || event.activity_line().is_some()
                        || event.personal_permission().is_some())
                {
                    problems.push(format!(
                        "event `{}` is declared `to_recipient`: it reaches its recipient alone, so it cannot also be \
                         `streamable`, `to_audience`, `activity` or `personal`",
                        event.name
                    ));
                }
                events.push((module, event));
            }
        }
        // Sau vòng trên mới biết đủ tên: event thay thế có thể do module khai sau khai.
        for (_, event) in &events {
            let Some((since, successor)) = event.deprecated else { continue };
            if crate::time::Date::parse_from_str(since, "%Y-%m-%d").is_err() {
                problems.push(format!(
                    "event `{}` is deprecated since `{since}`, which is not a date `YYYY-MM-DD`",
                    event.name
                ));
            }
            if successor == event.name || !seen.contains(successor) {
                problems.push(format!(
                    "event `{}` is deprecated in favour of `{successor}`, which is not another declared event",
                    event.name
                ));
            }
        }
        if !problems.is_empty() {
            return Err(problems);
        }
        events.sort_by_key(|(_, event)| *event);
        Ok(EventCatalog { events: Arc::new(events) })
    }

    pub fn contains(&self, name: &str) -> bool {
        self.events.iter().any(|(_, event)| event.name == name)
    }

    /// Every kind of event, in name order.
    pub fn iter(&self) -> impl Iterator<Item = &EventInfo> {
        self.events.iter().map(|(_, event)| event)
    }

    /// Every kind of event with the module that emits it, in name order.
    pub fn with_modules(&self) -> impl Iterator<Item = (&'static str, &EventInfo)> {
        self.events.iter().map(|(module, event)| (*module, event))
    }

    /// Streamable events: (emitting module, event), in name order.
    pub fn streamable(&self) -> Vec<(&'static str, EventInfo)> {
        self.events.iter().filter(|(_, event)| event.stream.is_some()).copied().collect()
    }

    /// The events declared [`EventInfo::to_recipient`]: (emitting module, event), in name order.
    pub(crate) fn for_recipient(&self) -> Vec<(&'static str, EventInfo)> {
        self.events.iter().filter(|(_, event)| event.recipient).copied().collect()
    }

    /// The names of the events of `module` declared [`EventInfo::to_recipient`].
    pub(crate) fn recipient_events(&self, module: &str) -> Arc<[&'static str]> {
        self.events
            .iter()
            .filter(|(owner, event)| *owner == module && event.recipient)
            .map(|(_, event)| event.name)
            .collect()
    }

    /// The events of `module` declared [`EventInfo::about_unit`].
    pub(crate) fn unit_events(&self, module: &str) -> Arc<[&'static str]> {
        self.events
            .iter()
            .filter(|(owner, event)| *owner == module && event.scope == Some(EventScope::Unit))
            .map(|(_, event)| event.name)
            .collect()
    }

    /// The events of `module` declared [`EventInfo::of`]: (name, Rust type of the payload).
    pub(crate) fn payload_types(&self, module: &str) -> Arc<[(&'static str, &'static str)]> {
        self.events
            .iter()
            .filter(|(owner, _)| *owner == module)
            .filter_map(|(_, event)| Some((event.name, event.payload_type_name()?)))
            .collect()
    }

    /// Modules that emit at least one event (i.e. that have a `<module>_events` table).
    pub fn modules(&self) -> Vec<&'static str> {
        let modules: BTreeSet<&'static str> =
            self.events.iter().map(|(module, _)| *module).collect();
        modules.into_iter().collect()
    }
}

/// Whether `name` has the form `<module>.<segment>`.
fn has_module_prefix(module: &str, name: &str) -> bool {
    name.split_once('.').is_some_and(|(prefix, rest)| prefix == module && is_identifier(rest))
}
