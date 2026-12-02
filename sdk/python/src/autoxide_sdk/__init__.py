"""Typed, dependency-free Python client for the Autoxide HTTP API.

`Client` has one typed method per operation of the API; the types of every schema are in
`autoxide_sdk.schema`. Both are generated from `docs/openapi.json` by `cargo xtask sdk`.
"""

from .client import (
    AutoxideError,
    Client,
    HttpRequest,
    HttpResponse,
    Response,
    Transport,
    urllib_transport,
)
from .schema import NotModified, Page, Problem

__all__ = [
    "AutoxideError",
    "Client",
    "HttpRequest",
    "HttpResponse",
    "NotModified",
    "Page",
    "Problem",
    "Response",
    "Transport",
    "urllib_transport",
]
