# Kho (`inventory`)

[English](INVENTORY.md)

Module `inventory` giữ tồn của mọi biến thể sản phẩm ở mọi kho hay cửa hàng của một khách. Mọi thay đổi vào một sổ
biến động chỉ thêm, và không bao giờ bán quá tồn, kể cả khi nhiều request đến cùng lúc, trên SQLite lẫn PostgreSQL.
Module khác dùng qua `autoxide_inventory::api`; API HTTP nằm dưới `/api/v1/inventory` (xem `docs/openapi.json`), tool
MCP tên `inventory.*`.

## Mô hình tồn

- **Kho** là nút tổ chức loại `warehouse` hay `store` (bước 34), hoặc nút gốc của khách (cửa hàng đơn lẻ giữ tồn ở
  đó). Nút loại khác trả `inventory.not_a_warehouse`.
- **Dòng tồn** là một biến thể ở một kho, giữ hai số:
  - `on_hand`: hàng đang nằm trong kho — luôn bằng tổng sổ biến động của dòng, không bao giờ dưới 0;
  - `available`: hàng còn bán được — `on_hand` trừ hàng đang giữ cho đơn. Có thể dưới 0 khi hàng ra khỏi kho mà
    tồn đã giữ hết (vd hàng hỏng) hay khi sản phẩm cho bán khi hết hàng.
  `reserved` (`on_hand − available`) được tính, không lưu.
- **Sổ biến động** (`GET /movements`) chỉ thêm: `receipt`, `sale`, `return`, `adjustment`, `count`, `transfer_out`,
  `transfer_in`, `expiry`, `supplier_return`. Sai thì sửa bằng một lần điều chỉnh mới.
- Số tồn chỉ đổi bằng một câu `UPDATE` có điều kiện (`rows::adjust`), không bao giờ đọc rồi ghi.

## Điều chỉnh tồn

`POST /adjustments` (`inventory.adjust`) đổi tồn ở một kho:

```json
{
  "org_id": "…kho…",
  "reference": "ADJ-2026-0042",
  "lines": [
    {"variant_id": "…", "quantity": -2, "reason_code": "damaged", "note": "Rơi vỡ"},
    {"variant_id": "…", "quantity": 50, "reason_code": "found",
     "unit_cost": {"amount": "120000", "currency": "VND"}}
  ]
}
```

- Mỗi dòng cần một lý do trong danh sách lý do `inventory.adjustment` của khách
  (`GET /api/v1/kernel/reasons/inventory.adjustment`); mã có sẵn: `damaged`, `lost`, `found`, `data_entry_fix`,
  `sample_use`, `expired`, `count_variance`. Khách đổi nhãn, thứ tự, tắt và thêm mã.
- `reference` giúp gọi lại an toàn: cùng mã và cùng nội dung trả lại lần điều chỉnh đã làm (`200`); cùng mã, khác
  nội dung là `reference_reused`.
- `on_hand` không bao giờ dưới 0 (`inventory.insufficient_stock`).
- Dòng dương có thể kèm `unit_cost` (vd tồn đầu kỳ); giá này cập nhật giá vốn bình quân.

## Giá vốn bình quân

Mỗi dòng tồn giữ giá vốn đơn vị bình quân gia quyền cho báo cáo lãi gộp: khi hàng có giá nhập vào,
`(tồn × giá cũ + số nhập × giá nhập) / (tồn + số nhập)`, làm tròn nửa lên xa số 0 về đơn vị nhỏ nhất của tiền tệ.
Không còn tồn thì giá vốn bằng giá nhập. Hàng vào không có giá (trả về, tìm thấy) giữ nguyên giá vốn. Giá vốn đổi thì
phát `inventory.cost_changed` (`catalog` dùng cho sàn giá).

## Điểm đặt hàng lại và cảnh báo

