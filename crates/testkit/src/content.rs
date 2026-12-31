//! Checks what a module declares for a content scanner (`autoxide_kernel::content`) against what it really
//! takes in. A module with content has both tests:
//!
//! ```ignore
//! assert_eq!(app.undeclared_content("shop"), Vec::<String>::new());
//! // After saving at least one record of each kind with every field filled:
//! assert_eq!(app.unloaded_content(&app.default_tenant(), "shop").await.unwrap(), Vec::<String>::new());
//! ```

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::content::{Contents, EVERY_OTHER_INPUT, Reading, Want};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use serde_json::Value;

use crate::TestApp;

/// An input of the module's requests.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Input {
    holds: Holds,
    /// Every way through a request body that leads to it: the names of the fields around it, outermost first.
    fields: BTreeSet<Vec<String>>,
    /// The same ways with the names of the nested types among them.
    whole: BTreeSet<String>,
}

/// What an input holds, as far as the OpenAPI document tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holds {
    /// Text, a file, or something the document does not describe: must be declared.
    Content,
    /// The document itself says it is a secret (`writeOnly`, `format: password`): never read, nothing to declare.
    Secret,
}

impl TestApp {
    /// What the app's modules declare as content and load, exactly as a scanner gets it (`context.kernel::<Contents>()`):
    /// a test loads a record it saved, asks which part of it may be sent outside, and who may be shown it. No scanner
    /// module is needed.
    ///
    /// ```no_run
    /// # async fn example(app: autoxide_testkit::TestApp, id: uuid::Uuid, clerk: autoxide_kernel::access::Principal) {
    /// use autoxide_kernel::content::Want;
    ///
    /// let (contents, tenant) = (app.contents(), app.default_tenant());
    /// let records = contents.load(&tenant, "shop.item", &[id], Want::Texts).await.unwrap();
    /// // Only the public text of a field declared `outside`:
    /// let sent = contents.outside_part("shop.item", &records[0]).unwrap();
    /// assert!(sent.texts.iter().all(|text| text.field == "name"));
    /// // Whoever may not read it in the module does not read it through a scanner either:
    /// assert!(!contents.may_read(&tenant, &clerk, "shop.item", &records[0]).await.unwrap());
    /// # }
    /// ```
    pub fn contents(&self) -> Contents {
        self.modules.contents()
    }

