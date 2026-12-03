- GraphQL (`POST /api/v1/graphql`): the endpoint's own errors (`graphql_too_deep`, `graphql_too_complex`,
  `graphql_invalid_query`, `graphql_too_many_fields`, `graphql_too_many_calls`, `graphql_response_too_large`,
  `graphql_invalid_argument`, `graphql_relation_too_large`, `request_timeout`, `invalid_character`,
  `internal_error`) are translated by `code` like REST errors: send `Accept-Language: vi` for Vietnamese. English
  wording changed slightly: `graphql_invalid_query` reads `The query is invalid: <detail>`, `graphql_too_deep` from
  the depth check reads `The query is nested too deeply.`, and `graphql_invalid_argument` reads
  "The argument `<name>` is invalid: it <problem>."
