//! Checks the lifecycle events every module declares (split out of `mod.rs` by responsibility, code moved only).

use crate::event::EventCatalog;
use crate::module::Loaded;

/// Lifecycle events of every module declared, after validation: the event must be declared by that module
/// itself, the kind must belong to that module, and an event is declared only once. Errors are added to
/// `problems`.
pub(super) fn checked_resource_events(
    modules: &[Loaded],
    events: &EventCatalog,
    problems: &mut Vec<String>,
) -> Vec<crate::resource::companions::ResourceEvent> {
    let mut found: Vec<crate::resource::companions::ResourceEvent> = Vec::new();
    for module in modules {
        let name = module.name();
        let own = |text: &str| {
            text.strip_prefix(name).and_then(|rest| rest.strip_prefix('.')).is_some_and(|rest| {
                !rest.is_empty()
                    && rest
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            })
        };
        for declared in module.manifest().resource_events {
            if !own(declared.kind) {
                problems.push(format!(
                    "module `{name}` declares a lifecycle event for resource type `{}`; it must \
                     be `{name}.<lower_case_name>`",
                    declared.kind
                ));
            }
            if !own(declared.event) || !events.contains(declared.event) {
                problems.push(format!(
                    "module `{name}` declares `{}` as a lifecycle event, but does not declare \
                     that event in `Manifest::events`",
                    declared.event
                ));
            }
            if found.iter().any(|known| known.event == declared.event) {
                problems.push(format!("lifecycle event `{}` is declared twice", declared.event));
            }
            found.push(declared);
        }
    }
    found
}