`PATCH /levels/{id}` (`inventory.settings.manage`) đặt `reorder_point`. `inventory.low_stock` phát một lần khi
`available` đi từ trên điểm đặt hàng lại xuống bằng hay dưới nó; `inventory.out_of_stock` khi đi từ trên 0 xuống 0
hay dưới. `GET /levels?below_reorder=true` và tool MCP `inventory.list_low_stock` liệt kê các dòng đó.

## Giữ chỗ (cho đơn hàng)

Module `orders` giữ hàng qua `autoxide_inventory::api::Inventory`:

1. `reserve` — giữ mọi dòng của đơn hoặc không gì, tới `expires_at` (tối đa `AUTOXIDE_INVENTORY_MAX_HOLD_HOURS`). Gọi
   lại cùng `order_id` và cùng nội dung trả lại chỗ giữ cũ; khác nội dung là `reference_reused`. Combo trừ từng thành
   phần; hàng số và dịch vụ được bỏ qua. Biến thể bán `backorder` hay `preorder` được giữ làm `available` âm
   (`backordered`).
2. `confirm` — đơn đã đặt: chỗ giữ không còn hạn.
3. `fulfil` — xuất một phần hay hết số đã giữ (`fulfilment_key` để gọi lại an toàn); ghi dòng sổ `sale`.
   Có module `orders` thì hàng rời kho khi tới tay người mua: `inventory` nghe `orders.fulfillment_delivered`
   (một lần giao; khoá `fulfillment:<id>`) và `orders.order_delivered` (khoá `order:<id>:delivered`), nên `on_hand`
   và `reserved` giảm, đơn thành `fulfilled`. Hàng đang trên đường vẫn giữ (đã trừ khỏi `available`). Mỗi dòng của
   event mang `delivered_quantity` — số đơn vị của dòng đã tới tay người mua tính tới lúc đó — và `inventory` xuất
   dòng **tới đúng** tổng đó, không quá phần còn giữ: event tới hai lần, tới muộn, sai thứ tự, hay sau khi đã xuất
   tay bằng `fulfil` lúc gửi kiện cũng không xuất thừa. Vì hàng đã đi rồi, đường này còn:
   - lấy lô đã quá hạn khi lô còn hạn không đủ (ghi cảnh báo trong log);
   - xuất cả đơn vị mà hệ thống đã tự trả chỗ giữ (hết hạn giữ, hay thanh toán lỗi — vd chuyển khoản tới sau khi
     hết hạn giữ): dòng `sale` trừ thẳng `on_hand` và `available`. Chỗ giữ do nhân viên trả
     (`POST /reservations/{id}/release`) hay do huỷ đơn thì không bao giờ xuất lại;
   - xuất hàng theo serial bằng các số serial đã ghi ở dòng đơn
     (`POST /api/v1/orders/{id}/lines/{line_id}/serials`), mỗi số ở đúng kho đang giữ số đó. Đơn vị chưa có số dùng
     được (chưa ghi, hay số không còn ở kho nào đang giữ dòng) vẫn giữ (ghi cảnh báo trong log) trong khi các dòng
     khác được xuất; ghi serial sau đó (`orders.line_serials_recorded`) sẽ xuất nốt.
   `fulfil` gọi tay không làm ba điều trên. Một event xuất trong một transaction: một dòng của nó bị từ chối (vd
   tồn đã hết) thì không dòng nào của event được xuất. Đơn đã giao mà không xuất được (không có chỗ giữ cho hàng
   theo dõi tồn, hay bị từ chối) thì `inventory` ghi cảnh báo kèm `code` của lỗi và đếm
   `inventory_delivery_unissued_total{reason="no_reservation"|"rejected"}`. Đối soát tay: trả chỗ giữ
   (`POST /api/v1/inventory/reservations/{id}/release`; chỗ giữ do nhân viên trả không bao giờ xuất lại, nên event
   sau của đơn — như ghi serial sau — không trừ kho lần hai), rồi ghi số đã bán bằng lệnh điều chỉnh
   (`POST /api/v1/inventory/adjustments`, số âm, lý do `data_entry_fix`).
   Nâng cấp từ bản trước 0.20.0: đơn đã giao trước bản đó giữ chỗ `confirmed` mãi (đơn vị vẫn `reserved`); xem mục
   "Hàng đã giao mà tồn không giảm" bên dưới.
