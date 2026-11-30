//! Values a column holds, rows read back, and the tenant column type.

use crate::error::Error;
use crate::time::{Date, Timestamp};
use sea_orm::QueryResult;
use sea_orm::sea_query;
use uuid::Uuid;

/// A value sent to the database. Opaque: modules build it through [`DbValue::into_value`], never by hand.
#[derive(Debug, Clone, PartialEq)]
pub struct Value(pub(crate) sea_query::Value);

/// One row read back from the database. Opaque: read through [`DbValue::read`].
pub struct Row<'a>(pub(crate) &'a QueryResult);

impl std::fmt::Debug for Row<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Row").finish_non_exhaustive()
    }
}

/// A type a column can hold: `bool`, `i16`, `i32`, `i64`, `String`, `Uuid`, `Timestamp`, `Date`,
/// `serde_json::Value`, `Vec<u8>`, `Option` of each, and [`TenantKey`].
///
/// A module stores its own type by implementing this trait on top of one of those (e.g. an enum stored as
/// text: convert to `String` in `into_value`, parse in `read`).
pub trait DbValue: Sized + Send + Sync + 'static {
    /// The value to send.
    fn into_value(self) -> Value;
    /// The value at position `index` of `row`.
    fn read(row: &Row<'_>, index: usize) -> Result<Self, Error>;
}

/// A value `update().set(…)` may write. Every [`DbValue`] of the list above is settable; [`TenantKey`] is
/// not, so moving a row to another tenant does not compile.
pub trait Settable: DbValue {}

// `macro_rules!`: viết cùng một khối `impl` cho nhiều kiểu, mỗi kiểu một lần (Rust không có "impl cho danh sách
// kiểu"). Mỗi kiểu dùng đúng cách đọc / ghi của SeaORM bên trong; module không thấy SeaORM.
macro_rules! db_values {
    ($($ty:ty),* $(,)?) => {$(
        impl DbValue for $ty {
            fn into_value(self) -> Value {
                Value(self.into())
            }
            fn read(row: &Row<'_>, index: usize) -> Result<Self, Error> {
                Ok(row.0.try_get_by_index::<$ty>(index)?)
            }
        }
        impl Settable for $ty {}

        impl DbValue for Option<$ty> {
            fn into_value(self) -> Value {
                Value(self.into())
            }
            fn read(row: &Row<'_>, index: usize) -> Result<Self, Error> {
                Ok(row.0.try_get_by_index::<Option<$ty>>(index)?)
            }
        }
        impl Settable for Option<$ty> {}

        impl Nullable for $ty {
            type Or = Option<$ty>;
        }
        impl Nullable for Option<$ty> {
            type Or = Option<$ty>;
        }
    )*};
}

/// A text column type, `String` or `Option<String>`: the ones the verbatim text matches
/// ([`Col::contains_verbatim`](super::Col::contains_verbatim)…) accept. A `NULL` matches no pattern. Sealed.
pub trait Text: DbValue + text::Sealed {}

mod text {
    pub trait Sealed {}
    impl Sealed for String {}
    impl Sealed for Option<String> {}
}

impl Text for String {}
impl Text for Option<String> {}

/// A column type read from a left-joined record ([`Col::left_joined`](super::Col::left_joined)): the row may be
/// missing, so `T` reads as `Option<T>` (and `Option<T>` stays `Option<T>`). Sealed: the kernel's column types.
pub trait Nullable: DbValue + nullable::Sealed {
    /// `Option<T>`.
    type Or: DbValue;
}

mod nullable {
    pub trait Sealed {}
}

db_values!(bool, i16, i32, i64, String, Uuid, Timestamp, Date, serde_json::Value, Vec<u8>);

// Niêm phong `Nullable` cho đúng các kiểu trên.
macro_rules! nullable_sealed {
    ($($ty:ty),*) => {$(
        impl nullable::Sealed for $ty {}
        impl nullable::Sealed for Option<$ty> {}
    )*};
}

nullable_sealed!(bool, i16, i32, i64, String, Uuid, Timestamp, Date, serde_json::Value, Vec<u8>);

/// A NOT NULL column type a list can be ordered by with `Find::page_by`: text, whole numbers, timestamps.
/// `Option<…>` is not one — the two databases place `NULL` differently, so paging would repeat or skip rows.
/// Sealed: only the kernel implements it.
pub trait SortKey: DbValue + Clone + sort_key::Sealed {
    #[doc(hidden)]
    fn into_sort_value(self) -> crate::pagination::SortValue;
    #[doc(hidden)]
    fn from_sort_value(value: &crate::pagination::SortValue) -> Option<Self>;
}

mod sort_key {
    pub trait Sealed {}
}

// `macro_rules!`: cùng một khối cho các kiểu số nguyên; con trỏ chở `i64`, đọc lại phải vừa kiểu của cột (giá
// trị bị sửa tay ngoài khoảng thì con trỏ hỏng, không tới database).
macro_rules! integer_sort_keys {
    ($($ty:ty),*) => {$(
        impl sort_key::Sealed for $ty {}
        impl SortKey for $ty {
            fn into_sort_value(self) -> crate::pagination::SortValue {
                crate::pagination::SortValue::Integer(i64::from(self))
            }
            fn from_sort_value(value: &crate::pagination::SortValue) -> Option<Self> {
                match value {
                    crate::pagination::SortValue::Integer(number) => <$ty>::try_from(*number).ok(),
                    _ => None,
                }
            }
        }
    )*};
}

integer_sort_keys!(i16, i32, i64);