    /// What is wrong between the content declaration of `module` and the request bodies of its endpoints: inputs
    /// nobody declared, declared ones that no longer exist, secrets declared to be read (also by the name of a field or
    /// type around them: `card` in `payment.card.holder`), and fields declared `outside` that the module's own answers
    /// classify as personal data (`x-data-class`). Empty: nothing.
    ///
    /// An input counts when it can hold text (a string without a fixed list of values or a format of its own such as a
    /// date), when it is the id of a file going by its name (`…file_id`, `photo_ids`, `attachments`), or when the document does not say what it is. Path and
    /// query parameters are not stored, so they do not count.
    pub fn undeclared_content(&self, module: &str) -> Vec<String> {
        let Ok(document) = serde_json::to_value(self.openapi()) else {
            return vec!["the OpenAPI document cannot be read".to_owned()];
        };
        let contents = self.contents();
        let Some(fields) = contents.fields_of(module) else {
            return vec![format!(
                "module `{module}` declares nothing: call `Manifest::content` in its manifest"
            )];
        };
        let inputs = inputs(&document, module);
        let mut found = Vec::new();
        let mut declared = BTreeSet::new();
        for field in fields {
            // Module đã nói ở câu trả lời của mình đây là dữ liệu cá nhân thì không được khai cho gửi ra ngoài.
            let path = contents.kind(field.kind()).map(|kind| kind.path()).unwrap_or_default();
            let around = field.inputs().iter().filter_map(|input| inputs.get(*input));
            let around = around.flat_map(|input| input.fields.iter().flatten().map(String::as_str));
            let names = field.inputs().iter().filter_map(|input| input.rsplit('.').next());
            let names = names.chain(around);
            if field.reading() == Reading::Outside
                && let Some(name) = personal(&document, path, names.chain([field.name()]))
            {
                found.push(format!(
                    "`{}.{}` is declared `outside`, but `GET {path}` says `{name}` is personal data (`x-data-class`): \
                     use `ContentField::personal`",
                    field.kind(),
                    field.name()
                ));
            }
            for input in field.inputs().iter().copied() {
                declared.insert(input);
                let read = !matches!(field.reading(), Reading::Never(_));
                // Kiểu lồng nhau đặt tên đầu vào theo chính nó (`Holder.name`): tên của trường và kiểu bao ngoài chỉ thấy ở đây.
                if let Some(input) = inputs.get(input) {
                    let ways =
                        input.fields.iter().map(|way| way.join(".")).chain(input.whole.clone());
                    found.extend(ways.filter_map(|way| field.path_problem(&way)));
                }
                match inputs.get(input).map(|input| input.holds) {
                    None if input != EVERY_OTHER_INPUT => found.push(format!(
                        "`{input}` is declared, but no request of `{module}` has it (renamed, removed, or never text)"
                    )),
                    Some(Holds::Secret) if read => found.push(format!(
                        "`{input}` is a secret (write-only) and can never be read: use `ContentField::never`"
                    )),
                    _ => {}
                }
            }
        }
        if !declared.contains(EVERY_OTHER_INPUT) {
            let new = inputs.iter().filter(|(name, input)| {
                input.holds == Holds::Content && !declared.contains(name.as_str())
            });
            found.extend(new.map(|(input, _)| {
                format!(
                    "new input `{input}`: declare it with `ContentField::outside`, `here`, `personal`, or `never` with \
                     the reason"
                )
            }));
        }
        found
    }

    /// The fields `module` declares to be read that no record of `tenant` shows, `<kind>.<field>`: a declaration
    /// without its text in `ContentSource::load`, or a test that did not fill the field. Reads the first 100 records of
    /// each kind.
    pub async fn unloaded_content(
        &self,
        tenant: &TenantContext,
        module: &str,
    ) -> Result<Vec<String>, Error> {
        let contents = self.contents();
        let fields = contents.fields_of(module).unwrap_or_default();
        let mut missing: BTreeSet<(&str, &str)> = fields
            .iter()
            .filter(|field| !matches!(field.reading(), Reading::Never(_)))
            .map(|field| (field.kind(), field.name()))
            .collect();
        let kinds: BTreeSet<&str> = missing.iter().map(|(kind, _)| *kind).collect();
        for kind in kinds {
            let ids = contents.ids_after(tenant, kind, uuid::Uuid::nil(), u64::MAX).await?;
            for record in contents.load(tenant, kind, &ids, Want::TextsAndPictures).await? {
                let texts = record.texts.iter().map(|text| text.field);
                for field in texts.chain(record.pictures.iter().map(|picture| picture.field)) {
                    missing.remove(&(kind, field));
                }
            }
        }
        Ok(missing.into_iter().map(|(kind, field)| format!("{kind}.{field}")).collect())
    }
}

/// The first of `names` that the answer of `GET path` classifies as personal data (`x-data-class`).
fn personal<'n>(
    openapi: &Value,
    path: &str,
    names: impl Iterator<Item = &'n str>,
) -> Option<&'n str> {
    let answer = openapi.get("paths")?.get(path)?.pointer("/get/responses/200/content")?;
    let (mut waiting, mut open, mut marked) = (vec![answer], BTreeSet::new(), BTreeSet::new());
    while let Some(next) = waiting.pop() {
        if let Some(name) = next.get("$ref").and_then(Value::as_str)
            && open.insert(name)
        {
            waiting.extend(openapi.pointer(name.trim_start_matches('#')));
        }
        for (name, part) in next.get("properties").and_then(Value::as_object).into_iter().flatten()
        {
            if part.get("x-data-class").is_some() {
                marked.insert(name.as_str());
            }
        }
        match next {
            Value::Object(parts) => waiting.extend(parts.values()),
            Value::Array(parts) => waiting.extend(parts),
            _ => {}
        }
    }
    let mut names = names;
    names.find(|name| marked.contains(name))
}

