//! [`Contents`]: the kernel's side of the contract, between the modules that declare content and the scanner. It is the
//! only way a scanner reaches content, so the rules hold here, not in each scanner: only declared fields, only the
//! tenant asked for, only what may leave the server leaves it, only people who may read a record see it.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use uuid::Uuid;

use super::declared::ContentDeclaration;
use super::record::want_of;
use super::{ContentKind, ContentRecord, ContentSource, Coverage, MAX_IDS, Reading, Verdict, Want};
use crate::access::{OrgTarget, PermissionCatalog, Principal};
use crate::entitlement::EntitlementsHandle;
use crate::error::Error;
use crate::event::{Delivered, EventCatalog};
use crate::tenancy::{OrgId, TenantContext};

/// What every module declares and loads: the handle of a scanner, `context.kernel::<Contents>()?`. Cheap to clone. It
/// knows every module from the start, whatever the start order; the calls that load work once the server runs.
#[derive(Clone)]
pub struct Contents {
    inner: Arc<Inner>,
    entitlements: EntitlementsHandle,
}

struct Inner {
    declared: BTreeMap<&'static str, ContentDeclaration>,
    // Ghi chỉ lúc khởi động. `RwLock` chuẩn: không giữ qua `.await`.
    sources: RwLock<BTreeMap<&'static str, Arc<dyn ContentSource>>>,
    /// Set when the registry of modules is dropped: a load after that fails instead of finding nothing.
    released: AtomicBool,
}

/// What happened to a record, told by an event of its module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContentChange {
    pub kind: ContentKind,
    pub id: Uuid,
    /// The record is gone for good; otherwise read it again.
    pub removed: bool,
}

/// One kind and the module it belongs to.
struct Found<'a> {
    module: &'static str,
    declared: &'a ContentDeclaration,
    kind: ContentKind,
}

impl Contents {
    /// The registry of what the modules declare, with what is wrong with the declarations.
    pub(crate) fn build(
        declared: Vec<(&'static str, Option<ContentDeclaration>)>,
        events: &EventCatalog,
        permissions: &PermissionCatalog,
        entitlements: EntitlementsHandle,
    ) -> (Self, Vec<String>) {
        let declared: BTreeMap<_, _> = declared
            .into_iter()
            .filter_map(|(module, declaration)| Some((module, declaration?)))
            .collect();
        let problems = declared
            .iter()
            .flat_map(|(module, declaration)| declaration.problems(module, events, permissions))
            .collect();
        let sources = RwLock::default();
        let inner = Arc::new(Inner { declared, sources, released: AtomicBool::new(false) });
        (Contents { inner, entitlements }, problems)
    }

    pub(crate) fn register(
        &self,
        module: &'static str,
        source: Arc<dyn ContentSource>,
    ) -> Result<(), Error> {
        if self.inner.declared.get(module).is_none_or(|declared| declared.kinds.is_empty()) {
            return Err(Error::internal(format!(
                "module `{module}` contributes a `ContentSource` but declares no content kind in its manifest \
                 (`unstable.content(…)`)"
            )));
        }
        let mut sources = self.inner.sources.write().unwrap_or_else(PoisonError::into_inner);
        if sources.insert(module, source).is_some() {
            return Err(Error::internal(format!(
                "module `{module}` contributes a `ContentSource` twice"
            )));
        }
        Ok(())
    }

    /// The modules that declare content kinds without a source to load them (after every module has started).
    pub(crate) fn without_source(&self) -> Vec<&'static str> {
        let sources = self.inner.sources.read().unwrap_or_else(PoisonError::into_inner);
        let declared = self.inner.declared.iter();
        declared
            .filter(|(module, declared)| {
                !declared.kinds.is_empty() && !sources.contains_key(*module)
            })
            .map(|(module, _)| *module)
            .collect()
    }

    /// Drops the sources (with the registry of modules), so that the services they hold are freed.
    pub(crate) fn release(&self) {
        self.inner.released.store(true, Ordering::SeqCst);
        self.inner.sources.write().unwrap_or_else(PoisonError::into_inner).clear();
    }

