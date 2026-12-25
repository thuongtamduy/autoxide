# Administrative units and addresses

The `address` module keeps the official list of Vietnamese administrative units, shared by every tenant, and validates
addresses for other modules. Since the 2025-07-01 reorganisation: provinces and centrally governed cities (level 1) and
communes, wards and special zones (level 2); districts no longer exist. The module also converts **old** addresses
(before that day) to the new units.

## Read it

Public (no sign-in); `ETag` changes on each import and again when a list takes effect; `Cache-Control: public, max-age=86400` (with the default `as_of`, cut at midnight in Vietnam). Details in OpenAPI; MCP tools
`address.*`. Every list is paged (`limit`, `cursor`, `order`).

- `GET /api/v1/address/provinces?country=VN&as_of=YYYY-MM-DD`, `GET …/provinces/{code}/communes`
- `GET /api/v1/address/units?q=ha noi&province=01&level=2` (accents optional), `GET …/units/{code}` (with its parent)
- `POST /api/v1/address/validate` `{country, province_code, commune_code, line}` → the address with names, 422 when it is wrong, 503 when the list cannot be read
- `GET /api/v1/address/unit-mappings?old_commune=00028&old_district=001` → the new units that replace an old one

**`as_of`** (`YYYY-MM-DD`, default today in Vietnam) selects the list in force that day: a unit that changed name or kind
keeps its old name before the change date. Codes do not change meaning.

## Old to new

`unit-mappings` (MCP `address.list_unit_mappings`, Rust `AdministrativeUnits::replacements`) filters by `old_province` (2
digits), `old_district` (3), `old_commune` (5) and `new_commune`; no filter lists the whole table. One item per
(old unit, new unit) pair, so a commune split over several new ones, or several merged into one, gives several items:

- `portion`: `whole` (all of the old unit went to this new unit) or `partial`;
- `note`: the source's remark (e.g. part of the area, all of the population); the source gives no ratios;
- `old_commune_code` is `null` where the source names only an old district (island districts made special zones, one
  area that had no commune);
- `new_commune_name` is the name in the source file: ask the units endpoints for the current name.

No match: 404 `address.mapping_not_found`. The source reuses three old commune codes for two different communes of one
district (`00553`, `01615`, `02485`); both are returned, tell them apart by name.

## The shipped data

Four dated lists, one directory each in `modules/address/data/`: `vn-2025` (in force from 2025-07-01, 34 provinces and
cities, 3,321 communes, wards and special zones; Decision 19/2025/QĐ-TTg), then the 2026 changes `vn-2026-04-30`,
`vn-2026-09-01` and `vn-2026-09-20` (cities and wards created by resolutions; codes unchanged). `vn-2025-mapping` is the
old-to-new table. Sources, SHA-256 of the original file and retrieval dates are in `modules/address/data/README.md`
and each `manifest.json`.

Every shipped list, the 2025 one included, was checked unit by unit against the statistics office's web service
(`https://danhmuchanhchinh.nso.gov.vn/DMDVHC.asmx`) for the day it takes effect. The mapping table comes from the statistics office's official
workbook (`https://danhmuchanhchinh.nso.gov.vn/TAPTIN/BangChuyendo%C4%90VHCmoi_cu_final.xlsx`).

## Import

Automatic: the hourly job `address.import_bundled` (first run right after the server starts) imports every shipped list
oldest first, then the mapping table, when nothing is imported yet or an update ships a newer list; a run that stopped
halfway is finished by the next. To do it at once
(or without a running worker):

```bash
autoxide task address.import
```

Re-running changes nothing: a shipped list or mapping table imported before, or older than the one in use (you imported
a later one yourself), is skipped.
`autoxide doctor` warns while nothing is imported or a newer list ships with an update.

**Another list** (a later change by the state): take it only from the official sources (the decisions, the statistics
office's electronic list), never from an unofficial copy, never generated. Put `manifest.json` and `units.csv` in a
directory and run `autoxide task address.import path=/path/to/the/directory`:

```json
{"country": "VN", "title": "<decision>", "source_url": "<official file address>",
 "retrieved_on": "YYYY-MM-DD", "effective_from": "YYYY-MM-DD"}
```

`units.csv` (UTF-8, comma-separated, header exactly as shown, codes keep leading zeros; `kind` is `province`, `city`,
`commune`, `ward` or `special_zone`; a commune's `parent_code` is its province):

```text
level,code,name,kind,parent_code
1,01,<province name>,city,
2,00004,<commune name>,ward,01
```

A list dated after the one in use closes, on its date, the units that disappeared or changed name, kind or province and
opens the new ones; addresses written before keep the names they were written with. The same date replaces the list
(a correction); an older date is refused (`address.import_older`). To undo a wrong correction, import the list it
replaced again with `path`: only the list in use counts as already imported.

A directory holding `mappings.csv` instead is imported as a mapping table: `manifest.json` also needs `source_sha256`
(the original file's SHA-256), and `mappings.csv` has the columns `old_province_code, old_province_name,
old_district_code, old_district_name, old_commune_code, old_commune_name, new_province_code, new_commune_code,
new_commune_name, portion, note` (`portion` is `whole` or `partial`; quote fields that contain commas). Different content
replaces the whole table in one transaction, also when it is the content of an earlier import.
