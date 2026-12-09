# Kiểm hành vi chạy thật của client (không chỉ kiểu) bằng `unittest` của thư viện chuẩn, không thêm thư viện:
# `PYTHONPATH=src python3 -m unittest discover -s tests` trong `sdk/python`. Transport giả ghi lại request và trả lời dựng sẵn.

from __future__ import annotations

import json
import threading
import time
import unittest
from collections.abc import Callable
from email.message import Message

from autoxide_sdk import AutoxideError, Client, HttpRequest, HttpResponse


def answer(status: int, body: object = None, headers: dict[str, str] | None = None) -> HttpResponse:
    message = Message()
    raw = b""
    if body is not None:
        raw = json.dumps(body).encode()
        message["Content-Type"] = "application/problem+json" if status >= 400 else "application/json"
    for name, value in (headers or {}).items():
        message[name] = value
    return HttpResponse(status, "", message, raw)


def expired() -> HttpResponse:
    return answer(
        401,
        {
            "type": "about:blank",
            "title": "Unauthorized",
            "status": 401,
            "code": "auth.token_expired",
            "detail": "The access token expired.",
        },
    )


class Fake:
    """A transport that answers from `reply` and records every request."""

    def __init__(self, reply: Callable[[HttpRequest, int], HttpResponse]) -> None:
        self.reply = reply
        self.sent: list[HttpRequest] = []
        self.lock = threading.Lock()

    def __call__(self, request: HttpRequest) -> HttpResponse:
        with self.lock:
            self.sent.append(request)
            index = len(self.sent) - 1
        return self.reply(request, index)


def new_bearer(request: HttpRequest, _: int) -> HttpResponse:
    if request.headers.get("Authorization") == "Bearer new":
        return answer(200, {"data": {"ok": True}})
    return expired()