    /// How each input of the module `module` is declared; `None`: the module declares nothing, so nothing of it is read.
    // Cho đồ thử (`TestApp::undeclared_content`), để so với OpenAPI.
    pub fn fields_of(&self, module: &str) -> Option<&[super::ContentField]> {
        self.inner.declared.get(module).map(|declared| declared.fields.as_slice())
    }

    /// Every kind of every module.
    pub fn kinds(&self) -> impl Iterator<Item = ContentKind> + '_ {
        self.inner.declared.values().flat_map(|declared| declared.kinds.iter().copied())
    }

    /// The kinds of the modules `tenant` has: the ones that can be loaded for it.
    pub async fn kinds_for(&self, tenant: &TenantContext) -> Result<Vec<ContentKind>, Error> {
        let mut kinds = Vec::new();
        for (module, declared) in &self.inner.declared {
            if !declared.kinds.is_empty()
                && self.entitlements.module_enabled(tenant.id(), module).await?
            {
                kinds.extend(declared.kinds.iter().copied());
            }
        }
        Ok(kinds)
    }

    /// The kind `key`; `None`: no installed module declares it.
    pub fn kind(&self, key: &str) -> Option<ContentKind> {
        self.kinds().find(|kind| kind.key() == key)
    }

    /// How the field `field` of the kind `kind` may be read; `None`: it is not declared.
    pub fn reading(&self, kind: &str, field: &str) -> Option<Reading> {
        self.find(kind)?.declared.reading(kind, field)
    }

    /// Every event that changes content, each name once: subscribe one handler to each, and let
    /// [`change`](Self::change) tell what it is about.
    pub fn events(&self) -> BTreeSet<&'static str> {
        self.kinds().flat_map(|kind| kind.changed().iter().chain(kind.removed()).copied()).collect()
    }

    /// The record `event` changed or removed; `None`: the event is not about a declared kind.
    pub fn change(&self, event: &Delivered) -> Option<ContentChange> {
        let (key, id) = event.subject.as_deref()?.split_once(':')?;
        let kind = self.kind(key)?;
        let id = Uuid::try_parse(id).ok()?;
        let name = event.name.as_str();
        let removed = kind.removed().contains(&name);
        (removed || kind.changed().contains(&name)).then_some(ContentChange { kind, id, removed })
    }

    /// The records `ids` of the kind `kind` as they are saved now, in any order; the ones that are gone or in the trash
    /// are left out. Any number of ids: the module is asked for [`MAX_IDS`] at a time.
    ///
    /// An error (`module_not_enabled`) when the tenant does not have the module ([`kinds_for`](Self::kinds_for)).
    pub async fn load(
        &self,
        tenant: &TenantContext,
        kind: &str,
        ids: &[Uuid],
        want: Want,
    ) -> Result<Vec<ContentRecord>, Error> {
        let (found, source) = self.source_for(tenant, kind).await?;
        let mut records = Vec::new();
        for ids in ids.chunks(MAX_IDS) {
            let asked: HashSet<Uuid> = ids.iter().copied().collect();
            let mut given = HashSet::new();
            for mut record in source.load(tenant, kind, ids, want).await? {
                // Bản ghi không hỏi tới: bỏ.
                if !asked.contains(&record.id) {
                    continue;
                }
                // Trả hai lần (vd mỗi ngôn ngữ một bản): bỏ bản sau thì chữ của nó không ai đọc mà bản ghi trông như sạch.
                if !given.insert(record.id) {
                    return Err(Error::internal(format!(
                        "the content source of `{kind}` gave the record {} twice: put every language in one record",
                        record.id
                    )));
                }
                if want == Want::Texts {
                    record.pictures.clear();
                }
                found.only_declared(&record)?;
                record.want = Some(want);
                record.whole = None;
                records.push(record);
            }
        }
        Ok(records)
    }

    /// An error when `record` has a field its module does not declare for the kind `kind`. [`load`](Self::load) checks it;
    /// a [`ContentChecker`](super::ContentChecker) calls this on every draft it is given.
    pub fn only_declared(&self, kind: &str, record: &ContentRecord) -> Result<(), Error> {
        self.find(kind).ok_or_else(|| unknown(kind))?.only_declared(record)
    }

    /// The next ids of the kind `kind` after `after` (`Uuid::nil()`: from the start), ascending, at most `limit` and at
    /// most [`MAX_IDS`]; empty at the end. For walking through everything already saved: load each page, store the last
    /// id, go on from there. Some of the ids may load nothing (records in the trash).
    pub async fn ids_after(
        &self,
        tenant: &TenantContext,
        kind: &str,
        after: Uuid,
        limit: usize,
    ) -> Result<Vec<Uuid>, Error> {
        let (_, source) = self.source_for(tenant, kind).await?;
        let limit = limit.clamp(1, MAX_IDS);
        let asked = u64::try_from(limit).map_err(Error::internal)?;
        let mut ids = source.ids_after(tenant, kind, after, asked).await?;
        // Nguồn trả lùi lại hay không sắp thì bên quét lặp mãi, hay tưởng đã đi hết: báo lỗi thay vì sửa hộ trong im lặng.
        let ascending = ids.is_sorted_by(|one, next| one < next);
        if !ascending || ids.first().is_some_and(|first| *first <= after) {
            return Err(Error::internal(format!(
                "`ContentSource::ids_after` of `{kind}` must give ids after the one asked for, ascending"
            )));
        }
        ids.truncate(limit);
        Ok(ids)
    }

    /// The part of `record` that may be sent to a service outside this server: the public texts and pictures of the
    /// fields declared [`outside`](super::ContentField::outside), of a public record. `None`: nothing may be sent.
    /// Without title and owner. **Send nothing else**, and only when the tenant turned it on.
    pub fn outside(&self, kind: &str, record: &ContentRecord) -> Option<ContentRecord> {
        let found = self.find(kind)?;
        if !record.public {
            return None;
        }
        let leaves = |field: &str| found.declared.reading(kind, field) == Some(Reading::Outside);
        let mut part = ContentRecord::new(record.id, record.org_id, "", true);
        let texts = record.texts.iter().filter(|text| text.public && leaves(text.field));
        part.texts = texts.cloned().collect();
        let pictures = record.pictures.iter();
        let pictures = pictures.filter(|picture| picture.public && leaves(picture.field));
        part.pictures = pictures.cloned().collect();
        part.want = record.want;
        part.whole = Some(record.stamp());
        (!part.texts.is_empty() || !part.pictures.is_empty()).then_some(part)
    }

    /// Whether `principal` may read `record` in its own module, at the unit it belongs to **now**: check it before
    /// showing a person anything of the record, on top of the scanner's own permission. Of a kind with personal fields
    /// it takes [`ContentKind::read_personal`] too, unless the record is their own. A record shared with someone one by
    /// one does not count.
    ///
    /// An error of status 401 (`step_up_required`) when they hold the permission but must confirm their sign-in first: pass
    /// it on, so that nobody takes it for "nothing there".
    pub async fn may_read(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: &str,
        record: &ContentRecord,
    ) -> Result<bool, Error> {
        let Some(found) = self.find(kind) else { return Ok(false) };
        if principal.tenant_id() != tenant.id()
            || !self.entitlements.module_enabled(tenant.id(), found.module).await?
        {
            return Ok(false);
        }
        let org = OrgId::from_uuid(record.org_id);
        // Loại có chủ mà bản ghi không ghi chủ: không của ai, nên quyền "chỉ của mình" không với tới.
        let target = if found.kind.is_owned() || record.owner_id.is_some() {
            OrgTarget::owned(org, record.owner_id)
        } else {
            OrgTarget::unowned(org)
        };
        let read = tenant.db().read_latest();
        if !allowed(principal.require_at(&read, &found.kind.read(), target).await)? {
            return Ok(false);
        }
        // Người thấy trường này bị che ở module gốc thì không được đọc nó qua bên quét. Bản ghi của chính mình không bị che.
        match found.kind.read_personal() {
            Some(personal) if record.owner_id != Some(principal.user_id()) => {
                allowed(principal.require_at(&read, &personal, target).await)
            }
            _ => Ok(true),
        }
    }

    /// Gives `verdict` to the module that owns the record, which decides what follows
    /// ([`ContentSource::concluded`]). `stamp`: [`ContentRecord::stamp`] of what the scanner read.
    ///
    /// `false`: the record changed, or is gone, since it was read; the module was not told. The event of that change
    /// brings the scanner back to it.
    ///
    /// A verdict on the texts alone ([`Want::Texts`]) of a record that has pictures reaches the module as
    /// [`Coverage::Partial`], whatever the scanner says.
    pub async fn conclude(
        &self,
        tenant: &TenantContext,
        kind: &str,
        id: Uuid,
        stamp: &str,
        verdict: &Verdict,
    ) -> Result<bool, Error> {
        let Some(want) = want_of(stamp) else { return Ok(false) };
        let record = self.load(tenant, kind, &[id], want).await?.pop();
        let Some(record) = record.filter(|record| record.stamp() == stamp) else {
            return Ok(false);
        };
        let mut verdict = verdict.clone();
        if want == Want::Texts && verdict.coverage == Coverage::Complete {
            let whole = self.load(tenant, kind, &[id], Want::TextsAndPictures).await?.pop();
            if whole.is_none_or(|whole| !whole.pictures.is_empty()) {
                verdict.coverage = Coverage::Partial;
            }
        }
        let (_, source) = self.source_for(tenant, kind).await?;
        source.concluded(tenant, kind, &record, &verdict).await?;
        Ok(true)
    }

    fn find(&self, key: &str) -> Option<Found<'_>> {
        self.inner.declared.iter().find_map(|(module, declared)| {
            let kind = declared.kinds.iter().copied().find(|kind| kind.key() == key)?;
            Some(Found { module, declared, kind })
        })
    }

    async fn source_for(
        &self,
        tenant: &TenantContext,
        kind: &str,
    ) -> Result<(Found<'_>, Arc<dyn ContentSource>), Error> {
        if self.inner.released.load(Ordering::SeqCst) {
            return Err(crate::module::stopped());
        }
        let found = self.find(kind).ok_or_else(|| unknown(kind))?;
        self.entitlements.require_module(tenant.id(), found.module).await?;
        let sources = self.inner.sources.read().unwrap_or_else(PoisonError::into_inner);
        let source = sources.get(found.module).cloned().ok_or_else(|| {
            Error::internal(format!(
                "content of `{}` is loaded before every module has started",
                found.module
            ))
        })?;
        Ok((found, source))
    }
}

