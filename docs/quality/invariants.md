# Bất biến tiền, thuế, quyền — cái nào đã có property test

Rà ngày 26/11/2026 (71-G9); 09/12/2026 bỏ các dòng của module nghiệp vụ đã gỡ (`ledger`, `promotions`, `orders`, `tax`, `invoices`). Mọi property test (`proptest!`) nằm cạnh hàm được thử và chạy
hai nơi: trong gate (256 ca mỗi test) và hằng đêm ở `.github/workflows/property.yml` (`cargo test --workspace --lib`,
20 000 ca). Test mới thuộc `--lib` nên tự vào lượt chạy đêm, không cần khai thêm.

Phần chạm database (cô lập khách) là test tích hợp trên cả hai database, không phải property test.

## Tiền

| Bất biến | Nơi giữ |
| -------- | ------- |
| Chia theo tỉ lệ: tổng các phần đúng bằng số gốc, cùng dấu, lệch dưới một đơn vị nhỏ nhất | `crates/kernel/src/values/money.rs` |
| Chia đều: các phần lệch nhau tối đa một đơn vị, tổng đúng | `money.rs` |
| Cộng / trừ / nhân tràn thì báo lỗi, không panic; cộng rồi trừ trả lại số cũ; cấm cộng khác loại tiền | `money.rs` |
| Đọc số tiền không panic; đọc lại đúng số đã ghi (chuỗi và JSON) | `money.rs` |
| Số thập phân: làm tròn, đọc / ghi | `crates/kernel/src/values/decimal.rs` |

## Quyền

| Bất biến | Nơi giữ |
| -------- | ------- |
| `only` là phép giao: không bao giờ cấp thêm, grant giữ nguyên, quyền giữ lại thì `require` qua | `crates/kernel/src/security/access/properties.rs` (mới) |
| Cấm thắng cho phép (kể cả người có mọi quyền); quyền không bị cấm giữ nguyên cả grant và `require` qua; lỗi `permission_denied` | `access/properties.rs` (mới) |
| Rào của khách cha (`within`) không cấp thêm, không vượt tập cho phép | `access/properties.rs` (mới) |
| Cấm và rào áp theo thứ tự nào cũng ra cùng tập quyền | `access/properties.rs` (mới) |
| Bản chụp người gọi (job chạy sau) khôi phục đúng quyền, grant (nút, độ sâu), chủ, khách, API key, hàng rào, realm, qua JSON; người gọi được sinh với độ sâu Own/Unit/Subtree/Tenant ở nhiều nút, nhiều grant mỗi quyền, tên quyền ngoài danh mục | `access/properties.rs` (mới) |
| API key (token), phiên, JWT, ký webhook: không panic với đầu vào bậy, vòng đọc / ghi nguyên vẹn | `modules/auth/...`, `modules/webhooks/src/signature.rs` |

## Còn thiếu (để sau, ghi để không quên)

- **Quyết định theo nút (`require_at`, `scope`, hàng rào `fence` khi kiểm một bản ghi)**: logic ở
  `access/decision.rs` cần cây tổ chức; property test ở trên chỉ giữ grant không đổi qua các phép thu hẹp, chưa kiểm
  "quyền ở nút `n` không bao giờ cho đọc nút ngoài cây của `n`".
- **Cô lập khách (`tenant_id`)**: do gate `tenant-scope` chặn ở mức mã nguồn và test tích hợp hai khách; chưa có
  property test sinh ngẫu nhiên chuỗi thao tác hai khách trên database (tốn: cần database, nên để workflow riêng).
