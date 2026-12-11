# Administrative units and addresses

The `address` module keeps the official list of administrative units, shared by every tenant, and validates addresses
for other modules. Vietnam since 2025-07-01: provinces and centrally governed cities (level 1) and communes, wards and
special zones (level 2), no districts.

## Read it

Public (no sign-in), `ETag` changes on each import, `Cache-Control: public, max-age=86400`. Details in OpenAPI;
MCP tools `address.*`.

- `GET /api/v1/address/provinces?country=VN&as_of=YYYY-MM-DD` (default today), `GET …/provinces/{code}/communes`
- `GET /api/v1/address/units?q=ha noi&province=01&level=2` (accents optional), `GET …/units/{code}` (with its parent)
- `POST /api/v1/address/validate` `{country, province_code, commune_code, line}` → the address with names, or 422

## Import the list

The server ships the Vietnamese list in force from 2025-07-01 (34 provinces and cities, 3,321 communes, wards and
special zones, per QĐ 19/2025/QĐ-TTg; taken from provinces.open-api.vn v2, which republishes the statistics office's
list — check it against the original decision if you need legal certainty). Import once per installation:

```bash
autoxide task address.import
```

`autoxide doctor` warns while nothing is imported or a newer list ships with an update, and shows the list in use.

**Another list** (a later change by the state): take it only from the official source — the decision
**QĐ 19/2025/QĐ-TTg** (list and codes, in force from 2025-07-01) and the statistics office's electronic list ("Danh mục
hành chính Việt Nam") — never from an unofficial copy, never generated. Put two files in a directory:

`manifest.json`:

```json
{"country": "VN", "title": "QĐ 19/2025/QĐ-TTg", "source_url": "<official file address>",
 "retrieved_on": "YYYY-MM-DD", "effective_from": "2025-07-01"}
```

`units.csv` (UTF-8, comma-separated, header exactly as shown, codes keep leading zeros; `kind` is `province`, `city`,
`commune`, `ward` or `special_zone`; a commune's `parent_code` is its province):

```text
level,code,name,kind,parent_code
1,01,<province name>,city,
2,00004,<commune name>,ward,01
```

Then `autoxide task address.import path=/path/to/the/directory`. Re-importing the same file changes nothing. A new
list closes, on its date, units that disappeared or changed name, kind or province, and opens the new ones; addresses
written before keep the names they were written with.
