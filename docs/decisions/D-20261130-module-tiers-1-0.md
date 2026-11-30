## D-20261130-module-tiers-1-0 · Hạng module lúc 1.0: thương mại, thuế, sổ, chứng từ sang thử nghiệm; không lặng lẽ tắt module có dữ liệu — 2026-11-30 — agent quyết

Chủ đề: Kiến trúc module và kernel

Quyết định: (bước 71 G1, PR 6; thiết kế ở `docs/research/kernel-contract-1-0.md` mục 2.1, phần "Hạng của module".)

1. **Bảng "Hạng lúc 1.0" chốt như sau** (cũng là bảng của `docs/MODULES.md`, test `hang_cua_tung_module_dung_nhu_da_chot`
   giữ khớp):

   | Hạng | Module |
   | --- | --- |
   | core | `mail`, `auth`, `idempotency` |
   | official | `ai`, `files`, `address`, `organizations`, `audit`, `webhooks`, `compliance`, `notifications`, `plans`, `media`, `content`, `forms`, `menus` |
   | experimental (mới chuyển) | `catalog`, `inventory`, `promotions`, `shipping`, `orders`, `customers` (chưa có người dùng thật — phiên điều phối quyết 26/11/2026); `tax`, `ledger`, `invoices` (chưa có người dùng thật, còn chờ rà pháp lý 71-G12) |
   | experimental (giữ) | `sepay`, `momo`, `einvoice_sepay`, `esms`, `ghn`, `bookings`, `newsletter`, `comments`, `support`, `conversations`, `analytics`, `reporting`, `automations` |

   Lên lại official theo tiêu chí "Becoming official" của `docs/MODULES.md` (lộ trình không còn mục mở, có người dùng
   thật, API không đổi qua vài bản liên tiếp; với `tax`/`ledger`/`invoices` thêm: luật sư rà xong).
2. **`plans` (official) giảm tính năng rõ ràng khi `invoices`/`ledger` tắt**, mã chung `plans.invoicing_unavailable`
   (câu báo nói cách bật: `tax,ledger,invoices` trong `AUTOXIDE_MODULES`); mã này **thay** `plans.payments_unavailable`
   (chỉ phát ra đúng ở ca đó — phá vỡ trước 1.0, D-20261129-faster-pre-1-0):
   - trả tiền một kỳ (`POST /api/v1/plans/billing-periods/{id}/pay`) đòi **cả** `ledger` và `invoices`: tiền thu phải
     có hoá đơn (bán dịch vụ phải lập hoá đơn điện tử — Nghị định 123/2020/NĐ-CP, sửa đổi bởi 70/2025/NĐ-CP; cần đối
     chiếu văn bản gốc / người có chuyên môn pháp lý), nên không nhận tiền khi thiếu một trong hai;
   - huỷ một kỳ **đã có hoá đơn** khi `invoices` tắt bị từ chối trước khi ghi — huỷ kỳ mà để hoá đơn còn hiệu lực là sai
     chứng từ, và bật lại module cũng không ai xử lý;
   - job `plans.invoice_period` xếp lúc `invoices` còn bật mà chạy khi đã tắt thì **lỗi** (thử lại, rồi dead-letter),
     không coi là xong;
   - kỳ mở khi `invoices` tắt không có hoá đơn (`invoice_id` `null`, như trước; không xếp job).
   Mã HTTP là **409**, không 503: đây là cấu hình lâu dài của máy chủ, agent gặp 503 sẽ thử lại mãi; câu báo và OpenAPI
   nói rõ gọi lại không giúp. `plans` ghi `info` (không `warn`: là cấu hình mặc định hợp lệ) lúc khởi động khi thiếu
   một trong hai module. Hướng dẫn bộ nối thanh toán (MoMo, SePay) bật `tax,ledger,invoices` cùng bộ nối.
