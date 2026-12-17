//! What the GraphQL endpoint is built from (experimental tier).

use super::{GraphqlConfig, Relation};

/// What the GraphQL endpoint is built from: the configuration the `kernel` module read and the relations modules
/// declared. Opaque: the binary passes `Modules::graphql` to
/// `unstable::http::Extras::graphql`.
#[derive(Clone, Default)]
pub struct GraphqlSetup {
    pub(crate) config: GraphqlConfig,
    pub(crate) relations: Vec<(&'static str, Relation)>,
}

impl std::fmt::Debug for GraphqlSetup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GraphqlSetup").field("relations", &self.relations.len()).finish()
    }
}
