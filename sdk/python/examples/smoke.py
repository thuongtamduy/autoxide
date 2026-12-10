"""Checked by `mypy --strict` in CI: the types of the SDK follow docs/openapi.json.

Run against a server: `AUTOXIDE_URL=http://localhost:8080 AUTOXIDE_TOKEN=axk1_… python examples/smoke.py`.
"""

from __future__ import annotations

import os
import uuid

from autoxide_sdk import AutoxideError, Client
from autoxide_sdk.schema import RoleResponse

api = Client(
    os.environ.get("AUTOXIDE_URL", "https://api.example.com"),
    token=os.environ.get("AUTOXIDE_TOKEN", "axk1_example"),
    language="vi",
)


def example() -> None:
    # A public read: path parameter and query typed from the operation.
    unit = api.address_get_administrative_unit("79", country="VN")
    name: str = unit["name"]

    # A write with a typed body and a safe retry.
    created = api.auth_create_role(
        body={"name": "editor", "permissions": ["auth.roles.read"]},
        idempotency_key=str(uuid.uuid4()),
    )
    role_id: str = created["id"]

    # Every item of a list, page after page.
    for role in api.paginate(api.auth_list_roles, limit=50):
        role_name: str = role["name"]
        print(role_name)

    try:
        api.auth_delete_role(role_id)
    except AutoxideError as error:
        if error.code != "auth.role_not_found":
            raise
    print(name)


# `request` gives the status and headers (`ETag`), and `refresh` renews the access token by itself.
tokens = {"access": "", "refresh": ""}
auth = Client("https://api.example.com")  # sign in, refresh, sign out: a client without `refresh`


def renew() -> None:
    pair = auth.auth_refresh(body={"refresh_token": tokens["refresh"]})
    tokens.update(access=pair["access_token"], refresh=pair["refresh_token"])


refreshing = Client("https://api.example.com", token=lambda: tokens["access"], refresh=renew)


def read_then_change(role_id: str) -> None:
    answer = refreshing.request("get", "/api/v1/auth/roles/{id}", path_params={"id": role_id})
    role: RoleResponse = answer.data
    request_id: str | None = answer.headers.get("X-Request-Id")
    print(role["name"], answer.status, request_id)
    # Only if nobody changed it since: `If-Match`. Otherwise 412 `precondition_failed`.
    refreshing.auth_replace_role(role_id, body={"name": role["name"], "permissions": []}, if_match=answer.etag or "*")

    again = refreshing.request("get", "/api/v1/auth/roles/{id}", path_params={"id": role_id}, if_none_match=answer.etag)
    if again.status == 304:
        return
    same: RoleResponse = again.data
    print(same["name"])


if __name__ == "__main__":
    example()
