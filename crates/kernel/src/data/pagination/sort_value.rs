//! The value of the sort column a cursor carries (kernel only).

use serde::{Deserialize, Serialize};

use crate::time::Timestamp;

/// Value of the sort column (other than the ID) that the cursor carries. The cursor records the value type
/// (`{"i": …}`, `{"s": …}`, `{"t": …}`) so that a string that looks like a date is not misread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum SortValue {
    #[serde(rename = "i")]
    Integer(i64),
    #[serde(rename = "s")]
    Text(String),
    #[serde(rename = "t")]
    Time(Timestamp),
}

impl From<SortValue> for sea_orm::Value {
    fn from(value: SortValue) -> Self {
        match value {
            SortValue::Integer(number) => number.into(),
            SortValue::Text(text) => text.into(),
            SortValue::Time(time) => time.into(),
        }
    }
}
