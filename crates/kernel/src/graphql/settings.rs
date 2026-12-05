// Cấu hình `AUTOXIDE_GRAPHQL_*`: module `kernel` đọc trong `configure` rồi công bố (`GraphqlConfig`), binary đưa
// sang lớp HTTP qua `Extras::graphql`.

use crate::config::{ConfigReader, Invalid, Setting, parse_bool, parse_in_range};

pub(crate) const ENABLED: Setting = Setting::new(
    "AUTOXIDE_GRAPHQL",
    "`true`: serve the GraphQL endpoint `POST /api/v1/graphql`, a projection of the REST API (same \
     permissions, limits and errors). `false`: it answers 404 `graphql_disabled`.",
)
.with_default("true");

pub(crate) const INTROSPECTION: Setting = Setting::new(
    "AUTOXIDE_GRAPHQL_INTROSPECTION",
    "`true`: GraphQL clients may ask for the schema (`__schema`, `__type`). It shows only what the \
     public OpenAPI document at /api/v1/openapi.json already shows; `false` hides it anyway.",
)
.with_default("true");

pub(crate) const MAX_DEPTH: Setting = Setting::new(
    "AUTOXIDE_GRAPHQL_MAX_DEPTH",
    "Deepest nesting of fields one GraphQL query may select (1 to 50).",
)
.with_default("10");

pub(crate) const MAX_COMPLEXITY: Setting = Setting::new(
    "AUTOXIDE_GRAPHQL_MAX_COMPLEXITY",
    "Most fields one GraphQL query may select in total, counting every nested field once (1 to \
     100000).",
)
.with_default("1000");

pub(crate) const MAX_ROOT_FIELDS: Setting = Setting::new(
    "AUTOXIDE_GRAPHQL_MAX_ROOT_FIELDS",
    "Most top-level fields in one GraphQL query (1 to 50). Each one runs one REST request and is \
     counted by the rate limits like one.",
)
.with_default("20");

pub(crate) const MAX_BODY_BYTES: Setting = Setting::new(
    "AUTOXIDE_GRAPHQL_MAX_BODY_BYTES",
    "Largest GraphQL request body in bytes (1024 to 1048576, and never more than AUTOXIDE_HTTP_BODY_LIMIT_BYTES \
     allows); larger ones get 413. A query also stops at 65,536 names, values and punctuation marks, whatever the \
     body size (graphql_too_many_tokens).",
)
.with_default("65536");

// Giới hạn và công tắc của endpoint GraphQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GraphqlConfig {
    pub(crate) enabled: bool,
    pub(crate) introspection: bool,
    pub(crate) max_depth: usize,
    pub(crate) max_complexity: usize,
    pub(crate) max_root_fields: usize,
    pub(crate) max_body_bytes: usize,
}

impl Default for GraphqlConfig {
    fn default() -> Self {
        GraphqlConfig {
            enabled: true,
            introspection: true,
            max_depth: 10,
            max_complexity: 1000,
            max_root_fields: 20,
            max_body_bytes: 64 * 1024,
        }
    }
}

// Đọc mọi biến `AUTOXIDE_GRAPHQL_*`; gom mọi lỗi (reader giữ danh sách) rồi mới trả.
pub(crate) fn read_settings(reader: &mut ConfigReader<'_>) -> Result<GraphqlConfig, Invalid> {
    let enabled = reader.get_with(&ENABLED, parse_bool);
    let introspection = reader.get_with(&INTROSPECTION, parse_bool);
    let depth = reader.get_with(&MAX_DEPTH, |raw| parse_in_range(raw, 1usize, 50));
    let complexity = reader.get_with(&MAX_COMPLEXITY, |raw| parse_in_range(raw, 1usize, 100_000));
    let root = reader.get_with(&MAX_ROOT_FIELDS, |raw| parse_in_range(raw, 1usize, 50));
    let body = reader.get_with(&MAX_BODY_BYTES, |raw| parse_in_range(raw, 1024usize, 1 << 20));
    Ok(GraphqlConfig {
        enabled: enabled?,
        introspection: introspection?,
        max_depth: depth?,
        max_complexity: complexity?,
        max_root_fields: root?,
        max_body_bytes: body?,
    })
}