3. **Không lặng lẽ tắt module đang có dữ liệu**: module có bảng chứa dòng mà không được chọn thì `autoxide serve`
   **không khởi động** và `autoxide doctor` báo `modules_turned_off` là `failed`, kèm hai dòng: `AUTOXIDE_MODULES=…` bật
   lại (dòng đầu tiên; dòng này gỡ cả `-tên` của module mà module bật lại cần, để luôn là lựa chọn hợp lệ) và dòng tắt
   hẳn. "Tắt có chủ ý" là nêu `-<module>` trong `AUTOXIDE_MODULES` — khi đó chỉ ghi log / `doctor` báo `ok`, và module
   chạy chế độ nghỉ (D-20261125-dormant-modules). Tự viết `official` hay `core` mà không nêu `-<module>` vẫn là lỗi:
   người cài viết `official` từ trước bản đổi hạng không có ý tắt `catalog`.
   - **"Có dữ liệu" là bảng nghiệp vụ có dòng** (`tables_with_data`, cùng định nghĩa với `Modules::dormant`; không tính
     bảng job / event / lịch sử migration), **lệch có chủ ý** khỏi thiết kế ("bảng lịch sử migration có dòng"): bản cài
     trước 0.18 chạy migration của MỌI module, nên theo thiết kế thì mọi bản cài cũ đều bị chặn vì những module chưa ai
     dùng, và người cài sẽ quen thêm `-tên` hàng loạt — đúng điều luật này muốn tránh. Đổi lại: module đã cài mà mọi bảng
     trống thì tắt không báo; không mất gì vì không có dữ liệu.
   - **Không xem được thì không khởi động**: lúc `serve`, lỗi đọc database hay placement không kết nối được là lỗi (không
     chỉ cảnh báo như bước 70 P3) — nếu không, database riêng của khách tạm mất kết nối lúc khởi động thì module có dữ
     liệu bị tắt im lặng. Lối thoát khai rõ: nêu `-tên` cho mọi module không chọn thì không còn gì phải xem, máy chủ khởi
     động. `doctor`, `copy`, `backup` giữ cách cũ (placement không kết nối: cảnh báo).
4. **Cấu hình mẫu bật sẵn bộ `official,tax,ledger,invoices,catalog,inventory,shipping,promotions,orders,customers`**
   (`SAMPLE_MODULES` ở `crates/app/src/modules.rs`): `autoxide demo`, giá trị mặc định của `AUTOXIDE_MODULES`
   trong `compose.yml` và `compose.quickstart.yml` (test giữ khớp). Giá trị mặc định của chương trình (`Setting`) vẫn
   là `official`: module thử nghiệm không bao giờ tự bật.
5. **Ngoại lệ baseline**: chín module trên còn khai bằng hàm cũ của trait `Module`, nên khai hạng bằng
   `fn stability` (một hàm cũ). Số tối đa của chúng ở `xtask/module-contract-legacy.txt` tăng 1 trong PR này (ngoại lệ
   một lần cho luật "chỉ giảm"); chuyển module sang `Module::manifest` thì hạng vào `Manifest::stability` và dòng giảm
   như thường.

Lý do: lúc 1.0 chỉ cam kết module đã chín; module thương mại và tiền / thuế / chứng từ chưa có người dùng thật, quy
định đổi theo văn bản. Đổi hạng làm module không còn chạy mặc định, nên với bản cài đang có dữ liệu thì "tắt trong im
lặng" là mất tính năng (và dữ liệu tiền, chứng từ không ai phục vụ) — cảnh báo trong log (cách của bước 70 P3) dễ bị
bỏ qua, nên nâng thành lỗi chặn khởi động. Nêu `-tên` là cách khai rõ duy nhất đã có trong cú pháp, không cần biến mới.

Đã cân nhắc: (a) giữ cảnh báo như bước 70 P3 — loại vì lý do trên; (b) tự bật module có dữ liệu — loại: tập module
chạy phải đọc được từ cấu hình, không phụ thuộc trạng thái database (D-20261125-dormant-modules mục 2), và module thử
nghiệm có thể đổi phá vỡ; (c) đổi mặc định của chương trình thành bộ mẫu — loại: phá nghĩa của hạng thử nghiệm;
(d) cho `official` viết tay tính là "đã chọn" như trước — loại: đúng ca nâng cấp cần bắt; (f) `pay` chỉ đòi `ledger`
(như bản đầu của PR) — loại: nhận tiền mà kỳ không có hoá đơn; (e) chuyển chín module
sang `Module::manifest` trong PR này để không tăng baseline — loại: việc lớn ngoài phạm vi, đi theo lộ trình riêng.

Thay: phần "`serve` ghi `warn` lúc khởi động" (module tắt mà database còn dòng) và "Quickstart dùng mặc định `official`" của D-20261121-module-selection
