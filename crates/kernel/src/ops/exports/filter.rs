//! The filters an exporter takes ([`ExportFilter`]), and the values a person gave for one run ([`ExportFilters`]),
//! checked by the kernel before the exporter sees them.
//
// Giá trị lọc có thể là dữ liệu cá nhân (tên, số giấy tờ gõ vào ô tìm). Vì vậy ở file này: câu lỗi không bao giờ chép lại giá trị,
// `Debug` không in giá trị, và lỗi của serde (có trích giá trị) không được mang theo.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;
use uuid::Uuid;

use super::Exporter;
use crate::error::{Error, FieldError};
use crate::time::Date;

/// The most values one filter takes ([`ExportFilter::many`]).
pub(crate) const MAX_VALUES: usize = 100;

/// The most characters of a text filter that does not say ([`ExportFilter::max_length`]).
const MAX_LENGTH: u32 = 200;

/// The type of the values of a filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FilterKind {
    /// Any text, e.g. words to search for; never blank, spaces around it are dropped.
    Text,
    /// A UUID, e.g. an organization unit or a category.
    Uuid,
    /// One of these codes.
    Choice(&'static [&'static str]),
    /// A date, `YYYY-MM-DD`.
    Date,
    /// `true` or `false`.
    Boolean,
}

impl FilterKind {
    /// The name in the API (`text`, `uuid`, `choice`, `date`, `boolean`).
    pub const fn as_str(self) -> &'static str {
        match self {
            FilterKind::Text => "text",
            FilterKind::Uuid => "uuid",
            FilterKind::Choice(_) => "choice",
            FilterKind::Date => "date",
            FilterKind::Boolean => "boolean",
        }
    }
}

/// A filter an exporter takes (`Exporter::filters`): always optional, and it only ever narrows the file. What a person may
/// see is decided by their permissions, never by a filter: a unit out of their reach gives no row, not an error.
///
/// ```
/// use autoxide_kernel::exports::ExportFilter;
///
/// const FILTERS: [ExportFilter; 4] = [
///     ExportFilter::uuid("org_id", "Only items of these units.").many(),
///     ExportFilter::choice("status", &["draft", "active"], "Only items in this status."),
///     ExportFilter::date("created_from", "Only items created on this day (UTC) or later."),
///     ExportFilter::date("created_to", "Only items created on this day (UTC) or earlier.")
///         .not_before("created_from"),
/// ];
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportFilter {
    name: &'static str,
    description: &'static str,
    kind: FilterKind,
    many: bool,
    max_length: Option<u32>,
    not_before: Option<&'static str>,
}

impl ExportFilter {
    /// Filter `name` (lowercase letters, digits and `_`) of type `kind`, described in English for the person exporting.
    pub const fn new(name: &'static str, kind: FilterKind, description: &'static str) -> Self {
        let max_length = match kind {
            FilterKind::Text => Some(MAX_LENGTH),
            _ => None,
        };
        ExportFilter { name, description, kind, many: false, max_length, not_before: None }
    }

    /// A text filter, at most 200 characters unless [`max_length`](Self::max_length) says otherwise.
    pub const fn text(name: &'static str, description: &'static str) -> Self {
        Self::new(name, FilterKind::Text, description)
    }

    /// A filter by id.
    pub const fn uuid(name: &'static str, description: &'static str) -> Self {
        Self::new(name, FilterKind::Uuid, description)
    }

