//! Test của bộ sinh SDK Python.

use serde_json::json;

use super::text::*;
use super::*;

fn one(schema: Value) -> String {
    let document = json!({"components": {"schemas": {"X": schema}}});
    generate(&document).0
}

#[test]
fn kieu_co_ban_nullable_enum_mang_map() {
    let schemas = Map::new();
    let mut generator = Generator {
        schemas: &schemas,
        names: BTreeMap::new(),
        used: BTreeSet::new(),
        definitions: Vec::new(),
        fields: BTreeMap::new(),
        done: BTreeSet::new(),
        shapes: BTreeMap::new(),
    };
    let mut kind = |schema: Value| generator.annotation(&schema, "H");
    assert_eq!(kind(json!({"type": ["string", "null"]})), "str | None");
    assert_eq!(kind(json!({"type": "string", "enum": ["a", "b"]})), "Literal[\"a\", \"b\"]");
    assert_eq!(
        kind(json!({"type": ["string", "null"], "enum": ["a", null]})),
        "Literal[\"a\"] | None"
    );
    assert_eq!(
        kind(json!({"type": "array", "items": {"type": ["integer", "null"]}})),
        "list[int | None]"
    );
    assert_eq!(
        kind(json!({"type": "object", "additionalProperties": {"type": "number"}})),
        "dict[str, float]"
    );
    assert_eq!(kind(json!({"type": "object"})), "dict[str, Any]");
    assert_eq!(kind(json!({})), "Any");
    assert_eq!(kind(json!({"const": true})), "Literal[True]");
    assert_eq!(
        kind(json!({"oneOf": [{"type": "string"}, {"type": "null"}, {"type": "string"}]})),
        "str | None"
    );
    assert_eq!(kind(json!({"type": "object", "properties": {"a": {"type": "string"}}})), "H");
    assert!(
        generator.definitions[0].starts_with("class H(TypedDict):"),
        "{:?}",
        generator.definitions
    );
}

#[test]
fn typed_dict_truong_tuy_chon_va_khoa_la() {
    let schema = one(json!({
        "type": "object", "description": "An \"x\".", "required": ["id"],
        "properties": {"id": {"type": "string", "description": "The id."}, "note": {"type": "string"}}
    }));
    assert!(
        schema.contains(
            "class X(TypedDict):\n    \"\"\"An \"x\".\"\"\"\n\n    #: The id.\n    id: str\n\n    note: NotRequired[str]\n"
        ),
        "{schema}"
    );
    let functional = one(json!({
        "type": "object", "required": ["from"],
        "properties": {"from": {"type": "string"}, "content-type": {"type": "string"}}
    }));
    assert!(
        functional.contains(
            "X = TypedDict(\n    'X',\n    {\n        'content-type': 'NotRequired[str]',\n        'from': 'str',\n    },\n)\n"
        ),
        "{functional}"
    );
}

#[test]
fn object_long_tach_ten_va_all_of_lam_phang() {
    let document = json!({"components": {"schemas": {
        "Base": {"type": "object", "required": ["id", "status"], "properties": {
            "id": {"type": "string"}, "status": {"type": "string"},
            "ship_to": {"type": "object", "properties": {"city": {"type": "string"}}}
        }},
        "Child": {"allOf": [
            {"$ref": "#/components/schemas/Base"},
            {"type": "object", "required": ["extra"], "properties": {
                "extra": {"type": "integer"}, "status": {"type": "string", "enum": ["a"]}
            }}
        ]},
        "Page_Child": {"type": "object", "required": ["data", "pagination"], "properties": {
            "data": {"type": "array", "items": {"$ref": "#/components/schemas/Child"}},
            "pagination": {"$ref": "#/components/schemas/Pagination"}
        }},
        "Pagination": {"type": "object", "properties": {"next_cursor": {"type": ["string", "null"]}}}
    }}});
    let (schema, _) = generate(&document);
    assert!(schema.contains("class BaseShipTo(TypedDict):"), "{schema}");
    assert!(schema.contains("    ship_to: NotRequired[BaseShipTo]\n"), "{schema}");
    // Con chép trường của cha, đổi kiểu `status`, không tách lại `BaseShipTo`.
    let child = schema.split("class Child(TypedDict):").nth(1).unwrap_or_default();
    let child = child.split("\n\n\n").next().unwrap_or_default();
    assert!(child.contains("    id: str\n"), "{child}");
    assert!(child.contains("    status: Literal[\"a\"]\n"), "{child}");
    assert!(child.contains("    extra: int"), "{child}");
    assert!(child.contains("    ship_to: NotRequired[BaseShipTo]\n"), "{child}");
    assert!(!schema.contains("ChildShipTo"), "{schema}");
    assert!(schema.contains("Page_Child: TypeAlias = 'Page[Child]'\n"), "{schema}");
    assert_eq!(generate(&document).0, schema, "stable");
}

#[test]
fn method_co_tham_so_than_va_kieu_tra_ve() {
    let document = json!({
        "paths": {"/api/v1/x/{id}": {"put": {
            "operationId": "x_replace", "summary": "Replace x.",
            "parameters": [
                {"name": "Accept-Language", "in": "header", "schema": {"type": "string"}},
                {"name": "If-Match", "in": "header", "required": true, "schema": {"type": "string"}},
                {"name": "id", "in": "path", "required": true, "schema": {"type": "string"}},
                {"name": "from", "in": "query", "schema": {"type": "boolean"}}
            ],
            "requestBody": {"required": true, "content": {"application/json": {"schema": {"$ref": "#/components/schemas/X"}}}},
            "responses": {
                "200": {"description": "ok", "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Data_X"}}}},
                "204": {"description": "none"},
                "default": {"description": "error"}
            }
        }}},
        "components": {"schemas": {
            "X": {"type": "object", "properties": {"a": {"type": "string"}}},
            "Data_X": {"type": "object", "required": ["data"], "properties": {"data": {"$ref": "#/components/schemas/X"}}}
        }}
    });
    let (_, operations) = generate(&document);
    assert!(operations.starts_with(HEADER));
    assert!(
        operations.contains(
            "    def x_replace(\n        self,\n        id: str,\n        *,\n        body: X,\n        if_match: str,\n        from_: bool | None = None,\n    ) -> X | None:\n        \"\"\"`PUT /api/v1/x/{id}`: Replace x.\"\"\"\n"
        ),
        "{operations}"
    );
    assert!(
        operations.contains(
            "self._call('put', '/api/v1/x/{id}', path_params={'id': id}, query={'from': from_}, headers={'If-Match': if_match}, body=body, content_type='application/json'),"
        ),
        "{operations}"
    );
}

#[test]
fn ten_va_hop_kieu() {
    assert_eq!(snake("If-None-Match"), "if_none_match");
    assert_eq!(identifier("class"), "class_");
    assert_eq!(identifier("filter[x]"), "filter_x_");
    assert_eq!(pascal("ship_to"), "ShipTo");
    assert_eq!(
        union(vec!["int | None".to_owned(), "str".to_owned(), "None".to_owned()]),
        "int | str | None"
    );
    assert_eq!(
        split_top_level("Literal[\"a|b\", \"c\"] | None"),
        ["Literal[\"a|b\", \"c\"]", "None"]
    );
    assert_eq!(py_string("it's"), "'it\\'s'");
}
