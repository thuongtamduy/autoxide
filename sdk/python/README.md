# Autoxide Python SDK

Typed, dependency-free client (standard library only: `urllib`, `json`) for the Autoxide HTTP API. Python 3.11+.
`src/autoxide_sdk/schema.py` (types) and `operations.py` (typed methods) are generated from `docs/openapi.json` by
`cargo xtask sdk`. Use the SDK version matching your server.

## Install

```sh
pip install "autoxide-sdk==X.Y.Z"   # or: uv add autoxide-sdk; on PyPI once the project publishes packages
```

Version not on PyPI: copy `sdk/python/src/autoxide_sdk` into your project, or install from the tag:
`pip install "autoxide-sdk @ git+https://github.com/thuongtamduy/autoxide@vX.Y.Z#subdirectory=sdk/python"`.

## Use

Each operation is a method named by its `operationId` (same names as the MCP tools). Path parameters are positional;
query parameters, headers and the body are keywords.

```python
import uuid

from autoxide_sdk import AutoxideError, Client

api = Client("https://api.example.com", token="axk1_…", language="en")

# Parameters, bodies and results are typed from the API contract (`TypedDict`s: plain dicts at run time).
unit = api.organizations_get_unit(unit_id)
print(unit["name"], unit["status"])

# Writes can be retried safely with an idempotency key.
api.organizations_create_unit(
    body={"parent_id": unit_id, "unit_type": "branch", "name": "Hanoi"},
    idempotency_key=str(uuid.uuid4()),
)

# Every item of a list, page after page.
for summary in api.paginate(api.organizations_list_units, limit=50):
    print(summary["name"])

try:
    api.organizations_delete_unit_group("…")
except AutoxideError as error:
    if error.code == "organizations.group_not_found":
        ...  # Branch on `code`; show `detail`; `errors` lists invalid fields; `retry_after` for 429 / 503.
```

| Answer / option                 | Behaviour                                                                     |
| ------------------------------- | ----------------------------------------------------------------------------- |
| `{"data": …}`                   | Returns `data`; a page (`data` + `pagination`) stays whole; `204` gives `None` |
| Text (CSV, calendars) / files   | `str` / `bytes`; a `bytes` body is sent as is                                  |
| `token=`                        | A string, or a function returning a fresh access token per request            |
| `transport=`                    | Replaces sending (default `urllib`, `timeout=30` s): retries, proxy, test fakes |
| Threads / `asyncio`             | Thread-safe, synchronous: `await asyncio.to_thread(api.organizations_get_unit, unit_id)` |

### Headers and `ETag`: `request` and `if_match`

`request` calls any operation by method and path, returning status and headers too:

```python
answer = api.request("get", "/api/v1/organizations/units/{id}", path_params={"id": unit_id})
unit, etag = answer.data, answer.etag  # also answer.status, answer.headers.get("X-Request-Id")

# Change it only if nobody changed it since: `If-Match`. Otherwise 412 `precondition_failed`.
api.organizations_update_unit(unit_id, body={"name": "New name"}, if_match=etag)

# Read it again only if it changed: `If-None-Match` answers `{"not_modified": True}` (status 304).
again = api.request("get", "/api/v1/organizations/units/{id}", path_params={"id": unit_id}, if_none_match=etag)
```

### Refreshing the access token: `refresh`

```python
tokens = {"access": "", "refresh": ""}
auth = Client("https://api.example.com")  # sign in, refresh, sign out


def renew() -> None:
    pair = auth.auth_refresh(body={"refresh_token": tokens["refresh"]})
    tokens.update(access=pair["access_token"], refresh=pair["refresh_token"])


api = Client("https://api.example.com", token=lambda: tokens["access"], refresh=renew)
```

On `401 auth.token_expired` the client calls `refresh` and resends the request once. Concurrent failures (several
threads) wait for **one** call: a refresh token works once, and reusing it ends the session
(`auth.refresh_token_reused`). If `refresh` raises, the waiting requests raise that error (sign the user in again).
Other `401` codes are not refreshed.

- `token` must be a function (a fixed string would resend the old token).
- Call `/refresh` through a client without `refresh` (`auth` above), or it waits for itself forever.
- Store the new refresh token before `refresh` returns.

Task guides (`curl` and TypeScript; the Python methods take the same parameters): [`docs/guides/`](../../docs/guides/).

## For contributors

`schema.py` and `operations.py` are generated: change the API, regenerate `docs/openapi.json`, run `cargo xtask sdk`
(writes both SDKs). The gate runs `cargo xtask sdk --check`, plus, with `uv` installed, CI's checks from `sdk/python`:

```sh
uvx mypy==2.4.1 --strict                          # types of the SDK, the example and the tests (Python 3.11)
PYTHONPATH=src python3 -m unittest discover -s tests   # the client's behaviour, standard library only
```

Packaging: `pyproject.toml` (backend `uv_build`, no runtime dependency). CI checks `uv build` (wheel + source archive);
the release workflow publishes both to PyPI when package publishing is on.
