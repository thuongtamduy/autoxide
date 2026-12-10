"""Hand-written, dependency-free client for the Autoxide HTTP API.

The typed methods come from `operations.py` and the types from `schema.py`, both generated from
`docs/openapi.json` by `cargo xtask sdk`. Only the standard library is used (`urllib`, `json`).
"""

from __future__ import annotations

import json
import threading
import urllib.error
import urllib.parse
import urllib.request
import uuid
from collections.abc import Callable, Iterator, Mapping
from dataclasses import dataclass
from email.message import Message
from typing import Any, Generic, ParamSpec, TypeVar, cast

from .operations import Operations
from .schema import Page, Problem, ProblemField

T = TypeVar("T")
P = ParamSpec("P")


@dataclass(frozen=True)
class HttpRequest:
    """A request as the transport sends it."""

    method: str
    url: str
    headers: dict[str, str]
    body: bytes | None


@dataclass(frozen=True)
class HttpResponse:
    """An answer as the transport received it, whatever its status."""

    status: int
    reason: str
    #: Case-insensitive: `headers.get("ETag")`.
    headers: Message
    body: bytes


#: Sends one request and returns the answer, also for 4xx / 5xx. Replace it to add retries, a proxy, or a fake in tests.
Transport = Callable[[HttpRequest], HttpResponse]


def urllib_transport(timeout: float = 30.0) -> Transport:
    """The default transport: `urllib.request` of the standard library, `timeout` in seconds."""

    def send(request: HttpRequest) -> HttpResponse:
        outgoing = urllib.request.Request(
            request.url, data=request.body, headers=request.headers, method=request.method
        )
        try:
            with urllib.request.urlopen(outgoing, timeout=timeout) as answer:
                return HttpResponse(answer.status, answer.reason, answer.headers, answer.read())
        except urllib.error.HTTPError as error:
            # urllib raises on 3xx / 4xx / 5xx; the client reads those answers like any other.
            with error:
                body = error.read()
            return HttpResponse(error.code, str(error.reason or ""), error.headers, body)

    return send


@dataclass(frozen=True)
class Response(Generic[T]):
    """An answer with its status and headers, from `Client.request`."""

    #: What a typed method would give: the `data`, a whole page, `None` for 204, or `{"not_modified": True}` on 304.
    data: T
    #: The HTTP status, e.g. `200`, `201` or `304`.
    status: int
    #: The `ETag` header: send it back as `if_match` to change the record, or as `if_none_match` to re-read it.
    etag: str | None
    #: Every header of the answer (`Location`, `X-Request-Id`, `Idempotent-Replayed`…), case-insensitive.
    headers: Message


class AutoxideError(Exception):
    """An error answer of the API: RFC 9457 Problem Details. Branch on `code`, show `detail`."""

    def __init__(self, problem: Problem, retry_after: float | None, request_id: str | None) -> None:
        super().__init__(f"{problem['code']}: {problem['detail']}")
        self.problem = problem
        self.status: int = problem["status"]
        self.code: str = problem["code"]
        self.detail: str = problem["detail"]
        #: One entry per invalid input field (validation problems only).
        self.errors: list[ProblemField] = problem.get("errors") or []
        #: Seconds to wait before retrying, from `Retry-After` (429, 503).
        self.retry_after = retry_after
        #: The `X-Request-Id` of the answer: quote it when you report a problem.
        self.request_id = request_id


