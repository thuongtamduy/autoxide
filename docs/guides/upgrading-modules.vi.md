# Chuyển module của bạn sang bản Autoxide mới hơn

Cho người viết module trong repo riêng ([hướng dẫn](writing-a-module.vi.md)) muốn build module trên một bản lõi mới
hơn. Trang này nói phần Rust: API mà module của bạn biên dịch theo đã đổi gì, và sửa thế nào. Chạy máy chủ mới (sao
lưu, migration, Docker Compose, Kubernetes) ở [`docs/DEPLOY.vi.md`](../DEPLOY.vi.md).

English: [`upgrading-modules.md`](upgrading-modules.md).

Đi lên từ **0.21**? Hợp đồng được sắp lại một lần trước 1.0: làm theo
[`docs/UPGRADING-1.0.vi.md`](../UPGRADING-1.0.vi.md) và để `cargo autoxide upgrade` làm phần sửa máy móc.

## Cái gì có thể đổi

Module của bạn biên dịch theo **hợp đồng module**: `autoxide-kernel`, `autoxide-testkit`, `autoxide::Autoxide` và
`api` của các module core và official ([`docs/COMPATIBILITY.vi.md`](../COMPATIBILITY.vi.md)).

- **Trước 1.0**, thay đổi phá vỡ chỉ đến trong bản minor (`0.21` → `0.22`), không bao giờ trong bản patch. Mỗi
  thay đổi đều có trong changelog.
- **Từ 1.0**, chỉ đến trong bản major, và item sắp bỏ được đánh `#[deprecated]` ít nhất một bản minor trước — cảnh
  báo của trình biên dịch nêu thứ thay thế.
- **Tầng thử nghiệm** (`autoxide_kernel::unstable::…`, Cargo feature `unstable`) có thể đổi ở bất kỳ bản minor
  nào. Module của bạn bật feature đó thì đọc cả các dòng changelog về nó.
- Thư viện bên dưới lõi (`sea-orm`, `axum`, `utoipa`, `sqlx`…) không thuộc hợp đồng: khi một thư viện lên major mới,
  chỉ kernel đổi. Module còn gọi thẳng thư viện nào thì phải theo đúng bản major của lõi
  ([`writing-a-module.vi.md`](writing-a-module.vi.md)).

## Từng bước

1. **Đọc changelog** của mọi bản từ bản đang dùng tới bản mới (`CHANGELOG.md`). Thay đổi Rust nằm dưới
   `### Breaking (Rust)`; mỗi dòng nêu crate, luật bị phá, từng item bị đổi và file chứa nó trước đây:

   ```text
   - `autoxide-kernel` — pub method removed or renamed (`inherent_method_missing`): `IfMatch::from_value` (was in `crates/kernel/src/version.rs:91`).
   ```

   Thay đổi về cấu hình, REST, event và database nằm dưới **Changed** và **Removed**.
2. **Đổi tag** của cả ba crate lõi cùng lúc trong `Cargo.toml` của workspace (một kernel trong bản build, không
   phải hai):

   ```toml
   [workspace.dependencies]
   autoxide = { git = "https://github.com/thuongtamduy/autoxide", tag = "vX.Y.Z" }
   autoxide-kernel = { git = "https://github.com/thuongtamduy/autoxide", tag = "vX.Y.Z" }
   autoxide-testkit = { git = "https://github.com/thuongtamduy/autoxide", tag = "vX.Y.Z" }
   ```

3. **Build** (`cargo check --all-targets`) và sửa những gì trình biên dịch báo, theo bảng dưới. Sửa luôn cảnh báo
   deprecated: item đó sẽ mất ở bản sau.
4. **Chạy luật mã nguồn** của bản mới trên crate của bạn — luật được thêm giữa các bản:

   ```bash
   cargo install --git https://github.com/thuongtamduy/autoxide --tag v<new version> autoxide-cli
   cargo autoxide check
   ```

   (lệnh `cargo autoxide` của bản mới).
5. **Chạy test trên cả hai database** (SQLite và PostgreSQL, `check.sh` của workspace được sinh). Hành vi có thể đổi
   mà không có lỗi biên dịch: mặc định mới, phép kiểm chặt hơn, mã lỗi mới.
6. **Triển khai** như máy chủ chính thức: `autoxide upgrade` (hay lệnh `upgrade` của binary của bạn) sao lưu, chạy
   migration và kiểm bản phát hành trong một lệnh; `autoxide doctor` báo có bản mới hơn và các cấu hình cần xem lại
   ([`docs/DEPLOY.vi.md`](../DEPLOY.vi.md), mục cập nhật).

## Trình biên dịch báo gì, và cách sửa thường gặp

| Dòng changelog nói | Bạn thấy | Làm gì |
| --- | --- | --- |
| `…_missing`: bỏ hay đổi tên | `cannot find …`, `no method named …` | Dùng thứ thay thế mà changelog (hay ghi chú `#[deprecated]` trước đó) nêu; tìm phần cuối của đường dẫn item trong bản mới |
| `function_parameter_count_changed`, `…_changed`, `…_requires_…` | `this function takes 3 arguments but 2 were supplied`, `mismatched types` | Truyền tham số mới; phần lớn tham số mới là struct tuỳ chọn hay builder có mặc định |
| `trait_method_added` (method bắt buộc) | `not all trait items implemented` | Cài method mới; tài liệu của trait nói nó phải làm gì |
| `enum_variant_added`, `…_field_added` | `non-exhaustive patterns`, `missing field` | Thêm nhánh match (hay `_ =>`); dựng struct bằng hàm tạo của nó. Kiểu lõi đánh `#[non_exhaustive]` không bao giờ vỡ kiểu này |
| `auto_trait_impl_removed` | `… cannot be sent between threads safely` | Kiểu không còn `Send`/`Sync`: để nó ngoài state dùng chung, hay bọc như changelog nói |
| `…_now_doc_hidden`, `…_marked_non_exhaustive` | `private`, `cannot create non-exhaustive struct` | Item không còn dành cho module: dùng thứ thay thế changelog nêu |

Thay đổi không có trong changelog, hay cách sửa chưa rõ: mở issue kèm lỗi biên dịch và hai phiên bản — thiếu dòng
changelog là lỗi.

## Cho người đóng góp vào lõi

Mỗi pull request chạm hợp đồng chạy `cargo xtask semver` (`cargo-semver-checks`) trong CI. Tóm tắt của job liệt kê
từng thay đổi phá vỡ kèm item bị đổi, chỗ cũ của nó, **Fix:** (cách sửa) và link tới luật. Cách thường dùng để giữ
tương thích:

- **Đổi tên hay chuyển chỗ**: giữ đường cũ bằng `pub use new::Name as OldName;` hay một hàm bọc nhỏ đánh
  `#[deprecated(note = "use … instead")]`.
- **Thêm tham số**: thêm hàm mới (`foo_with(…)`), giữ hàm cũ gọi nó với giá trị mặc định.
- **Thêm method bắt buộc cho trait**: cho nó thân mặc định.
- **Kiểu sẽ còn lớn thêm**: đánh `#[non_exhaustive]` ngay khi tạo.

Trước 1.0 thay đổi phá vỡ vẫn được ra trong bản minor; ghi nó vào một mục `changelog.d` để bước 1 của hướng dẫn này
có dòng mà đọc. Chạy phép kiểm trên máy: `cargo xtask semver --changed origin/main` (cần `cargo-semver-checks`, lệnh
in cách cài khi thiếu; nó build cả bản cũ nên mất một lúc).
