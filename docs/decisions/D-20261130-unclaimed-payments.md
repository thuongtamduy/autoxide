## D-20261130-unclaimed-payments · Khoản thu module nguồn không tính: tự hoàn qua `refund_unclaimed`, thu thiếu thì mở mục đối soát; kỳ huỷ thì huỷ lượt thu đang chờ — 2026-11-30 — agent quyết

Chủ đề: Tiền, thuế, chứng từ

Quyết định: Một cách cho mọi module nguồn khi `ledger.payment_succeeded` báo một khoản mà module **không tính** vào
chứng từ của nó (kỳ thuê bao đã huỷ, đã trả bằng khoản khác / trả tay; lịch hẹn không còn, không có cọc, đã có cọc bằng
khoản khác, hay khác loại tiền): module gọi `autoxide_ledger::api::refund_unclaimed` (bọc `Ledger::refund`).

- Số hoàn: số event báo, không có thì số `ledger` ghi đã thu (`Payment.received`, mới), không vượt phần còn lại sau các
  lượt hoàn trước; còn 0 thì xong.
- Mã tham chiếu cố định `<module>:<id>:unclaimed:<payment>`: event đến lại gửi lại cùng mã, không hoàn hai lần. Lượt
  hoàn cùng mã đã có (`Ledger::refund_by_reference`, mới, mặc định `None`) thì gửi lại **đúng số và lý do đã lưu** khi nó
  còn `pending` — `ledger` giữ chỗ số hoàn trước khi gọi đối tác, nên tính lại trần sẽ ra 0 và bỏ cuộc (kiểm độc lập #698,
  N1); đã xong hay đã hỏng (mục `refund_failed` đã mở) thì xong. Như nhánh `Superseded` của `orders`.
- Lịch `ledger.retry_refunds` (mỗi phút, mọi bên gọi kể cả `orders`): lượt hoàn `pending` chưa có mã của đối tác, đứng yên
  quá 1 phút, được gửi lại (nhận việc bằng một câu cập nhật có điều kiện trên `updated_at`: hai lượt chạy cùng lúc chỉ một
  lượt gửi; đối tác chống trùng theo id lượt hoàn). Index `ledger_refunds_status_sweep_idx` (như lịch `check_payouts`).
