//! The catalog of every kind of event in the program (experimental: `autoxide_kernel::unstable::event`).

use std::collections::BTreeSet;
use std::sync::Arc;

use super::{EventInfo, EventScope};
use crate::access::Permission;
use crate::module::is_identifier;

/// Who may read the payload of a recorded event ([`EventCatalog::payload_readers`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PayloadReaders {
    /// Whoever may read the record that keeps it: the event declares no personal data.
    All,
    /// Holders of this permission at the event's unit ([`EventInfo::personal`]; ask
    /// [`Principal::sees_personal_at`](crate::access::Principal::sees_personal_at)).
    Holding(crate::access::Permission),
    /// Nobody: no running module declares the event, so whether its payload carries personal data is unknown.
    Nobody,
}

/// Every kind of event in the program, in name order.
#[derive(Debug, Clone, Default)]
pub struct EventCatalog {
    events: Arc<Vec<(&'static str, EventInfo)>>,
    /// The events declared [`EventInfo::activity_only_for`], with their readers: collected once, so reading a record's
    /// activity does not go through every event.
    limited: Arc<[(&'static str, &'static [Permission])]>,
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
                        || event.activity_readers().is_some()
                        || event.personal_permission().is_some())
                {
                    problems.push(format!(
                        "event `{}` is declared `to_recipient`: it reaches its recipient alone, so it cannot also be \
                         `streamable`, `to_audience`, `activity`, `activity_only_for` or `personal`",
                        event.name
                    ));
                }
                problems.extend(activity_problems(&event));
                problems.extend(hashed_problems(&event));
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
        let limited = limited(events.iter().map(|(_, event)| event)).collect();
        Ok(EventCatalog { events: Arc::new(events), limited })
    }

    /// Adds what the turned-off modules declare [`EventInfo::activity_only_for`]: their events are not in the
    /// catalog, but lines they recorded about records of running modules still are in the audit log.
    pub(crate) fn with_turned_off(mut self, events: &[EventInfo]) -> Self {
        self.limited = self.limited.iter().copied().chain(limited(events.iter())).collect();
        self
    }

    /// The events a caller must not learn about in the activity of a record ([`EventInfo::activity_only_for`]): those
    /// for which `holds` is false for every permission declared.
    pub(crate) fn hidden_in_activity(
        &self,
        holds: impl Fn(&Permission) -> bool,
    ) -> impl Iterator<Item = &'static str> {
        self.limited
            .iter()
            .filter(move |(_, readers)| !readers.iter().any(&holds))
            .map(|(name, _)| *name)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.events.iter().any(|(_, event)| event.name == name)
    }

    /// Who may read a kept payload of the event `name` (an audit entry, a webhook delivery): one rule for every module
    /// that shows payloads of other modules' events.
    pub fn payload_readers(&self, name: &str) -> PayloadReaders {
        match self.iter().find(|event| event.name == name) {
            None => PayloadReaders::Nobody,
            Some(event) => {
                event.personal_permission().map_or(PayloadReaders::All, PayloadReaders::Holding)
            }
        }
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

/// The events declared [`EventInfo::activity_only_for`]: (name, readers).
fn limited<'a>(
    events: impl Iterator<Item = &'a EventInfo>,
) -> impl Iterator<Item = (&'static str, &'static [Permission])> {
    events.filter_map(|event| Some((event.name, event.activity_readers()?)))
}

/// What is wrong with the [`EventInfo::activity_only_for`] of `event`: no reader at all, or another declaration that
/// tells people outside the list about the event.
// `activity` (trang hoạt động gần đây) và `streamable` (luồng SSE) tự nêu ai được thấy event. Bắt quyền đó nằm trong danh
// sách thì hai nơi ấy không phải kiểm thêm gì lúc chạy, và không có khai báo nào tự mâu thuẫn.
fn activity_problems(event: &EventInfo) -> Vec<String> {
    let Some(readers) = event.activity_readers() else { return Vec::new() };
    if readers.is_empty() {
        return vec![format!(
            "event `{}` is declared `activity_only_for` nobody; name at least one permission",
            event.name
        )];
    }
    // Người có tên trong `audience` nhận cả payload qua luồng mà không cần quyền nào.
    let audience = event.has_audience().then(|| {
        format!(
            "event `{}` is declared both `activity_only_for` and `to_audience`, which sends it to people who hold none of \
             the listed permissions; keep one of the two",
            event.name
        )
    });
    let line = event.activity_line().map(|(_, reader)| ("activity", reader));
    let stream = event.stream_permission().map(|reader| ("streamable", reader));
    line.into_iter()
        .chain(stream)
        .filter(|(_, reader)| !readers.iter().any(|listed| listed.name() == reader.name()))
        .map(|(shown, reader)| {
            format!(
                "event `{}` is declared `{shown}` for `{}`, which its `activity_only_for` does not list; use one of \
                 the listed permissions, or list this one too",
                event.name,
                reader.name()
            )
        })
        .chain(audience)
        .collect()
}

