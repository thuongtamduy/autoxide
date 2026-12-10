//! Phone numbers: [`PhoneNumber`], a number in E.164 form, e.g. the address of an SMS notification; sending SMS is
//! the experimental `unstable::sms` contract.

// Kiểu khai ở `contracts/sms.rs` (cùng chỗ với hợp đồng gửi SMS, file đó không dời); đây là đường ổn định của nó
// (kiểu giá trị dùng chung không theo hạng thử nghiệm của bộ nối).
pub use crate::contracts::sms::PhoneNumber;
