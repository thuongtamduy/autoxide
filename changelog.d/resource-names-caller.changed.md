- Kernel (Rust contract, `unstable::resource`): `ResourceDirectory::resolve_many` is now
  `resolve_many_for(tenant, kind, caller, ids, locale)`, and `ResourceResolver` has the matching method with a default
  that does not look at the caller. A kind whose titles not everyone may know overrides it.
