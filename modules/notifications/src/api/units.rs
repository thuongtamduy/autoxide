//! One notification about several units: who gets it ([`HolderUnits`]) and what each unit adds ([`UnitShare`]).

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::error::FieldError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// The most units one notification may carry.
pub const MAX_UNITS: usize = 500;

/// The people a [`Recipient::HoldersAcross`](super::Recipient::HoldersAcross) notification goes to — the holders of a
/// permission, or the members, of any of several units — with what each unit contributes to the message.
///
/// Each person gets **one** message. Its numbers are the sums over exactly the units that person reaches, where
/// "reaches" is what a [`HolderGroup`](super::HolderGroup) of that one unit with the same options means. Its link is
/// the unit's own link when the person reaches one unit, the notification's link otherwise. So a person who reaches
/// one unit gets the message a send to that unit alone would give.
///
/// Nothing about a unit a person does not reach is in their message, link or send-log row. `params` and the link of
/// the notification itself go to everyone: never put a total over all units, or a unit's name, there.
///
/// ```
/// use autoxide_notifications::api::{HolderUnits, Notification, Recipient, UnitShare};
/// use serde_json::json;
///
/// let (north, south) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
/// // Text of the kind: "{waiting} orders wait in {units} branches".
/// let units = HolderUnits::holders("orders.approve")
///     .unit(UnitShare::new(north).number("waiting", 3).number("units", 1).link("/orders?unit=north"))
///     .unit(UnitShare::new(south).number("waiting", 5).number("units", 1).link("/orders?unit=south"));
/// let notification =
///     Notification::new("orders.waiting", Recipient::HoldersAcross(units), json!({}), "2026-12-24")
///         .link("/orders");
/// # assert!(notification.link.is_some());
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub struct HolderUnits {
    /// A permission some enabled module declares (`orders.approve`); empty with [`members`](Self::members).
    pub permission: String,
    /// As [`HolderGroup::inherited`](super::HolderGroup::inherited), for each unit. Default `true`.
    pub inherited: bool,
    /// As [`HolderGroup::below`](super::HolderGroup::below), for each unit. Default `false`.
    pub below: bool,
    /// The members of the units, not the holders of `permission`. Set by [`HolderUnits::members`].
    pub members: bool,
    /// The units: 1 to [`MAX_UNITS`], each once, all with the same number names.
    pub units: Vec<UnitShare>,
}

/// One unit of a [`HolderUnits`]: its numbers and its link.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub struct UnitShare {
    pub unit: Uuid,
    /// Template values of this unit (`{waiting}`), added up over the units a person reaches.
    pub numbers: BTreeMap<String, i64>,
    /// Link for a person who reaches only this unit; `None`: the notification's link. Same rules as
    /// [`Notification::link`](super::Notification::link).
    pub link: Option<String>,
}

impl UnitShare {
    pub fn new(unit: Uuid) -> Self {
        UnitShare { unit, numbers: BTreeMap::new(), link: None }
    }

    /// Sets the number `name` of this unit. Give every unit the same names (`0` where there is nothing). `1` under one
    /// name in every unit makes that name the count of units the person reaches.
    #[must_use]
    pub fn number(mut self, name: impl Into<String>, value: i64) -> Self {
        self.numbers.insert(name.into(), value);
        self
    }

    #[must_use]
    pub fn link(mut self, link: impl Into<String>) -> Self {
        self.link = Some(link.into());
        self
    }
}

impl HolderUnits {
    /// Everyone for whom the check of `permission` passes at one or more of the units.
    pub fn holders(permission: impl Into<String>) -> Self {
        HolderUnits {
            permission: permission.into(),
            inherited: true,
            below: false,
            members: false,
            units: Vec::new(),
        }
    }

    /// Every member of one or more of the units, as [`HolderGroup::members`](super::HolderGroup::members).
    pub fn members() -> Self {
        HolderUnits {
            permission: String::new(),
            inherited: false,
            below: false,
            members: true,
            units: Vec::new(),
        }
    }

