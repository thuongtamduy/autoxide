//! Checks the permissions events name as their readers (split out of `mod.rs` by responsibility).

use crate::access::PermissionCatalog;
use crate::event::EventCatalog;

/// Events streamed, or limited in a record's activity, with a permission no module declares.
// Gõ sai tên quyền thì không ai giữ được nó: event lặng lẽ không tới ai.
pub(super) fn unknown_permissions(
    events: &EventCatalog,
    permissions: &PermissionCatalog,
) -> Vec<String> {
    let mut problems = Vec::new();
    for (module, event) in events.with_modules() {
        let name = event.name();
        if let Some(permission) = event.stream_permission()
            && !permissions.contains(permission.name())
        {
            problems.push(format!(
                "event `{name}` of module `{module}` is streamable with permission `{}`, which no \
                 module declares, or its module is turned off",
                permission.name()
            ));
        }
        for permission in event.activity_readers().unwrap_or_default() {
            if !permissions.contains(permission.name()) {
                problems.push(format!(
                    "event `{name}` of module `{module}` is declared `activity_only_for` permission `{}`, which no \
                     module declares, or its module is turned off",
                    permission.name()
                ));
            }
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use crate::access::Permission;
    use crate::event::EventInfo;
    use crate::module::{Manifest, Module, Modules};

    const READ: Permission = Permission::new("notes.read", "Read notes.");
    const TYPO: Permission = Permission::new("notes.moderat", "Not declared.");

    struct Notes(EventInfo);

    impl Module for Notes {
        fn manifest(&self) -> Manifest {
            Manifest::new("notes", "").permissions([READ]).events([self.0])
        }
    }

    fn start(event: EventInfo) -> Result<(), String> {
        Modules::new(vec![Box::new(Notes(event))]).map(drop).map_err(|error| error.to_string())
    }

    #[test]
    fn quyen_cua_event_phai_co_that() {
        let event = EventInfo::new("notes.reported", "Reported.");
        start(event.activity_only_for(&[READ]).streamable(READ)).unwrap();

        // Một quyền đúng không che được quyền gõ sai bên cạnh.
        let error = start(event.activity_only_for(&[READ, TYPO])).unwrap_err();
        assert!(
            error.contains(
                "event `notes.reported` of module `notes` is declared `activity_only_for` permission `notes.moderat`, \
                 which no module declares, or its module is turned off"
            ),
            "{error}"
        );
        let error = start(event.streamable(TYPO)).unwrap_err();
        assert!(error.contains("streamable with permission `notes.moderat`, which no"), "{error}");
    }
}