/// A NOT NULL whole-number column type [`Update::adjust`](super::Update::adjust) can add to: `i32` (a counter of
/// attempts, strikes) or `i64` (a stock, a balance). Sealed: only the kernel implements it.
pub trait Integer: Settable + integer::Sealed {
    /// The smallest value of the column type.
    #[doc(hidden)]
    const MIN: i64;
    /// The largest value of the column type.
    #[doc(hidden)]
    const MAX: i64;
}

mod integer {
    pub trait Sealed {}
}

impl integer::Sealed for i32 {}
impl Integer for i32 {
    const MIN: i64 = i32::MIN as i64;
    const MAX: i64 = i32::MAX as i64;
}

impl integer::Sealed for i64 {}
impl Integer for i64 {
    const MIN: i64 = i64::MIN;
    const MAX: i64 = i64::MAX;
}

impl sort_key::Sealed for String {}
impl SortKey for String {
    fn into_sort_value(self) -> crate::pagination::SortValue {
        crate::pagination::SortValue::Text(self)
    }
    fn from_sort_value(value: &crate::pagination::SortValue) -> Option<Self> {
        match value {
            crate::pagination::SortValue::Text(text) => Some(text.clone()),
            _ => None,
        }
    }
}

impl sort_key::Sealed for Timestamp {}
impl SortKey for Timestamp {
    fn into_sort_value(self) -> crate::pagination::SortValue {
        crate::pagination::SortValue::Time(self)
    }
    fn from_sort_value(value: &crate::pagination::SortValue) -> Option<Self> {
        match value {
            crate::pagination::SortValue::Time(time) => Some(*time),
            _ => None,
        }
    }
}

/// The type of a UUIDv7 key column `Find::page_keyed` pages by: `Uuid`, or `Option<Uuid>` for a column that is
/// nullable in the schema but filled on every row. Sealed. `TenantKey` is not one: every row of a tenant has the same
/// value, so a page keyed by it would end after the first page.
pub trait UuidKey: DbValue + uuid_key::Sealed {
    #[doc(hidden)]
    fn from_uuid(id: Uuid) -> Self;
}

mod uuid_key {
    pub trait Sealed {}
    impl Sealed for uuid::Uuid {}
    impl Sealed for Option<uuid::Uuid> {}
}

impl UuidKey for Uuid {
    fn from_uuid(id: Uuid) -> Self {
        id
    }
}

impl UuidKey for Option<Uuid> {
    fn from_uuid(id: Uuid) -> Self {
        Some(id)
    }
}

/// The `tenant_id` column of a tenant table. It can be read and compared, never written by
/// `update().set(…)`: the kernel sets it on insert from the tenant of the handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TenantKey(Uuid);

impl TenantKey {
    /// The key of tenant `id`.
    pub const fn new(id: crate::tenancy::TenantId) -> Self {
        TenantKey(id.as_uuid())
    }

    /// The tenant id as a UUID.
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

/// The type of the tie-breaking column of `Find::page_by_keyed` (the sort column decides first): any [`UuidKey`], or
/// `TenantKey` for a table whose primary key is `(tenant_id, code)` — every row of one tenant has the same value, so
/// the (unique) sort column decides. Sealed.
pub trait TieKey: DbValue + tie_key::Sealed {
    #[doc(hidden)]
    fn from_uuid(id: Uuid) -> Self;
}

mod tie_key {
    pub trait Sealed {}
    impl<K: super::UuidKey> Sealed for K {}
    impl Sealed for super::TenantKey {}
}

impl<K: UuidKey> TieKey for K {
    fn from_uuid(id: Uuid) -> Self {
        <K as UuidKey>::from_uuid(id)
    }
}

// Chỉ để so sánh trong câu phân trang (`tenant_id > cursor`): giá trị không bao giờ được ghi (`TenantKey` không
// `Settable`), và bộ lọc khách của handle vẫn áp riêng — con trỏ giả không mở được dòng của khách khác.
impl TieKey for TenantKey {
    fn from_uuid(id: Uuid) -> Self {
        TenantKey(id)
    }
}

impl From<crate::tenancy::TenantId> for TenantKey {
    fn from(id: crate::tenancy::TenantId) -> Self {
        TenantKey::new(id)
    }
}

impl DbValue for TenantKey {
    fn into_value(self) -> Value {
        Value(self.0.into())
    }
    fn read(row: &Row<'_>, index: usize) -> Result<Self, Error> {
        Ok(TenantKey(row.0.try_get_by_index::<Uuid>(index)?))
    }
}

/// A row read as a tuple: `select((a, b, sum(c)))` gives `(A, B, i64)`.
pub trait FromRow: Sized {
    /// Reads the row.
    fn from_row(row: &Row<'_>) -> Result<Self, Error>;
    /// Reads the columns from position `offset` on (after a whole record, [`Find::with`](super::Find::with)).
    #[doc(hidden)]
    fn from_row_at(row: &Row<'_>, offset: usize) -> Result<Self, Error> {
        if offset == 0 {
            return Self::from_row(row);
        }
        Err(Error::internal("this row type cannot be read after a record"))
    }
}

macro_rules! tuples {
    ($( ($($name:ident $index:tt),+) )*) => {$(
        impl<$($name: DbValue),+> FromRow for ($($name,)+) {
            fn from_row(row: &Row<'_>) -> Result<Self, Error> {
                Self::from_row_at(row, 0)
            }
            fn from_row_at(row: &Row<'_>, offset: usize) -> Result<Self, Error> {
                Ok(($($name::read(row, offset + $index)?,)+))
            }
        }
    )*};
}

tuples! {
    (A 0)
    (A 0, B 1)
    (A 0, B 1, C 2)
    (A 0, B 1, C 2, D 3)
    (A 0, B 1, C 2, D 3, E 4)
    (A 0, B 1, C 2, D 3, E 4, F 5)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10, L 11)
}