/// `<schema>.<property>` → what it is, for every request body of `module`.
fn inputs(openapi: &Value, module: &str) -> BTreeMap<String, Input> {
    let prefix = format!("/api/v1/{module}");
    let mut walk = Walk { openapi, found: BTreeMap::new(), way: Vec::new() };
    for (path, item) in openapi.get("paths").and_then(Value::as_object).into_iter().flatten() {
        if path != &prefix && !path.starts_with(&format!("{prefix}/")) {
            continue;
        }
        for (method, operation) in item.as_object().into_iter().flatten() {
            let bodies = operation.pointer("/requestBody/content").and_then(Value::as_object);
            for (media, body) in bodies.into_iter().flatten() {
                let tail = path.strip_prefix("/api/v1").unwrap_or(path);
                let name = format!("{} {tail}", method.to_uppercase());
                if media == "application/json" || media.ends_with("+json") {
                    let schema = body.get("schema").unwrap_or(&Value::Null);
                    walk.schema(schema, &name, None, &mut Vec::new());
                } else {
                    walk.add(name, Holds::Content);
                }
            }
        }
    }
    walk.found
}

struct Walk<'a> {
    openapi: &'a Value,
    found: BTreeMap<String, Input>,
    /// The fields and the named types from the body down to the place being read.
    way: Vec<Step<'a>>,
}

#[derive(Debug, Clone, Copy)]
enum Step<'a> {
    Field(&'a str),
    Type(&'a str),
}

impl<'a> Walk<'a> {
    fn add(&mut self, name: String, holds: Holds) {
        let field = |step: &Step<'_>| match step {
            Step::Field(name) => Some((*name).to_owned()),
            Step::Type(_) => None,
        };
        let any = |step: &Step<'a>| match *step {
            Step::Field(name) | Step::Type(name) => name,
        };
        let fields: Vec<String> = self.way.iter().filter_map(field).collect();
        let whole = self.way.iter().map(any).collect::<Vec<_>>().join(".");
        let new = Input { holds, fields: BTreeSet::new(), whole: BTreeSet::new() };
        let entry = self.found.entry(name).or_insert(new);
        // Cùng một tên gặp ở hai chỗ: chỗ nào chứa được chữ thì tính chỗ đó.
        if holds == Holds::Content {
            entry.holds = Holds::Content;
        }
        entry.fields.insert(fields);
        entry.whole.insert(whole);
    }

    /// `owner.property` is the place of `schema`; `open`: the named schemas being read, so that a tree ends.
    fn schema(
        &mut self,
        schema: &'a Value,
        owner: &str,
        property: Option<&str>,
        open: &mut Vec<&'a str>,
    ) {
        if let Some(name) = schema.get("$ref").and_then(Value::as_str) {
            let name = name.rsplit('/').next().unwrap_or(name);
            let target = self.openapi.pointer(&format!("/components/schemas/{name}"));
            let target = target.unwrap_or(&Value::Null);
            // Kiểu tự chứa nó được vào thêm đúng một lần: đủ để thấy tên trường dẫn vào nó (`Node.card.text`).
            if open.iter().filter(|known| **known == name).count() > 1 {
                return;
            }
            open.push(name);
            self.way.push(Step::Type(name));
            // Kiểu có trường của riêng nó thì tên đầu vào mang tên kiểu đó; kiểu chỉ bọc một chữ (enum, chuỗi) vẫn là
            // trường của bên chứa.
            let parts = ["properties", "oneOf", "anyOf", "allOf"];
            if parts.iter().any(|key| target.get(key).is_some()) {
                self.schema(target, name, None, open);
            } else {
                self.schema(target, owner, property, open);
            }
            self.way.pop();
            open.pop();
            return;
        }
        let mut inside = false;
        for key in ["oneOf", "anyOf", "allOf"] {
            for part in schema.get(key).and_then(Value::as_array).into_iter().flatten() {
                inside = true;
                self.schema(part, owner, property, open);
            }
        }
        let properties = schema.get("properties").and_then(Value::as_object);
        for (name, part) in properties.into_iter().flatten() {
            inside = true;
            self.way.push(Step::Field(name));
            self.schema(part, owner, Some(name), open);
            self.way.pop();
        }
        let values = schema.get("additionalProperties").filter(|values| values.is_object());
        for part in schema.get("items").into_iter().chain(values) {
            inside = true;
            self.schema(part, owner, property, open);
        }
        if let Some(holds) = holds(schema, property, inside) {
            let name = match property {
                Some(property) => format!("{owner}.{property}"),
                None => owner.to_owned(),
            };
            self.add(name, holds);
        }
    }
}

