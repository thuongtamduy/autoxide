//! The registry of the kinds of record modules register, for whoever asks about a record of another module.
//!
//! - Obtained at startup and kept: `context.kernel::<ResourceDirectory>()?`. It also holds the kinds registered by modules
//!   that start AFTER.
//! - [`ResourceDirectory::resolve`] names records for a caller; those the caller may not know of are absent.

use std::collections::HashMap;
use std::sync::Arc;

use super::companions::{BadgeResolver, ResourceRef, ResourceTree};
use super::labels::{LabelSources, RecordLabels};
use super::{Resource, ResourceResolver};
use crate::access::Principal;
use crate::error::Error;
use crate::i18n::Language;
use crate::module::Registrations;
use crate::tenancy::TenantContext;

/// A registered badge computer: module, kind of object, the badges it can return, the computer.
type BadgeEntry = (&'static str, &'static str, &'static [&'static str], Arc<dyn BadgeResolver>);

type Entry = (&'static str, Arc<dyn ResourceResolver>);
type TreeEntry = (&'static str, Arc<dyn ResourceTree>);

/// Registry of kinds of objects. Cheap to clone: every clone sees the same registry.
#[derive(Clone, Default)]
pub struct ResourceDirectory {
    // Ghi chỉ lúc khởi động; đọc mỗi lần tra. Không giữ khoá qua `await`.
    entries: Arc<Registrations<Vec<Entry>>>,
    trees: Arc<Registrations<Vec<TreeEntry>>>,
    badges: Arc<Registrations<Vec<BadgeEntry>>>,
    labels: LabelSources,
}

impl std::fmt::Debug for ResourceDirectory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResourceDirectory").field("types", &self.types()).finish()
    }
}

