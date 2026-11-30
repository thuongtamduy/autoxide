## D-20261130-unstable-tier-exceptions · Hạng thử nghiệm của kernel: các mục lệch bảng §2.1 — 2026-11-30 — agent quyết

Chủ đề: Kiến trúc module và kernel

Quyết định: khi đặt các mô-đun "thử nghiệm" của bảng §2.1 (`docs/research/kernel-contract-1-0.md`, D-20261126-contract-tiers)
sau feature `unstable` và đường `autoxide_kernel::unstable::…`, vài mục dùng chung với hạng ổn định giữ đường ổn định:

- `PhoneNumber` (kiểu số điện thoại E.164, khai ở `contracts/sms.rs`) có đường ổn định `autoxide_kernel::phone::PhoneNumber`:
  `secret::phone_key` (ổn định) và `api` của `auth` (core) và `compliance` (official) dùng nó; hợp đồng gửi SMS vẫn là
  `unstable::sms`.
- `tenancy::TenantKind` (khai ở `sandbox`) và `tenancy::TenantTableRows` (khai ở `moves`) ở lại `autoxide_kernel::tenancy`:
  `TenantContext::kind`, xoá / xuất / tách-gộp khách (đều ổn định) trả hay nhận chúng.
- `tenancy::check_return_url` sang `unstable::tenancy`: nó nhận `TenantDomains` (tên miền riêng, thử nghiệm);
  `ReturnUrlProblem`, `RETURN_URL_MAX_LEN`, `invalid_return_origins` vẫn ổn định.
- Hàm của mục ổn định nhận hay trả kiểu thử nghiệm mà kernel không tự gọi được đặt sau `#[cfg(feature = "unstable")]`:
  `Manifest::unstable` (cùng các hàm của `UnstableManifest`), `Manifest::reason_lists`, `Manifest::overridable_texts`,
  `Modules::blocks`, `Modules::use_dns`, `Modules::sync_resources`. Hàm cũ của trait `Module` và getter / hàm đăng ký cũ
  của `StartContext` (kernel tự gọi chúng ở `started.rs`, registry) giữ nguyên trong lúc chuyển và nằm trong
  `xtask/stable-signatures-baseline.txt`, gỡ cùng đường cũ (D-20261127-transition-paths).
- Testkit luôn bật `unstable` của kernel (TestApp dựng cả tên miền riêng, khối trang); phần công khai của testkit lộ kiểu
  thử nghiệm (`FakeSmsSender`, bộ giả thanh toán, hoá đơn điện tử, gọi thoại, push, cửa hàng ứng dụng, `TestApp::blocks`)
  nằm sau feature `unstable` của chính testkit.

Lý do: đặt kiểu giá trị dùng chung sau `unstable` thì mục ổn định (và `api` của module core) lộ kiểu thử nghiệm — đúng
thứ luật `stable-signatures` / `module-api-tier` chặn; gói cả hàm `Module` cũ sau `cfg` buộc rẽ nhánh ở mọi chỗ kernel gọi
chúng trong khi các hàm đó sắp bị gỡ.

Đã cân nhắc: dời `PhoneNumber` sang file mới (phiên song song đang sửa các file kernel; giữ file tại chỗ để gộp được);
để `TenantKind`, `TenantTableRows` thử nghiệm và cho mục ổn định lộ chúng (trái luật mới); đưa `return_url` cả mô-đun
sang thử nghiệm (`compliance` dùng phần kiểm danh sách origin, vốn không phụ thuộc tên miền riêng).
