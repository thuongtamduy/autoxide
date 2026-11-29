# Module đầu tiên

Module nhỏ nhất chạy được: một endpoint công khai, không bảng, không permission — dưới 50 dòng Rust. Bắt đầu từ đây,
thấy nó trả lời, rồi thêm từng phần bằng [sổ công thức](module-recipes.vi.md).

Tiếng Anh: [`first-module.md`](first-module.md).

## 1. Sinh module

Trong một bản checkout của repo này:

```bash
cargo xtask new-module --minimal greetings
cargo test -p autoxide-greetings      # starts a real server with the module and calls the endpoint
```

Bạn có `modules/greetings`: `Cargo.toml`, `src/lib.rs` và `src/tests.rs`. Khuôn là
[`examples/external-module/hello`](../../examples/external-module/hello/src/lib.rs); mỗi lần build đều biên dịch, lint
và test nó, nên thứ được sinh ra chắc chắn chạy.

## 2. Đọc module

`src/lib.rs` có ba phần:

- `pub fn module()` — thứ server đăng ký. Crate của module chỉ mở ra ngoài hàm này và `pub mod api`.
- `impl Module` — `manifest` khai thứ cố định (tên `greetings`, tiền tố của mọi thứ module sở hữu: route dưới
  `/api/v1/greetings`, bảng `greetings_…`, permission `greetings.…`); `start` đăng ký thứ cần code đang chạy, ở đây là
  route.
- Một handler mang `#[endpoint(…)]`: các dòng `///` và từng `description` vào tài liệu OpenAPI, để người hay AI agent
  gọi đúng mà không cần đọc code. `public` nghĩa là không cần đăng nhập.

## 3. Chạy trong server

Đăng ký module ở ba chỗ (generator in sẵn các dòng này):

```toml
# Cargo.toml (root), [workspace.dependencies]
autoxide-greetings = { path = "modules/greetings", version = "=<workspace version>" }
# crates/app/Cargo.toml, [dependencies]
autoxide-greetings.workspace = true
```

```rust
// crates/app/src/modules.rs
Box::new(autoxide_greetings::module()),
```

Rồi `cargo run -p autoxide -- demo` và mở `http://127.0.0.1:8080/api/v1/greetings`; endpoint cũng có trong trang tài
liệu API ở `/api/docs`. Chạy `./gate.sh --quick` trước khi commit.

## 4. Mở rộng

Thêm trường, danh sách, permission, việc nền hay tool MCP: [sổ công thức](module-recipes.vi.md). Hợp đồng đầy đủ ở
[`docs/MODULE_GUIDE.vi.md`](../MODULE_GUIDE.vi.md); viết module ở repo riêng thay vì repo này:
[writing-a-module.vi.md](writing-a-module.vi.md).