/// `false`: no permission. Having to confirm the sign-in, or trouble with the infrastructure, is not "no permission".
fn allowed(answer: Result<(), Error>) -> Result<bool, Error> {
    match answer {
        Ok(()) => Ok(true),
        Err(error) if matches!(error.kind().status(), 403 | 404) => Ok(false),
        Err(error) => Err(error),
    }
}

fn unknown(kind: &str) -> Error {
    Error::internal(format!("no module declares the content kind `{kind}`"))
}

impl Found<'_> {
    /// An error when the module gives a field it does not declare: it is a mistake of the module, and reading on could
    /// show what it never meant to give.
    fn only_declared(&self, record: &ContentRecord) -> Result<(), Error> {
        let kind = self.kind.key();
        let texts = record.texts.iter().map(|text| text.field);
        let mut fields = texts.chain(record.pictures.iter().map(|picture| picture.field));
        match fields.find(|field| self.declared.reading(kind, field).is_none()) {
            None => Ok(()),
            Some(field) => Err(Error::internal(format!(
                "module `{}` loads the field `{field}` of `{kind}`, which it does not declare",
                self.module
            ))),
        }
    }
}

impl std::fmt::Debug for Contents {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kinds: Vec<&str> = self.kinds().map(|kind| kind.key()).collect();
        formatter.debug_struct("Contents").field("kinds", &kinds).finish_non_exhaustive()
    }
}
