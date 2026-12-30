//! What a database error becomes: internal, except the one that passes by itself.

use super::Error;

// Nhờ `From`, service viết `?` trên kết quả của SeaORM: lỗi database tự thành lỗi
// nội bộ, nguyên nhân được giữ cho log và không lộ ra client.
impl From<sea_orm::DbErr> for Error {
    fn from(error: sea_orm::DbErr) -> Self {
        // Hết hạn chờ một kết nối (pool đầy, hay database đứng): tình trạng sẽ qua, không phải lỗi của máy chủ. Chỉ đúng trường
        // hợp này. Câu chữ không nói "chưa làm gì": một lệnh có thể hết hạn ở lần lấy kết nối SAU khi phần trước đã commit.
        if matches!(error, sea_orm::DbErr::ConnectionAcquire(sea_orm::ConnAcquireErr::Timeout)) {
            return Error::unavailable(
                "database_busy",
                "The database is busy or not answering: no connection in time. Wait a moment and try again; for a command that \
                 changes something, check first whether it took effect.",
            )
            .with_retry_after(5)
            .with_source(error);
        }
        Error::internal(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;

    #[test]
    fn loi_database_thanh_loi_noi_bo() {
        let error: Error = sea_orm::DbErr::Custom("syntax error at or near".to_owned()).into();

        assert_eq!(error.kind(), ErrorKind::Internal);
        assert_eq!(error.code(), "internal_error");
        assert!(!error.message().contains("syntax error"));
        assert!(error.to_string().contains("syntax error at or near"));
    }

    // Chỉ hết hạn chờ kết nối là lỗi tạm; pool đã đóng thì không.
    #[test]
    fn het_han_cho_ket_noi_la_loi_tam() {
        use sea_orm::{ConnAcquireErr, DbErr};
        let busy: Error = DbErr::ConnectionAcquire(ConnAcquireErr::Timeout).into();
        assert_eq!((busy.kind(), busy.code()), (ErrorKind::Unavailable, "database_busy"));
        assert_eq!(busy.retry_after(), Some(5));
        assert!(!busy.message().contains("pool timed out"), "{}", busy.message());
        assert!(busy.to_string().contains("Connection pool timed out"), "{busy}");
        assert!(crate::http::idempotency::is_retryable(&busy));
        let closed: Error = DbErr::ConnectionAcquire(ConnAcquireErr::ConnectionClosed).into();
        assert_eq!(closed.code(), "internal_error");
    }
}
