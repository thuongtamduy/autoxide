//! Byte streams: file content read chunk by chunk, so a large file is never held in memory in full.

use std::pin::Pin;

use bytes::Bytes;
use futures_util::{Stream, StreamExt as _};

use crate::error::Error;

/// Byte stream of a file, read incrementally in chunks.
//
// `Pin<Box<dyn Stream…>>`: kiểu cụ thể của luồng khác nhau theo nơi lưu; đóng hộp để
// mọi cài đặt trả cùng một kiểu. `Pin`: luồng async có thể tự trỏ vào mình, nên không
// được di chuyển sau khi bắt đầu đọc.
pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, Error>> + Send>>;

// Byte `start..end` (`end` không lấy) của `whole`: đọc bỏ phần trước, dừng ngay khi đủ (không đọc tiếp phần sau). Luồng
// hết sớm là lỗi: người nhận thấy đứt chứ không tưởng đã đủ.
pub(crate) fn part(whole: ByteStream, start: u64, end: u64) -> ByteStream {
    let state = (whole, start, end.saturating_sub(start));
    futures_util::stream::try_unfold(state, |(mut whole, mut skip, left)| async move {
        if left == 0 {
            return Ok(None);
        }
        loop {
            let Some(chunk) = whole.next().await else {
                return Err(Error::internal("the content ended before the part asked for"));
            };
            let mut chunk = chunk?;
            let size = chunk.len() as u64;
            if size <= skip {
                skip -= size;
                continue;
            }
            // `skip < size` và `size` vừa `usize`: hai phép đổi dưới không bao giờ mất.
            let _ = chunk.split_to(usize::try_from(skip).unwrap_or(usize::MAX));
            chunk.truncate(usize::try_from(left).unwrap_or(usize::MAX));
            let sent = chunk.len() as u64;
            return Ok(Some((chunk, (whole, 0, left - sent))));
        }
    })
    .boxed()
}
