//! Requests a module sends to other systems (webhooks), described in the OpenAPI document's `webhooks` section, so a
//! receiver can generate its handler from the document like a client does from `paths` (step 71 G7).
//!
//! ```ignore
//! routes![list_endpoints]
//!     .with_state(service)
//!     .webhook::<WebhookEvent>(
//!         Webhook::new("event", "An event sent to a webhook endpoint.", "Autoxide POSTs …")
//!             .header("webhook-id", "The message id; the same on every retry."),
//!     )
//! ```

use utoipa::openapi::path::{HttpMethod, OperationBuilder, ParameterBuilder, ParameterIn};
use utoipa::openapi::request_body::RequestBodyBuilder;
use utoipa::openapi::schema::{ObjectBuilder, Type};
use utoipa::openapi::{ContentBuilder, OpenApi, PathItem, Ref, Required, ResponseBuilder};

/// One kind of request a module sends out: a JSON `POST` whose body is described by a schema type.
#[derive(Debug, Clone)]
pub struct Webhook {
    name: &'static str,
    summary: &'static str,
    description: &'static str,
    // (tên, mô tả, bắt buộc)
    headers: Vec<(&'static str, &'static str, bool)>,
}

impl Webhook {
    /// `name`: the key under `webhooks` (unique in the document, e.g. `event`); `summary`: one English sentence;
    /// `description`: how to answer it (status that acknowledges it, retries).
    pub fn new(name: &'static str, summary: &'static str, description: &'static str) -> Self {
        Webhook { name, summary, description, headers: Vec::new() }
    }

    /// A header every request carries (a signature, a message id…), with what it means.
    #[must_use]
    pub fn header(mut self, name: &'static str, description: &'static str) -> Self {
        self.headers.push((name, description, true));
        self
    }

    /// A header only some requests carry (e.g. a marker set only for test data), with what it means and when it is
    /// sent.
    #[must_use]
    pub fn optional_header(mut self, name: &'static str, description: &'static str) -> Self {
        self.headers.push((name, description, false));
        self
    }

    /// The key under `webhooks`.
    pub(crate) fn name(&self) -> &'static str {
        self.name
    }

    /// Writes the webhook, with body type `T` and the schemas it uses, into `openapi`.
    pub(crate) fn document<T: utoipa::ToSchema>(&self, openapi: &mut OpenApi) {
        let mut schemas = vec![(T::name().into_owned(), <T as utoipa::PartialSchema>::schema())];
        T::schemas(&mut schemas);
        let components = openapi.components.get_or_insert_default();
        for (name, schema) in schemas {
            components.schemas.entry(name).or_insert(schema);
        }
        let mut operation = OperationBuilder::new()
            .summary(Some(self.summary))
            .description(Some(self.description))
            .operation_id(Some(format!("webhook_{}", self.name)))
            .request_body(Some(
                RequestBodyBuilder::new()
                    .required(Some(Required::True))
                    .content(
                        "application/json",
                        ContentBuilder::new()
                            .schema(Some(Ref::from_schema_name(T::name())))
                            .build(),
                    )
                    .build(),
            ))
            .response("2XX", ResponseBuilder::new().description("Received."))
            .response(
                "default",
                ResponseBuilder::new().description(
                    "Not received (any other answer, or none): the request is sent again later.",
                ),
            );
        for (name, description, required) in &self.headers {
            operation = operation.parameter(
                ParameterBuilder::new()
                    .name(*name)
                    .parameter_in(ParameterIn::Header)
                    .required(if *required { Required::True } else { Required::False })
                    .description(Some(*description))
                    .schema(Some(ObjectBuilder::new().schema_type(Type::String))),
            );
        }
        let webhooks = openapi.webhooks.get_or_insert_default();
        webhooks
            .paths
            .insert(self.name.to_owned(), PathItem::new(HttpMethod::Post, operation.build()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body.
    #[derive(utoipa::ToSchema)]
    #[allow(dead_code)]
    struct Body {
        id: String,
        inner: Inner,
    }

    #[derive(utoipa::ToSchema)]
    #[allow(dead_code)]
    struct Inner {
        n: i64,
    }

    #[test]
    fn khai_than_header_va_schema() {
        let mut openapi = OpenApi::default();
        Webhook::new("thing", "A thing.", "Answer 2xx.")
            .header("x-sig", "Signature.")
            .document::<Body>(&mut openapi);
        let value = serde_json::to_value(&openapi).unwrap();
        let operation = &value["webhooks"]["thing"]["post"];
        assert_eq!(operation["operationId"], "webhook_thing");
        assert_eq!(
            operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
            "#/components/schemas/Body"
        );
        assert_eq!(operation["parameters"][0]["name"], "x-sig");
        assert!(operation["responses"]["2XX"]["description"].is_string());
        for name in ["Body", "Inner"] {
            assert!(value["components"]["schemas"].get(name).is_some(), "{name}");
        }
    }
}
