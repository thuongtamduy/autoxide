//! Chặn webhook gọi vào mạng nội bộ (SSRF). Bộ lọc dùng chung ở
//! [`autoxide_kernel::unstable::net`]; ở đây chỉ có câu giải thích riêng của webhook.

pub(crate) use autoxide_kernel::unstable::net::{
    PrivateAddress, PublicOnly, PublicPeer, is_public_host,
};

/// Câu giải thích khi địa chỉ nằm trong mạng riêng.
pub(crate) const PRIVATE_ADDRESS: &str = "points to a private or local network address; \
     webhooks are sent only to public addresses unless the server sets \
     `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS=true`";

/// Lý do ghi ở lần gửi khi tên miền chỉ phân giải ra địa chỉ trong mạng riêng (bộ lọc chặn trước khi kết nối). Lỗi
/// vĩnh viễn: không thử lại.
pub(crate) const RESOLVES_PRIVATE: &str = "the host name resolves only to private or local network \
     addresses; webhooks are sent only to public addresses unless the server sets \
     `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS=true`. Not retried: change the URL (or its DNS) and redeliver";
