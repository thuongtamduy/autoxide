//! The catalog of every permission of the program, with the separation-of-duties rules modules declare:
//! pairs of permissions one person should not hold together, and commands that need a second person.

use std::collections::BTreeSet;
use std::sync::Arc;

use super::Permission;
use crate::module::is_identifier;

/// All permissions of the program, in name order.
#[derive(Debug, Clone, Default)]
pub struct PermissionCatalog {
    // `Arc`: danh mục dựng một lần lúc khởi động rồi chia cho nhiều module đọc.
    permissions: Arc<Vec<Permission>>,
    // Luật tách nhiệm vụ module khai.
    duties: Arc<Duties>,
}

impl PermissionCatalog {
    /// Validates and collects the permissions of modules (`(module name, its permissions)`).
    /// Returns all problems at once if there are any.
    pub fn new(modules: Vec<(&'static str, Vec<Permission>)>) -> Result<Self, Vec<String>> {
        let mut problems = Vec::new();
        let mut seen = BTreeSet::new();
        let mut permissions = Vec::new();
        for (module, declared) in modules {
            for permission in declared {
                problems.extend(name_problem(module, permission.name));
                if permission.description.trim().is_empty() {
                    problems.push(format!(
                        "permission `{}` of module `{module}` has no description",
                        permission.name
                    ));
                }
                if !seen.insert(permission.name) {
                    problems.push(format!("permission `{}` is declared twice", permission.name));
                }
                permissions.push(permission);
            }
        }
        if !problems.is_empty() {
            return Err(problems);
        }
        permissions.sort();
        Ok(PermissionCatalog { permissions: Arc::new(permissions), duties: Arc::default() })
    }

    /// Whether a permission named `name` exists.
    pub fn contains(&self, name: &str) -> bool {
        self.permissions.iter().any(|permission| permission.name == name)
    }

    /// All permissions, in name order.
    pub fn iter(&self) -> impl Iterator<Item = &Permission> {
        self.permissions.iter()
    }
}

/// Problem with the permission name `name` declared by module `module`, if any.
fn name_problem(module: &str, name: &str) -> Option<String> {
    let mut segments = name.split('.');
    let valid = segments.next() == Some(module)
        && segments.clone().next().is_some()
        && segments.all(is_identifier);
    (!valid).then(|| {
        format!(
            "permission `{name}` of module `{module}` must be named `{module}.<action>`, with \
             segments of lowercase letters, digits and `_` (e.g. `{module}.write`)"
        )
    })
}

/// Two permissions one person should not hold together (separation of duties), e.g. creating suppliers and approving
/// payments to suppliers. A module declares the pairs ([`Manifest::conflicts`](crate::module::Manifest::conflicts));
/// saving a role that holds both is allowed but warned about, and reported in access reviews.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PermissionConflict {
    first: &'static str,
    second: &'static str,
    reason: &'static str,
}

impl PermissionConflict {
    /// `first` and `second` should not be held by one person; `reason` (English) says why.
    pub const fn new(first: &Permission, second: &Permission, reason: &'static str) -> Self {
        PermissionConflict { first: first.name, second: second.name, reason }
    }

    /// The first permission.
    pub fn first(&self) -> &'static str {
        self.first
    }

    /// The second permission.
    pub fn second(&self) -> &'static str {
        self.second
    }

    /// Why one person should not hold both.
    pub fn reason(&self) -> &'static str {
        self.reason
    }
}

// Luật tách nhiệm vụ của mọi module.
#[derive(Debug, Default)]
struct Duties {
    conflicts: Vec<PermissionConflict>,
}

impl PermissionCatalog {
    /// Adds the separation-of-duties rules of the modules (`(module, conflicts)`), checking that every permission
    /// exists. Returns all problems at once.
    pub(crate) fn with_duties(
        mut self,
        modules: Vec<(&'static str, Vec<PermissionConflict>)>,
    ) -> Result<Self, Vec<String>> {
        let mut problems = Vec::new();
        let mut duties = Duties::default();
        for (module, conflicts) in modules {
            for conflict in conflicts {
                for name in [conflict.first, conflict.second] {
                    if !self.contains(name) {
                        problems.push(format!(
                            "module `{module}` declares a conflict with unknown permission `{name}`"
                        ));
                    }
                }
                if conflict.first == conflict.second {
                    problems.push(format!(
                        "module `{module}` declares `{}` in conflict with itself",
                        conflict.first
                    ));
                }
                duties.conflicts.push(conflict);
            }
        }
        if !problems.is_empty() {
            return Err(problems);
        }
        self.duties = Arc::new(duties);
        Ok(self)
    }

    /// Every declared pair of conflicting permissions.
    pub fn conflicts(&self) -> &[PermissionConflict] {
        &self.duties.conflicts
    }

    /// The declared pairs whose two permissions both pass `held` (e.g. a role's permissions, a user's).
    pub fn conflicts_among(&self, held: impl Fn(&str) -> bool) -> Vec<PermissionConflict> {
        self.duties
            .conflicts
            .iter()
            .filter(|conflict| held(conflict.first) && held(conflict.second))
            .copied()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUPPLIERS: Permission = Permission::new("demo.suppliers", "Create suppliers.");
    const PAY: Permission = Permission::new("demo.pay", "Approve payments.");

    #[test]
    fn khai_cap_quyen_xung_dot() {
        let catalog = PermissionCatalog::new(vec![("demo", vec![SUPPLIERS, PAY])]).unwrap();
        let conflict =
            PermissionConflict::new(&SUPPLIERS, &PAY, "Fake suppliers paid by the same person.");
        let catalog = catalog.with_duties(vec![("demo", vec![conflict])]).unwrap();
        assert_eq!(catalog.conflicts_among(|name| name.starts_with("demo.")), vec![conflict]);
        assert!(catalog.conflicts_among(|name| name == "demo.pay").is_empty());
        // Sai: permission lạ, cặp tự xung đột với chính nó.
        const OTHER: Permission = Permission::new("demo.other", "Other.");
        let bad = PermissionCatalog::new(vec![("demo", vec![SUPPLIERS, PAY])])
            .unwrap()
            .with_duties(vec![(
                "demo",
                vec![
                    PermissionConflict::new(&SUPPLIERS, &OTHER, "x"),
                    PermissionConflict::new(&PAY, &PAY, "x"),
                ],
            )])
            .unwrap_err();
        assert_eq!(bad.len(), 2, "{bad:?}");
    }
}