class RequestTests(unittest.TestCase):
    def test_method_co_kieu_dung_path_query_header_va_bo_vo_data(self) -> None:
        fake = Fake(lambda request, _: answer(200, {"data": {"code": "79", "name": "Hồ Chí Minh"}}))
        api = Client("https://api.test/", token="axk_x", language="vi", transport=fake)
        unit = api.address_get_administrative_unit("79 a/b", country="VN")
        self.assertEqual(unit, {"code": "79", "name": "Hồ Chí Minh"})
        sent = fake.sent[0]
        self.assertEqual(sent.method, "GET")
        self.assertEqual(sent.url, "https://api.test/api/v1/address/units/79%20a%2Fb?country=VN")
        self.assertEqual(sent.headers["Authorization"], "Bearer axk_x")
        self.assertEqual(sent.headers["Accept-Language"], "vi")
        self.assertIsNone(sent.body)

    def test_than_json_idempotency_key_va_201(self) -> None:
        fake = Fake(lambda request, _: answer(201, {"data": {"id": "m2"}}, {"Location": "/api/v1/auth/roles/m2"}))
        api = Client("https://api.test", transport=fake)
        created = api.auth_create_role(
            body={"name": "biên-tập", "description": "Liên hệ", "permissions": ["auth.roles.read"]},
            idempotency_key="k1",
        )
        self.assertEqual(created["id"], "m2")
        sent = fake.sent[0]
        self.assertEqual(sent.method, "POST")
        self.assertEqual(sent.headers["Content-Type"], "application/json")
        self.assertEqual(sent.headers["Idempotency-Key"], "k1")
        self.assertEqual(json.loads(sent.body or b"")["description"], "Liên hệ")

    def test_204_tra_none_va_query_bool(self) -> None:
        fake = Fake(lambda request, _: answer(204))
        api = Client("https://api.test", transport=fake)
        self.assertIsNone(api.request("delete", "/api/v1/x/{id}", path_params={"id": 1}, query={"hard": True, "skip": None}).data)
        self.assertEqual(fake.sent[0].url, "https://api.test/api/v1/x/1?hard=true")

    def test_thieu_tham_so_path_bao_loi(self) -> None:
        api = Client("https://api.test", transport=Fake(lambda request, _: answer(204)))
        with self.assertRaises(ValueError):
            api.request("get", "/api/v1/notes/{id}")

    def test_base_url_phai_la_http(self) -> None:
        with self.assertRaises(ValueError):
            Client("file:///etc/passwd")

    def test_request_tra_status_etag_va_headers(self) -> None:
        fake = Fake(lambda request, _: answer(200, {"data": {"id": "n1"}}, {"ETag": '"v1"', "X-Request-Id": "r1"}))
        api = Client("https://api.test", transport=fake)
        result = api.request("get", "/api/v1/notes/{id}", path_params={"id": "n1"})
        self.assertEqual(result.data, {"id": "n1"})
        self.assertEqual(result.status, 200)
        self.assertEqual(result.etag, '"v1"')
        self.assertEqual(result.headers.get("x-request-id"), "r1")

    def test_304_cho_not_modified(self) -> None:
        fake = Fake(lambda request, _: answer(304, headers={"ETag": '"v1"'}))
        api = Client("https://api.test", transport=fake)
        result = api.request("get", "/api/v1/notes/{id}", path_params={"id": "n1"}, if_none_match='"v1"')
        self.assertEqual(result.data, {"not_modified": True})
        self.assertEqual(result.status, 304)
        self.assertEqual(fake.sent[0].headers["If-None-Match"], '"v1"')

    def test_if_match_va_412_thanh_autoxide_error(self) -> None:
        problem = {
            "type": "about:blank",
            "title": "Precondition Failed",
            "status": 412,
            "code": "precondition_failed",
            "detail": "Changed since.",
        }
        fake = Fake(lambda request, _: answer(412, problem, {"X-Request-Id": "r9"}))
        api = Client("https://api.test", transport=fake)
        with self.assertRaises(AutoxideError) as caught:
            api.auth_replace_role("m1", body={"name": "editor"}, if_match='"v1"')
        self.assertEqual(caught.exception.status, 412)
        self.assertEqual(caught.exception.code, "precondition_failed")
        self.assertEqual(caught.exception.request_id, "r9")
        self.assertEqual(fake.sent[0].headers["If-Match"], '"v1"')

    def test_loi_429_co_retry_after_va_loi_khong_phai_json(self) -> None:
        problem = {"type": "about:blank", "title": "Too Many Requests", "status": 429, "code": "rate_limited", "detail": "Slow down."}
        api = Client("https://api.test", transport=Fake(lambda request, _: answer(429, problem, {"Retry-After": "7"})))
        with self.assertRaises(AutoxideError) as caught:
            api.request("get", "/api/v1/x")
        self.assertEqual(caught.exception.retry_after, 7.0)
        self.assertEqual(caught.exception.errors, [])

        plain = Message()
        plain["Content-Type"] = "text/html"
        api = Client("https://api.test", transport=Fake(lambda request, _: HttpResponse(502, "Bad Gateway", plain, b"<h1>down</h1>")))
        with self.assertRaises(AutoxideError) as caught:
            api.request("get", "/api/v1/x")
        self.assertEqual((caught.exception.status, caught.exception.code), (502, "http_error"))
        self.assertEqual(caught.exception.detail, "<h1>down</h1>")

    def test_than_bytes_va_tra_bytes(self) -> None:
        def reply(request: HttpRequest, _: int) -> HttpResponse:
            message = Message()
            message["Content-Type"] = "application/pdf"
            return HttpResponse(200, "OK", message, b"%PDF")

        fake = Fake(reply)
        api = Client("https://api.test", transport=fake)
        self.assertEqual(api.request("post", "/api/v1/x", body=b"\x00\x01").data, b"%PDF")
        self.assertEqual(fake.sent[0].headers["Content-Type"], "application/octet-stream")
        self.assertEqual(fake.sent[0].body, b"\x00\x01")


