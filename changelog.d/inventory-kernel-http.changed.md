- Module `inventory` declares itself with `Module::manifest` and serves its REST endpoints through the kernel's
  `#[endpoint]` layer, with the kernel's time types; endpoints, permissions, error codes and the OpenAPI document
  are unchanged.