- **Kết quả mơ hồ thì không bao giờ mời hoàn tay** (kiểm độc lập #698 vòng 3): đối tác có thể đã nhận lệnh hoàn mà phản
  hồi bị mất (timeout, lỗi mạng; gửi lại thì nhận `payment.refund_already_sent`). Khi đó lượt hoàn
  thành trạng thái mới `unknown`: **giữ** phần giữ chỗ (không lượt hoàn nào khác đi qua được), không gửi lại nữa, mở mục
  mới `refund_unknown` (id lượt hoàn, mã lỗi cuối) bảo người vận hành kiểm ở phía đối tác trước khi làm gì bằng tay. Vào
  `unknown` khi: đối tác trả `payment.refund_already_sent` (hàm dựng mới của kernel; MoMo trả nó cho mã 40, 41 và 1081 —
  "đã hoàn / vượt số hoàn được" có thể chính là lần gửi trước); ở **lần gửi lại** (lượt đã gửi trước đó: `Replayed`, hay
  lịch) gặp từ chối bất kỳ, kể cả không còn cổng (`ledger.gateway_not_configured`) — lần trước có thể đã tới đối tác nên
  từ chối lúc này không chứng minh gì (kiểm độc lập #698 lần 4, B1 / M1); hay lượt tạo quá 6 giờ, lần gửi cuối của lịch
  vẫn lỗi tạm. Chỉ từ chối dứt khoát ở **lần gửi đầu** mới trả phần giữ chỗ và mở `refund_failed`. Lỗi tạm ở lần gửi lại
  thì giữ `pending` và gửi lại tới khi bỏ cuộc (an toàn như nhau: không bao giờ trả giữ chỗ khi chưa rõ). MoMo trả lời
  không có `resultCode` đọc được (thân rỗng / rác, 408 / 429 của proxy) giờ là lỗi tạm, không còn là từ chối. Nhóm lỗi
  ghi trong tài liệu `PaymentGateway::refund` của kernel. Đối tác báo kết quả sau đó: webhook khớp lượt
  hoàn theo mã của đối tác, hay theo id lượt hoàn khi lượt chưa có mã (đối tác dùng id đó làm mã lệnh, vd MoMo), vẫn chỉ
  lượt của thanh toán qua đúng đối tác; `unknown` → `succeeded` / `failed` như `pending`, mục tự đóng. Đối tác không bao giờ
  báo kết quả hoàn (MoMo: thông báo của nó chỉ có kết quả thanh toán) thì người vận hành giải mục: lệnh mới
  `POST /api/v1/ledger/exceptions/{id}/settle-refund` (tool MCP `ledger.settle_refund`, cùng service), cần
  `ledger.refunds_create` ở nút nhận tiền, lệnh của AI agent chờ người duyệt: `partner_refunded` → ghi như đối tác báo
  hoàn xong (bút toán, `succeeded`, event `ledger.payment_refunded` — lượt hoàn của `orders` hết treo), `partner_not_refunded`
  → trả phần giữ chỗ, `failed`, mở `refund_failed`. MoMo có API tra trạng thái hoàn nhưng bộ nối chưa dùng: chưa có lịch
  tra tự động (ghi lại để làm sau). Đối tác báo "đã hoàn" cho lượt đã ghi `failed` thì mở mục riêng `refund_conflict`
  (khoá `refund_conflict:<id>`) để đối chiếu (có thể đã có người hoàn tay), sổ không tự đổi. `complete_refund` khoá và kiểm
  trạng thái lượt hoàn TRƯỚC khi ghi bút toán, trong cùng transaction (M4).
- Chỉ nuốt (trả `Ok`) lỗi mà `ledger` đã mở mục `refund_failed`: không đối tác nào hoàn được, đối tác từ chối. Lỗi của
  chính yêu cầu (`validation_failed`, `reference_reused`, `ledger.refund_exceeds_payment` khi đua, `ledger.currency_mixed`,
  `ledger.payment_not_found`, `ledger.payment_state`) và lỗi tạm (409 / 429 / 5xx) trả lại để event thử lại, cuối cùng vào
  dead-letter — không bao giờ coi là "đã có mục". `ledger` kiểm loại tiền trước khả năng hoàn của cổng, để sai loại tiền
  không mở `refund_failed` với số sai (N5). Mọi nhánh ghi `tracing::warn!` có trường (id chứng từ, id khoản, mã lỗi).

**Thu thiếu thì không tự hoàn** (phiên điều phối quyết sau kiểm độc lập #698, M2): `ledger` chỉ phát
`ledger.payment_succeeded` với số thiếu sau khi người đối soát chấp nhận (`accept_received`); tự hoàn ngay là đi ngược
quyết định của người đó. Module nguồn không dùng được số thiếu (kỳ `plans`) gọi `Ledger::report_unclaimed` (mới, mặc định
không làm gì — thêm hàm không phá vỡ bên tự cài trait): mở mục `late_payment` của khoản (một lần, chi tiết ghi lý do) để
người vận hành ghi tay hay hoàn; hoàn đủ sau đó thì mục tự đóng. Tiền không nằm im vì có mục hiện ra. Ở `plans`, mọi khoản
nhận nhỏ hơn số của kỳ (hay khác loại tiền) đi đường này, kể cả khi kỳ đã không còn mở (N4). Kỳ trả tay (không có lượt thu
`ledger`) mà khoản của cổng đến với mã khác cũng đi đường này, không tự hoàn: có thể chính là khoản người vận hành đã ghi
tay (phiên điều phối quyết, N2). `plans` chỉ tự hoàn khi kỳ đã huỷ, hay đã trả bằng một lượt thu khác của `ledger`.

`bookings` **giữ** việc tự hoàn cọc thu thiếu (có từ trước bản này), cố ý: lịch không xác nhận được khi cọc thiếu và chỗ
được nhả khi hết hạn giữ — không có "trả nốt" hay thứ gì để tính khoản đó vào, nên giữ tiền chỉ là để người vận hành hoàn
tay; hoàn ngay đúng số đã thu là điều người mua chờ. Kỳ `plans` thì khác: kỳ vẫn mở, khách trả nốt hay người vận hành ghi
tay được, nên quyết định của người đối soát còn ý nghĩa.

Thêm `Ledger::cancel_payments(tenant, source_module, source_id, reason)` (mặc định không làm gì): mọi lượt thu `pending`
của nguồn đó thành `failed` (lý do do bên gọi đặt — `plans` dùng `period_voided`), phát `ledger.payment_failed`; duyệt theo trang, không bỏ sót.
`plans::void_period` gọi nó sau khi huỷ kỳ: link thanh toán còn hạn không còn là lượt thu "đang chờ"; nếu tiền vẫn về (đối
tác đã thu), `ledger` thấy tiền về sau khi lượt đã hỏng → mở mục `late_payment`, rồi `plans` hoàn (khoản không tính) và
mục tự đóng khi hoàn đủ.

`plans` nhận "kỳ đã trả bằng chính khoản này" theo **id lượt thu của `ledger`** (cột mới `plans_billing_period.payment_id`,
cho phép null — mở rộng, không phá bản đang chạy), không theo `provider_reference`: hai lượt cùng mã đối tác, hay kỳ trả tay
ghi đúng mã của khoản khác, không còn làm khoản trùng bị coi là đã tính (và `keep_late_payment` đóng nhầm mục). Kỳ trả trước
khi có cột (null) thì so `provider_reference` với mã của event như trước (kiểm độc lập #698, H1): event cũ đến lại không bị
hoàn nhầm khoản đã trả. `bookings` đã lưu `payment_id` của lịch từ trước bản này nên so theo id ngay.

Căn cứ: core không giữ tiền của người mua (D-187); tiền người mua trả cho thứ không còn (kỳ đã huỷ, trả hai lần) phải được
hoàn hay ít nhất hiện ra ở hàng chờ đối soát — không được nằm im ở tài khoản người bán. Luật Bảo vệ quyền lợi người tiêu
dùng 19/2023/QH15 (hiệu lực 01/7/2024) về hoàn trả khoản đã thanh toán cho hàng hoá, dịch vụ không được cung cấp — **cần
đối chiếu văn bản gốc / người có chuyên môn pháp lý** về thời hạn hoàn.

Lý do: kiểm độc lập #690 (M1, L2): kỳ bị huỷ mà khách vẫn trả qua link còn hạn → `ledger` ghi `succeeded`, không mục đối
soát nào (lượt còn hạn nên không "về muộn"), `plans` bỏ qua → tiền nằm im. Trả hai lần cùng kỳ / lịch cũng vậy.

Đã cân nhắc: chỉ mở mục đối soát cho mọi khoản không tính, không tự hoàn — người vận hành phải hoàn tay mọi khoản, chậm cho
người mua, trong khi `refund` đã tự mở mục khi không hoàn được; tự hoàn cả khoản thu thiếu — trái quyết định của người đối
soát (M2); chỉ ghi log — không ai đối soát; huỷ lượt thu ở đối tác — `PaymentGateway` chưa có lệnh huỷ, link tự hết hạn, và
tiền về sau đó vẫn được bắt nhờ `late_payment` + hoàn.

Bổ sung sau kiểm độc lập #698 vòng 5: đường từ chối của lần gửi đầu chỉ đổi lượt còn `pending`, không bao giờ đè lượt đã
`unknown` (một lần gửi khác của cùng lượt có thể đang bay); lịch gửi lại chỉ nhận lượt đứng yên quá 5 phút (lớn hơn hẳn một
lần gửi tệ nhất của cổng, MoMo 30 giây tra + 30 giây hoàn), đóng dấu `updated_at` ngay trước khi gửi. Đối tác báo đã hoàn
khi `fail_refund` vừa thắng khoá → mục `refund_conflict` trong cùng transaction. `POST /exceptions/{id}/resolve` từ chối mục
`refund_unknown` (409 `ledger.refund_unknown_needs_settlement`): `ignore` để giữ chỗ mãi, `refunded_outside` là hoàn tay
khi chưa rõ — chỉ giải bằng `settle-refund`, người kiểm và ghi chú ghi cùng transaction đóng mục.
