- `cargo xtask new-module --minimal <module>` generates the smallest module that runs (one public endpoint, no
  table, under 50 lines) from `examples/external-module/hello`, which every build compiles and tests. New guides
  "Your first module" and "Module recipes" (add a field, a list, a permission, a background job, an MCP tool) in
  English and Vietnamese.
- `cargo xtask check-module` finds the module name in `Manifest::new(…)` too, so modules written with the manifest
  contract can be checked.
