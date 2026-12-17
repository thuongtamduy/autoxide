//! GraphQL: a second way into the same REST API, at `POST /api/v1/graphql`.
//!
//! The schema is projected from the OpenAPI document when the server starts: every JSON operation of a module
//! becomes one field (`GET` → `Query`, any other method → `Mutation`) named after its `operationId`, and the field
//! runs the very REST handler in the same process - permissions, tenant, rate limits, idempotency and agent
//! approval are those of REST. A module declares nothing for this; [`Relation`] (through
//! [`Manifest::graphql`](crate::module::Manifest::graphql)) optionally adds fields that follow an id to another
//! record, loaded in batches.
//!
//! A list (`Page<T>`) becomes a Relay connection that only pages forward (`first` / `after`). An error carries the
//! REST `code` in `extensions.code`. Limits (`AUTOXIDE_GRAPHQL_*`): depth 10, complexity 1000, 20 root fields, a
//! 64 KiB body, no batching, no subscriptions. Client contract: the description of `POST /api/v1/graphql` in OpenAPI.

mod execute;
mod introspection;
mod introspection_cache;
mod limits;
mod project;
mod prune;
mod relation;
mod settings;
mod shape;

pub(crate) use execute::Caller;
pub(crate) use introspection::{asks_schema, introspection_repeated, too_deep};
pub(crate) use introspection_cache::{IntrospectionCache, cache_key};
pub(crate) use limits::{
    classify_errors, expanded_size, json_size, localize, root_fields, scan, trim_errors,
    written_parts,
};
pub(crate) use project::project;
pub(crate) use prune::{
    AbsentMasks, absent_masks, drop_absent, merge_cost, prune, spread_depth, variable_copies,
    variable_weights,
};
pub use relation::Relation;
pub(crate) use settings::{GraphqlConfig, read_settings};
// Hạng thử nghiệm (`autoxide_kernel::unstable::graphql::GraphqlSetup`): chỉ binary chuyển nó từ `Modules` sang `Extras`.
pub(crate) mod setup;
pub(crate) use setup::GraphqlSetup;
