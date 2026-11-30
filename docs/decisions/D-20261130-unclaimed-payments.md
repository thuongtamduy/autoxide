## D-20261130-unclaimed-payments · Khoản thu module nguồn không tính: tự hoàn qua `ledger.refund`; kỳ huỷ thì huỷ lượt thu đang chờ — 2026-11-30 — agent quyết

Chủ đề: Tiền, thuế, chứng từ

Quyết định: Một cách cho mọi module nguồn khi `ledger.payment_succeeded` báo một khoản mà module **không tính** vào
chứng từ của nó (kỳ thuê bao đã huỷ, đã trả bằng khoản khác / trả tay, hay thu thiếu; lịch hẹn không còn, không có cọc,
đã có cọc bằng khoản khác, hay khác loại tiền): module gọi `autoxide_ledger::api::refund_unclaimed` (bọc
`Ledger::refund`) hoàn **đúng số thực thu** của khoản đó, mã tham chiếu cố định `<module>:<id>:unclaimed:<payment>`
(event đến lại gửi lại cùng mã, không hoàn hai lần), như nhánh `Superseded` của `orders`. Đối tác không hoàn được hay
từ chối thì `ledger` tự mở mục `refund_failed` ở hàng chờ đối soát cho người vận hành hoàn tay (hành vi có sẵn của
`refund`; `refund_unclaimed` trả `Ok`); lỗi tạm (409 / 429 / 5xx) thì event thử lại. Mọi nhánh ghi `tracing::warn!` có trường (id chứng từ, id
khoản, mã lỗi).

Thêm `Ledger::cancel_payments(tenant, source_module, source_id, reason)` (mặc định không làm gì — thêm hàm không phá vỡ
bên tự cài trait): mọi lượt thu `pending` của nguồn đó thành `failed` (lý do `cancelled`), phát `ledger.payment_failed`.
`plans::void_period` gọi nó sau khi huỷ kỳ: link thanh toán còn hạn không còn là lượt thu "đang chờ"; nếu tiền vẫn về
(đối tác đã thu), `ledger` thấy tiền về sau khi lượt đã hỏng → mở mục `late_payment`, rồi `plans` hoàn (khoản không
tính) và mục tự đóng khi hoàn đủ.

`plans` nhận "kỳ đã trả bằng chính khoản này" theo **id lượt thu của `ledger`** (cột mới `plans_billing_periods.payment_id`,
cho phép null — mở rộng, không phá bản đang chạy), không theo `provider_reference`: hai lượt cùng mã đối tác, hay kỳ trả
tay ghi đúng mã của khoản khác, không còn làm khoản trùng bị coi là đã tính (và `keep_late_payment` đóng nhầm mục).

Căn cứ: core không giữ tiền của người mua (D-187); tiền người mua trả cho thứ không còn (kỳ đã huỷ, trả hai lần) phải
được hoàn hay ít nhất hiện ra ở hàng chờ đối soát — không được nằm im ở tài khoản người bán. Luật Bảo vệ quyền lợi người
tiêu dùng 19/2023/QH15 (hiệu lực 01/7/2024) về hoàn trả khoản đã thanh toán cho hàng hoá, dịch vụ không được cung cấp —
**cần đối chiếu văn bản gốc / người có chuyên môn pháp lý** về thời hạn hoàn.

Lý do: kiểm độc lập #690 (M1, L2): kỳ bị huỷ mà khách vẫn trả qua link còn hạn → `ledger` ghi `succeeded`, không mục đối
soát nào (lượt còn hạn nên không "về muộn"), `plans` bỏ qua → tiền nằm im. Trả hai lần cùng kỳ / lịch cũng vậy.

Đã cân nhắc: chỉ mở mục đối soát qua một hàm `Ledger` mới, không tự hoàn — người vận hành phải hoàn tay mọi khoản, chậm
cho người mua, trong khi `refund` đã tự mở mục khi không hoàn được; chỉ ghi log — không ai đối soát; huỷ lượt thu ở đối
tác — `PaymentGateway` chưa có lệnh huỷ, link tự hết hạn, và tiền về sau đó vẫn được bắt nhờ `late_payment` + hoàn.
