//! Bộ nối ClamAV: nói giao thức của clamd qua TCP (trang `clamd(8)`), không thêm thư viện.
//!
//! Một lần quét = một kết nối: gửi `zINSTREAM\0` (tiền tố `z`: lệnh và trả lời kết thúc bằng byte 0), rồi từng
//! khúc `<độ dài 4 byte, thứ tự mạng><dữ liệu>`, kết thúc bằng khúc độ dài 0. clamd trả `stream: OK`,
//! `stream: <tên mẫu> FOUND`, hay `<lý do> ERROR`. Vượt `StreamMaxLength` thì clamd trả
//! `INSTREAM size limit exceeded. ERROR` và đóng kết nối — có thể ngay giữa lúc ta đang gửi, nên ghi hỏng vẫn đọc
//! thử câu trả lời trước khi coi là lỗi mạng.

use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::storage::ByteStream;
use futures_util::StreamExt as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use super::{ScanError, Scanner, Verdict};

/// Khúc lớn nhất gửi một lần (clamd đọc từng khúc vào bộ nhớ).
const CHUNK_MAX: usize = 1024 * 1024;
/// Câu trả lời dài nhất đọc về (tên mẫu virus ngắn; chặn clamd giả trả vô tận).
const REPLY_MAX: u64 = 4096;

pub(crate) struct Clamd {
    /// `host:port`.
    pub address: String,
}

impl Clamd {
    async fn connect(&self) -> Result<TcpStream, Error> {
        TcpStream::connect(&self.address).await.map_err(|error| {
            Error::internal(format!("cannot reach clamd at {}: {error}", self.address))
        })
    }

    /// Gửi lệnh INSTREAM và cả nội dung. Lỗi: lỗi của nguồn (nơi lưu) hay của kết nối.
    async fn send(connection: &mut TcpStream, mut content: ByteStream) -> Result<(), SendFailure> {
        connection.write_all(b"zINSTREAM\0").await.map_err(SendFailure::Network)?;
        while let Some(chunk) = content.next().await {
            let chunk = chunk.map_err(SendFailure::Source)?;
            for piece in chunk.chunks(CHUNK_MAX) {
                // `chunks` cắt tối đa 1 MiB nên luôn vừa `u32`.
                let length = u32::try_from(piece.len()).unwrap_or(u32::MAX);
                connection.write_all(&length.to_be_bytes()).await.map_err(SendFailure::Network)?;
                connection.write_all(piece).await.map_err(SendFailure::Network)?;
            }
        }
        connection.write_all(&0u32.to_be_bytes()).await.map_err(SendFailure::Network)?;
        connection.flush().await.map_err(SendFailure::Network)
    }
}

enum SendFailure {
    Source(Error),
    Network(std::io::Error),
}

/// Đọc câu trả lời (tới byte 0, hay tới khi clamd đóng kết nối).
async fn reply(connection: &mut TcpStream) -> std::io::Result<String> {
    let mut raw = Vec::new();
    let mut limited = connection.take(REPLY_MAX);
    let mut byte = [0u8; 1];
    // Đọc từng byte tới byte 0: câu trả lời ngắn, và clamd có thể không đóng kết nối ngay.
    while limited.read(&mut byte).await? == 1 {
        if byte[0] == 0 {
            break;
        }
        raw.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&raw).trim().to_owned())
}

/// Câu trả lời của clamd thành kết quả.
pub(crate) fn parse(reply: &str) -> Result<Verdict, ScanError> {
    let body = reply.strip_prefix("stream:").map_or(reply, str::trim);
    if body == "OK" {
        return Ok(Verdict::Clean);
    }
    if let Some(name) = body.strip_suffix(" FOUND") {
        return Ok(Verdict::Infected(name.trim().to_owned()));
    }
    if reply.contains("size limit exceeded") {
        // Gửi lại cũng vậy: file lớn hơn `StreamMaxLength` của clamd.
        return Err(ScanError::Refused(
            "the file is larger than clamd accepts (StreamMaxLength in clamd.conf)".to_owned(),
        ));
    }
    if reply.is_empty() {
        return Err(ScanError::Retry(Error::internal(
            "clamd closed the connection without an answer",
        )));
    }
    Err(ScanError::Retry(Error::internal(format!("clamd answered: {reply}"))))
}

#[autoxide_kernel::async_trait]
impl Scanner for Clamd {
    async fn scan(&self, content: ByteStream) -> Result<Verdict, ScanError> {
        let mut connection = self.connect().await.map_err(ScanError::Retry)?;
        let sent = Self::send(&mut connection, content).await;
        // Gửi hỏng vì nguồn (nơi lưu): không chờ câu trả lời (clamd còn chờ dữ liệu, sẽ không trả lời) và không tin
        // kết quả của nội dung dở dang.
        if let Err(SendFailure::Source(error)) = sent {
            return Err(ScanError::Retry(error));
        }
        let answer = reply(&mut connection).await;
        match (sent, answer) {
            (Err(SendFailure::Source(error)), _) => Err(ScanError::Retry(error)),
            (Ok(()), Ok(answer)) => parse(&answer),
            // clamd đóng kết nối giữa chừng: thường vì vượt cỡ, câu trả lời nói rõ.
            (Err(SendFailure::Network(error)), Ok(answer)) if !answer.is_empty() => {
                parse(&answer).and_then(|verdict| match verdict {
                    // Kết quả "sạch" của nội dung chưa gửi hết không đáng tin.
                    Verdict::Clean => Err(ScanError::Retry(Error::internal(format!(
                        "sending the file to clamd failed: {error}"
                    )))),
                    infected => Ok(infected),
                })
            }
            (Err(SendFailure::Network(error)), _) | (Ok(()), Err(error)) => Err(ScanError::Retry(
                Error::internal(format!("talking to clamd at {} failed: {error}", self.address)),
            )),
        }
    }

    async fn ping(&self) -> Result<(), Error> {
        let mut connection = self.connect().await?;
        connection
            .write_all(b"zPING\0")
            .await
            .map_err(|error| Error::internal(format!("clamd at {}: {error}", self.address)))?;
        let answer = reply(&mut connection)
            .await
            .map_err(|error| Error::internal(format!("clamd at {}: {error}", self.address)))?;
        if answer == "PONG" {
            Ok(())
        } else {
            Err(Error::internal(format!("clamd at {} answered `{answer}` to PING", self.address)))
        }
    }

    fn describe(&self) -> String {
        format!("clamd at {}", self.address)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_cau_tra_loi_cua_clamd() {
        assert!(matches!(parse("stream: OK"), Ok(Verdict::Clean)));
        match parse("stream: Eicar-Test-Signature FOUND") {
            Ok(Verdict::Infected(name)) => assert_eq!(name, "Eicar-Test-Signature"),
            _ => panic!("expected infected"),
        }
        assert!(matches!(parse("INSTREAM size limit exceeded. ERROR"), Err(ScanError::Refused(_))));
        assert!(matches!(parse("Can't allocate memory ERROR"), Err(ScanError::Retry(_))));
        assert!(matches!(parse(""), Err(ScanError::Retry(_))));
        // Chỉ "OK" đứng riêng là sạch: một câu lạ có chữ OK không được coi là sạch.
        assert!(matches!(parse("stream: NOT OK"), Err(ScanError::Retry(_))));
    }
}