4. `release` — trả phần chưa xuất (huỷ đơn, thanh toán lỗi…). Trả hai lần chỉ cộng lại một lần.
5. `restock` — nhập lại hàng trả về (`reference` như `return:<id>`); dòng không bán lại được chỉ được ghi nhận.

Chỗ giữ chưa xác nhận quá `expires_at` được job `inventory.expire_reservations` (mỗi phút) trả lại. Mỗi phần giữ trừ
tồn bằng một câu `UPDATE` có điều kiện, theo thứ tự cố định, nên 100 người cùng mua cái cuối chỉ đúng một người được.

### Hàng đã giao mà tồn không giảm

`inventory` áp event của đơn sau khi đơn đã đổi, nên khi một event không áp được thì đơn không bị lùi lại: người
vận hành đối soát tồn. Ba số đo báo việc đó (không có nhãn khách; dòng log cảnh báo mang `order_id`, tên event và
`code` của lỗi):

| Số đo | Nghĩa là |
| --- | --- |
| `inventory_delivery_unissued_total{reason}` | hàng đã giao nhưng không xuất kho (`no_reservation`, `rejected`) |
| `inventory_order_event_unapplied_total{event}` | event khác của đơn (xác nhận, huỷ, trả hàng, huỷ đặt trước) bị từ chối |
| `inventory_delivery_after_manual_release_total` | hàng giao sau khi nhân viên trả chỗ giữ: không xuất gì |

Luật cảnh báo `AutoxideStockNotIssued` trong
[`deploy/prometheus/autoxide-alerts.yml`](../deploy/prometheus/autoxide-alerts.yml) báo khi một trong ba số tăng.
Với mỗi đơn có trong log:

1. `GET /api/v1/inventory/reservations?order_id=<order_id>` và `GET /api/v1/orders/<order_id>` (đã giao gì, từng
   dòng).
2. Chỗ giữ vẫn `held` hay `confirmed` trong khi hàng đã giao: trả chỗ giữ
   (`POST /api/v1/inventory/reservations/{id}/release`), rồi ghi số đã giao bằng lệnh điều chỉnh
   (`POST /api/v1/inventory/adjustments`, số âm, lý do `data_entry_fix`) ở đúng kho đã giữ từng dòng.
3. Chỗ giữ đã do nhân viên trả (số đo thứ ba): tìm lệnh điều chỉnh
   (`GET /api/v1/inventory/movements?variant_id=<id>&kind=adjustment`); thiếu thì ghi. Nhân viên đã trả thì là
   xong, event sau của đơn không bao giờ trừ kho lần hai.
4. Không có chỗ giữ (`no_reservation`) cho hàng theo dõi tồn: chỉ ghi lệnh điều chỉnh.

Đơn đã giao trước bản 0.20.0 giữ chỗ `confirmed` mãi. Tìm bằng `GET /api/v1/orders?status=delivered` và
`?status=completed`, tra từng đơn như bước 1, rồi đối soát các đơn còn chỗ giữ `confirmed` như bước 2.

### Hàng đặt trước

Biến thể bán theo `preorder` giữ chỗ được trước khi có hàng. Khi biến thể có `preorder_limit` (khai ở `catalog`), tổng
đặt trước đang giữ và đã xác nhận không bao giờ vượt giới hạn, kể cả khi nhiều người đặt cùng lúc: người đặt thừa nhận
409 `inventory.preorder_sold_out`. Huỷ hoặc hết hạn đặt trước thì trả lại suất.