/// What is wrong with the [`EventInfo::hashed`] paths of `event`: a path that is not lowercase identifiers joined by
/// `.`, a path named twice, a path missing from the declared payload schema.
fn hashed_problems(event: &EventInfo) -> Vec<String> {
    let schema = event.payload_schema();
    let mut problems = Vec::new();
    let mut seen = BTreeSet::new();
    for path in event.hashed {
        if !path.split('.').all(is_identifier) {
            problems.push(format!(
                "event `{}` hashes `{path}`, which is not a dotted path of lowercase identifiers (e.g. `after.email`)",
                event.name
            ));
        } else if !seen.insert(*path) {
            problems.push(format!("event `{}` hashes `{path}` twice", event.name));
        } else if let Some(schema) = &schema
            && !schema_has_path(schema, schema, &path.split('.').collect::<Vec<_>>(), 0)
        {
            problems.push(format!(
                "event `{}` hashes `{path}`, which its payload schema does not have",
                event.name
            ));
        }
    }
    problems
}

/// Whether the JSON Schema `node` (inside the standalone document `root`, whose `$ref`s point to `#/$defs/…`) has an
/// object property at `path`, looking through `$ref`, `allOf`, `anyOf` and `oneOf`. `depth` stops a recursive type.
fn schema_has_path(
    root: &serde_json::Value,
    node: &serde_json::Value,
    path: &[&str],
    depth: usize,
) -> bool {
    let Some((first, rest)) = path.split_first() else {
        return true;
    };
    if depth > 32 {
        return false;
    }
    if let Some(target) = node.get("$ref").and_then(serde_json::Value::as_str)
        && let Some(found) = target.strip_prefix('#').and_then(|pointer| root.pointer(pointer))
        && schema_has_path(root, found, path, depth + 1)
    {
        return true;
    }
    let branches = ["allOf", "anyOf", "oneOf"]
        .iter()
        .filter_map(|key| node.get(key).and_then(serde_json::Value::as_array))
        .flatten();
    for branch in branches {
        if schema_has_path(root, branch, path, depth + 1) {
            return true;
        }
    }
    node.pointer(&format!("/properties/{first}"))
        .is_some_and(|property| schema_has_path(root, property, rest, depth + 1))
}

/// Whether `name` has the form `<module>.<segment>`.
fn has_module_prefix(module: &str, name: &str) -> bool {
    name.split_once('.').is_some_and(|(prefix, rest)| prefix == module && is_identifier(rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    const READ: Permission = Permission::new("notes.read", "Read notes.");
    const MODERATE: Permission = Permission::new("notes.moderate", "Moderate notes.");
    const LEGAL: Permission = Permission::new("notes.legal", "Handle legal requests.");

    fn event(name: &'static str) -> EventInfo {
        EventInfo::new(name, "Something happened.")
    }

    fn hidden(catalog: &EventCatalog, held: &[Permission]) -> Vec<&'static str> {
        catalog.hidden_in_activity(|permission| held.contains(permission)).collect()
    }

    #[test]
    fn giau_event_voi_nguoi_khong_giu_quyen_nao_trong_danh_sach() {
        let catalog = EventCatalog::new(vec![(
            "notes",
            vec![
                event("notes.created").activity("{actor} created", READ),
                event("notes.reported").activity_only_for(&[MODERATE, LEGAL]),
                event("notes.warned").activity_only_for(&[MODERATE]),
            ],
        )])
        .unwrap();
        assert_eq!(hidden(&catalog, &[READ]), ["notes.reported", "notes.warned"]);
        assert_eq!(hidden(&catalog, &[READ, LEGAL]), ["notes.warned"]);
        assert!(hidden(&catalog, &[MODERATE]).is_empty());

        let off = [event("tags.a"), event("tags.b").activity_only_for(&[LEGAL])];
        let catalog = catalog.with_turned_off(&off);
        assert_eq!(hidden(&catalog, &[MODERATE]), ["tags.b"]);
        assert!(
            !catalog.contains("tags.b"),
            "a turned-off module's event stays out of the catalog"
        );
    }

    #[test]
    fn khai_gioi_han_mau_thuan_bi_chan() {
        let limited = |name| event(name).activity_only_for(&[MODERATE, LEGAL]);
        EventCatalog::new(vec![(
            "notes",
            vec![limited("notes.a").activity("{actor}", MODERATE).streamable(LEGAL)],
        )])
        .unwrap();
        for wrong in [
            event("notes.a").activity_only_for(&[]),
            limited("notes.a").activity("{actor}", READ),
            limited("notes.a").streamable(READ),
            limited("notes.a").streamable(LEGAL).to_audience(),
            limited("notes.a").to_recipient(),
        ] {
            let problems = EventCatalog::new(vec![("notes", vec![wrong])]).unwrap_err();
            assert_eq!(problems.len(), 1, "{problems:#?}");
            assert!(problems[0].contains("activity_only_for"), "{problems:#?}");
        }
    }
}