class PaginateTests(unittest.TestCase):
    def test_di_het_cac_trang_theo_next_cursor(self) -> None:
        pages = {
            None: {"data": [{"name": "a"}, {"name": "b"}], "pagination": {"limit": 2, "next_cursor": "c2"}},
            "c2": {"data": [{"name": "c"}], "pagination": {"limit": 2, "next_cursor": None}},
        }

        def reply(request: HttpRequest, _: int) -> HttpResponse:
            cursor = request.url.split("cursor=")[1] if "cursor=" in request.url else None
            return answer(200, pages[cursor])

        fake = Fake(reply)
        api = Client("https://api.test", transport=fake)
        names = [role["name"] for role in api.paginate(api.auth_list_roles, limit=2)]
        self.assertEqual(names, ["a", "b", "c"])
        self.assertEqual(len(fake.sent), 2)
        self.assertIn("limit=2", fake.sent[1].url)
        self.assertIn("cursor=c2", fake.sent[1].url)


class RefreshTests(unittest.TestCase):
    def test_token_expired_thi_refresh_mot_lan_roi_gui_lai(self) -> None:
        token = ["old"]
        refreshes = [0]

        def refresh() -> None:
            refreshes[0] += 1
            token[0] = "new"

        fake = Fake(new_bearer)
        api = Client("https://api.test", token=lambda: token[0], refresh=refresh, transport=fake)
        self.assertEqual(api.request("get", "/api/v1/auth/me").data, {"ok": True})
        self.assertEqual(refreshes[0], 1)
        self.assertEqual([request.headers["Authorization"] for request in fake.sent], ["Bearer old", "Bearer new"])

    def test_post_khong_key_tu_gui_key_va_giu_khi_gui_lai_sau_refresh(self) -> None:
        token = ["old"]

        def refresh() -> None:
            token[0] = "new"

        fake = Fake(new_bearer)
        api = Client("https://api.test", token=lambda: token[0], refresh=refresh, transport=fake)
        api.request("post", "/api/v1/auth/roles", body={"key": "main"})
        first, retry = fake.sent
        self.assertRegex(first.headers["Idempotency-Key"], r"^[0-9a-f-]{36}$")
        self.assertEqual(retry.headers["Idempotency-Key"], first.headers["Idempotency-Key"])
        api.request("post", "/api/v1/auth/roles", body={"key": "other"})
        self.assertNotEqual(fake.sent[2].headers["Idempotency-Key"], first.headers["Idempotency-Key"])
        api.request("post", "/api/v1/auth/roles", body={"key": "mine"}, idempotency_key="k1")
        self.assertEqual(fake.sent[3].headers["Idempotency-Key"], "k1")
        api.request("get", "/api/v1/auth/me")
        self.assertNotIn("Idempotency-Key", fake.sent[4].headers)

    def test_key_nguoi_goi_dua_qua_headers_duoc_giu(self) -> None:
        fake = Fake(lambda request, _: answer(201, {"data": {"id": "m1"}}))
        api = Client("https://api.test", transport=fake)
        api.request("post", "/api/v1/auth/roles", body={"name": "a"}, headers={"idempotency-key": "mine"})
        self.assertEqual(fake.sent[0].headers.get("idempotency-key"), "mine")
        self.assertNotIn("Idempotency-Key", fake.sent[0].headers)

    def test_nhieu_request_het_han_cung_luc_chi_refresh_mot_lan(self) -> None:
        token = ["old"]
        refreshes = [0]
        arrived = threading.Barrier(3)

        def reply(request: HttpRequest, index: int) -> HttpResponse:
            if request.headers.get("Authorization") == "Bearer new":
                return answer(200, {"data": {"ok": True}})
            arrived.wait(timeout=5)  # cả ba request đều đi với token cũ trước khi có ai refresh
            return expired()

        def refresh() -> None:
            refreshes[0] += 1
            time.sleep(0.02)
            token[0] = "new"

        api = Client("https://api.test", token=lambda: token[0], refresh=refresh, transport=Fake(reply))
        results: list[object] = []
        threads = [threading.Thread(target=lambda: results.append(api.request("get", "/api/v1/auth/me").data)) for _ in range(3)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join(timeout=5)
        self.assertEqual(results, [{"ok": True}] * 3)
        self.assertEqual(refreshes[0], 1)

    def test_refresh_loi_thi_request_cung_luc_nhan_cung_loi_khong_refresh_lan_hai(self) -> None:
        refreshes = [0]
        arrived = threading.Barrier(2)

        def reply(request: HttpRequest, index: int) -> HttpResponse:
            arrived.wait(timeout=5)
            return expired()

        def refresh() -> None:
            refreshes[0] += 1
            time.sleep(0.02)
            raise RuntimeError("signed out")

        api = Client("https://api.test", token=lambda: "t", refresh=refresh, transport=Fake(reply))
        errors: list[BaseException] = []

        def run() -> None:
            try:
                api.request("get", "/api/v1/auth/me")
            except BaseException as error:  # noqa: BLE001
                errors.append(error)

        threads = [threading.Thread(target=run) for _ in range(2)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join(timeout=5)
        self.assertEqual([str(error) for error in errors], ["signed out", "signed out"])
        self.assertEqual(refreshes[0], 1)

    def test_loi_401_khac_khong_refresh(self) -> None:
        refreshes = [0]
        ended = {"type": "about:blank", "title": "Unauthorized", "status": 401, "code": "auth.session_ended", "detail": "Signed out."}

        def refresh() -> None:
            refreshes[0] += 1

        api = Client("https://api.test", token="t", refresh=refresh, transport=Fake(lambda request, _: answer(401, ended)))
        with self.assertRaises(AutoxideError) as caught:
            api.request("get", "/api/v1/auth/me")
        self.assertEqual(caught.exception.code, "auth.session_ended")
        self.assertEqual(refreshes[0], 0)

    def test_chi_gui_lai_mot_lan(self) -> None:
        token = ["a"]

        def refresh() -> None:
            token[0] += "a"

        fake = Fake(lambda request, _: expired())
        api = Client("https://api.test", token=lambda: token[0], refresh=refresh, transport=fake)
        with self.assertRaises(AutoxideError) as caught:
            api.request("get", "/api/v1/auth/me")
        self.assertEqual(caught.exception.code, "auth.token_expired")
        self.assertEqual(len(fake.sent), 2)

    def test_khong_co_refresh_thi_bao_loi_nhu_cu(self) -> None:
        fake = Fake(lambda request, _: expired())
        api = Client("https://api.test", token="t", transport=fake)
        with self.assertRaises(AutoxideError):
            api.request("get", "/api/v1/auth/me")
        self.assertEqual(len(fake.sent), 1)

    def test_sau_mot_lan_refresh_that_bai_lan_het_han_sau_van_refresh(self) -> None:
        token = ["old"]
        refreshes = [0]

        def refresh() -> None:
            refreshes[0] += 1
            if refreshes[0] == 1:
                raise ConnectionError("network down")
            token[0] = "new"

        api = Client("https://api.test", token=lambda: token[0], refresh=refresh, transport=Fake(new_bearer))
        with self.assertRaises(ConnectionError):
            api.request("get", "/api/v1/auth/me")
        self.assertEqual(api.request("get", "/api/v1/auth/me").data, {"ok": True})
        self.assertEqual(refreshes[0], 2)

    def test_than_bytes_gui_lai_nguyen_ven_sau_refresh(self) -> None:
        token = ["old"]

        def refresh() -> None:
            token[0] = "new"

        fake = Fake(lambda request, _: answer(201, {"data": {"id": "m1"}}) if request.headers.get("Authorization") == "Bearer new" else expired())
        api = Client("https://api.test", token=lambda: token[0], refresh=refresh, transport=fake)
        api.request("post", "/api/v1/media", query={"name": "a.png"}, body=b"picture bytes", content_type="image/png", idempotency_key="k1")
        self.assertEqual(len(fake.sent), 2)
        self.assertEqual(fake.sent[1].body, b"picture bytes")
        self.assertEqual(fake.sent[1].headers["Content-Type"], "image/png")
        self.assertEqual(fake.sent[1].headers["Idempotency-Key"], "k1")


if __name__ == "__main__":
    unittest.main()
