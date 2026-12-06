# Thuế

[English](TAX.md)

Module `tax` tính thuế từ **dữ liệu**: nhóm thuế và thuế suất có ngày hiệu lực, tỉ lệ khấu trừ thay
của sàn, và các quy tắc (vd khi nào phải dùng hoá đơn máy tính tiền) nằm trong gói dữ liệu thuế,
không nằm trong code. Máy chủ có sẵn gói cho Việt Nam. Module khác (bán hàng, hoá đơn, sổ cái) tính
thuế qua `autoxide_tax::api::TaxEngine`.

> Mọi thuế suất và quy tắc trong gói đi kèm đều ghi căn cứ pháp lý. Gói Việt Nam bản 8 do AI rà ngày
> 03/12/2026 trên bản Công báo và văn bản hợp nhất luật, như căn cứ của từng dòng ghi. Đây không phải tư
> vấn pháp lý: bạn chịu trách nhiệm về thuế mình thu.

## Gói Việt Nam

| Nhóm | Thuế suất | Ghi chú |
|---|---|---|
| `vat.standard` | 10% | Luật Thuế GTGT 48/2024/QH15 |
| `vat.standard_reducible` | 8% tới hết 31/12/2026, sau đó 10% | mức giảm 2%; hàng không được giảm dùng `vat.standard` |
| `vat.reduced_5` | 5% | |
| `vat.zero` | 0% | xuất khẩu |
| `vat.exempt` | không chịu thuế | ghi "không chịu thuế GTGT", không phải 0% |
| `vat.farm_produce_trade` | 5%; **không kê khai, tính nộp** khi bán cho `enterprise` từ 01/01/2026 | nông sản chưa chế biến doanh nghiệp, hợp tác xã mua vào bán ra, trừ gỗ, măng (xem dưới) |
| `excise.beer` | thuế TTĐB — 65% từ 01/7/2025 (Luật 27/2008/QH12 đã sửa đổi), rồi theo năm: 65% năm 2026, 70% năm 2027, 75% năm 2028, 80% năm 2029, 85% năm 2030, 90% từ 2031 — rồi GTGT 10% trên giá đã có TTĐB | cho hàng bán của người sản xuất, nhập khẩu, là người nộp thuế này (Luật 66/2025/QH15 Điều 4, 8) |

**Nông sản thô bán giữa doanh nghiệp** (gói `vn` bản 6, căn cứ cập nhật ở bản 7; Luật 149/2025/QH15 và NĐ
359/2025/NĐ-CP, hiệu lực 01/01/2026; do AI rà 03/12/2026 trên văn bản gốc). Doanh nghiệp, hợp tác xã, liên hiệp hợp
tác xã nộp GTGT theo phương pháp khấu trừ mua sản phẩm trồng trọt, rừng trồng, chăn nuôi, thuỷ sản chưa chế biến (hay chỉ
sơ chế thông thường) rồi bán cho doanh nghiệp, hợp tác xã, liên hiệp hợp tác xã khác thì không phải kê khai, tính nộp
GTGT; bán cho người khác thì 5%. Xếp hàng đó vào `vat.farm_produce_trade` (người bán không phải doanh nghiệp, hợp tác xã
dùng `vat.reduced_5`; người tự sản xuất bán ra dùng `vat.exempt`). Quy tắc `vat.not_declared` của gói (dữ liệu có ngày
hiệu lực, không viết trong code) cho dòng đó thành phần GTGT `not_declared: true`, thuế suất `"0"`, số thuế 0 — không
phải "không chịu thuế", không phải 0% — **chỉ khi người mua được đánh dấu `enterprise`** (`buyer_kind` của
`POST /tax/quote`, `buyer.kind` của hoá đơn, `invoice_request.kind` của đơn kèm mã số thuế 10 / 13 chữ số của doanh
nghiệp). `business` (hộ kinh doanh, cơ quan nhà nước, người mua không rõ loại) và `consumer` vẫn 5%: thu thiếu thì người
bán chịu, nên chỉ đánh dấu `enterprise` khi chắc chắn. Tổng theo thuế suất tách riêng các dòng này; dòng hoá đơn mang
`vat_not_declared: true` và in `KKKNT`, bộ nối SePay gửi thuế suất `-1` (`KKKNT` là giá trị "không kê khai, tính nộp" của
chuẩn dữ liệu hoá đơn điện tử; SePay gọi `-1` đúng như vậy). Ở `orders`, người mua tự khai không phải bằng chứng (mã 10 số còn của hộ kinh doanh, cơ quan nhà nước), nên chỉ đổi
thuế khi cửa hàng bật cài đặt `orders.enterprise_buyers` (mặc định tắt: đơn như vậy vẫn 5% như `business`). Bật rồi thì
cửa hàng hiện giá cho doanh nghiệp bằng `GET /api/v1/orders/carts/{id}?buyer_kind=enterprise` và đặt với
`invoice_request: {"kind": "enterprise", "tax_code": …, "name": …}`; hoá đơn của đơn tính thuế cho cùng loại người mua,
xin lại hoá đơn với loại khác bị từ chối. Đơn bán tại quầy tính thuế cho người tiêu dùng.

