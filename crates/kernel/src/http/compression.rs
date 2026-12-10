//! Response compression (gzip, brotli) inside the app.
//!
//! Measured on real JSON (`docs/BENCHMARKS.md`, "Response compression" under "Earlier findings still in force";
//! the full tables are in that file's git history, 19/11/2026): a 136 KB public page of
//! 20 posts shrinks to ~26–32 KB, the 3 MB `openapi.json` to ~370 KB, and at the fastest level each page
//! costs under 1 ms of CPU. A high level (brotli 11) is ~25% smaller still but costs hundreds of times
//! more CPU, so level 1 is used.
//!
//! Only **text** is compressed: JSON (`application/json`, `application/problem+json`, `…+json`), `text/*`
//! except `text/event-stream` (MCP stream, events - compression delays each event), XML (sitemap, feed),
//! JavaScript. User-uploaded files (images, PDF, zip...) are already compressed or binary: not compressed.
//! Bodies under 1 KiB are not worth compressing. A partial response (`206`, with `Content-Range`) is
//! skipped by `tower-http`. A compressed body is another representation, so its strong `ETag` gets the
//! encoding as a suffix (`"123"` → `"123-gzip"`, RFC 9110 §8.8.3, [`tag_encoding`]); `If-Match` and
//! `If-None-Match` read the suffixed `ETag` as the same version (`crate::version`), and `Vary: Accept-Encoding`
//! separates the cache entries.
//!
//! Placed OUTSIDE the idempotency layer: the stored copy for replay is the uncompressed one (a replayed
//! call may ask for a different encoding). Turn it off with `AUTOXIDE_HTTP_COMPRESSION=false` when the
//! reverse proxy / CDN already compresses.

use axum::extract::Request;
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode, Version, header};
use axum::middleware::Next;
use axum::response::Response;
use tower_http::compression::predicate::{Predicate, SizeAbove};
use tower_http::compression::{CompressionLayer, CompressionLevel};

/// A body smaller than this many bytes is not compressed: the gzip / brotli header and CPU are not worth
/// it.
const MIN_BYTES: u64 = 1024;

/// The API's compression layer.
pub(super) fn layer() -> CompressionLayer<impl Predicate> {
    CompressionLayer::new()
        .gzip(true)
        .br(true)
        .quality(CompressionLevel::Precise(1))
        .compress_when(SizeAbove::new(MIN_BYTES).and(is_text))
}

/// The layer outside compression: a compressed response's strong `ETag` names its encoding (`"123-gzip"`). A `304`
/// (no body, so never compressed) answers with the suffixed `ETag` the client sent when that is the one it
/// matched, so the client's stored copy keeps its own `ETag`.
pub(super) async fn tag_encoding(request: Request, next: Next) -> Response {
    // Mọi dòng `If-None-Match` (nhiều dòng là một danh sách).
    let sent: Vec<String> = request
        .headers()
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok().map(str::to_owned))
        .collect();
    let mut response = next.run(request).await;
    let Some(etag) = response.headers().get(header::ETAG).and_then(|v| v.to_str().ok()) else {
        return response;
    };
    let tagged = if response.status() == StatusCode::NOT_MODIFIED {
        sent.iter().flat_map(|line| line.split(',')).map(str::trim).find_map(|candidate| {
            ["gzip", "br"]
                .into_iter()
                .filter_map(|encoding| crate::version::encoded_etag(etag, encoding))
                .find(|encoded| encoded == candidate)
        })
    } else {
        response
            .headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|value| value.to_str().ok())
            .and_then(|encoding| crate::version::encoded_etag(etag, encoding.trim()))
    };
    if let Some(value) = tagged.and_then(|tagged| HeaderValue::from_str(&tagged).ok()) {
        response.headers_mut().insert(header::ETAG, value);
    }
    response
}

/// The response is compressible text (see the top of the file).
fn is_text(_: StatusCode, _: Version, headers: &HeaderMap, _: &Extensions) -> bool {
    let Some(value) = headers.get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let essence = value.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    match essence.split_once('/') {
        Some(("text", "event-stream")) => false,
        Some(("text", _)) => true,
        Some(("application", subtype)) => {
            matches!(subtype, "json" | "xml" | "javascript" | "ld+json")
                || subtype.ends_with("+json")
                || subtype.ends_with("+xml")
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(content_type: &str) -> bool {
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, content_type.parse().unwrap());
        is_text(StatusCode::OK, Version::HTTP_11, &headers, &Extensions::new())
    }

    #[test]
    fn chi_nen_chu() {
        for yes in [
            "application/json",
            "application/problem+json",
            "application/json; charset=utf-8",
            "application/rss+xml",
            "application/xml",
            "text/plain; charset=utf-8",
            "text/html",
            "Application/JSON",
        ] {
            assert!(text(yes), "{yes}");
        }
        for no in [
            "image/jpeg",
            "image/webp",
            "application/pdf",
            "application/zip",
            "application/octet-stream",
            "text/event-stream",
            "video/mp4",
        ] {
            assert!(!text(no), "{no}");
        }
        assert!(!is_text(StatusCode::OK, Version::HTTP_11, &HeaderMap::new(), &Extensions::new()));
    }
}