/// Words in the name of an id that say it is the id of a file.
const FILE_WORDS: [&str; 10] =
    ["file", "image", "picture", "photo", "avatar", "logo", "icon", "attachment", "media", "video"];

/// What a place without parts of its own holds; `None`: nothing that could be read.
fn holds(schema: &Value, property: Option<&str>, inside: bool) -> Option<Holds> {
    let types: Vec<&str> = match schema.get("type") {
        Some(Value::String(one)) => vec![one],
        Some(Value::Array(many)) => many.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let text = types.contains(&"string");
    // Không nói kiểu, hay "một object" mà không nói bên trong có gì: có thể chứa chữ.
    let unknown = !inside && !text && (types.is_empty() || types.contains(&"object"));
    if !text && !unknown {
        return None;
    }
    if schema.get("enum").is_some() || schema.get("const").is_some() {
        return None;
    }
    let format = schema.get("format").and_then(Value::as_str);
    let hidden = schema.get("writeOnly").and_then(Value::as_bool) == Some(true);
    if hidden || format == Some("password") {
        return Some(Holds::Secret);
    }
    let file = property.is_some_and(|name| {
        name.split('_').any(|word| FILE_WORDS.contains(&word.trim_end_matches('s')))
    });
    match format {
        Some("uuid") if !file => None,
        Some("date" | "date-time" | "time" | "duration") => None,
        _ => Some(Holds::Content),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn doc_moi_dau_vao_tu_openapi() {
        let document = json!({
            "paths": {
                "/api/v1/shop/items": {"post": {"requestBody": {"content": {"application/json":
                    {"schema": {"$ref": "#/components/schemas/ItemRequest"}}}}}},
                "/api/v1/shop/files": {"post": {"requestBody": {"content": {"text/csv": {}}}}},
                "/api/v1/shopping": {"post": {"requestBody": {"content": {"application/json":
                    {"schema": {"$ref": "#/components/schemas/Other"}}}}}},
            },
            "components": {"schemas": {
                "ItemRequest": {"properties": {
                    "name": {"type": "string"},
                    "note": {"type": ["string", "null"]},
                    "count": {"type": "integer"},
                    "day": {"type": "string", "format": "date"},
                    "brand_id": {"type": "string", "format": "uuid"},
                    "photo_file_id": {"type": "string", "format": "uuid"},
                    "attachments": {"type": "array", "items": {"type": "string", "format": "uuid"}},
                    "photo_file_ids": {"type": "array", "items": {"type": "string", "format": "uuid"}},
                    "tone": {"$ref": "#/components/schemas/Tone"},
                    "code": {"$ref": "#/components/schemas/Code"},
                    "names": {"type": "object", "additionalProperties": {"type": "string"}},
                    "extra": {"type": "object"},
                    "pass": {"type": "string", "writeOnly": true},
                    "part": {"oneOf": [{"type": "null"}, {"$ref": "#/components/schemas/Part"}]},
                }},
                "Tone": {"type": "string", "enum": ["loud"]},
                "Code": {"type": "string"},
                "Part": {"properties": {
                    "label": {"type": "string"},
                    "parts": {"type": "array", "items": {"$ref": "#/components/schemas/Part"}},
                }},
                "Other": {"properties": {"name": {"type": "string"}}},
            }},
        });
        let found = inputs(&document, "shop");
        let of = |wanted: Holds| -> Vec<&str> {
            found
                .iter()
                .filter(|(_, input)| input.holds == wanted)
                .map(|(name, _)| name.as_str())
                .collect()
        };
        assert_eq!(
            of(Holds::Content),
            [
                "ItemRequest.attachments",
                "ItemRequest.code",
                "ItemRequest.extra",
                "ItemRequest.name",
                "ItemRequest.names",
                "ItemRequest.note",
                "ItemRequest.photo_file_id",
                "ItemRequest.photo_file_ids",
                "POST /shop/files",
                "Part.label",
            ]
        );
        assert_eq!(of(Holds::Secret), ["ItemRequest.pass"]);
    }

    // Trường của kiểu lồng nhau giữ tên mọi trường và kiểu bao ngoài, kể cả kiểu viết thẳng trong trường và danh sách.
    #[test]
    fn dau_vao_long_nhau_giu_ten_cha() {
        let document = json!({
            "paths": {"/api/v1/shop/items": {"post": {"requestBody": {"content": {"application/json":
                {"schema": {"$ref": "#/components/schemas/ItemRequest"}}}}}}},
            "components": {"schemas": {
                "ItemRequest": {"properties": {
                    "card": {"$ref": "#/components/schemas/Holder"},
                    "makers": {"type": "array", "items": {"$ref": "#/components/schemas/Holder"}},
                    "passport": {"properties": {"label": {"type": "string"}}},
                    "code": {"$ref": "#/components/schemas/CardNumber"},
                    "tree": {"$ref": "#/components/schemas/Node"},
                }},
                "Holder": {"properties": {"name": {"type": "string"}}},
                "CardNumber": {"type": "string"},
                "Node": {"properties": {
                    "text": {"type": "string"},
                    "card": {"$ref": "#/components/schemas/Node"},
                }},
            }},
        });
        let found = inputs(&document, "shop");
        let ways =
            |name: &str| -> Vec<&str> { found[name].whole.iter().map(String::as_str).collect() };
        assert_eq!(
            ways("Holder.name"),
            ["ItemRequest.card.Holder.name", "ItemRequest.makers.Holder.name"]
        );
        assert_eq!(ways("ItemRequest.label"), ["ItemRequest.passport.label"]);
        // Kiểu chỉ bọc một chữ vẫn góp tên; kiểu tự chứa nó thì thấy cả trường dẫn vào chính nó.
        assert_eq!(ways("ItemRequest.code"), ["ItemRequest.code.CardNumber"]);
        assert_eq!(
            ways("Node.text"),
            ["ItemRequest.tree.Node.card.Node.text", "ItemRequest.tree.Node.text"]
        );
        let fields: Vec<String> =
            found["Holder.name"].fields.iter().map(|way| way.join(".")).collect();
        assert_eq!(fields, ["card.name", "makers.name"]);
    }

    #[test]
    fn thay_truong_module_da_danh_dau_du_lieu_ca_nhan() {
        let document = json!({
            "paths": {"/api/v1/shop/items/{id}": {"get": {"responses": {"200": {"content": {"application/json":
                {"schema": {"properties": {"data": {"$ref": "#/components/schemas/Item"}}}}}}}}}},
            "components": {"schemas": {"Item": {"properties": {
                "name": {"type": "string"},
                "seller": {"type": "string", "x-data-class": "personal"},
                "parent": {"$ref": "#/components/schemas/Item"},
            }}}},
        });
        let path = "/api/v1/shop/items/{id}";
        assert_eq!(personal(&document, path, ["name", "seller"].into_iter()), Some("seller"));
        assert_eq!(personal(&document, path, ["name"].into_iter()), None);
    }
}