    /// A filter by one of `choices`.
    pub const fn choice(
        name: &'static str,
        choices: &'static [&'static str],
        description: &'static str,
    ) -> Self {
        Self::new(name, FilterKind::Choice(choices), description)
    }

    /// A filter by day. Say in the description whether the day itself counts, and in which time zone it is.
    pub const fn date(name: &'static str, description: &'static str) -> Self {
        Self::new(name, FilterKind::Date, description)
    }

    /// A yes / no filter.
    pub const fn boolean(name: &'static str, description: &'static str) -> Self {
        Self::new(name, FilterKind::Boolean, description)
    }

    /// Takes a list of 1 to 100 values (rows matching any of them) instead of one; for text, ids and choices.
    pub const fn many(self) -> Self {
        ExportFilter { many: true, ..self }
    }

    /// At most `characters` characters; for text.
    pub const fn max_length(self, characters: u32) -> Self {
        ExportFilter { max_length: Some(characters), ..self }
    }

    /// Refuses a day earlier than the one given for the date filter `other`: the end of a range.
    pub const fn not_before(self, other: &'static str) -> Self {
        ExportFilter { not_before: Some(other), ..self }
    }

    pub const fn name(&self) -> &'static str {
        self.name
    }

    pub const fn description(&self) -> &'static str {
        self.description
    }

    pub const fn kind(&self) -> FilterKind {
        self.kind
    }

    /// Whether it takes a list of values.
    pub const fn is_many(&self) -> bool {
        self.many
    }

    /// The most characters of a value, for text.
    pub const fn limit(&self) -> Option<u32> {
        self.max_length
    }

    /// The date filter this one may not be earlier than.
    pub const fn starts_at(&self) -> Option<&'static str> {
        self.not_before
    }

    /// The value `raw` stands for, or what is wrong with it (told of `field`).
    fn read(&self, field: &str, raw: &Value) -> Result<FilterValue, FieldError> {
        let kind = self.kind.as_str();
        if let FilterKind::Boolean = self.kind {
            return raw
                .as_bool()
                .map(FilterValue::Boolean)
                .ok_or_else(|| FieldError::new(field, kind, "must be `true` or `false`"));
        }
        // `null` không có nghĩa "không lọc": một ô bị bỏ quên không được lặng lẽ cho ra file rộng hơn ý người xuất.
        if raw.is_null() {
            return Err(FieldError::new(field, "required", "must not be empty"));
        }
        let text = raw
            .as_str()
            .map(str::trim)
            .ok_or_else(|| FieldError::new(field, "string", "must be a string"))?;
        // Xét chữ đã bỏ dấu: chữ chỉ có dấu ghép thành rỗng khi module tìm, mà tìm chuỗi rỗng thì khớp mọi dòng.
        if let Some(blank) = FieldError::blank(field, &crate::search::fold(text)) {
            return Err(blank);
        }
        match self.kind {
            FilterKind::Uuid => Uuid::parse_str(text)
                .map(FilterValue::Uuid)
                .map_err(|_| FieldError::new(field, kind, "must be a UUID")),
            FilterKind::Date => text
                .parse()
                .map(FilterValue::Date)
                .map_err(|_| FieldError::new(field, kind, "must be a date, `YYYY-MM-DD`")),
            FilterKind::Choice(choices) if !choices.contains(&text) => {
                Err(FieldError::new(field, "one_of", "must be one of {allowed}")
                    .with_param("allowed", choices.join(", ")))
            }
            _ => match self.max_length {
                Some(max) if text.chars().count() > max as usize => {
                    Err(FieldError::new(field, "length", "must be at most {max} characters")
                        .with_param("max", max))
                }
                _ => Ok(FilterValue::Text(text.to_owned())),
            },
        }
    }

    /// The values `raw` gives; what is wrong goes to `problems`.
    fn read_all(
        &self,
        field: &str,
        raw: &Value,
        problems: &mut Vec<FieldError>,
    ) -> Vec<FilterValue> {
        let mut values = Vec::new();
        let mut keep = |read: Result<FilterValue, FieldError>| match read {
            // Bỏ giá trị lặp: không đổi kết quả, chỉ làm câu truy vấn dài thêm.
            Ok(value) if values.contains(&value) => {}
            Ok(value) => values.push(value),
            Err(problem) => problems.push(problem),
        };
        if !self.many {
            keep(self.read(field, raw));
            return values;
        }
        match raw.as_array() {
            Some(items) if (1..=MAX_VALUES).contains(&items.len()) => {
                for (index, item) in items.iter().enumerate() {
                    keep(self.read(&format!("{field}[{index}]"), item));
                }
            }
            _ => problems.push(
                FieldError::new(field, "list", "must be a list of 1 to {max} values")
                    .with_param("max", MAX_VALUES),
            ),
        }
        values
    }
}

