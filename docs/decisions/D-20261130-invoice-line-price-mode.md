## D-20261130-invoice-line-price-mode · Hoá đơn: chế độ giá theo từng dòng, thuế cố định cho dòng đã tính thuế (phí giao) — 2026-11-30 — agent quyết

Chủ đề: Tiền, thuế, chứng từ

Quyết định: Dòng của chứng từ (`NewDocumentLine`) có thêm hai trường, đều không bắt buộc:

1. `prices_include_tax` (bool): chế độ giá **của dòng**, thay chế độ của chứng từ (`NewDocument::prices_include_tax`) cho
   riêng dòng đó; bỏ trống thì theo chứng từ. Lưu ở cột `invoices_lines.tax_inclusive` (null = theo chứng từ) để sửa
   chế độ của chứng từ trên nháp vẫn đổi được mọi dòng không tự đặt.
2. `fixed_tax` (Money): tiền thuế module nguồn đã tính cho dòng (vd thuế phí giao của đơn). `invoices` vẫn hỏi engine thuế
   cho dòng đó theo ngày thuế của chứng từ (để có thuế suất và số đối chiếu) rồi **giữ `fixed_tax`** khi nó lệch số engine
   tính không quá **một đơn vị tiền nhỏ nhất**; lệch hơn (thuế suất đã đổi giữa lúc bán và lúc lập hoá đơn) thì dùng số
   engine tính — hoá đơn luôn theo thuế suất của ngày lập (D-20261126-invoice-tax-difference), và `orders` báo
   `differs_from_order` như cũ. Chỉ nhận trên chứng từ bán có thuế, dòng `goods` / `service`; không âm, cùng loại tiền;
   với giá gồm thuế không vượt số tiền dòng. Lưu ở cột `invoices_lines.fixed_tax_minor`.

Cách tính: dòng chia nhóm theo (chế độ giá, có `fixed_tax` hay không); mỗi nhóm một lần hỏi engine thuế, làm tròn một
lần mỗi thuế suất trong nhóm như trước. Chứng từ không dùng hai trường mới chỉ có một nhóm: một lần hỏi, số và ảnh chụp
thuế (`tax_snapshot`) giữ nguyên từng đồng như trước. Nhiều nhóm: ảnh chụp là ảnh của nhóm đầu, thêm khoá `groups` (ảnh
của từng nhóm, kèm `price_mode` và `fixed_tax`). Dòng có `fixed_tax`: giá gồm thuế → tổng = số tiền dòng, chưa thuế =
tổng − thuế; giá chưa thuế → chưa thuế = số tiền dòng, tổng = chưa thuế + thuế. Tổng chứng từ = tổng các dòng.

`orders` lập hoá đơn với chế độ của từng dòng đơn (`tax_inclusive`) và dòng phí giao **giá gồm thuế** (đúng như đơn tính)
kèm `fixed_tax` = thuế phí giao đơn đã chốt: hoá đơn của đơn trộn hai chế độ giá, hay đơn giá chưa thuế có phí giao, ra
đúng số tiền khách trả, không còn lệch một đồng và không còn luôn bị báo khác (`mixed_modes` bỏ — phép so từng dòng và
tổng vẫn bắt chênh lệch thật, kể cả ở hoá đơn cũ lập theo một chế độ).

Căn cứ: hoá đơn GTGT ghi theo từng dòng thành tiền chưa thuế, thuế suất, tiền thuế, và tổng tiền thanh toán đã có thuế
(NĐ 123/2020/NĐ-CP Điều 10 khoản 6, sửa bởi NĐ 70/2025/NĐ-CP, hiệu lực 01/6/2025; TT 32/2025/TT-BTC). Chế độ giá chỉ là
cách đọc số đầu vào — hoá đơn vẫn in đủ chưa thuế / thuế suất / thuế của từng dòng, nên trộn hai chế độ trên một hoá
đơn không đổi nội dung bắt buộc. Thuế cố định chỉ được giữ khi khớp thuế suất × cơ sở trong phạm vi làm tròn một đồng,
nên tiền thuế in ra luôn là thuế theo thuế suất của ngày lập (thời điểm xác định thuế: Luật Thuế GTGT 48/2024/QH15
Điều 8). **Cần đối chiếu văn bản gốc / người có chuyên môn thuế**: quy định về làm tròn tiền thuế từng dòng khi giá đã
gồm thuế, việc ghi phí vận chuyển thành một dòng riêng chịu thuế suất của dịch vụ vận chuyển, và đơn giá chưa
thuế gửi nhà cung cấp cho dòng giá gồm thuế (xem phần bổ sung bên dưới).