Sàn có chức năng đặt hàng và thanh toán khấu trừ thay cho hộ kinh doanh (gói `vn` bản 5, căn cứ cập nhật ở bản 7; do AI
rà 03/12/2026 trên bản Công báo). Tới hết 30/6/2026 theo NĐ 117/2025/NĐ-CP (NĐ 68/2026/NĐ-CP Điều 11 giữ cơ
chế này); từ 01/7/2026 theo NĐ 252/2026/NĐ-CP Điều 43, 44 (thay NĐ 117/2025), với tỉ lệ của Luật Thuế GTGT và Luật
Thuế TNCN 109/2025/QH15:

| `business_line` | GTGT | TNCN | Từ |
|---|---|---|---|
| `goods` (hàng hoá) | 1% | 0,5% | 01/7/2025 |
| `services` (dịch vụ) | 5% | 2% | 01/7/2025 |
| `production_transport` (sản xuất, vận tải, dịch vụ gắn hàng hoá) | 3% | 1,5% | 01/7/2025 |
| `other` (hoạt động kinh doanh khác) | 2% | 1% | 01/7/2026 |
| `digital_content` (nội dung số: giải trí, trò chơi, phim, ảnh, nhạc, quảng cáo số) | 5% | 5% | 01/7/2026 |

Trước 01/7/2026 NĐ 117/2025/NĐ-CP chỉ có ba nhóm đầu; giao dịch ngoài ba nhóm khấu trừ mức cao nhất (Điều 5 khoản 2
điểm c), nên `other` và `digital_content` khấu trừ GTGT 5% + TNCN 2% tới hết 30/6/2026. Cho thuê tài sản, đại lý bảo
hiểm, xổ số, đa cấp (TNCN 5%) chưa có trong gói: đừng khấu trừ chúng như `services`. Ngành không có trong bảng thì không khấu trừ gì; sàn không xác định được ngành thì luật buộc khấu trừ mức cao nhất —
truyền ngành đó. Doanh nghiệp tự kê khai: không khấu trừ.