Khi hàng về kho có đơn đặt trước đang chờ (nhập hàng, chuyển kho, trả về, điều chỉnh tăng), job
`inventory.allocate_preorders` chia hàng rảnh cho các dòng đặt trước **theo thứ tự đặt** và phát
`inventory.preorder_allocated` cho từng dòng (`quantity` lần này, `allocated_quantity` cộng dồn) để `orders` chuyển đơn
sang bước tiếp. Chạy lại job không bao giờ chia hai lần.

Quản trị xem chỗ giữ bằng `GET /reservations` (`inventory.reservations.read`) và gỡ chỗ bị kẹt bằng
`POST /reservations/{id}/release` (`inventory.adjust`; ghi lại người gỡ).

Module `inventory` cũng nghe `orders.order_confirmed`, `orders.order_cancelled` và `orders.return_received` (khi
đã cài module `orders`) và chạy đúng các hàm đó, nên event đến trước hay sau lời gọi trực tiếp, hay đến hai lần, chỉ
đổi tồn một lần. Module cũng nghe `orders.preorder_cancelled`: chỉ trả các dòng đặt trước bị huỷ của một đơn vẫn
còn hiệu lực (tồn và suất đặt trước của các dòng đó trở lại; phần còn lại của đơn vẫn được giữ), mỗi event đúng một
lần kể cả khi được giao lại.

## Chọn kho

`PUT /sources/{cửa hàng}` khai các kho phục vụ một cửa hàng hay kênh, theo `priority`; không khai thì cửa hàng bán tồn
của chính nó. `PUT /settings/{cửa hàng}`:

- `prefer_nearby` — kho cùng tỉnh với người mua trước (tỉnh lấy từ hồ sơ công khai của nút ở module `organizations`);
- `allow_split` — chia đơn cho nhiều kho khi không kho nào đủ mọi dòng (mặc định tắt: một đơn một kho).

Giữ chỗ thử trước một kho đủ mọi dòng; không có kho ứng viên nào thì trả `inventory.no_source`, không đủ hàng thì
`inventory.insufficient_stock` nêu từng dòng.

## Chuyển kho

`POST /transfers` (`inventory.transfer` ở kho gửi) tạo phiếu nháp có số như `CK-2026-000001`.
`POST /transfers/{id}/ship` lấy hàng khỏi kho gửi (chỉ hàng chưa giữ cho đơn) và cộng vào `incoming` của kho nhận;
`POST /transfers/{id}/receive` (ở kho nhận) nhận hết hay một phần — giá vốn bình quân của kho nhận dùng giá vốn của kho
gửi lúc gửi. `close` bỏ phần không tới; `cancel` cho phiếu nháp. Tool MCP `inventory.create_transfer`,
`inventory.receive_transfer`.

## Kiểm kê

`POST /counts` (`inventory.count`) mở phiếu kiểm kê (`KK-…`) cho một kho; `PUT /counts/{id}/lines` hay
`POST /counts/{id}/import` (CSV có `sku`, `counted`, `reason_code` tuỳ chọn) ghi số đếm. Mỗi dòng giữ `on_hand` lúc đếm
dòng đó, nên vẫn bán được trong lúc kiểm. `POST /counts/{id}/apply` (`inventory.adjust`) ghi mỗi chênh lệch
`counted − expected_at_count` thành dòng sổ `count` kèm lý do (mặc định `count_variance`).

## Lô, hạn dùng và số serial

Bật theo sản phẩm ở `catalog` (`lot_tracked`, `serial_tracked`).

- Thêm hàng của biến thể theo dõi lô cần `lot_code` (và `expires_on`). Giữ chỗ ở mức dòng tồn; lô chọn lúc hàng ra: lô
  được nêu, không thì lô hết hạn trước, rồi tới hàng không gắn lô — không bao giờ lấy lô đã hết hạn
  (`inventory.lot_unavailable`).