class Client(Operations):
    """A client for one server. Every operation of the API is a typed method (see `Operations`).

    `token` is an access token or an API key, sent as `Authorization: Bearer …`; it may be a function, to read a
    fresh access token for each request. `language` (`en`, the default, or `vi`) is the language of error messages.

    `refresh` gets a new access token when the server answers `401 auth.token_expired`; the request is then sent
    once more. Store the new pair where `token` reads it (so `token` must be a function) before `refresh` returns,
    and call `/api/v1/auth/refresh` through a client **without** `refresh`. Requests that fail at the same time
    wait for one call: a refresh token works once, and two refreshes with it end the session. If `refresh` raises,
    the request raises that error: sign the user in again.

    A client is safe to share between threads.
    """

    def __init__(
        self,
        base_url: str,
        *,
        token: str | Callable[[], str | None] | None = None,
        language: str | None = None,
        headers: Mapping[str, str] | None = None,
        refresh: Callable[[], None] | None = None,
        transport: Transport | None = None,
        timeout: float = 30.0,
    ) -> None:
        scheme = urllib.parse.urlsplit(base_url).scheme
        if scheme not in ("http", "https"):
            raise ValueError(f"base_url must start with http:// or https://, got {base_url!r}")
        self._base = base_url.rstrip("/")
        self._token = token
        self._language = language
        self._headers = dict(headers or {})
        self._refresh = refresh
        self._transport = transport or urllib_transport(timeout)
        # Một lần refresh cho mọi request cùng gặp `auth.token_expired`: refresh token chỉ dùng được một lần.
        # `_generation` tăng sau mỗi lần refresh; request nhớ số đó lúc gửi, nên request về muộn biết đã có người
        # refresh rồi (chỉ cần gửi lại), và biết lần refresh đó có lỗi không (báo đúng lỗi đó, không refresh lần hai).
        self._lock = threading.Lock()
        self._generation = 0
        self._refresh_error: BaseException | None = None

    def request(
        self,
        method: str,
        path: str,
        *,
        path_params: Mapping[str, Any] | None = None,
        query: Mapping[str, Any] | None = None,
        body: Any = None,
        content_type: str | None = None,
        headers: Mapping[str, str] | None = None,
        idempotency_key: str | None = None,
        if_match: str | None = None,
        if_none_match: str | None = None,
    ) -> Response[Any]:
        """Any operation by method and path, with the status and headers of the answer (e.g. its `ETag`).

        `path` is the path of the API contract, e.g. `/api/v1/notes/{id}` with `path_params={"id": …}`. `data` is
        `{"not_modified": True}` when you pass `if_none_match` and the resource has not changed (304).
        """
        extra: dict[str, str | None] = dict(headers or {})
        if idempotency_key is not None:
            extra["Idempotency-Key"] = idempotency_key
        extra["If-Match"] = if_match
        extra["If-None-Match"] = if_none_match
        return self._exchange(
            method, path, dict(path_params or {}), dict(query or {}), extra, body, content_type, False
        )

    def paginate(self, operation: Callable[P, Page[T]], *args: P.args, **kwargs: P.kwargs) -> Iterator[T]:
        """Every item of a list, page after page, following `pagination.next_cursor`.

        `operation` is a list method of this client, followed by its arguments:
        `client.paginate(client.organizations_list_units, limit=50)`.
        """
        page = operation(*args, **kwargs)
        while True:
            yield from page["data"]
            cursor = page["pagination"].get("next_cursor")
            if not cursor:
                return
            following: dict[str, Any] = {**kwargs, "cursor": cursor}
            page = cast(Callable[..., Page[T]], operation)(*args, **following)

    def _call(
        self,
        method: str,
        path: str,
        path_params: dict[str, Any] | None = None,
        query: dict[str, Any] | None = None,
        headers: dict[str, str | None] | None = None,
        body: Any = None,
        content_type: str | None = None,
    ) -> Any:
        answer = self._exchange(
            method, path, path_params or {}, query or {}, headers or {}, body, content_type, False
        )
        return answer.data

    def _current_token(self) -> str | None:
        return self._token() if callable(self._token) else self._token

    def _exchange(
        self,
        method: str,
        path: str,
        path_params: dict[str, Any],
        query: dict[str, Any],
        extra: dict[str, str | None],
        body: Any,
        content_type: str | None,
        retried: bool,
    ) -> Response[Any]:
        url = self._base + _fill_path(path, path_params) + _query_string(query)
        headers = {"Accept": "application/json, application/problem+json", **self._headers}
        generation = self._generation
        token = self._current_token()
        if token:
            headers["Authorization"] = f"Bearer {token}"
        if self._language:
            headers["Accept-Language"] = self._language
        headers.update({name: value for name, value in extra.items() if value is not None})
        # A signed-in POST must carry `Idempotency-Key`: one per call, kept for the retry after a token refresh.
        if method.lower() == "post" and not any(name.lower() == "idempotency-key" for name in headers):
            extra["Idempotency-Key"] = headers["Idempotency-Key"] = str(uuid.uuid4())
        payload, kind = _encode(body, content_type)
        if kind is not None:
            headers["Content-Type"] = kind

        answer = self._transport(HttpRequest(method.upper(), url, headers, payload))
        etag = answer.headers.get("ETag")
        if answer.status == 304:
            return Response({"not_modified": True}, answer.status, etag, answer.headers)
        if answer.status >= 400:
            error = _error(answer)
            if (
                error.status != 401
                or error.code != "auth.token_expired"
                or self._refresh is None
                or retried
            ):
                raise error
            with self._lock:
                if self._generation == generation and self._current_token() == token:
                    try:
                        self._refresh()
                        self._refresh_error = None
                    except BaseException as failure:
                        self._refresh_error = failure
                        raise
                    finally:
                        self._generation += 1
                elif self._refresh_error is not None:
                    raise self._refresh_error
            return self._exchange(method, path, path_params, query, extra, body, content_type, True)
        return Response(_decode(answer), answer.status, etag, answer.headers)


