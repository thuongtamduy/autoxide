//! Phone numbers: [`PhoneNumber`], a number in E.164 form. A value type of the stable tier, used by account
//! verification and contact keys ([`crate::secret`]); sending SMS is the experimental `unstable::sms` contract.

// Kiểu khai ở `contracts/sms.rs` (cùng chỗ với hợp đồng gửi SMS, file đó không dời); đây là đường ổn định của nó
// (D-20261126-contract-tiers: kiểu giá trị dùng chung không theo hạng thử nghiệm của bộ nối).
pub use crate::contracts::sms::PhoneNumber;