/// The problems of the filters exporter `key` declares.
pub(super) fn problems(key: &str, filters: &[ExportFilter]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut seen = BTreeSet::new();
    for filter in filters {
        let name = filter.name;
        let mut wrong = |what: &str| {
            problems.push(format!("exporter `{key}` has filter `{name}` {what}"));
        };
        if !crate::module::is_identifier(name) {
            wrong("with a wrong name: use lowercase letters, digits and `_`");
        }
        if filter.description.trim().is_empty() {
            wrong("without a description");
        }
        if !seen.insert(name) {
            wrong("declared twice");
        }
        if let FilterKind::Choice(choices) = filter.kind {
            // Giá trị nhận vào bị cắt khoảng trắng hai đầu: lựa chọn có khoảng trắng ở đó không bao giờ chọn được.
            let codes: BTreeSet<&str> = choices
                .iter()
                .copied()
                .filter(|code| !code.is_empty() && code.trim() == *code)
                .collect();
            if choices.is_empty() || codes.len() != choices.len() {
                wrong("whose choices are none, blank or repeated");
            }
        }
        if filter.many && matches!(filter.kind, FilterKind::Date | FilterKind::Boolean) {
            wrong("taking many values: only text, ids and choices do");
        }
        if filter.max_length.is_some() != (filter.kind == FilterKind::Text)
            || filter.max_length == Some(0)
        {
            wrong("with a wrong `max_length`: at least 1, and only for text");
        }
        if let Some(other) = filter.not_before {
            let start = filters.iter().find(|start| start.name == other);
            let dates = filter.kind == FilterKind::Date
                && start.is_some_and(|start| start.kind == FilterKind::Date);
            if !dates || other == name {
                wrong("with a wrong `not_before`: both must be date filters of the exporter");
            }
        }
    }
    problems
}

/// One checked value.
#[derive(Clone, PartialEq, Eq)]
enum FilterValue {
    /// Text, or a choice.
    Text(String),
    Uuid(Uuid),
    Date(Date),
    Boolean(bool),
}

impl FilterValue {
    fn to_json(&self) -> Value {
        match self {
            FilterValue::Text(text) => Value::from(text.as_str()),
            FilterValue::Uuid(id) => Value::from(id.to_string()),
            FilterValue::Date(date) => Value::from(date.to_string()),
            FilterValue::Boolean(value) => Value::from(*value),
        }
    }
}

/// The filters of a run (`ExportContext::filters`): the values the person gave, already checked against what the exporter
/// declares. `None`: not given, so do not filter.
///
/// Reading a filter the exporter does not declare, or as another type, is an error: a mistake in the module would
/// otherwise write a file wider than the person asked for. For the same reason a page with rows fails the run while a
/// filter that was given has not been read: read them for every page, not only the first. Values may be personal data (a name searched for): do not log
/// them; `Debug` shows the names only.
#[derive(Clone, Default)]
pub struct ExportFilters {
    declared: &'static [ExportFilter],
    values: BTreeMap<&'static str, Vec<FilterValue>>,
    /// The filters the handler has read for the page being made (shared by the clones).
    // `Mutex`: handler chỉ có `&ExportFilters` mà vẫn cần ghi lại; `Arc` để bản `clone` trong handler cũng được tính.
    seen: Arc<Mutex<BTreeSet<String>>>,
}

impl std::fmt::Debug for ExportFilters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.values.keys()).finish()
    }
}

impl ExportFilters {
    /// The values `given` for the filters of `exporter`; every problem at once, each on `filters.<name>`.
    pub(crate) fn read(
        exporter: &Exporter,
        given: &BTreeMap<String, Value>,
    ) -> Result<Self, Error> {
        let declared = exporter.declared_filters();
        let (mut values, mut problems) = (BTreeMap::new(), Vec::new());
        for (name, raw) in given {
            let Some(filter) = declared.iter().find(|filter| filter.name == name) else {
                problems.push(unknown(exporter, name));
                continue;
            };
            let read = filter.read_all(&format!("filters.{name}"), raw, &mut problems);
            values.insert(filter.name, read);
        }
        let day = |name: &str| match values.get(name).map(Vec::as_slice) {
            Some([FilterValue::Date(day)]) => Some(*day),
            _ => None,
        };
        for filter in declared {
            let Some(start) = filter.not_before else { continue };
            if let (Some(from), Some(to)) = (day(start), day(filter.name))
                && to < from
            {
                let field = format!("filters.{}", filter.name);
                problems.push(
                    FieldError::new(field, "range", "must not be earlier than `{filter}`")
                        .with_param("filter", start),
                );
            }
        }
        if problems.is_empty() {
            Ok(ExportFilters { declared, values, seen: Arc::default() })
        } else {
            Err(Error::validation(problems))
        }
    }