def _fill_path(path: str, values: Mapping[str, Any]) -> str:
    out = path
    for name in _placeholders(path):
        if values.get(name) is None:
            raise ValueError(f"missing path parameter `{name}` for {path}")
        out = out.replace("{" + name + "}", urllib.parse.quote(_text(values[name]), safe=""))
    return out


def _placeholders(path: str) -> list[str]:
    names = []
    rest = path
    while "{" in rest:
        start = rest.index("{")
        end = rest.index("}", start)
        names.append(rest[start + 1 : end])
        rest = rest[end + 1 :]
    return names


def _text(value: Any) -> str:
    """A parameter as the API reads it: `true` / `false`, lists joined by commas."""
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, (list, tuple)):
        return ",".join(_text(item) for item in value)
    return str(value)


def _query_string(query: Mapping[str, Any]) -> str:
    pairs = [(name, _text(value)) for name, value in query.items() if value is not None]
    return "?" + urllib.parse.urlencode(pairs) if pairs else ""


def _encode(body: Any, content_type: str | None) -> tuple[bytes | None, str | None]:
    """The request body: bytes and text as they are, anything else as JSON."""
    if body is None:
        return None, None
    if isinstance(body, (bytes, bytearray)):
        return bytes(body), content_type or "application/octet-stream"
    if isinstance(body, str):
        return body.encode(), content_type or "text/plain; charset=utf-8"
    kind = content_type if content_type and content_type.endswith("json") else "application/json"
    return json.dumps(body, ensure_ascii=False).encode(), kind


def _decode(answer: HttpResponse) -> Any:
    """`{"data": X}` gives `X`; other JSON stays whole; text gives `str`; anything else `bytes`."""
    kind = answer.headers.get("Content-Type") or ""
    if answer.status == 204 or not answer.body:
        return None
    if "json" in kind and "ndjson" not in kind:
        value = json.loads(answer.body)
        if isinstance(value, dict) and list(value) == ["data"]:
            return value["data"]
        return value
    if kind.startswith("text/"):
        return answer.body.decode()
    return answer.body


def _error(answer: HttpResponse) -> AutoxideError:
    kind = answer.headers.get("Content-Type") or ""
    problem: Problem | None = None
    if "json" in kind:
        try:
            parsed = json.loads(answer.body)
        except ValueError:
            parsed = None
        if isinstance(parsed, dict) and "code" in parsed:
            problem = cast(Problem, parsed)
    if problem is None:
        problem = {
            "type": "about:blank",
            "title": answer.reason,
            "status": answer.status,
            "code": "http_error",
            "detail": answer.body.decode(errors="replace"),
        }
    after = answer.headers.get("Retry-After")
    try:
        retry_after = float(after) if after is not None else None
    except ValueError:
        retry_after = None
    return AutoxideError(problem, retry_after, answer.headers.get("X-Request-Id"))
