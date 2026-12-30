//! `Routes::slow_body`: thân request đang chảy thì không bị cắt ở hạn chung của request; nhỏ giọt, quá trần của route, hay
//! handler chạy lâu sau khi thân đã xong thì bị cắt. Route không khai giữ nguyên hạn chung. Không chạm database.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Routes, endpoint};
use autoxide_kernel::response::Data;
use autoxide_kernel::routes;
use autoxide_kernel::unstable::http::{Extras, Upload};
use axum::body::{Body, Bytes};
use axum::http::Request;
use futures_util::StreamExt as _;

use crate::http::{default_config, problem, send};

async fn length(upload: Upload) -> Result<Data<usize>, Error> {
    let mut bytes = upload.into_stream(|_| Error::bad_request("slow.cut", "Cut."));
    let mut length = 0;
    while let Some(chunk) = bytes.next().await {
        length += chunk?.len();
    }
    Ok(Data { data: length })
}

/// Receive a large body.
#[endpoint(post, path = "/patient", public, responses((status = 200, description = "Its length.", body = Data<usize>)))]
async fn patient(upload: Upload) -> Result<Data<usize>, Error> {
    length(upload).await
}

/// Receive a body like any other route.
#[endpoint(post, path = "/plain", public, responses((status = 200, description = "Its length.", body = Data<usize>)))]
async fn plain(upload: Upload) -> Result<Data<usize>, Error> {
    length(upload).await
}

/// Receive a body, then work forever.
#[endpoint(post, path = "/stuck", public, responses((status = 200, description = "Never.", body = Data<usize>)))]
async fn stuck(upload: Upload) -> Result<Data<usize>, Error> {
    length(upload).await?;
    std::future::pending().await
}

const LIMIT: Duration = Duration::from_millis(400);
const LONGEST: Duration = Duration::from_millis(2000);

fn app() -> axum::Router {
    let mut config = default_config();
    config.request_timeout = LIMIT;
    let patient: Routes = routes![patient, stuck];
    let plain: Routes = routes![plain];
    let routes = patient.slow_body(LONGEST).merge(plain);
    let modules = vec![("slow", routes)];
    autoxide_kernel::unstable::http::build(&config, Routes::new(), modules, Extras::default())
        .router
        .into_axum()
}

/// Gửi `count` mảnh `size` byte, mỗi mảnh sau `pause`.
async fn post(path: &str, size: usize, count: usize, pause: Duration) -> axum::response::Response {
    let pieces = futures_util::stream::iter(0..count).then(move |_| async move {
        tokio::time::sleep(pause).await;
        Ok::<_, std::io::Error>(Bytes::from(vec![7; size]))
    });
    let request = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/slow/{path}"))
        .body(Body::from_stream(pieces))
        .unwrap();
    send(app(), request).await
}

#[tokio::test]
async fn than_dang_chay_khong_bi_cat_nho_giot_thi_bi_cat() {
    let pause = Duration::from_millis(50);
    // 1 KiB mỗi 50 ms trong ít nhất 800 ms: gấp đôi hạn chung, nhanh hơn mức chậm nhất.
    let flowing = async {
        let response = post("patient", 1024, 16, pause).await;
        assert_eq!(crate::http::json(response).await["data"], 16 * 1024);
    };
    // Cùng thân đó ở route không khai: hạn chung cắt.
    let undeclared =
        async { problem(post("plain", 1024, 16, pause).await, 503, "request_timeout").await };
    // Một byte mỗi 50 ms: không đủ nhanh.
    let trickle = async {
        let answer = post("patient", 1, usize::MAX, pause).await;
        problem(answer, 503, "request_body_too_slow").await
    };
    // Nhanh mà không bao giờ hết: trần của route.
    let endless = async {
        let answer = post("patient", 1024, usize::MAX, pause).await;
        problem(answer, 503, "request_body_too_slow").await
    };
    // Không gửi byte nào.
    let silent = async {
        let answer = post("patient", 1, 1, Duration::from_secs(3600)).await;
        problem(answer, 503, "request_body_too_slow").await
    };
    // Thân tới đủ rồi handler treo: hạn chung tính từ lúc thân xong.
    let stuck =
        async { problem(post("stuck", 1024, 2, pause).await, 503, "request_timeout").await };
    tokio::join!(flowing, undeclared, trickle, endless, silent, stuck);
}
