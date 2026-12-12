# The module ecosystem

How to name, describe, publish and list a business module so others can find it. This repository holds only the core
and its foundation modules; business modules live in their own repositories. Writing one:
[`MODULE_GUIDE.md`](MODULE_GUIDE.md).

## Naming

- The **module name** (`Manifest::new("<name>", …)`) prefixes everything the module owns: tables `<name>_`,
  permissions and error codes `<name>.` ([rules](MODULE_GUIDE.md#rules-the-checks-enforce)). The crate name is separate.
- A module of your own product: `cargo autoxide new` names the crate `<product>-<name>` (`acme-bookmarks`; rename
  `acme`). A module published for others: `autoxide-<name>` or `<name>-for-autoxide`
  ([`TRADEMARK.md`](TRADEMARK.md)).
- Names of the official modules in this repository are reserved. For a published one, check
  <https://crates.io> and the [community list](#the-community-list) first: pick a name that says what the module does
  (`autoxide-shipping-ghn`, not `autoxide-best`). If a name is already taken by a module with the same job, consider
  contributing to it.
- The `autoxide-` prefix says "plugs into Autoxide", not "made or endorsed by the Autoxide project".

## Discoverability

- Add the GitHub topic **`autoxide-module`** to the repository (Settings → About → Topics). The list of repositories
  with that topic is the always-fresh catalogue: <https://github.com/topics/autoxide-module>.
- Add the crates.io keywords `autoxide` and `autoxide-module` (`keywords` in `Cargo.toml`; crates.io allows five).
- Put `autoxide-module.toml` (below) at the root of the repository, and one line in the README: which Autoxide
  versions it works with.

## The module manifest (`autoxide-module.toml`)

An optional file that describes a module for people and tools. It is **declarative metadata**: the Rust code stays the
source of truth. `cargo autoxide check` checks the module rules of the core against the code but does not read this
file, so the file is read by humans and by the community list.

```toml
# autoxide-module.toml — at the root of the module repository
manifest_version = 1

[module]
name = "bookmarks"                      # the module name (Manifest::new)
crate = "autoxide-bookmarks"
summary = "Save and tag links."        # one line, English
license = "MIT OR Apache-2.0"
repository = "https://github.com/example/autoxide-bookmarks"
tier = "community"                      # official | community  (stable/experimental is the contract tier of the core)

[compatibility]
autoxide = ">=0.1, <0.3"                # core versions this release was tested with (SemVer range)
rust-version = "1.99"                   # minimum Rust version
databases = ["sqlite", "postgres"]      # both are required for the list below

[provides]
permissions = ["bookmarks.read", "bookmarks.write"]
tables_prefix = "bookmarks_"
mcp_tools = ["bookmarks.list", "bookmarks.create"]
events = ["bookmarks.created"]

[requires]
# traits of other modules this one needs (context.require::<dyn …>())
modules = []
```

Rules: `databases` must list both `sqlite` and `postgres` to be accepted in the community list (the core's first rule);
`autoxide` is a range of released versions that you have tested, not "any".

## Version compatibility

Depend on a released Autoxide (the three core crates at one tag). The contract policy is in
[`COMPATIBILITY.md`](COMPATIBILITY.md): while `0.x`, pin an exact minor and test each new one; from `1.x`, declare
`>=1.0, <2.0`. List the tested range in `[compatibility]` and test the lowest and newest version of it in CI.

## Listing your module

The **community list** has no gatekeeper beyond these checks, so that anyone can publish:

1. The module is in a public repository under an OSI-approved open-source license.
2. `cargo autoxide check` passes on it (the module rules of the core: ownership of
   tables, error codes, translations, OpenAPI documentation).
3. Its tests pass on **both SQLite and PostgreSQL**, using `autoxide-testkit`.
4. It has a README in English (a Vietnamese one is welcome), a `SECURITY.md` or a link to how to report problems, and
   `autoxide-module.toml`.
5. The repository carries the topic `autoxide-module`.

To appear on the curated list below, open a pull request that adds one row (alphabetical by name) to this file. A
maintainer checks the five points above, not the quality of the code, and may remove a row that stops meeting them.
The list is not an endorsement.

### The community list

| Module | Summary | Autoxide versions | Repository |
| ------ | ------- | ----------------- | ---------- |
| _none_ | The reference example is [`examples/external-module`](../examples/external-module/README.md) | the release of this repository | in this repository |

## Official and community modules

Official modules are the foundation modules in `modules/` of this repository, maintained by the Autoxide maintainers,
held to the full gate and labelled by contract tier (stable or experimental). Business modules are community modules:
maintained by their authors in their own repositories, with no promise from the Autoxide project. A foundation that
many business modules need can be proposed for the core with an [RFC](../.github/GOVERNANCE.md#proposing-a-change-the-rfc-process).
