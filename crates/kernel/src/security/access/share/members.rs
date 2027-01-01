// Người gọi là những ai trong mắt chia sẻ bản ghi: chính họ, role, và đơn vị họ là thành viên. Tách khỏi `share.rs` theo trách
// nhiệm.

use uuid::Uuid;

use super::ShareSubject;
use crate::access::{Grants, Principal};
use crate::tenancy::{OrgId, root_of};

impl Principal {
    /// Who the caller is for shares: themselves, their roles and the units of their memberships (the nodes of
    /// their grants; every permission held means a membership at the root). After a narrowing, only the units both sides
    /// were a member of.
    pub(crate) fn share_subjects(&self) -> Vec<ShareSubject> {
        let mut subjects = vec![ShareSubject::User(self.user_id())];
        subjects.extend(self.sharing.roles.iter().map(|role| ShareSubject::Role(*role)));
        subjects.extend(self.shared_units().into_iter().map(ShareSubject::Org));
        subjects
    }

    /// Shares to a unit go on reaching the caller only for the units they and `limit` are both a member of. A side with
    /// every permission reaches every record without a share, so it takes none of the other side's units away;
    /// one who holds only some permissions across the tenant does, on purpose: whoever left a unit no longer gets what is shared
    /// with it, even when they moved up.
    pub(crate) fn keep_units_of(&mut self, limit: &Principal) {
        let Some(theirs) = limit.member_units() else { return };
        self.sharing.units = Some(match self.member_units() {
            Some(mine) => {
                mine.into_iter().filter(|unit| theirs.binary_search(unit).is_ok()).collect()
            }
            None => theirs,
        });
    }

    /// Whether this caller, narrowed from `other`, still gets what is shared with every unit `other` was a member of.
    pub(crate) fn keeps_units_of(&self, other: &Principal) -> bool {
        self.member_units() == other.member_units()
    }

    /// The units the caller is a member of for shares; `None` with every permission (a member of the root only, but no
    /// share adds to what they reach).
    fn member_units(&self) -> Option<Vec<Uuid>> {
        match &self.grants {
            Grants::All => None,
            Grants::Only(_) => Some(self.shared_units().iter().map(OrgId::as_uuid).collect()),
        }
    }

    /// The units whose shares reach the caller: those of their grants, less what a narrowing took away.
    fn shared_units(&self) -> Vec<OrgId> {
        let mut units = self.grant_units();
        if let Some(kept) = &self.sharing.units {
            units.retain(|unit| kept.binary_search(&unit.as_uuid()).is_ok());
        }
        units
    }

    /// The units of the caller's grants (every permission held means a membership at the root), each once, sorted.
    fn grant_units(&self) -> Vec<OrgId> {
        let mut units: Vec<OrgId> = match &self.grants {
            Grants::All => vec![root_of(self.tenant_id())],
            Grants::Only(map) => map.values().flatten().map(|grant| grant.org).collect(),
        };
        units.sort_by_key(OrgId::as_uuid);
        units.dedup();
        units
    }

    /// Whether a share to `subject` reaches the caller: themselves, a role or unit they hold now, or — with temporary
    /// access — any role or unit of their memberships ([`with_temporary_access`](Self::with_temporary_access)).
    pub(crate) fn is_own_subject(&self, subject: &ShareSubject) -> bool {
        self.share_subjects().contains(subject)
            || match subject {
                ShareSubject::Role(role) => self.sharing.own_roles.contains(role),
                // Cả đơn vị chỉ một bên thuộc về (`Sharing::units` đã bỏ): "chính mình" rộng hơn thì chặt hơn.
                ShareSubject::Org(org) => {
                    self.grant_units().contains(org)
                        || self.sharing.own_units.contains(&org.as_uuid())
                }
                _ => false,
            }
    }
}