- `GET /lots?expiry_state=ok|expiring|expired`: `expiring` là trong số ngày của cài đặt theo nút
  `inventory.expiring_days` (mặc định 30). Job hằng ngày trừ lô quá hạn khỏi tồn (dòng sổ `expiry`, event
  `inventory.lot_expired`).
- Biến thể theo dõi serial cần đúng một số serial cho mỗi đơn vị khi thêm, xuất (`FulfilLine::serials`), điều chỉnh
  giảm hay chuyển kho; một serial chỉ bán được một lần, kể cả khi hai lần xuất chạy cùng lúc.
- Chuyển kho mang theo lô và serial: kho nhận có cùng mã lô và hạn dùng.

## Nhập hàng

- `POST /suppliers` (`inventory.purchasing.manage`): nhà cung cấp thuộc một nút mua hàng; `GET /suppliers` có `payable`
  — nút đó đang nợ từng nhà cung cấp bao nhiêu, đọc từ module `ledger` (không có thì vắng). Công nợ giữ theo `currency`
  của nhà cung cấp: đơn mua, phiếu nhập và phiếu trả bằng tiền khác bị từ chối (`inventory.supplier_currency_mismatch`),
  phiếu nhập theo đơn mua phải cùng tiền của đơn (`inventory.purchase_order_currency_mismatch`), và nhà cung cấp đã có
  chứng từ thì không đổi được tiền tệ (`inventory.supplier_currency_locked`) — mỗi loại tiền một nhà cung cấp.
- Đơn đặt hàng (`PO-…`): nháp → `POST /purchase-orders/{id}/order` (hàng tính vào `incoming`) → phiếu nhập, nhận từng
  phần → `close` (phần không về rời `incoming`) hay `cancel`.
- `POST /receipts` (`inventory.receive`, `PN-…`): theo đơn đặt hàng (không quá số đặt) hay nhập thẳng; mỗi dòng cập nhật
  giá vốn bình quân và có thể kèm lô, serial. Có nhà cung cấp và module `ledger` thì một job ghi Nợ `inventory.stock` /
  Có `payable.supplier` đúng một lần (`ledger_status`: `pending`, `posted`, `failed` — ghi lại bằng
  `POST /receipts/{id}/retry-ledger` — hay `not_applicable`). Tool MCP `inventory.create_receipt`.
- `POST /supplier-returns` (`TH-…`): trả hàng cho nhà cung cấp theo giá vốn bình quân hiện tại (hay giá nêu); bút toán
  được đảo lại.

## Tình trạng hàng công khai

`GET /api/v1/inventory/public/availability?variant_ids=<id>,<id>&store_id=<nút>` không cần đăng nhập. Với mỗi biến thể
(1 đến 100 mỗi lần) và cửa hàng, trả một mức:

| Mức | Nghĩa |
|---|---|
| `in_stock` | Đủ bán; không bao giờ hiện số |
| `low` | Còn dưới `AUTOXIDE_INVENTORY_PUBLIC_LOW_THRESHOLD` (5); `quantity` cho biết còn bao nhiêu |
| `out` | Hiện không còn để bán |
| `preorder` | Chưa có hàng, bán theo `preorder` |

Cửa hàng bán từ các kho nguồn của nó (hay tồn của chính nó): bật `allow_split` thì cộng các kho, không thì lấy kho nhiều
nhất, như khi giữ chỗ. Combo tính số bộ ráp được từ thành phần; biến thể không theo dõi tồn luôn `in_stock`. Biến thể
không có hay đang ẩn bị bỏ qua. Bỏ `store_id` thì liệt kê mọi cửa hàng nhận hàng tại chỗ. Câu trả lời đổi ngay khi có
giữ chỗ; có `ETag` (gửi lại trong `If-None-Match` để nhận 304) và `Cache-Control: public, max-age=5`. Module `catalog`
lọc "còn hàng ở cửa hàng X" bằng cùng cách tính (`Inventory::in_stock_at`).