    /// Adds a unit.
    #[must_use]
    pub fn unit(mut self, share: UnitShare) -> Self {
        self.units.push(share);
        self
    }

    /// Only grants that come from a membership at the unit itself.
    #[must_use]
    pub fn not_inherited(mut self) -> Self {
        self.inherited = false;
        self
    }

    /// Also grants (memberships) at any unit below each unit.
    #[must_use]
    pub fn including_below(mut self) -> Self {
        self.below = true;
        self
    }

    /// The values and link of the message of a person who reaches exactly the units `reached`, given the `params` and link
    /// of the notification; `None` when they reach none of these units (they get nothing).
    // Chỗ DUY NHẤT ghép số liệu các nút vào tin của một người: chỉ đọc nút trong `reached`.
    pub fn content_for(
        &self,
        reached: &[Uuid],
        params: &Value,
        link: Option<&str>,
    ) -> Option<(Value, Option<String>)> {
        let mine: Vec<&UnitShare> =
            self.units.iter().filter(|share| reached.contains(&share.unit)).collect();
        let first = mine.first()?;
        let mut sums: BTreeMap<&str, i64> = BTreeMap::new();
        for (name, value) in mine.iter().flat_map(|share| &share.numbers) {
            let sum = sums.entry(name).or_default();
            // Không tràn: `problems` đã kiểm tổng trị tuyệt đối của mọi nút.
            *sum = sum.saturating_add(*value);
        }
        let mut values = params.as_object().cloned().unwrap_or_default();
        values.extend(sums.into_iter().map(|(name, sum)| (name.to_owned(), Value::from(sum))));
        let own = if mine.len() == 1 { first.link.as_deref() } else { None };
        Some((Value::Object(values), own.or(link).map(str::to_owned)))
    }

    /// Why the server would refuse this list of units with the notification's `params`; empty when it is valid. The
    /// server also checks each link, that the units exist and how many people they add up to.
    pub fn problems(&self, params: &Value) -> Vec<FieldError> {
        let mut problems = Vec::new();
        if self.members && !self.permission.is_empty() {
            problems.push(FieldError::new(
                "permission",
                "invalid",
                "must be left out when `members` is true",
            ));
        }
        if self.units.is_empty() || self.units.len() > MAX_UNITS {
            problems.push(
                FieldError::new(
                    "recipient.units",
                    "length",
                    "must have 1 to {max} units; split a larger send, each part with its own `dedupe_key`",
                )
                .with_param("max", MAX_UNITS.to_string()),
            );
            return problems;
        }
        let distinct: BTreeSet<Uuid> = self.units.iter().map(|share| share.unit).collect();
        if distinct.len() != self.units.len() {
            problems.push(FieldError::new(
                "recipient.units",
                "duplicate",
                "must name each unit once",
            ));
        }
        let names: Vec<&String> = self.units.iter().flat_map(|s| s.numbers.keys()).collect();
        let distinct: BTreeSet<&String> = names.iter().copied().collect();
        // Thiếu tên ở vài nút: người chỉ với tới các nút đó sẽ thấy chỗ trống `{tên}` trong câu chữ.
        if names.len() != distinct.len() * self.units.len() {
            problems.push(FieldError::new(
                "recipient.units",
                "numbers",
                "must give every unit the same number names (`0` where there is nothing)",
            ));
        }
        if distinct.iter().any(|name| params.get(name.as_str()).is_some()) {
            problems.push(FieldError::new(
                "params",
                "conflict",
                "must not repeat a name the units give a number for",
            ));
        }
        for name in &distinct {
            let total = self
                .units
                .iter()
                .filter_map(|share| share.numbers.get(*name))
                .try_fold(0_i64, |sum, value| sum.checked_add(value.checked_abs()?));
            if total.is_none() {
                problems.push(FieldError::new(
                    "recipient.units",
                    "too_large",
                    "must have numbers whose sum fits a 64-bit integer",
                ));
                break;
            }
        }
        // Tên và số của một nút nằm trong tham số của mỗi tin (cùng trần với tham số), và cả danh sách nằm trong job.
        let own: usize = distinct.iter().map(|name| name.len() + 24).sum();
        let links: usize = self.units.iter().filter_map(|s| s.link.as_ref()).map(String::len).sum();
        if params.to_string().len() + own > MAX_PARAMS_BYTES
            || (own + 64) * self.units.len() + links > MAX_UNITS_BYTES
        {
            problems.push(FieldError::new(
                "recipient.units",
                "size",
                "must be smaller: fewer or shorter number names, or shorter links",
            ));
        }
        problems
    }
}

