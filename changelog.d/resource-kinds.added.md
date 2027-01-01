- Naming a module's records for the rest of the program is stable: `StartContext::resource_type` with
  `autoxide_kernel::resource::{ResourceResolver, Resource}`, without the feature `unstable`. A business module that registers its
  kinds is named by `GET /api/v1/files/{id}/usages`, found by `GET /api/v1/files?attached_to=…`, and has activity pages. The
  sample module `notes` and the example module of `cargo autoxide new` register theirs.
