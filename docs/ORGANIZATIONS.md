# Organization units

The `organizations` module gives each tenant a **tree of units**: the root (the tenant itself, type `tenant`) and below
it head offices, regions, stores, warehouses, sellers… Data permissions are granted at a unit and reach the unit, its
branch, or only what the caller made ([`ACCESS.md`](ACCESS.md)); other modules tag their records with a unit
(`org_id`). Endpoint details (fields, errors, paging): OpenAPI under `/api/v1/organizations`; MCP tools
`organizations.*`.

## Units

| What | REST | Permission (at the unit) |
|---|---|---|
| List / one unit / its parents | `GET /units`, `GET /units/{id}`, `GET /units/{id}/ancestors` | `organizations.units.read` |
| Create, rename, recode, retype | `POST /units`, `PATCH /units/{id}` (`If-Match`) | `organizations.units.write` (at the parent to create) |
| Move with its branch | `POST /units/{id}/move` | `organizations.units.write` at the unit and the new parent |
| Approve, suspend, archive, reactivate | `POST /units/{id}/status` | `organizations.units.manage` |

- **List filters:** `parent_id` (direct children), `under` (every unit below, at any depth), `type`, `status`, `q`
  (word starts of name or code, accents and case ignored). Only units in your read scope are listed.
- **Out of scope:** a unit you cannot read answers `404 organizations.unit_not_found`; one you can read but not write
  answers `403 org_out_of_scope`.
- **Parents** (`ancestors`): id, name and type of every unit above, nearest first, even those you cannot read
  (enough for a breadcrumb); details only for units you can read.
- **Moving** never widens your own access (`403 organizations.move_widens_access`), and needs the permission that
  guards a setting whose inherited value the move changes.
- **Depth:** at most `AUTOXIDE_ORGANIZATIONS_MAX_DEPTH` levels below the root (default 8, 2 to 32).
- **Address** (optional): `address` `{country, province_code, commune_code, line}` on create / update is checked against
  the official administrative units ([`ADDRESS.md`](ADDRESS.md)); the unit keeps the codes, the names at the time and
  the line. Errors come with the other fields (`address.commune_code`…); `remove_address: true` removes it. A server
  without the `address` module refuses an address (`422 organizations.address_unsupported`).

## Life cycle

`pending` → `active` ↔ `suspended`; `active` or `suspended` → `archived` → `active`. Anything else is
`409 organizations.invalid_transition`; the root never changes (`409 org_root_immutable`).

- A unit created by someone without `organizations.units.manage` at the parent starts `pending` (approval needed);
  otherwise `active`.
- Only an `active` unit whose parents are all `active` can be written to: suspending or archiving a unit stops writes
  to its whole branch (`403 org_frozen`).
- **Archive bottom-up:** a unit with child units not archived cannot be archived
  (`409 organizations.unit_has_children`): archive or move them first. A unit under an archived parent cannot be
  reactivated (`409 organizations.parent_archived`).
- Every change records `organizations.unit_status_changed` (reason included).

## Unit types

Each tenant names its own types (`store`, `warehouse`, `region`…): `GET/POST /unit-types`, `PATCH/DELETE
/unit-types/{code}`, permission `organizations.types.manage`. `tenant` is reserved for the root. A type that units use
cannot be deleted (`409 organizations.unit_type_in_use`). A unit changes type with `PATCH /units/{id}` (`unit_type`).

## Groups

Groups gather any units of the tenant for reports ("stores in the north"); they **grant nothing**. `/groups`,
`/groups/{id}`, `/groups/{id}/members`; permission `organizations.groups.manage` to change them, reading needs
`organizations.units.read`. Other modules read them through `api::OrgGroups`.

## Settings

Settings are set on a unit and inherited by every unit below that does not set its own (nearest unit wins, else the
default): `GET /settings` (catalog), `GET /units/{id}/settings` (effective values with `source_unit_id`),
`PUT/DELETE /units/{id}/settings/{key}` (permission `organizations.settings.write`, or the setting's own guard
permission). Built in: `organizations.timezone` (IANA, default `UTC`), `organizations.currency` (ISO 4217),
`organizations.language` (`en`, `vi`; default `en`). Modules add their own; they read values through
`api::OrgDirectory` without depending on this module.

## Limits

A plan can cap the number of units (`organizations.units`, every unit but the root, archived units not counted) and
the number per type (`organizations.units.<type>`). Creating, reactivating or retyping a unit over the cap answers
`403 limit_exceeded`. Archiving frees a place.

## For module authors

Depend on `autoxide_organizations::api` only: `OrgDirectory` (names, types, statuses, effective settings of units) and
`OrgGroups`; register after `organizations`. Filter your records by branch with the kernel's `OrgTree::subtree`, not
by reading this module's tables.