## Báo khi có hàng lại

Người mua xin được báo khi một món có lại ở cửa hàng (cần module `notifications`):

1. `POST /api/v1/inventory/public/restock-alerts` với `variant_id`, `store_id` (bỏ đi cho cửa hàng online), `email`
   hoặc `phone`, và `consent: true` (kèm `consent_text` đã hiện, giữ làm bằng chứng). Khách chưa đăng nhập gửi
   `form_token` lấy từ `GET /api/v1/antispam/token?scope=inventory:restock_alerts`. Người mua đã đăng nhập có thể không
   nêu liên lạc: báo vào tài khoản ngay. Câu trả lời luôn là cùng một `202`.
2. Khách vãng lai nhận tin có link tới trang `AUTOXIDE_INVENTORY_RESTOCK_CONFIRM_URL` của bạn (`{token}` được thay);
   trang gửi token về `POST /api/v1/inventory/public/restock-alerts/confirm`.
3. Khi cửa hàng bán được món đó trở lại, mỗi đăng ký đã xác nhận nhận **một** tin (`inventory.back_in_stock`) cho mỗi
   lần có hàng lại, không bao giờ hai lần cho cùng một đợt. Mỗi tin lại có link tới trang; gửi token của nó về
   `POST /api/v1/inventory/public/restock-alerts/stop` để dừng.

Tin là tin giao dịch (người nhận tự xin và đã xác nhận, không quảng cáo). Module `customers` hỏi
`Inventory::restock_alerts_of` để không báo trùng cho người mua cùng một món.

## Kiểm số liệu

`autoxide task inventory.verify_levels [tenant=<slug>] [org_id=<nút>]` so mọi dòng tồn với sổ và chỗ giữ của nó,
chỉ báo, không sửa. `autoxide doctor` chạy cùng phép kiểm trên mẫu 1.000 dòng mỗi khách.

## Permission

| Permission | Cho phép |
|---|---|
| `inventory.read` | Xem dòng tồn, sổ, lô, giá trị tồn |
| `inventory.adjust` | Điều chỉnh, áp dụng kiểm kê, gỡ chỗ giữ bị kẹt |
| `inventory.receive` | Phiếu nhập |
| `inventory.transfer` | Gửi và nhận phiếu chuyển kho |
| `inventory.count` | Kiểm kê |
| `inventory.reservations.read` | Chỗ giữ hàng của đơn |
| `inventory.settings.manage` | Điểm đặt hàng lại, kho phục vụ, cài đặt cửa hàng |
| `inventory.purchasing.read` / `.manage` | Nhà cung cấp, đơn đặt hàng, trả hàng nhà cung cấp |

Mọi permission theo nút tổ chức: người có grant `unit` ở kho A chỉ thấy và đổi kho A.

## Gói

Hạn mức `inventory.warehouses` (số nút giữ tồn); tính năng `inventory.multi_warehouse`, `inventory.transfers`,
`inventory.lots`, `inventory.serials`, `inventory.purchasing`.

## Cấu hình

| Biến | Mặc định | Nghĩa |
|---|---|---|
| `AUTOXIDE_INVENTORY_MAX_HOLD_HOURS` | `72` | Thời gian giữ hàng dài nhất của đơn chưa trả tiền |
| `AUTOXIDE_INVENTORY_EXPIRE_BATCH` | `200` | Số chỗ giữ quá hạn trả mỗi lần chạy job |
| `AUTOXIDE_INVENTORY_MAX_LINES_PER_RESERVATION` | `200` | Số dòng mỗi chỗ giữ |
| `AUTOXIDE_INVENTORY_PUBLIC_LOW_THRESHOLD` | `5` | Dưới số này tình trạng công khai là `low` |
| `AUTOXIDE_INVENTORY_RESTOCK_CONFIRM_URL` | — | Trang của website cho link báo có hàng lại, có `{token}` |