/// Badge code: lowercase letters, digits, `_`, starting with a letter, at most 32 characters (e.g. `verified_member`).
fn is_badge(code: &str) -> bool {
    code.len() <= 32
        && code.starts_with(|c: char| c.is_ascii_lowercase())
        && code.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// The name of a kind: `<module>.<lower_case_name>`, of the registering module itself.
fn check_kind(module: &str, kind: &str) -> Result<(), Error> {
    let name = kind.strip_prefix(module).and_then(|rest| rest.strip_prefix('.'));
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
    if name.is_some_and(|name| !name.is_empty() && name.chars().all(allowed)) {
        return Ok(());
    }
    Err(Error::internal(format!(
        "module `{module}` registers resource type `{kind}`; it must be `{module}.<lower_case_name>`"
    )))
}

impl ResourceDirectory {
    /// Drops everything modules registered (the module registry does this when it is dropped): a module's service
    /// both holds this registry and is held by it, so without this the two keep each other alive after the program
    /// is dropped. From then on every kind is [known](Self::knows) and asking about it fails: a caller that skips what
    /// nobody registered must not take the empty registry for that.
    pub(crate) fn release(&self) {
        self.entries.release();
        self.trees.release();
        self.badges.release();
        self.labels.release();
    }

    /// Registers `labels` of module `module` for the fields `fields` (see [`RecordLabels`]). Modules use
    /// [`StartContext::record_labels`](crate::module::StartContext::record_labels).
    pub(crate) fn register_labels(
        &self,
        module: &'static str,
        fields: &[&'static str],
        labels: Arc<dyn RecordLabels>,
    ) -> Result<(), Error> {
        self.labels.register(module, fields, labels)
    }

    /// Who names the record IDs held by fields named `field`.
    pub(crate) fn labels_of(&self, field: &str) -> Option<Arc<dyn RecordLabels>> {
        self.labels.of(field)
    }

    /// Registers kind `kind` of module `module` (the name must be `<module>.<kind>`). Modules use
    /// [`StartContext::resource_type`](crate::module::StartContext::resource_type).
    pub fn register(
        &self,
        module: &str,
        kind: &'static str,
        resolver: Arc<dyn ResourceResolver>,
    ) -> Result<(), Error> {
        check_kind(module, kind)?;
        self.entries.change(|entries| {
            if entries.iter().any(|(name, _)| *name == kind) {
                return Err(Error::internal(format!("resource type `{kind}` is registered twice")));
            }
            entries.push((kind, resolver));
            Ok(())
        })?
    }

    /// Registers `tree` for kind `kind` of module `module`: its records have children. Modules use
    /// [`StartContext::resource_tree`](crate::module::StartContext::resource_tree).
    pub fn register_tree(
        &self,
        module: &str,
        kind: &'static str,
        tree: Arc<dyn ResourceTree>,
    ) -> Result<(), Error> {
        check_kind(module, kind)?;
        self.trees.change(|entries| {
            if entries.iter().any(|(name, _)| *name == kind) {
                return Err(Error::internal(format!(
                    "the tree of resource type `{kind}` is registered twice"
                )));
            }
            entries.push((kind, tree));
            Ok(())
        })?
    }

    /// The registered kinds.
    pub fn types(&self) -> Vec<&'static str> {
        self.listed().unwrap_or_default()
    }

    /// Like [`types`](Self::types), but an error once the modules are gone: for an answer that shows them.
    pub(crate) fn listed(&self) -> Result<Vec<&'static str>, Error> {
        self.entries.read(|entries| entries.iter().map(|(kind, _)| *kind).collect())
    }

    /// Whether there is a resolver for kind `kind`.
    pub fn knows(&self, kind: &str) -> bool {
        self.listed().map_or(true, |kinds| kinds.contains(&kind))
    }

    /// The records `ids` of kind `kind` that `caller` may know of, by ID, named in `language`. An ID that does not exist and
    /// one `caller` may not see are absent alike ([`ResourceResolver::resolve`]). An error when there is no resolver for
    /// this kind (ask [`knows`](Self::knows) first if the kind may not be registered). May call another module: call it
    /// OUTSIDE a write transaction.
    pub async fn resolve(
        &self,
        tenant: &TenantContext,
        kind: &str,
        caller: &Principal,
        ids: &[String],
        language: Language,
    ) -> Result<HashMap<String, Resource>, Error> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        self.resolver(kind)?.resolve(tenant, caller, ids, language).await
    }

    /// Whether kind `kind` has a tree (has [`children`](Self::children)); `false` also when not registered.
    pub fn has_children(&self, kind: &str) -> bool {
        self.tree(kind).is_ok_and(|tree| tree.is_some())
    }

    /// At most `limit` public children of `id` (kind `kind`); none for a kind without a tree. An error when there is no
    /// resolver for this kind.
    pub async fn children(
        &self,
        tenant: &TenantContext,
        kind: &str,
        id: &str,
        language: Language,
        limit: usize,
    ) -> Result<Vec<ResourceRef>, Error> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        self.resolver(kind)?;
        let Some(tree) = self.tree(kind)? else { return Ok(Vec::new()) };
        let mut found = tree.children(tenant, id, language, limit).await?;
        found.truncate(limit);
        Ok(found)
    }

    fn tree(&self, kind: &str) -> Result<Option<Arc<dyn ResourceTree>>, Error> {
        self.trees.read(|entries| {
            entries.iter().find(|(name, _)| *name == kind).map(|(_, tree)| tree.clone())
        })
    }

    fn resolver(&self, kind: &str) -> Result<Arc<dyn ResourceResolver>, Error> {
        let resolver = self.entries.read(|entries| {
            entries.iter().find(|(name, _)| *name == kind).map(|(_, resolver)| resolver.clone())
        })?;
        resolver
            .ok_or_else(|| Error::internal(format!("no module resolves resource type `{kind}`")))
    }

    /// Registers the badge computer of module `module` for kind `kind`; any module's kind is allowed
    /// (e.g. `members` computes `verified_member` for `forum.post`). `codes`: every badge this
    /// computer can return. A badge of a kind is computed by only one module. Modules use
    /// [`StartContext::badge_source`](crate::module::StartContext::badge_source).
    pub fn register_badges(
        &self,
        module: &'static str,
        kind: &'static str,
        codes: &'static [&'static str],
        resolver: Arc<dyn BadgeResolver>,
    ) -> Result<(), Error> {
        if codes.is_empty() || !codes.iter().all(|code| is_badge(code)) {
            return Err(Error::internal(format!(
                "module `{module}` registers badges {codes:?} for `{kind}`; list at least one, \
                 each lower_case letters, digits and `_`, at most 32 characters"
            )));
        }
        self.badges.change(|entries| {
            for (owner, known, taken, _) in entries.iter() {
                let same = codes.iter().find(|code| *known == kind && taken.contains(code));
                if let Some(code) = same {
                    return Err(Error::internal(format!(
                        "badge `{code}` of `{kind}` is registered by modules `{owner}` and `{module}`"
                    )));
                }
            }
            entries.push((module, kind, codes, resolver));
            Ok(())
        })?
    }

    /// Every possible badge of kind `kind`, in registration order.
    pub fn badge_codes(&self, kind: &str) -> Vec<&'static str> {
        self.badges
            .read(|entries| {
                entries
                    .iter()
                    .filter(|(_, known, _, _)| *known == kind)
                    .flat_map(|(_, _, codes, _)| codes.iter().copied())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Badges of `author` on object `id` of kind `kind`, gathered from every computer of that kind, in
    /// registration order, without duplicates. Empty when the kind has no computer. May call another module:
    /// call it OUTSIDE a write transaction.
    pub async fn badges(
        &self,
        tenant: &TenantContext,
        kind: &str,
        id: &str,
        author: &Principal,
    ) -> Result<Vec<&'static str>, Error> {
        let sources: Vec<(&'static [&'static str], Arc<dyn BadgeResolver>)> =
            self.badges.read(|entries| {
                entries
                    .iter()
                    .filter(|(_, known, _, _)| *known == kind)
                    .map(|(_, _, codes, resolver)| (*codes, resolver.clone()))
                    .collect()
            })?;
        let mut found = Vec::new();
        for (codes, resolver) in sources {
            for code in resolver.badges(tenant, id, author).await? {
                if let Some(code) = codes.iter().find(|known| **known == code)
                    && !found.contains(code)
                {
                    found.push(*code);
                }
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests;
