//! Mọi lý do `comments` chạm dữ liệu của khách khác khách nó được trao (G20), khai một chỗ trong
//! `Manifest::cross_tenant` để người kiểm thấy trọn bề mặt xuyên khách của module. Kernel từ chối lý do không có ở đây;
//! mỗi khoá cũng nằm trong `xtask/cross-tenant-baseline.txt`.

use autoxide_kernel::tenancy::CrossTenant;

/// Lịch dọn theo hạn (một job mỗi database, cả khi module tắt): quét bảng của mọi khách trên database, rồi mở khách của
/// từng dòng đích để dọn bình luận hết hạn kèm event ở đúng khách đó.
pub(crate) const CLEANUP: CrossTenant = CrossTenant::new(
    "comments.cleanup",
    "The retention schedule (one job per database, also while the module is turned off) sweeps the comment tables \
     of every tenant: it finds the tenants that have comments, deletes each tenant's expired unpublished comments in \
     that tenant, and clears old network-address hashes, guest reporter keys, nonces, tokens and counters.",
);

/// Token trong link của thư (xác minh email, huỷ nhận mail báo trả lời) mang khách của nó: người nhận bấm từ hộp
/// thư, request không nêu khách thì mở khách ghi trong token (token cũ không tiền tố: khách nền tảng).
pub(crate) const LINK_TOKEN: CrossTenant = CrossTenant::new(
    "comments.link_token",
    "A token in an emailed link (verify the email of a comment, stop reply mails) names its tenant: when the request \
     does not name the tenant, the tenant written in the token is opened (a token without one belongs to the \
     platform tenant), and the token is then looked up in that tenant only.",
);

/// Lệnh người vận hành gieo dữ liệu đo hiệu năng vào khách nêu theo tên.
pub(crate) const BENCH_SEED: CrossTenant = CrossTenant::new(
    "comments.bench_seed",
    "The operator's benchmark seed command fills the tenant it names by short name with test comments.",
);

/// Mọi lý do của module, khai trong `Manifest::cross_tenant`.
pub(crate) const ALL: [CrossTenant; 3] = [CLEANUP, LINK_TOKEN, BENCH_SEED];
