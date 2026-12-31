//! Mọi test tích hợp của crate trong một chương trình: mỗi file `tests/*.rs` riêng là một chương trình
//! test riêng, link lại toàn bộ thư viện, nên tốn đĩa và thời gian link gấp nhiều lần.
//! Thêm test: tạo file trong thư mục này rồi khai `mod` ở đây.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod app;
mod contents;
mod directory;
mod isolation;
mod module_probes;
mod ownership;
mod person;
mod sessions;
mod statements;
mod template;
mod upgrade;
mod verification;
