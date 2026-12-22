- A query string that cannot be read (missing or wrongly typed parameter, `422 validation_failed`) keeps the headers of
  the route: `Routes::no_store` and `Routes::no_index` now mark these errors too, as documented.