    /// The values by name, in the form [`read`](Self::read) takes.
    pub(crate) fn to_json(&self) -> BTreeMap<&'static str, Value> {
        let json = |filter: &ExportFilter| {
            let values = self.values.get(filter.name)?;
            let mut values = values.iter().map(FilterValue::to_json);
            let json = if filter.many { Value::Array(values.collect()) } else { values.next()? };
            Some((filter.name, json))
        };
        self.declared.iter().filter_map(json).collect()
    }

    /// Whether the person gave no filter.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Forgets what the handler has read: called before each page, so that every page must apply the filters.
    pub(super) fn next_page(&self) {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }

    /// A filter that was given and the handler has not read for this page yet.
    pub(super) fn unread(&self) -> Option<&'static str> {
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        self.values.keys().copied().find(|name| !seen.contains(*name))
    }

    /// The values of filter `name` read through `take`, if given.
    fn get<'a, T>(
        &'a self,
        name: &str,
        many: bool,
        kinds: impl FnOnce(FilterKind) -> bool,
        take: impl Fn(&'a FilterValue) -> Option<T>,
    ) -> Result<Option<Vec<T>>, Error> {
        let declared = self.declared.iter().find(|filter| filter.name == name);
        if !declared.is_some_and(|filter| filter.many == many && kinds(filter.kind)) {
            return Err(Error::internal(format!(
                "an export handler reads filter `{name}`, which its exporter does not declare, or not of this type"
            )));
        }
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).insert(name.to_owned());
        Ok(self.values.get(name).map(|values| values.iter().filter_map(take).collect()))
    }

    fn one<'a, T>(
        &'a self,
        name: &str,
        kinds: impl FnOnce(FilterKind) -> bool,
        take: impl Fn(&'a FilterValue) -> Option<T>,
    ) -> Result<Option<T>, Error> {
        Ok(self.get(name, false, kinds, take)?.and_then(|values| values.into_iter().next()))
    }

    /// The value of a text or choice filter.
    pub fn text(&self, name: &str) -> Result<Option<&str>, Error> {
        self.one(name, is_text, as_text)
    }

    /// The values of a text or choice filter that takes many.
    pub fn texts(&self, name: &str) -> Result<Option<Vec<&str>>, Error> {
        self.get(name, true, is_text, as_text)
    }

    /// The value of an id filter.
    pub fn uuid(&self, name: &str) -> Result<Option<Uuid>, Error> {
        self.one(name, |kind| kind == FilterKind::Uuid, as_uuid)
    }

    /// The values of an id filter that takes many.
    pub fn uuids(&self, name: &str) -> Result<Option<Vec<Uuid>>, Error> {
        self.get(name, true, |kind| kind == FilterKind::Uuid, as_uuid)
    }

    /// The value of a date filter.
    pub fn date(&self, name: &str) -> Result<Option<Date>, Error> {
        self.one(
            name,
            |kind| kind == FilterKind::Date,
            |value| match value {
                FilterValue::Date(date) => Some(*date),
                _ => None,
            },
        )
    }

    /// The value of a yes / no filter.
    pub fn boolean(&self, name: &str) -> Result<Option<bool>, Error> {
        self.one(
            name,
            |kind| kind == FilterKind::Boolean,
            |value| match value {
                FilterValue::Boolean(value) => Some(*value),
                _ => None,
            },
        )
    }
}

fn is_text(kind: FilterKind) -> bool {
    matches!(kind, FilterKind::Text | FilterKind::Choice(_))
}

fn as_text(value: &FilterValue) -> Option<&str> {
    if let FilterValue::Text(text) = value { Some(text) } else { None }
}

fn as_uuid(value: &FilterValue) -> Option<Uuid> {
    if let FilterValue::Uuid(id) = value { Some(*id) } else { None }
}

fn unknown(exporter: &Exporter, name: &str) -> FieldError {
    // Tên do người gọi gõ: cắt ngắn, để lỗi không dài bằng cả thân request.
    let field = format!("filters.{}", name.chars().take(64).collect::<String>());
    let names: Vec<&str> = exporter.declared_filters().iter().map(|filter| filter.name).collect();
    if names.is_empty() {
        return FieldError::new(field, "unknown_filter", "exporter `{exporter}` takes no filter")
            .with_param("exporter", exporter.key());
    }
    FieldError::new(
        field,
        "unknown_filter",
        "is not a filter of `{exporter}`, which takes: {filters}",
    )
    .with_param("exporter", exporter.key())
    .with_param("filters", names.join(", "))
}