Lý do: G15 — hoá đơn một chế độ giá không chở đúng được đơn trộn giá gồm / chưa thuế (luôn báo khác), và đơn giá chưa
thuế ghi phí giao (đơn coi là giá gồm thuế) ở phần trước thuế nên tổng hoá đơn lệch đơn tới một đồng (kiểm độc lập #575,
V2, V5). Thuế phí giao của đơn được làm tròn chung với các dòng cùng thuế suất, nên hỏi engine riêng cho dòng phí giao
có thể lệch một đồng — `fixed_tax` giữ đúng số đơn đã thu.

Bổ sung sau kiểm độc lập #733:

- **Thuế cố định siết theo thuế suất.** Một dòng giữ được `fixed_tax` khi thuế engine tính cho dòng **lớn hơn 0**
  (dòng miễn / không chịu thuế / 0% không bao giờ mang thuế — trước đó dòng miễn thuế nhận được `fixed_tax = 1` vì nằm
  trong dung sai) và lệch không quá một đơn vị; các dòng giữ được cùng một thuế suất trong một nhóm chỉ được giữ khi
  **tổng** thuế cố định của chúng lệch tổng thuế engine không quá một đơn vị (dung sai không cộng dồn theo số dòng:
  1000 dòng không lệch được 1000 đồng), không thì cả các dòng đó dùng số engine. Dòng không đạt dùng số engine.
- **Đơn giá gửi nhà cung cấp hoá đơn điện tử là giá chưa thuế.** Đơn giá trên hoá đơn GTGT là giá chưa thuế (NĐ
  123/2020/NĐ-CP Điều 10 khoản 6). Dòng nhập giá gồm thuế gửi đơn giá = (tiền chưa thuế + chiết khấu chưa thuế) ÷ số
  lượng, **làm tròn lên** (chiết khấu gồm thuế chia theo tỉ lệ chưa thuế / gồm thuế của dòng); bộ nối SePay gửi phần
  đơn giá × số lượng vượt tiền chưa thuế của dòng là `discount_amount` (chiết khấu theo số tiền — cũng sửa việc chiết
  khấu của dòng giá chưa thuế trước đây không được gửi), nên thành tiền chưa thuế của dòng khớp đúng. SePay không có
  cờ "giá gồm thuế" (tài liệu "Xuất hoá đơn điện tử", đọc ngày 2026-12-01). Chứng từ trong `invoices` vẫn lưu đơn giá
  như người gọi nhập; chỉ bản gửi nhà cung cấp đổi. **Cần đối chiếu văn bản gốc / người có chuyên môn thuế**: ghi
  phần làm tròn đơn giá chưa thuế (dưới một đồng mỗi đơn vị số lượng) thành chiết khấu của dòng, và cách SePay hiển
  thị `discount_amount` trên hoá đơn (bộ nối còn hạng thử nghiệm, chưa kiểm với dịch vụ thật).

Đã cân nhắc: chỉ thêm chế độ theo dòng, không có thuế cố định — vẫn lệch một đồng ở phí giao; cho thuế cố định không
kiểm — module nguồn có thể ghi thuế suất cũ (đơn đặt trước mốc đổi thuế suất) lên hoá đơn, trái thời điểm xác định
thuế; hỏi engine một lần cho mọi dòng với chế độ từng dòng — engine thuế nhận một chế độ mỗi yêu cầu, đổi hợp đồng của
`tax` rộng hơn cần; ngưỡng lệch theo tỉ lệ — không cần: chênh do làm tròn chung một thuế suất không quá một đồng.
