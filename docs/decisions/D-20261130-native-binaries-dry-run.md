## D-20261130-native-binaries-dry-run · Binary macOS/Windows dựng ở workflow dùng lại được, có lần chạy thử không cần tag; devcontainer có PostgreSQL — 2026-11-30 — agent quyết

Chủ đề: Quy trình, gate, lộ trình

Quyết định (bước 71, G6, "binary dựng sẵn; `.devcontainer`"; bổ sung D-20261126-demo-and-native-binaries):

1. **Danh sách nền tảng của binary phát hành** (không đổi, nay ghi thành luật): Linux x86_64 và aarch64 (chép từ image
   Docker, glibc của Debian 13), macOS arm64 (`macos-15`) và x86_64 (`macos-15-intel`), Windows x86_64 (`windows-2025`,
   MSVC) — đều là runner miễn phí cho repo công khai. Windows aarch64 và Linux musl không có: chưa ai cần, thêm khi có
   người yêu cầu. Bản 0.20.0 và 0.21.0 đã đăng đủ 5 binary, nên SQLite và libwebp dựng từ nguồn biên dịch được trên cả
   macOS lẫn Windows.
2. **Dựng macOS/Windows nằm ở `native-binaries.yml`** (`workflow_call`), `release.yml` gọi nó ở job `native`. Workflow
   đó chỉ có quyền đọc, không OIDC, không ghi; nó dựng, đóng gói và chạy thử chính archive (`--version`, `demo --help`,
   có file giấy phép). Băm, chứng thực SLSA và ký cosign cho `SHA256SUMS` vẫn ở job `publish` — nơi duy nhất có quyền
   ký — cùng cách với binary Linux; không thêm đường ký thứ hai. Văn bản giấy phép bên thứ ba (`cargo-about`) chuyển từ
   job `sbom` sang `native-binaries.yml`, vì chỉ archive macOS/Windows cần (archive Linux lấy từ image).
3. **Lần chạy thử không cần tag**: `native-dry-run.yml` gọi `native-binaries.yml` với tag giả `v0.0.0-dryrun` khi pull
   request chạm các file dựng binary (`native-binaries.yml`, `native-dry-run.yml`, `rust-toolchain.toml`, `about.*`) hay
   khi chạy tay. Không đăng, không ký, không release; archive giữ 1 ngày. Trước đây lần chạy thật đầu tiên của job `native`
   là chính bản phát hành.
4. **Chưa ký bằng chứng chỉ Apple / Microsoft** (cần chứng chỉ trả phí của chủ dự án): như D-20261126; lời khuyên mở
   file chưa ký ở `docs/GETTING-STARTED.md`, cách kiểm ở `docs/VERIFYING.md`.
5. **`.devcontainer` dùng docker compose**: container `app` (image devcontainers Rust, Node) và `db` (`postgres:16-alpine`,
   bản thấp nhất được hỗ trợ); `postCreateCommand` chạy `scripts/cloud-setup.sh --warm` — nơi duy nhất ghim toolchain và
   công cụ của gate, devcontainer không ghim lần hai — rồi `cargo xtask doctor`. Bỏ `docker-in-docker` và việc
   `cargo install` công cụ từ nguồn (chậm): PostgreSQL cho test nay có sẵn qua `GATE_POSTGRES_URL`. Hạn chế đã biết:
   `cloud-setup.sh` chỉ biết Linux x86_64 (Codespaces mặc định là x86_64); máy khác cài công cụ bằng tay.

Lý do: người mới chạy được Autoxide không cần Rust hay Docker, và mở repo trong Codespaces là làm việc được ngay, không
đoán mò công cụ nào thiếu; chuỗi ký của bản phát hành giữ nguyên một đường.

Đã cân nhắc: gắn `pull_request` thẳng vào `release.yml` (sẽ chạy cả gate, image và publish); ký bằng khoá riêng cho từng
binary (khoá phải giữ tay, trái D-20261123-supply-chain); giữ `docker-in-docker` trong devcontainer (nặng, gate không cần
Docker khi có `GATE_POSTGRES_URL`).