// Trần của tham số một tin (JSON, byte), như `params` của mọi thông báo.
const MAX_PARAMS_BYTES: usize = 10_000;
// Trần của cả danh sách nút (ước lượng, byte): mỗi trang người nhận chép danh sách này sang job kế.
const MAX_UNITS_BYTES: usize = 250_000;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn three() -> ([Uuid; 3], HolderUnits) {
        let ids = [Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7()];
        let units = HolderUnits::holders("orders.approve")
            .unit(UnitShare::new(ids[0]).number("n", 3).link("/a"))
            .unit(UnitShare::new(ids[1]).number("n", 50).link("/b"))
            .unit(UnitShare::new(ids[2]).number("n", 700));
        (ids, units)
    }

    #[test]
    fn chi_cong_nut_voi_toi() {
        let (ids, units) = three();
        let params = json!({"day": "today"});
        let of = |reached: &[Uuid]| units.content_for(reached, &params, Some("/all"));
        let link = |link: &str| Some(link.to_owned());
        assert_eq!(of(&ids[..1]), Some((json!({"day": "today", "n": 3}), link("/a"))));
        assert_eq!(of(&ids[..2]), Some((json!({"day": "today", "n": 53}), link("/all"))));
        // Nút không khai link riêng: link chung.
        assert_eq!(of(&ids[2..]), Some((json!({"day": "today", "n": 700}), link("/all"))));
        // Không nút nào, hay chỉ nút ngoài danh sách: không có tin.
        assert_eq!(of(&[]), None);
        assert_eq!(of(&[Uuid::now_v7()]), None);
        assert_eq!(units.content_for(&ids, &Value::Null, None), Some((json!({"n": 753}), None)));
    }

    #[test]
    fn loi_cua_danh_sach_nut() {
        let (ids, units) = three();
        let codes = |units: &HolderUnits, params: Value| -> Vec<String> {
            units.problems(&params).iter().map(|problem| problem.code.to_string()).collect()
        };
        assert!(codes(&units, json!({})).is_empty());
        assert_eq!(codes(&HolderUnits::members(), json!({})), ["length"]);
        let mut many = HolderUnits::members();
        many.units = (0..=MAX_UNITS).map(|_| UnitShare::new(Uuid::now_v7())).collect();
        assert_eq!(codes(&many, json!({})), ["length"]);
        many.units.pop();
        assert!(codes(&many, json!({})).is_empty());
        assert_eq!(codes(&units, json!({"n": 1})), ["conflict"]);
        let twice = units.clone().unit(UnitShare::new(ids[0]).number("n", 1));
        assert_eq!(codes(&twice, json!({})), ["duplicate"]);
        let other = units.clone().unit(UnitShare::new(Uuid::now_v7()).number("m", 1));
        assert_eq!(codes(&other, json!({})), ["numbers"]);
        for value in [i64::MAX, i64::MIN] {
            let huge = units.clone().unit(UnitShare::new(Uuid::now_v7()).number("n", value));
            assert_eq!(codes(&huge, json!({})), ["too_large"]);
        }
        let long = units
            .clone()
            .unit(UnitShare::new(Uuid::now_v7()).number("n", 1).link("/".repeat(300_000)));
        assert_eq!(codes(&long, json!({})), ["size"]);
    }
}
