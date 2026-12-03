//! Column builders for migrations (`schema::uuid("owner_id")`…). The definitions match those of
//! `sea-orm-migration` 2.0 (MIT OR Apache-2.0) that modules were first written against, so the generated
//! `CREATE TABLE` statements stay identical.
//!
//! The builders return the kernel's own [`Column`], not the query builder's column type: the public signature
//! does not tie modules to the library the kernel builds statements with. A [`Column`] goes anywhere the
//! statement builders of the migration prelude take a column (`Table::create().col(…)`,
//! `Table::alter().add_column(…)`).

// Kiểu `Column` bọc `ColumnDef` của sea-query: chữ ký công khai chỉ nhắc kiểu của kernel. `impl From<Column> for
// ColumnDef` (cài trait cho kiểu của thư viện) để bộ dựng bảng của prelude vẫn nhận thẳng `Column` — không phải
// sửa cách viết `.col(schema::uuid("id"))` ở các migration đã có.
use sea_orm::sea_query::{Alias, ColumnDef, Expr};

/// One column of a table being created or altered, built by the functions of this module.
#[derive(Clone, Debug)]
#[must_use = "a column does nothing until it is added to a table statement"]
pub struct Column(ColumnDef);

impl Column {
    fn build(name: impl AsRef<str>, kind: impl FnOnce(&mut ColumnDef) -> &mut ColumnDef) -> Self {
        let mut column = ColumnDef::new(Alias::new(name.as_ref()));
        kind(&mut column);
        Column(column)
    }

    /// Makes the column the table's primary key.
    pub fn primary_key(mut self) -> Self {
        self.0.primary_key();
        self
    }

    /// Adds a `UNIQUE` constraint on the column.
    pub fn unique_key(mut self) -> Self {
        self.0.unique_key();
        self
    }

    /// Appends raw SQL to the column definition (e.g. `COLLATE "C"` on Postgres). The caller picks the SQL
    /// per database.
    pub fn extra(mut self, sql: impl Into<String>) -> Self {
        self.0.extra(sql.into());
        self
    }

    /// Sets the value the database stores when an insert leaves the column out.
    pub fn default(mut self, value: impl Into<DefaultValue>) -> Self {
        self.0.default(value.into().0);
        self
    }
}

impl From<Column> for ColumnDef {
    fn from(column: Column) -> Self {
        column.0
    }
}

/// A literal default value of a [`Column`] (`.default(false)`, `.default(0)`, `.default("active")`).
#[derive(Clone, Debug)]
pub struct DefaultValue(Expr);

macro_rules! default_from {
    ($($source:ty),*) => {
        $(impl From<$source> for DefaultValue {
            fn from(value: $source) -> Self {
                DefaultValue(Expr::val(value))
            }
        })*
    };
}

default_from!(bool, i16, i32, i64, u32, &str, String);

/// UUID primary key (not null).
pub fn pk_uuid(name: impl AsRef<str>) -> Column {
    uuid(name).primary_key()
}

/// UUID column (not null).
pub fn uuid(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.uuid().not_null())
}

/// UUID column (nullable).
pub fn uuid_null(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.uuid().null())
}

/// Variable-length string column with a maximum `length` (not null).
pub fn string_len(name: impl AsRef<str>, length: u32) -> Column {
    Column::build(name, |column| column.string_len(length).not_null())
}

/// Variable-length string column with a maximum `length` (nullable).
pub fn string_len_null(name: impl AsRef<str>, length: u32) -> Column {
    Column::build(name, |column| column.string_len(length).null())
}

/// Variable-length string column (not null).
pub fn string(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.string().not_null())
}

/// Variable-length string column (nullable).
pub fn string_null(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.string().null())
}

/// Text column (not null).
pub fn text(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.text().not_null())
}

/// Text column (nullable).
pub fn text_null(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.text().null())
}

/// 16-bit integer column (not null).
pub fn small_integer(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.small_integer().not_null())
}

/// 16-bit integer column (nullable).
pub fn small_integer_null(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.small_integer().null())
}

/// 32-bit integer column (not null).
pub fn integer(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.integer().not_null())
}

/// 32-bit integer column (nullable).
pub fn integer_null(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.integer().null())
}

/// 64-bit integer column (not null).
pub fn big_integer(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.big_integer().not_null())
}

/// 64-bit integer column (nullable).
pub fn big_integer_null(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.big_integer().null())
}

/// Boolean column (not null).
pub fn boolean(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.boolean().not_null())
}

/// Boolean column (nullable).
pub fn boolean_null(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.boolean().null())
}

/// Timestamp-with-time-zone column (not null).
pub fn timestamp_with_time_zone(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.timestamp_with_time_zone().not_null())
}

/// Timestamp-with-time-zone column (nullable).
pub fn timestamp_with_time_zone_null(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.timestamp_with_time_zone().null())
}

/// Date column (not null).
pub fn date(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.date().not_null())
}

/// Date column (nullable).
pub fn date_null(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.date().null())
}

/// Binary column (not null).
pub fn binary(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.binary().not_null())
}

/// Binary column (nullable).
pub fn binary_null(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.binary().null())
}

/// Blob column (not null).
pub fn blob(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.blob().not_null())
}

/// Blob column (nullable).
pub fn blob_null(name: impl AsRef<str>) -> Column {
    Column::build(name, |column| column.blob().null())
}
