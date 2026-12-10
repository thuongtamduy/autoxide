# Autoxide Python SDK

A typed, dependency-free client for the Autoxide HTTP API. The types in `src/autoxide_sdk/schema.py` and the
typed methods in `src/autoxide_sdk/operations.py` are generated from `docs/openapi.json` by `cargo xtask sdk`, so
they always match the server of the same version. Only the Python standard library is used (`urllib`, `json`).

Vietnamese: [`README.vi.md`](README.vi.md).

## Getting it

Python 3.11 or newer. Once the project publishes packages, the SDK is on PyPI as `autoxide-sdk`:

```sh
pip install autoxide-sdk        # or: uv add autoxide-sdk
```

Pin the version of your server (`pip install "autoxide-sdk==X.Y.Z"` for an X.Y.Z server). If your version is not
on PyPI, either:

- copy the `sdk/python/src/autoxide_sdk` folder into your project, or
- install from the repository at the tag of your server's version:
  `pip install "autoxide-sdk @ git+https://github.com/thuongtamduy/autoxide@vX.Y.Z#subdirectory=sdk/python"`.

Use the SDK of the same version as your server.

## Use

Every operation of the API is a method named by its `operationId` (the same names as the MCP tools and the
OpenAPI document). Path parameters are positional; query parameters, headers and the body are keywords.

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

- A `{"data": …}` answer gives the `data`; a page (`data` + `pagination`) stays whole; `204` gives `None`.
- Text answers (CSV, calendars) give `str`; files give `bytes`. A `bytes` body is sent as it is.
- `token` may be a function, to read a fresh access token for each request.
- A client is safe to share between threads. It is synchronous; from `asyncio`, call it with
  `await asyncio.to_thread(api.organizations_get_unit, unit_id)`.
- `transport=` replaces how requests are sent (the default is `urllib`, `timeout=30` seconds): add retries or a
  proxy, or answer from a fake in tests.

### Headers and `ETag`: `request` and `if_match`

`request` calls any operation by method and path, and gives the status and the headers as well:

```python
answer = api.request("get", "/api/v1/organizations/units/{id}", path_params={"id": unit_id})
unit, etag = answer.data, answer.etag  # also answer.status, answer.headers.get("X-Request-Id")

# Change it only if nobody changed it since: `If-Match`. Otherwise 412 `precondition_failed`.
api.organizations_update_unit(unit_id, body={"name": "New name"}, if_match=etag)

# Read it again only if it changed: `If-None-Match` answers `{"not_modified": True}` (status 304).
again = api.request("get", "/api/v1/organizations/units/{id}", path_params={"id": unit_id}, if_none_match=etag)
```

### Refreshing the access token by itself: `refresh`

```python
tokens = {"access": "", "refresh": ""}
auth = Client("https://api.example.com")  # sign in, refresh, sign out


def renew() -> None:
    pair = auth.auth_refresh(body={"refresh_token": tokens["refresh"]})
    tokens.update(access=pair["access_token"], refresh=pair["refresh_token"])


api = Client("https://api.example.com", token=lambda: tokens["access"], refresh=renew)
```

When a request gets `401 auth.token_expired`, the client calls `refresh` and sends the request once more with
the new token. Requests that fail at the same time (several threads) wait for **one** call: a refresh token
works once, and two refreshes with it end the session (`auth.refresh_token_reused`). If `refresh` raises, the
requests that waited for it raise that error (sign the user in again). Other `401` codes are not refreshed.

- `token` must be a function, as above: with a fixed string the client would resend the old token.
- Call `/refresh` through a client without `refresh` (`auth` above): a client waiting for its own refresh never
  finishes.
- Store the new refresh token before `refresh` returns.

Task-by-task guides with `curl` and TypeScript examples (the Python methods take the same parameters):
[`docs/guides/`](../../docs/guides/).

## For contributors

`schema.py` and `operations.py` are generated: change the API, regenerate `docs/openapi.json`, then run
`cargo xtask sdk` (it writes the TypeScript and the Python SDK). The gate runs `cargo xtask sdk --check`; with
`uv` installed it also runs the checks of CI, from `sdk/python`:

```sh
uvx mypy==2.4.1 --strict                          # types of the SDK, the example and the tests (Python 3.11)
PYTHONPATH=src python3 -m unittest discover -s tests   # the client's behaviour, standard library only
```

Packaging: `pyproject.toml` (build backend `uv_build`, no runtime dependency). CI builds the wheel and the
source archive with `uv build` to check they still build; the release workflow publishes both to PyPI when package publishing is turned on.
