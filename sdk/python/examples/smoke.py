"""Checked by `mypy --strict` in CI: the types of the SDK follow docs/openapi.json.

Run against a server: `AUTOXIDE_URL=http://localhost:8080 AUTOXIDE_TOKEN=axk_… python examples/smoke.py`.
"""

from __future__ import annotations

import os
import uuid

from autoxide_sdk import AutoxideError, Client
from autoxide_sdk.schema import SiteMenu

api = Client(
    os.environ.get("AUTOXIDE_URL", "https://api.example.com"),
    token=os.environ.get("AUTOXIDE_TOKEN", "axk_example"),
    language="vi",
)


def example() -> None:
    # A public read: path parameter and query typed from the operation.
    menu = api.menus_get_public_menu("main", locale="vi")
    labels: list[str] = [item["label"] for item in menu["items"]]

    # A write with a typed body and a safe retry.
    created = api.menus_create_menu(
        body={"key": "footer", "items": [{"label": "Contact", "url": "mailto:hello@example.com"}]},
        idempotency_key=str(uuid.uuid4()),
    )
    menu_id: str = created["id"]

    # Every item of a list, page after page.
    for summary in api.paginate(api.menus_list_menus, limit=50):
        key: str = summary["key"]
        print(key)

    try:
        api.menus_delete_menu(menu_id)
    except AutoxideError as error:
        if error.code != "menus.menu_not_found":
            raise
    print(labels)


# `request` gives the status and headers (`ETag`), and `refresh` renews the access token by itself.
tokens = {"access": "", "refresh": ""}
auth = Client("https://api.example.com")  # sign in, refresh, sign out: a client without `refresh`


def renew() -> None:
    pair = auth.auth_refresh(body={"refresh_token": tokens["refresh"]})
    tokens.update(access=pair["access_token"], refresh=pair["refresh_token"])


refreshing = Client("https://api.example.com", token=lambda: tokens["access"], refresh=renew)


def read_then_change(menu_id: str) -> None:
    answer = refreshing.request("get", "/api/v1/menus/{id}", path_params={"id": menu_id})
    menu: SiteMenu = answer.data
    request_id: str | None = answer.headers.get("X-Request-Id")
    print(menu["key"], answer.status, request_id)
    # Only if nobody changed it since: `If-Match`. Otherwise 412 `precondition_failed`.
    refreshing.menus_replace_menu_items(menu_id, body={"items": []}, if_match=answer.etag or "*")

    again = refreshing.request("get", "/api/v1/menus/{id}", path_params={"id": menu_id}, if_none_match=answer.etag)
    if again.status == 304:
        return
    same: SiteMenu = again.data
    print(same["key"])


if __name__ == "__main__":
    example()
