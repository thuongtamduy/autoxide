// Sổ các loại bản ghi chia sẻ được (`StartContext::shareable`). Tách khỏi `shares.rs` theo trách nhiệm.

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};

use uuid::Uuid;

use crate::access::{OrgTarget, ShareKind, ShareTarget};
use crate::error::Error;
use crate::tenancy::TenantContext;

/// One registered kind: its declaration, how to find a record's unit and owner, and the module.
type Entry = (ShareKind, Arc<dyn ShareTarget>, &'static str);

/// The change feed of a kind that is also syncable (`SyncResource::shared_as`).
pub(super) type SyncLink = (crate::sync::SyncLog, crate::sync::SyncResource);

/// Registry of shareable kinds (`StartContext::shareable`). Cheap to clone.
#[derive(Clone, Default)]
pub(crate) struct Shareables {
    entries: Arc<RwLock<BTreeMap<&'static str, Entry>>>,
    /// Kinds whose records are also synced offline, by kind name.
    synced: Arc<RwLock<BTreeMap<&'static str, SyncLink>>>,
}

impl std::fmt::Debug for Shareables {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let entries = self.entries.read().unwrap_or_else(PoisonError::into_inner);
        f.debug_struct("Shareables").field("kinds", &entries.keys().collect::<Vec<_>>()).finish()
    }
}

/// [`Shareables::downgrade`]: reads the registry while it lives.
#[derive(Clone, Debug, Default)]
pub(crate) struct WeakShareables(std::sync::Weak<RwLock<BTreeMap<&'static str, Entry>>>);

/// Stands in for a module's [`ShareTarget`] once the modules stopped ([`Shareables::release`]): every record is refused.
struct Stopped;

#[async_trait::async_trait]
impl ShareTarget for Stopped {
    async fn target(&self, _: &TenantContext, _: Uuid) -> Result<Option<OrgTarget>, Error> {
        Err(crate::module::stopped())
    }

    // Viết riêng: bản mặc định không hỏi gì khi danh sách rỗng, nên trả "không có gì" như thật.
    async fn targets(
        &self,
        _: &TenantContext,
        _: &[Uuid],
    ) -> Result<Vec<(Uuid, OrgTarget)>, Error> {
        Err(crate::module::stopped())
    }
}

impl WeakShareables {
    /// How to find a record's unit and owner, for kind `name` (offline sync checks a caller's unit fence with it).
    pub(crate) fn target(&self, name: &str) -> Option<Arc<dyn ShareTarget>> {
        let Some(entries) = self.0.upgrade() else {
            // Sổ đã bị bỏ (khác với chưa từng có sổ): từ chối, không phải "loại này không chia sẻ được".
            let never = self.0.ptr_eq(&std::sync::Weak::new());
            return (!never).then(|| Arc::new(Stopped) as Arc<dyn ShareTarget>);
        };
        let entries = entries.read().unwrap_or_else(PoisonError::into_inner);
        entries.get(name).map(|(_, target, _)| Arc::clone(target))
    }
}

fn is_relation_name(name: &str) -> bool {
    (1..=50).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

impl Shareables {
    /// Registers kind `kind` of module `module`. Its relations' permissions must be declared (in `catalog`).
    pub(crate) fn register(
        &self,
        module: &'static str,
        kind: ShareKind,
        target: Arc<dyn ShareTarget>,
        catalog: &crate::access::PermissionCatalog,
        sync: Option<SyncLink>,
    ) -> Result<(), Error> {
        let name = kind.name();
        let invalid = |why: String| Err(Error::internal(format!("shareable kind `{name}`: {why}")));
        if !name.starts_with(&format!("{module}.")) {
            return invalid(format!("must be named `{module}.<kind>`"));
        }
        if kind.relations().is_empty() {
            return invalid("declares no relation".to_owned());
        }
        let mut permissions = vec![kind.manage()];
        // Guard ([`ShareKind::guarded_by`]) cũng phải là permission đã khai: tên sai thì khởi động báo lỗi, không im lặng
        // chặn mọi người không phải chủ.
        permissions.extend(kind.guard());
        for (index, relation) in kind.relations().iter().enumerate() {
            if !is_relation_name(relation.name()) {
                return invalid(format!(
                    "relation `{}` must be 1 to 50 lowercase letters or `_`",
                    relation.name()
                ));
            }
            if kind.relations()[..index].iter().any(|other| other.name() == relation.name()) {
                return invalid(format!("relation `{}` is declared twice", relation.name()));
            }
            if relation.permissions().is_empty() {
                return invalid(format!("relation `{}` gives no permission", relation.name()));
            }
            permissions.extend(relation.permissions().iter().copied());
        }
        if let Some(unknown) = permissions.iter().find(|p| !catalog.contains(p.name())) {
            return invalid(format!(
                "permission `{}` is not declared by any module (`Manifest::permissions`)",
                unknown.name()
            ));
        }
        let mut entries = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        if entries.contains_key(name) {
            return invalid("is registered twice".to_owned());
        }
        entries.insert(name, (kind, target, module));
        if let Some(sync) = sync {
            self.synced.write().unwrap_or_else(PoisonError::into_inner).insert(name, sync);
        }
        Ok(())
    }

    /// Drops what the modules registered to find their records (the module registry does this when it is dropped): a
    /// module holding `Shares` holds this registry, which holds the module. The kinds themselves stay, since they are
    /// plain declarations and decide what an API key for selected records is closed to
    /// ([`Shares::shared_permissions`](crate::access::Shares::shared_permissions)): with none, it would be closed to
    /// nothing. Asking where a record is fails from then on.
    pub(crate) fn release(&self) {
        let mut dropped = Vec::new();
        for (_, target, _) in
            self.entries.write().unwrap_or_else(PoisonError::into_inner).values_mut()
        {
            dropped.push(std::mem::replace(target, Arc::new(Stopped)));
        }
        // Bỏ service của module SAU khi nhả khoá: huỷ nó có thể đọc lại sổ này.
        drop(dropped);
    }

    /// The change feed of kind `name`, when its records are also synced offline.
    pub(super) fn synced(&self, name: &str) -> Option<SyncLink> {
        self.synced.read().unwrap_or_else(PoisonError::into_inner).get(name).cloned()
    }

    /// A handle that does not keep the registry alive (offline sync holds one: the registry holds the sync feeds and
    /// the modules' lookups, which hold their feeds — a strong handle back would never be freed).
    pub(crate) fn downgrade(&self) -> WeakShareables {
        WeakShareables(Arc::downgrade(&self.entries))
    }

    pub(super) fn get(&self, name: &str) -> Option<Entry> {
        self.entries.read().unwrap_or_else(PoisonError::into_inner).get(name).cloned()
    }

    /// Every registered kind, by name.
    pub(crate) fn all(&self) -> Vec<ShareKind> {
        let entries = self.entries.read().unwrap_or_else(PoisonError::into_inner);
        entries.values().map(|(kind, _, _)| *kind).collect()
    }
}