**Giảm 30% TNCN (kỳ tính thuế 2026, 2027).** Từ 29/10/2026 tới hết 31/12/2027, TNCN khấu trừ của hộ kinh doanh cư
trú được giảm 30% khi doanh thu trong năm dương lịch thuộc phạm vi khấu trừ của sàn, tính cả lần trả này, không quá
10 tỷ đồng (NQ 43/2026/QH16; NĐ 398/2026/NĐ-CP Điều 2 khoản 4 điểm b, do AI rà 05/12/2026 trên bản ký đăng ở
vanban.chinhphu.vn; quy tắc gói `withholding.reduction`; GTGT không giảm). `POST /api/v1/tax/withholding` trả thành phần đủ mức kèm `reductions`, mỗi mục có `annual_revenue_cap`: bên
gọi theo dõi doanh thu năm của người bán thì áp. `ledger` làm việc đó: cộng doanh thu của mọi lần `TaxWithheld` vào
tổng năm của người bán trên sổ của sàn và chỉ giảm khi tổng còn trong trần; lần làm vượt trần và mọi lần sau trong
năm khấu trừ đủ, phần đã được giảm trước đó trong năm người bán tự nộp lại (Mẫu 03). Hồ sơ thuế có
`tax_resident: false` không được giảm (`PUT` không gửi trường này thì giữ giá trị cũ). Doanh thu khác loại tiền với
lần khấu trừ đầu năm làm tổng năm không biết: không giảm tới hết năm đó. TNCN đã khấu trừ đủ mức trước 29/10/2026 sàn không hoàn: nghị định không có quy định
chuyển tiếp cho phần này, người bán tự khai điều chỉnh tờ khai của mình hay xác định giảm khi quyết toán năm (Điều 2
khoản 4 điểm d). Khi sổ bắt đầu cộng (lúc nâng cấp), người bán đã có bút toán khấu trừ thay trong năm hiện tại
thì doanh thu năm không biết, nên cả năm đó không giảm cho họ (`revenue_unknown`); năm sau tính lại từ đầu. Dừng
hẳn mọi máy chủ bản cũ trước khi bật bản này (không cập nhật cuốn chiếu): máy chủ cũ ghi khấu trừ mà không cộng, tổng
năm sẽ thiếu ([`DEPLOY.vi.md`](DEPLOY.vi.md#cập-nhật-khi-hai-phiên-bản-cùng-chạy)). Doanh thu tính gì (NĐ 398/2026/NĐ-CP
Điều 2 khoản 3 dẫn Điều 4, 5 NĐ 68/2026/NĐ-CP; NĐ 141/2026/NĐ-CP chỉ đổi ngưỡng 500 triệu ở Điều 4, không sửa Điều 5;
do AI rà 05/12/2026 trên bản ký): toàn bộ tiền bán hàng, cung ứng dịch vụ kể cả trợ giá, phụ thu, phụ trội, chiết
khấu thanh toán, khoản thưởng, hỗ trợ đạt doanh số, khuyến mại (cả không bằng tiền), bồi thường người bán được hưởng,
đã thu tiền hay chưa, **không** gồm chiết khấu thương mại, giảm giá hàng bán và hàng bán bị trả lại (Điều 5 khoản 1);
bán trả góp, trả chậm tính giá trả một lần, không gồm lãi (khoản 2 điểm b). Phí sàn không được trừ. `revenue` bên gọi
gửi kèm `TaxWithheld` nên là số đó; sổ không trừ tiền hoàn khỏi tổng năm (đếm dư doanh thu nên ít lần giảm hơn — hướng
an toàn cho sàn; người bán lấy lại phần chênh khi tự quyết toán theo NĐ 68/2026 Điều 12). Doanh thu thuộc năm chuyển
giao quyền sở hữu, quyền sử dụng hàng hoá hay hoàn thành dịch vụ (Điều 5 khoản 3): ngày đó khác ngày quyết toán thì
truyền nó làm ngày hiệu lực của lần quyết toán. NĐ 68/2026 không nói về doanh thu bằng ngoại tệ, nên sổ không quy đổi
(xem trên: không giảm). Mỗi sổ cái là một phạm vi khấu
trừ: tổng năm thuộc về (sổ, người bán, năm), nên sàn đổi sang sổ khác giữa năm thì người bán bắt đầu từ 0 ở sổ mới, không
cộng doanh thu của sổ cũ. Core hiện làm:
tính số tiền (`POST /api/v1/tax/withholding`) và ghi sổ khi một lần quyết toán yêu cầu (`ledger`, bút toán
`TaxWithheld`). Core **chưa** làm (cùng module sàn, sau 1.0): tự khấu trừ ở mỗi lần chi trả cho người bán là hộ kinh
doanh, lập chứng từ khấu trừ (loại chứng từ `withholding_certificate` có nhưng chưa ai tạo), và chuẩn bị dữ liệu tờ
khai thay — tới lúc đó sàn tự làm.

Gói tự được nhập trong vòng một giờ sau khi máy chủ chạy (và mỗi khi bản cập nhật có gói mới hơn).
Muốn nhập ngay, hay nhập gói khác:

```bash
autoxide task tax.import_pack
autoxide task tax.import_pack path=/duong/dan/goi.json
```

hay `POST /api/v1/tax/packs` (nhân sự nền tảng có `tax.packs_manage`). Chỉ nhận `version` lớn hơn bản
đã nhập; nhập lại cùng gói không đổi gì. `autoxide doctor` cảnh báo khi một thuế suất hết hạn trong
`AUTOXIDE_TAX_EXPIRY_WARNING_DAYS` (60) ngày mà không có thuế suất nối tiếp — vd mức 8% được gia hạn qua
2026 thì nhập gói ghi điều đó.

## Tính thuế

```bash
curl -X POST https://api.example.com/api/v1/tax/quote \
  -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" -H 'Content-Type: application/json' \
  -d '{"jurisdiction": "VN", "tax_point": "2026-11-17", "price_mode": "inclusive", "currency": "VND",
       "lines": [{"line_id": "1", "category": "vat.standard_reducible", "amount": {"amount": "108000", "currency": "VND"}}]}'
```

- `price_mode`: `exclusive` (giá chưa thuế) hay `inclusive` (tách thuế ra).
- Thuế làm tròn **một lần cho mỗi thuế suất trên cả chứng từ**, rồi chia lại về dòng: tổng các dòng
  luôn khớp tổng. Tầng sau (GTGT) tính trên giá cộng các tầng trước (TTĐB).
- `tax_point` là một ngày theo lịch, không phải một thời điểm. Đơn hàng và hoá đơn tính nó bằng
  `TaxEngine::tax_date`: ngày theo múi giờ của vùng thuế người bán (quy tắc `tax_date.time_zone` của gói;
  Việt Nam: `Asia/Ho_Chi_Minh`), không có thì theo `organizations.timezone` của nút, không có nữa thì UTC.
  Vì vậy đơn đặt lúc 00:30 ngày 01/01/2027 giờ Việt Nam (17:30 UTC ngày 31/12) tính thuế suất của ngày
  01/01. Không có thuế suất ngày đó: `422 tax.rate_missing` — engine không bao giờ đoán.
- **Thuế của đơn là ước tính; hoá đơn quyết định.** Luật gắn thời điểm xác định thuế GTGT với lúc chuyển
  giao quyền sở hữu hàng (giao hàng) hay hoàn thành dịch vụ. Đơn tính thuế theo ngày đặt; hoá đơn của đơn
  tính theo ngày lập của nó (`orders.invoice_timing`, mặc định `on_delivered`). Thuế suất đổi ở giữa thì hoá
  đơn dùng thuế suất mới và chứng từ của đơn (`GET …/orders/me/orders/{id}/documents`) hiện
  `differs_from_order: true` — xử lý chênh lệch với người mua. Cờ so thuế từng dòng và tổng tiền, bỏ qua lệch làm
  tròn 1 đơn vị tiền nhỏ nhất mỗi dòng (2 với dòng huỷ một phần, hoá đơn làm tròn lại): đơn giá chưa thuế ghi phí giao lên hoá đơn thành dòng giá gồm thuế
  kèm đúng thuế đơn đã tính (`fixed_tax`), và đơn trộn giá gồm thuế và giá chưa thuế có hoá đơn mà mỗi dòng giữ chế độ giá
  của nó, nên hoá đơn khớp đơn từng đồng. Cờ là `true` thì sửa hoá đơn bằng hoá đơn điều chỉnh
  (`POST /api/v1/invoices/documents/{id}/adjust`) hay hoá đơn thay thế (`POST /api/v1/invoices/documents/{id}/replace`). Nháp hoá đơn tính vào ngày khác được tính lại khi lập. Hoá đơn điều chỉnh, thay thế giữ ngày thuế
  (thuế suất) của hoá đơn gốc. Bút toán sổ cái của đơn và hoá đơn ghi theo cùng ngày thuế. `autoxide doctor`
  cảnh báo khi vùng thuế đã nhập không khai `tax_date.time_zone`.
- Câu trả lời có `snapshot` (thuế suất và ID, phiên bản gói, cách làm tròn, `buyer_kind`, và các quy tắc của gói
  `rules` đã đổi thuế kèm căn cứ): lưu kèm chứng từ.
- Quy tắc `tax_date.time_zone` của Việt Nam dẫn NĐ 123/2020/NĐ-CP tới hết 30/6/2026 và NĐ 254/2026/NĐ-CP Điều 9 (thời
  điểm lập hoá đơn) từ 01/7/2026; múi giờ không đổi. Điều 9 khoản 5 (người bán không có phần mềm tự động được lập hoá
  đơn cho giao dịch ban đêm chậm nhất ngày làm việc tiếp theo) là hạn muộn nhất, không phải ngày khác: core tự lập hoá
  đơn nên gói không có quy tắc cho khoản này.
- **Huỷ hoá đơn điện tử đã gửi cơ quan thuế** bị cấm ở Việt Nam (quy tắc `einvoice.cancel_after_submission`): NĐ
  123/2020/NĐ-CP Điều 19 sửa bởi NĐ 70/2025/NĐ-CP tới hết 30/6/2026, rồi Thông tư 91/2026/TT-BTC Điều 10 theo NĐ
  254/2026/NĐ-CP — sửa hoá đơn bằng điều chỉnh hay thay thế (hoá đơn máy tính tiền chỉ thay thế). Kể cả hoá đơn có
  mã chưa gửi người mua: Điều 10 khoản 1 áp cho mọi hoá đơn đã cấp mã và không có cách huỷ.
- **Dòng hoá đơn: chế độ giá và thuế cố định.** Chứng từ có chế độ giá mặc định (`prices_include_tax`); một dòng
  có thể tự đặt chế độ của nó (`lines[].prices_include_tax`), nên một hoá đơn trộn được cả hai. Dòng của chứng từ bán
  có thể mang thuế module bán đã tính (`lines[].fixed_tax`, vd phí giao của đơn): được giữ khi thuế tính cho dòng theo
  ngày thuế của hoá đơn lớn hơn 0 và lệch không quá một đơn vị tiền nhỏ nhất, và tổng thuế cố định của mọi dòng như
  thế cùng thuế suất lệch tổng số tính được không quá một đơn vị; không thì dùng số tính được (thuế suất đã đổi từ
  lúc bán). Dòng miễn thuế, không chịu thuế hay 0% không bao giờ giữ thuế cố định. Dòng được tính thuế theo nhóm cùng chế độ giá, làm tròn một lần mỗi thuế suất trong nhóm; hoá đơn vẫn ghi
  mỗi dòng giá chưa thuế, thuế suất và tiền thuế (NĐ 123/2020/NĐ-CP Điều 10, sửa bởi NĐ 70/2025/NĐ-CP — cần đối chiếu
  văn bản gốc). Nhà cung cấp hoá đơn điện tử luôn nhận đơn giá **chưa thuế**: với dòng giá gồm thuế là tiền chưa thuế
  chia số lượng, làm tròn lên, phần dư (dưới một đơn vị tiền nhỏ nhất mỗi đơn vị số lượng) gửi là chiết khấu của dòng,
  nên tiền chưa thuế của dòng giữ đúng.

`POST /api/v1/tax/withholding` tính số sàn khấu trừ khi trả tiền cho người bán. Tool MCP: `tax.quote`,
`tax.rates`.

## Hồ sơ thuế

Mỗi nút tổ chức có thể có hồ sơ thuế — mã số thuế (10 hay 13 số, `0101234567-001` cho đơn vị phụ thuộc,
hay số định danh cá nhân 12 số), chế độ thuế, ngành nghề, doanh thu ước tính năm, tên pháp lý, địa chỉ:
`PUT /api/v1/tax/profiles/{org_id}` (`tax.profiles_manage` ở nút). Nút chưa có hồ sơ dùng hồ sơ của nút
cấp trên gần nhất. Chế độ thuế quyết định loại hoá đơn: `vat_credit` → hoá đơn GTGT; `vat_direct`,
`household` → hoá đơn bán hàng, không tách GTGT trên dòng; `exempt` → không thuế. Hộ kinh doanh có
doanh thu trên 1 tỷ đ/năm bán tại quầy dùng hoá đơn khởi tạo từ máy tính tiền tới hết 30/6/2026
(`TaxEngine::invoice_requirements`; NĐ 70/2025/NĐ-CP, với ngưỡng của NĐ 68/2026/NĐ-CP Điều 8 khoản 5 sửa bởi NĐ
141/2026/NĐ-CP từ 05/3/2026 — trước ngày đó là "từ 1 tỷ"). Từ 01/7/2026 NĐ 254/2026/NĐ-CP thay NĐ 123/2020 và NĐ
70/2025: hộ đó vẫn bắt buộc hoá đơn điện tử nhưng được chọn hoá đơn có mã của cơ quan thuế hay hoá đơn máy tính tiền
(Điều 6 khoản 1 điểm d), nên gói không còn buộc máy tính tiền (do AI rà 03/12/2026 trên bản Công báo).

Hộ kinh doanh theo NĐ 68/2026/NĐ-CP sửa bởi NĐ 141/2026/NĐ-CP (hiệu lực 01/01/2026; gói `vn` bản 5; do AI rà
03/12/2026 trên bản Công báo; từ Luật 09/2026/QH16 luật để Chính phủ đặt ngưỡng này): doanh thu tới 1 tỷ đ/năm (gồm đúng 1 tỷ) không nộp GTGT, TNCN
cho cả kỳ tính thuế 2026 (quy tắc `household.tax_free_revenue`, từ 01/01/2026, tính một lần cho cả hộ; thuế đã nộp
hay đã bị sàn khấu trừ được bù trừ, hoàn — core chưa làm phần này), và tới 1 tỷ đ không bắt buộc hoá đơn điện tử
(quy tắc `einvoice.not_required_below`, từ 05/3/2026; giá trị là 1 tỷ + 1 đ vì quy tắc so "nhỏ hơn"). Ngưỡng 500
triệu đ của gói bản 4 đã bị NĐ 141/2026 thay từ đầu năm. `TaxEngine::invoice_advice` đổi hồ sơ
thuế và các quy tắc này thành việc cần làm cho một lần bán; `orders` làm theo: không tự lập hoá đơn điện tử khi
không bắt buộc (người bán vẫn lập tay được), hoá đơn bán hàng cho người bán không theo phương pháp khấu trừ, hoá đơn
máy tính tiền khi bán tại quầy mà luật buộc, còn lại theo mặc định của nó (tại quầy → máy tính tiền, nơi khác →
`orders.invoice_kind`). Doanh thu chưa khai thì coi là bắt buộc.

## Đọc dữ liệu

`GET /api/v1/tax/jurisdictions`, `/categories`, `/rates?on=YYYY-MM-DD`, `/withholding-rates`, `/rules`,
`/packs` (`tax.read`).
