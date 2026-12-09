# Tuân thủ pháp luật (Việt Nam)

[English](COMPLIANCE.md)

Module `compliance` giúp một khách chạy website thương mại tại Việt Nam mà không bỏ sót các nghĩa vụ pháp lý
nền. Module luôn bật (không bán theo gói). Mọi điểm luật hay đổi — danh mục hồ sơ, thời hạn, miền logo được
chấp nhận — là **dữ liệu có ngày hiệu lực** (quy tắc trong `modules/compliance/rules/vn.json`, nhập vào
database), không phải code.

> **Không phải tư vấn pháp lý.** Quy tắc, danh sách kiểm và mẫu đi kèm được viết từ nguồn thứ cấp. Mục nào
> cũng ghi `needs_legal_review: true`: hãy đối chiếu văn bản gốc, cùng người có chuyên môn pháp lý, trước khi
> dựa vào.

Module gồm:

| Phần | Endpoint (dưới `/api/v1/compliance`) |
| --- | --- |
| Định danh (KYC) người bán, người livestream, người tiếp thị liên kết — hồ sơ, xác thực và cổng `KycGate`; trên sàn, `catalog` chặn mở bán hàng của người bán chưa định danh (xem dưới) | `/kyc/…`, `/me/kyc…` |
| Xác thực tài khoản đăng nội dung (số điện thoại / định danh) | `/me/verification`, `/me/phone-verifications…` |
| Văn bản pháp lý có phiên bản và bằng chứng chấp nhận | `/documents…`, `/me/acceptances`, `/public/documents/{kind}` |
| Sổ đồng ý | `/me/consents` |
| **Dữ liệu cá nhân**: mục đích và căn cứ xử lý, thời hạn lưu, sổ hoạt động xử lý, nơi lưu dữ liệu | `/purposes…`, `/retention`, `/processing-register`, `/residency`, `/public/purposes` |
| **Sự cố dữ liệu cá nhân** (72 giờ) và **yêu cầu của chủ thể dữ liệu** qua kênh khác | `/incidents…`, `/subject-requests…` |
| **Mã theo dõi quảng cáo và đồng ý cookie** | `/tracking-tags…`, `/cookie-settings/{org_id}`, `/public/consent-config`, `/public/cookie-consents` |
| **Báo vi phạm** (sở hữu trí tuệ, hàng giả) và **khiếu nại của người tiêu dùng**, cung cấp thông tin cho cơ quan | `/cases…`, `/respondent/cases`, `/disclosures`, `/public/reports`, `/public/complaints`, `/public/cases/{id}` |
| Quy tắc pháp lý có ngày hiệu lực, chính sách của khách | `/rules`, `/policies…` |
| **Hồ sơ pháp lý website và Bộ Công Thương** | `/legal-profiles…`, `/websites…`, `/public/badge`, `/public/owner` |

Hướng dẫn này nói về thủ tục với Bộ Công Thương cùng mẫu trang bắt buộc của `content`, rồi dữ liệu cá nhân
(kèm sổ tay sự cố 72 giờ), báo vi phạm cùng khiếu nại của người tiêu dùng, và mã theo dõi quảng cáo với
đồng ý cookie.

## Thủ tục với Bộ Công Thương

Pháp luật Việt Nam (từ 01/7/2026 là Luật Thương mại điện tử 122/2025/QH15 và NĐ 248/2026/NĐ-CP, thay NĐ
52/2013/NĐ-CP và NĐ 85/2021/NĐ-CP; trước đó là hai nghị định này — đối chiếu văn bản gốc) yêu cầu các mục dưới
đây. Quy tắc `moit.checklist.*` phiên bản 3 áp dụng từ 01/7/2026. Website đã thông báo hay đăng ký trước ngày đó
tiếp tục hoạt động theo nội dung đã xác nhận đến hết 30/6/2027 và phải sửa đổi, bổ sung hồ sơ theo nghị định mới
trong thời gian đó (NĐ 248/2026 Điều 53); xác thực điện tử người bán, người livestream áp dụng từ 01/01/2027
(Điều 52). Website bán hàng thông báo, UBND cấp tỉnh xác nhận (Điều 23–24); sàn hay trung gian đăng ký với Bộ Công
Thương (Điều 25); cả hai nộp trên Hệ thống quản lý hoạt động thương mại điện tử online.gov.vn (Điều 45). Mẫu logo
sau nghị định chưa xác nhận. Các điểm này do AI rà từ bản toàn văn đăng lại, chưa đối chiếu công báo — cần đối
chiếu văn bản gốc / người có chuyên môn pháp lý.

- **website bán hàng** (bạn bán hàng của mình) phải **thông báo** với Bộ — sau đó gắn logo xanh "Đã thông
  báo Bộ Công Thương";
- **sàn hay trung gian** (người khác bán qua bạn) phải **đăng ký** — logo đỏ "Đã đăng ký Bộ Công Thương";
  hồ sơ có đề án cung cấp dịch vụ và quy chế quản lý hoạt động;
- website công khai thông tin chủ sở hữu và các chính sách (điều kiện giao dịch chung, vận chuyển, thanh
  toán, đổi trả, kiểm hàng, bảo vệ dữ liệu cá nhân, khiếu nại);
- nếu dùng thuật toán xếp hạng, gợi ý hiển thị: công khai các tiêu chí chính (Điều 11); nếu có tích điểm: công
  khai cách hình thành, sử dụng, tỉ lệ và giới hạn quy đổi — điểm không quy đổi rút tiền mặt (Điều 10 khoản 3);
- báo cáo kết quả hoạt động năm trước trên online.gov.vn trước ngày 15/02 hằng năm (Điều 22 khoản 1); nền tảng số
  lớn có đặt hàng trực tuyến còn báo cáo tháng, trước ngày 15 hằng tháng (Điều 22 khoản 2).

Autoxide không dựng tính năng xếp hạng hay điểm thưởng; đây là mục kiểm `manual` có `hint`.

Con người nộp hồ sơ trên [online.gov.vn](https://online.gov.vn); không có API công khai. Autoxide giữ dữ liệu,
báo còn thiếu gì, soạn nháp bộ hồ sơ và hiện logo khi bạn ghi kết quả.

### 1. Hồ sơ pháp lý của chủ sở hữu

Mỗi nút tổ chức một hồ sơ. Hồ sơ của chính khách thuộc nút gốc (bỏ `org_id`); người bán trên sàn có hồ sơ ở
nút của mình. Website dùng hồ sơ của nút của nó, hoặc của nút cấp trên gần nhất có hồ sơ.

```http
POST /api/v1/compliance/legal-profiles
{
  "entity_type": "organization",
  "legal_name": "Cong ty TNHH Vi Du",
  "tax_code": "0101234567",
  "registration_number": "0101234567",
  "registration_issued_on": "2020-01-02",
  "registration_issued_by": "Phong Dang ky kinh doanh Ha Noi",
  "address": {"country": "VN", "province_code": "01", "commune_code": "00004", "line": "12 Trang Tien"},
  "representative_name": "Nguyen Van A",
  "phone": "024 1234 5678",
  "email": "lienhe@shop.example"
}
```

- `entity_type`: `individual`, `household_business` hoặc `organization`.
- Địa chỉ được kiểm theo danh mục đơn vị hành chính của module `address` (nhập trước:
  `autoxide task address.import`).
- `PATCH /legal-profiles/{id}` sửa một số trường (`""` xoá một trường chữ, `null` xoá `address`); gửi
  `If-Match` với `ETag` đã đọc.
- `kyc_profile_id` gắn hồ sơ định danh của chủ sở hữu; danh sách kiểm của sàn cần nó ở trạng thái `verified`.

Permission: `compliance.legal.read`, `compliance.legal.manage`. Cả hai có phạm vi: nhân sự của người bán chỉ
xem và sửa hồ sơ, website của nút mình.

### 2. Website

```http
POST /api/v1/compliance/websites
{"domain": "shop.example", "kind": "sales"}
```

- `kind`: `sales` (thông báo) hoặc `platform` (đăng ký). Đổi `kind` sau này thì thủ tục làm lại từ đầu.
- `channel`: `website` (mặc định) hoặc `mobile_app`.
- `org_id`: nút của website (vd cửa hàng riêng của một người bán); bỏ trống là cả khách.

### 3. Trang bắt buộc

Soạn từng trang trong `content` — mẫu ở mục sau cho sẵn nội dung khởi đầu — đăng trang, rồi gắn vào website:

```http
PUT /api/v1/compliance/websites/{id}/pages/return_policy
{"entry_id": "<id của trang trong content>"}
```

Loại trang: `owner_info`, `privacy_policy`, `return_policy`, `shipping_policy`, `payment_policy`,
`inspection_policy`, `complaint_policy`, `terms_of_use`, `general_conditions`, và với sàn thêm
`platform_rules`, `seller_agreement`. Trang đã gắn chỉ được tính khi đã đăng.

### 4. Danh sách kiểm

`GET /api/v1/compliance/websites/{id}/checklist` (MCP `compliance.website_checklist`) liệt kê mọi mục của quy
tắc `moit.checklist.sales` hoặc `moit.checklist.platform` đang hiệu lực, mỗi mục có `status`:

| Trạng thái | Nghĩa |
| --- | --- |
| `met` | Đã xong. |
| `missing` | Cần làm; `hint` nói endpoint cần gọi. |
| `unknown` | Autoxide chưa trả lời được (vd chưa module nào trả lời "trang sản phẩm hiện người bán") — tự kiểm. |
| `manual` | Luôn do người kiểm (vd tài khoản của bạn trên online.gov.vn, báo cáo năm); `hint` nói việc gì, hạn nào. |

Mỗi mục kèm `legal_basis`. Khi quy định đổi, nhân sự nền tảng nhập phiên bản quy tắc mới
(`POST /api/v1/compliance/rules`) và danh sách kiểm đổi theo — không cần nâng cấp.

**Bán trước khi xong thủ tục** được hiện là "bắt buộc theo luật" (`selling_before_done: "label"`), không bị
chặn: các nguồn tìm được coi đó là vi phạm hành chính bị phạt tiền, không phải lệnh cấm giao dịch. Hãy đối
chiếu với người có chuyên môn pháp lý.

### 5. Bộ hồ sơ

`GET /api/v1/compliance/websites/{id}/dossier` (MCP `compliance.website_dossier`) trả về, điền từ dữ liệu của
bạn:

- `form`: các trường tờ khai (chủ sở hữu, website, định danh, trang đã gắn kèm URL đầy đủ, đầu mối khiếu nại);
- `documents`: bản nháp Markdown tiếng Việt — thông tin khai báo; với sàn thêm nháp đề án cung cấp dịch vụ và
  nháp quy chế quản lý hoạt động;
- `checklist` và `disclaimer`.

Hoàn thiện và duyệt bản nháp cùng người có chuyên môn pháp lý, rồi nộp trên online.gov.vn.

### 6. Trạng thái và logo

Ghi từng bước bằng tay:

```http
POST /api/v1/compliance/websites/{id}/status
{"status": "submitted", "reference": "HS-001"}
```

Trạng thái: `not_submitted`, `submitted`, `needs_supplement`, `notified` (website bán hàng), `registered`
(sàn), `rejected`, `revoked`. Với `notified` / `registered`, dán đoạn mã logo Bộ cấp vào `snippet` (hoặc gửi
`link_url` và `image_url`). Chỉ nhận một link tới `online.gov.vn` bọc một ảnh từ `online.gov.vn` — script,
thuộc tính sự kiện, style hay miền khác trả `compliance.logo_snippet_invalid` (422). Đoạn mã không bao giờ
được lưu hay trả lại nguyên văn: Autoxide giữ hai địa chỉ và dựng lại đoạn mã sạch.

### 7. Cho giao diện (công khai, không cần đăng nhập)

| Endpoint | Trả về |
| --- | --- |
| `GET /api/v1/compliance/public/badge` | Logo của website đang xem: `color` (`blue` / `red`), `link_url`, `image_url`, `alt`, `snippet` dựng sẵn. 404 khi website chưa có logo. |
| `GET /api/v1/compliance/public/owner` | Thông tin chủ sở hữu cho chân trang. 404 khi chưa có hồ sơ pháp lý. |

Website được tìm theo `?domain=`, rồi tên miền của request, rồi website của nút đang xem (`?site=<id nút>` hay
tên miền gắn với nút). Cả hai gửi `ETag`; gửi lại trong `If-None-Match` để nhận `304`.

### 8. `autoxide doctor`

Bước kiểm `compliance.moit_readiness` cảnh báo (không bao giờ báo hỏng) khi chưa website nào có hồ sơ pháp lý,
hoặc website chưa nộp còn thiếu mục trong danh sách kiểm — kèm địa chỉ danh sách kiểm của từng website.

## Mẫu trang bắt buộc (`content`)

Module `content` có sẵn nội dung khởi đầu cho các trang bắt buộc, tiếng Anh và tiếng Việt:

```http
GET  /api/v1/content/templates
POST /api/v1/content/templates/{key}/drafts
{"locale": "vi", "variables": {"policy": {"return_days": 7}}}
```

- Khoá: `owner_info`, `privacy_policy`, `return_policy`, `shipping_policy`, `payment_policy`,
  `inspection_policy`, `complaint_policy`, `terms_of_use`, `general_conditions`; với sàn thêm
  `platform_rules`, `seller_agreement`, `seller_info`.
- Bản nháp được điền bằng hồ sơ pháp lý của nút (`owner.*`, `contact.*`, đọc từ `compliance`), rồi bằng
  `variables` bạn gửi (giá trị gửi thắng). Mọi giá trị chỉ vào phần chữ — không bao giờ thêm được thẻ. Còn
  thiếu biến bắt buộc thì trả `content.template_variables_missing` (422) liệt kê đủ một lần.
- Kết quả là trang **nháp** (`content.write`); duyệt, đăng, rồi gắn vào website.
- Mẫu nào cũng mở đầu bằng "Nội dung mẫu — cần người có chuyên môn pháp lý duyệt trước khi dùng".

## Dữ liệu cá nhân

Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15 và Nghị định 356/2025/NĐ-CP (hiệu lực từ 01/01/2026 — đối chiếu văn
bản gốc cùng người có chuyên môn pháp lý). Mỗi khách là bên kiểm soát dữ liệu của chính mình.

### Mục đích và căn cứ xử lý

`GET /purposes` (`compliance.privacy.read`) liệt kê mục đích xử lý: mặc định của quy tắc
`privacy.default_purposes` (`service`, `marketing`, `analytics`, `legal`) gộp với mục đích riêng của khách.
`POST /purposes` thêm, `PATCH /purposes/{key}` sửa (sửa mục mặc định thì lưu bản của khách) — cả hai cần
`compliance.privacy.manage`. Mỗi mục đích có `category`, `legal_basis` (`consent`, `contract`,
`legal_obligation`, `vital_interest`, `public_interest`), loại dữ liệu, bên nhận (tên, nước) và mô tả theo
ngôn ngữ. `GET /public/purposes` (không cần đăng nhập) liệt kê mục đích đang dùng cho thông báo về quyền riêng
tư; nhà cung cấp mã theo dõi đang bật hiện ở đó như bên nhận, kèm nước nhận dữ liệu.

### Thời hạn lưu

Mỗi module khai dữ liệu cá nhân nó giữ và giữ bao lâu (`Manifest::retention`, đọc từ cấu hình của module). `GET
/retention` liệt kê, mỗi mục so với quy tắc `privacy.retention_limits`: `ok`, `exceeds_limit` hay
`forever_not_allowed` (chỉ `accounting` — bằng chứng luật buộc giữ — được giữ mãi). Giới hạn đi kèm là mặc định
thận trọng, không phải con số của luật. `autoxide doctor` cảnh báo (`compliance.retention`) khi có mục không
`ok`; hạ cấu hình ghi ở `setting`.

Mỗi mục còn có loại (`basic`, `sensitive`, `security`, `accounting`). NĐ 356/2025/NĐ-CP Điều 4 xếp vào dữ liệu
**nhạy cảm** lịch sử hoạt động trực tuyến gắn với một người, vị trí qua dịch vụ định vị và dữ liệu tài khoản, thẻ
ngân hàng, nên `analytics.events` là `sensitive`: khi người dùng đồng ý riêng `analytics.personal`, sự kiện gắn tài
khoản của họ. Xử lý dữ liệu nhạy cảm làm mất các miễn trừ của doanh nghiệp nhỏ (Nghị định Điều 41): nếu dựa vào
miễn trừ đó thì đừng xin đồng ý này (nguồn thứ cấp, do AI đọc ngày 04/12/2026 — cần đối chiếu văn bản gốc).

### Sổ hoạt động xử lý

`GET /processing-register` trả mục đích, căn cứ, loại dữ liệu, bên nhận, thời hạn lưu và nơi lưu dữ liệu — đầu
vào cho hồ sơ đánh giá tác động xử lý dữ liệu cá nhân; mẫu hồ sơ chính thức cần người có chuyên môn pháp lý.

### Chưa làm (trước 1.0)

Phát hiện của đợt rà pháp lý vòng 1 (AI thực hiện, không phải ý kiến pháp lý; `docs/legal/review-2026-11-r1/`) mà core
chưa xử lý. Trong lúc chờ, người triển khai tự bù:

- **Định danh người bán trước khi bán.** Quy tắc `kyc.required_activities` đòi người bán, người livestream, người tiếp
  thị liên kết đã định danh (Luật Thương mại điện tử 122/2025/QH15; NĐ 248/2026/NĐ-CP Điều 18, định danh điện tử
  người bán từ 01/01/2027 — cần đối chiếu văn bản gốc). Khi khách là sàn (`kernel.business_model = marketplace`),
  `catalog` hỏi `KycGate` trước khi sản phẩm của người bán (nút bất kỳ không phải nút gốc của khách) chuyển `active`.
  Người bán là nút sở hữu hay một nút phía trên nó, dưới nút gốc (sàn → người bán → cửa hàng): một nút trong chuỗi
  đã định danh là đủ. Người bán chưa định danh nhận `compliance.kyc_required` (403); hàng của nút gốc và khách tự bán
  hàng của mình không bị hỏi. Module `compliance` bị tắt (vd `AUTOXIDE_MODULES=official,-compliance`) thì không kiểm
  được định danh, nên trên sàn hàng của người bán không mở bán được (`catalog.seller_verification_unavailable`, 403).
  Hàng đang bán được kiểm lại: khi định danh của người bán hết hạn hay bị thu hồi (`compliance.kyc_expired`,
  `compliance.kyc_revoked`), khi một nút đổi chỗ trong cây, và mỗi ngày (job `catalog.seller_kyc_sweep`: khách vừa
  thành sàn, quy tắc bắt đầu áp dụng). Hàng của người bán không còn qua được chuyển `inactive` (event
  `catalog.product_status_changed`); định danh lại xong người bán tự mở bán lại. Sàn cho mỗi người bán một khách con
  thay vì một nút thì không được kiểm theo cách này: mỗi khách con tự bán hàng của mình. Từ 01/01/2027 (quy tắc
  `kyc.required_activities` phiên bản 2) người bán còn phải có trong hồ sơ các mục Điều 18 mới được bán — cá nhân:
  ngày sinh (họ tên và số định danh đã có); tổ chức, hộ kinh doanh: trụ sở và người đại diện theo pháp luật; hộ chiếu
  còn hạn ít nhất 6 tháng tính từ ngày xác thực, kèm nước cấp. Thiếu mục thì nhận `compliance.kyc_required` với
  `profile_status` là `incomplete` và tên mục thiếu ở `missing`. Nhà cung cấp eKYC trả các mục này, hay người duyệt
  ghi bằng `PUT /api/v1/compliance/kyc/profiles/{id}/details` (`compliance.kyc.review`); hồ sơ không còn hiệu lực
  sau ngày hết hạn của giấy tờ. **Trước 01/01/2027**, trên sàn: chưa nhà cung cấp eKYC đi kèm nào trả các mục này,
  nên người bán định danh từ trước thiếu mục và job quét hằng ngày sẽ dừng hàng của họ từ ngày đó — cho người duyệt
  ghi mục trước (liệt kê hồ sơ đã định danh bằng `GET /api/v1/compliance/kyc/profiles?status=verified` và xem các
  trường mới). Còn mở: luồng livestream và tiếp thị liên kết (chưa có module). Cần đối chiếu văn
  bản gốc trước khi dựa vào.
- **Dữ liệu cá nhân của trẻ em.** Luật 91/2025/QH15 Điều 24 có quy định riêng cho trẻ em (dưới 16 tuổi, Luật Trẻ em
  2016): người đại diện theo pháp luật thực hiện quyền của chủ thể dữ liệu thay trẻ; công bố, tiết lộ đời sống riêng
  tư, bí mật cá nhân của trẻ từ đủ 7 tuổi cần đồng ý của cả trẻ và người đại diện (nguồn thứ cấp, do AI đọc ngày
  04/12/2026 — cần đối chiếu văn bản gốc). Core không có ngày
  sinh, kiểm tuổi hay đồng ý của người giám hộ: dịch vụ hướng tới trẻ em phải tự thu và lưu đồng ý của người giám hộ.
  Sau 1.0: cấu hình theo khách, tự khai tuổi khi đăng ký và sổ đồng ý ghi người đồng ý thay.
- **Dữ liệu gửi ra nước ngoài qua nhà cung cấp.** Gửi dữ liệu cá nhân thu ở Việt Nam cho bên ở nước ngoài — lưu trên
  dịch vụ đám mây của nhà cung cấp nước ngoài, cho công ty ở nước ngoài, cho nền tảng ở nước ngoài xử lý tiếp — là
  chuyển dữ liệu xuyên biên giới (Luật 91/2025/QH15 Điều 20; NĐ 356/2025/NĐ-CP Điều 17; do AI rà 08/12/2026, xem
  `docs/legal/g22-children-and-transfer.md`). Khách lập hồ sơ đánh giá tác động (Mẫu 09, hợp đồng chuyển giao, chính
  sách) và gửi kèm Mẫu 01a cho Cơ quan chuyên trách bảo vệ dữ liệu cá nhân thuộc Bộ Công an trong 60 ngày kể từ lần
  chuyển đầu, làm một lần cho suốt thời gian hoạt động; cập nhật bằng Mẫu 03a 6 tháng một lần khi thêm hay đổi mục
  đích, bên xử lý, trong 10 ngày khi tổ chức lại hay đổi ngành nghề (NĐ 356 Điều 18, 20, sửa bởi NĐ 392/2026/NĐ-CP từ
  15/11/2026: cơ quan trả kết quả trong 11 ngày làm việc). Doanh nghiệp nhỏ, khởi nghiệp, hộ kinh doanh vẫn phải nộp lần
  đầu (Luật Điều 38, Nghị định Điều 41 chỉ miễn hồ sơ đánh giá tác động xử lý, việc cập nhật và nhân sự bảo vệ dữ
  liệu). Việc cập nhật 6 tháng (Luật Điều 22) thì tuỳ quy mô: hộ kinh doanh và doanh nghiệp siêu nhỏ không phải làm;
  doanh nghiệp nhỏ và khởi nghiệp được chọn không làm tới hết 31/12/2030 (Luật Điều 38 khoản 2–3). Hai khoản miễn
  này không áp cho doanh nghiệp kinh doanh dịch vụ xử lý dữ liệu hay trực tiếp xử lý dữ liệu nhạy cảm, bất kể số
  người; Luật còn loại trừ xử lý dữ liệu của "số lượng lớn" chủ thể, mà Nghị định Điều 41 định là từ 100.000 chủ thể
  trở lên, tính luỹ kế trên tổng dữ liệu đã xử lý. Máy chủ không biết quy mô của khách nên doctor nhắc mốc cập nhật cho
  mọi khách và nói rõ điều đó; khách thuộc diện miễn thì bỏ qua lời nhắc (do AI rà 09/12/2026 theo văn bản Luật và
  Nghị định). Ngoại lệ: cơ quan nhà nước, dữ liệu người lao động của chính tổ chức trên điện toán đám mây, chủ thể tự
  chuyển dữ liệu của mình (Luật Điều 20 khoản 6); báo chí, việc chuyển đã công khai theo luật, khẩn cấp, quản lý nhân
  sự xuyên biên giới, cung cấp dữ liệu để ký hợp đồng hay làm thủ tục vận chuyển xuyên biên giới, hậu cần, chuyển
  tiền, thanh toán, khách sạn, thị thực, học bổng (Nghị định Điều 17 khoản 3).
  - **Sổ bên xử lý.** Mỗi module gửi dữ liệu cá nhân ra ngoài tự khai theo từng khách: nhà cung cấp AI (`ai`), máy chủ
    mail (`mail`, SMTP riêng của khách khi có), kho file mà file của khách thật sự vào (`files`: kho riêng
    của placement khi có, không thì kho chung; tên gồm nhà cung cấp và vùng, vd `Amazon S3 (us-east-1)`; kho trên ổ
    đĩa của máy chủ không phải bên nhận; Amazon S3 tính `US`, dịch vụ S3-compatible khác lấy nước đặt bằng
    `AUTOXIDE_FILES_S3_COUNTRY` hay `autoxide placement storage --s3-country`, không đặt thì chưa biết), hãng vận chuyển
    có tài khoản đang bật
    (`shipping`), tài khoản hoá đơn SePay (`einvoice_sepay`), địa chỉ webhook (`webhooks`), mã theo dõi (`compliance`).
    `GET /api/v1/compliance/processors` liệt kê kèm nước và `abroad`; nước chưa biết coi như nước ngoài. Đặt nước ở chỗ
    máy chủ không tự biết: `AUTOXIDE_AI_COUNTRY`, `AUTOXIDE_EMBEDDING_COUNTRY` (Anthropic, OpenAI, Gemini, OpenRouter,
    Voyage AI đã biết: `US`), `AUTOXIDE_MAIL_SMTP_COUNTRY`, cài đặt khách `mail.connection.smtp.country`,
    `AUTOXIDE_FILES_S3_COUNTRY` (Amazon S3 tính là `US`: nhà cung cấp là công ty Mỹ). Khách khai nước, ngoại lệ hay lần
    chuyển đầu cho từng bên bằng `PUT /api/v1/compliance/processors/{key}` và chịu trách nhiệm về khai báo; đè nước mà
    module đã biết phải kèm `note` nêu lý do. Khai báo gắn với bên nhận và nước module nêu lúc khai: module nêu bên
    khác (nhà cung cấp AI, máy chủ mail, địa chỉ webhook, kho file khác) thì khai báo hết hiệu lực
    (`declaration_stale`, `stale_reason = processor_changed`) và `autoxide doctor` nhắc khai lại; ngoại lệ mà quy tắc
    đang hiệu lực không còn liệt kê cũng hết hiệu lực (`exemption_not_allowed`). Chưa vào sổ: SMS (mã đăng nhập đi qua
    `auth`), cổng thanh toán (MoMo, thanh toán SePay) — thêm chúng làm bên nhận của mục đích dùng chúng. Dịch vụ riêng
    của người vận hành (bộ thu OpenTelemetry đặt bằng `OTEL_EXPORTER_OTLP_ENDPOINT`, chuyển log, sao lưu) là bên xử lý
    của người vận hành, không của khách: người vận hành tự ghi vào sổ của mình.
  - **Nộp hồ sơ.** `GET /api/v1/compliance/transfer-assessment` soạn nháp phần Mẫu 09 máy chủ biết (loại chuyển, loại
    dữ liệu, nhóm người, bên nhận ở nước ngoài, hạn nộp). Ghi mỗi lần nộp bằng `POST /api/v1/compliance/transfer-filings`;
    một bên tính là đã nộp tới khi nó đổi (lần chụp đầu không tính là đổi). Bản chụp hằng ngày giữ lúc mỗi bên được
    thấy lần đầu, lúc đổi gần nhất và lúc đầu tiên ra nước ngoài. Lần thấy đầu **không** phải lần chuyển đầu: bên mà
    module của nó chưa khai gì ở lần chụp trước nào của khách (lần chụp đầu của khách, máy chủ vừa nâng cấp, module mới
    khai sau nâng cấp) có thể đã nhận dữ liệu từ lâu, nên được đánh dấu `first_transfer_unknown` — hồ sơ có thể đã quá
    hạn, và hồ sơ cũ nào nêu nó cũng tính. Bên khách cấu hình sau đó tính từ lần thấy đầu (hồ sơ cũ hơn không phủ nó).
    Biết lần chuyển đầu thì khai `first_transfer_at`: hạn tính từ đó, hay từ lúc bản chụp thấy bên này ở nước ngoài
    nếu lúc đó sớm hơn. Khai `first_transfer_at` muộn hơn lúc đó phải kèm `note` giải thích. Bên đó vẫn giữ
    `first_transfer_unknown`, có thêm `first_transfer_late`, và doctor nêu tên nó. Không khai thì hạn tính từ lúc đầu
    tiên ra nước ngoài, hay lần thấy đầu. Mốc đầu tiên ra nước ngoài chỉ đặt một lần, không bao giờ lùi: khai tạm một
    nước rồi bỏ khai báo không làm mới hạn, không xoá `first_transfer_unknown` (chỉ `first_transfer_at` mới xoá). Bên
    đã thôi sau khi ra nước ngoài vẫn nằm trong danh sách, kèm `removed_at`, tới khi có hồ sơ nêu nó: thôi gửi không làm
    hết nghĩa vụ nộp. Cùng bên nhận dưới khoá mới của cùng module giữ các mốc cũ, và hồ sơ nêu bất kỳ khoá cũ nào của nó vẫn tính. Cùng
    bên nhận là cùng tên và cùng nước, vd địa chỉ webhook xoá rồi tạo lại. Chưa chụp lần nào thì chưa có
    hạn. Tách khách thì sổ ở lại khách nguồn, khách mới tự dựng sổ (mọi bên ở đó bắt đầu là `first_transfer_unknown`).
    Gộp khách thì sổ gộp theo bên nhận: lần thấy đầu sớm hơn thắng, khai báo của khách bị gộp không mất (hai bên cùng
    khai thì giữ của khách nhận, khai báo kia ghi vào ghi chú). `autoxide doctor`
    (`compliance.cross_border`) cảnh báo bên nhận ở nước ngoài chưa có hồ sơ sau lần đổi cuối (kèm hạn, hay báo lần
    chuyển đầu không biết), khai báo hết hiệu lực, và nước khách khai khác nước module biết; dòng của mỗi khách dùng
    quy tắc pháp lý `privacy.cross_border` của chính khách đó (con số, tên mẫu), và luôn nhắc rằng dịch vụ riêng của
    người vận hành không nằm trong sổ của khách nào.

### Nơi lưu dữ liệu

Có thể buộc một khách lưu dữ liệu ở một nước. Ở Việt Nam (Luật An ninh mạng 116/2025/QH15, hiệu lực 01/7/2026,
Điều 25; NĐ 333/2026/NĐ-CP ngày 19/8/2026 hướng dẫn, kế thừa phần lớn NĐ 53/2022/NĐ-CP — nguồn thứ cấp, do AI đọc
ngày 04/12/2026, cần đối chiếu văn bản gốc): **doanh nghiệp Việt Nam** cung cấp dịch vụ trên không gian mạng tại Việt
Nam có thu thập dữ liệu cá nhân hay dữ liệu do người dùng tạo ra phải lưu tại Việt Nam, không chờ yêu cầu (Nghị định
Điều 19 khoản 2); doanh nghiệp nước ngoài chỉ phải lưu khi có quyết định của Bộ trưởng Bộ Công an. Nghị định còn nêu
giữ log hệ thống và log IP ít nhất 12 tháng (Điều 20, 22) — kiểm việc này có áp cho bạn không trước khi rút ngắn hạn
lưu log; Autoxide giữ mặc định của mình (IP đã băm của bình luận, biểu mẫu 90 ngày) và không quyết thay bạn.
`autoxide doctor` (`compliance.data_residency`) cảnh báo mọi khách theo luật Việt Nam (vùng pháp lý `vn`, mặc định)
chưa đặt yêu cầu `VN`. Người vận hành ở Việt Nam nên đặt `VN` cho khách của mình:

```bash
autoxide placement country main VN          # ghi nước đặt máy chủ của một vị trí dữ liệu
```

```http
PUT /api/v1/compliance/residency
{"tenant_id": "…", "data_residency": "VN"}
```

Chỉ nhân sự nền tảng có `compliance.privacy.manage` đặt được. Bị từ chối (`tenant_residency_violation`, 409)
khi vị trí dữ liệu của khách không ở nước đó hoặc chưa rõ nước; sau này dời khách sang vị trí ở nước khác cũng bị
từ chối cùng mã, đổi nước của vị trí dữ liệu cũng vậy. `GET /residency` cho xem trạng thái của khách; `autoxide
doctor` cảnh báo (`compliance.data_residency`) khách nào chưa đáp ứng.

### Sự cố dữ liệu cá nhân: sổ tay 72 giờ

Báo cáo gửi cơ quan có hạn **72 giờ kể từ khi phát hiện** (quy tắc `privacy.incident`, dữ liệu có ngày hiệu lực).
Ở Việt Nam, báo cáo gửi cơ quan chuyên trách bảo vệ dữ liệu cá nhân thuộc Bộ Công an, theo Mẫu 08 qua cổng thông
tin quốc gia về bảo vệ dữ liệu cá nhân, khi vi phạm có thể gây hại cho quốc phòng, an ninh, trật tự, hay tính mạng,
sức khoẻ, danh dự, tài sản của chủ thể (Luật 91/2025/QH15 Điều 23 khoản 1; NĐ 356/2025/NĐ-CP Điều 28); lộ dữ liệu
vị trí, sinh trắc học (Nghị định Điều 29) hay dữ liệu ngân hàng (Điều 8 khoản 3) thì báo cả chủ thể trong 72 giờ —
nguồn thứ cấp, do AI đọc ngày 04/12/2026, cần đối chiếu văn bản gốc.
Làm ngay khi nghi có sự cố:

1. **Ghi ngay** — `POST /incidents` với `title`, `severity` (`low`…`critical`) và `detected_at` (lúc phát hiện,
   không phải lúc bắt đầu). Kết quả có `report_due_at`. Cần `compliance.incidents.manage`.
2. **Đặt người nhận nhắc** — chính sách `incident.alert_emails` của khách (`PUT /policies/incident.alert_emails`
   với danh sách địa chỉ). Một job 15 phút một lần gửi mail ở mốc 24, 48, 60, 68 giờ và ở mốc hạn (mỗi mốc một
   lần), và phát `compliance.incident_deadline_near`.
3. **Khoanh vùng và ghi lại** — `PATCH /incidents/{id}` với `status: "contained"`, loại dữ liệu và số người;
   mỗi phát hiện, mỗi việc đã làm thêm bằng `POST /incidents/{id}/entries` (nhật ký chỉ thêm).
4. **Soạn thông báo** — `GET /incidents/{id}/draft?audience=authority&locale=vi` (và `audience=subjects` cho
   người bị ảnh hưởng). Đây là bản nháp điền từ sự cố và chính sách `privacy.contact`: điền phần còn thiếu, nhờ
   duyệt, rồi tự gửi.
5. **Ghi đã báo** — `PATCH /incidents/{id}` với `authority_notified_at` và `authority_reference` (sự cố thành
   `reported`), rồi `subjects_notified_at` khi đã báo người bị ảnh hưởng; cuối cùng `closed`.

`GET /incidents?overdue=true` liệt kê sự cố quá hạn, `autoxide doctor` (`compliance.privacy_deadlines`) cảnh
báo chúng. Hướng dẫn triển khai trỏ về đây ([DEPLOY.vi.md](DEPLOY.vi.md)).

### Yêu cầu của chủ thể dữ liệu qua kênh khác

Yêu cầu người dùng tự làm trong tài khoản (xuất, xoá) chạy ngay. Yêu cầu nhận qua email, thư, điện thoại hay từ
cơ quan được ghi sổ để không bị sót:

- `POST /subject-requests` với `kind` (`access`, `erasure`, `rectification`, `objection`, `restriction`,
  `withdrawal`), `channel` (`email`, `post`, `phone`, `authority`, `other`), `subject` (ID người dùng, địa chỉ
  email hay số điện thoại) và `received_at`. `due_at` lấy từ quy tắc `privacy.subject_requests` hiệu lực lúc
  nhận: 72 giờ, chặt hơn hạn trả lời 2 ngày làm việc của NĐ 356/2025/NĐ-CP Điều 5 (thay NĐ 13/2023/NĐ-CP).
  `fulfil_due_at` là hạn thực hiện: `fulfil_within_days` của loại trong quy tắc (phiên bản 3: rút đồng ý, hạn chế,
  phản đối 15 ngày; xem, sửa 10 ngày; xoá 20 ngày — theo nguồn thứ cấp), tính theo ngày thường (`fulfil_unit`) vì
  nguồn chưa nói rõ ngày làm việc; hạn dài hơn khi có bên xử lý thứ ba chưa áp dụng. Yêu cầu quá hạn khi còn
  `received` mà qua `due_at`, hay chưa xong mà qua `fulfil_due_at` — cần đối chiếu văn bản gốc.
- `POST /subject-requests/{id}/fulfil`: `access` của người dùng trả dữ liệu cá nhân của mọi module (gửi cho
  người đó; không lưu lại); `erasure` / `withdrawal` của email hay số điện thoại trước hết rút mọi
  đồng ý của địa chỉ đó (mỗi đồng ý một event `compliance.consent_withdrawn`), rồi xoá giá trị đó khỏi sổ đồng ý
  (khoá băm và bản ghi giữ làm bằng chứng, để không gửi lại: bên gửi hỏi sổ bằng địa chỉ nó đang giữ). Module giữ bản
  sao địa chỉ riêng thì tìm và xoá bằng tay (`next_steps` nhắc việc này). Trong sổ, thay đổi mới nhất thắng ở mọi khoá bao khoá
  đang hỏi: đồng ý mọi kênh rồi rút riêng kênh `email` thì không gửi email. Xoá cả tài khoản là `DELETE
  /api/v1/auth/users/{id}`.
- `PATCH /subject-requests/{id}` đặt `in_progress` hay `rejected` (kèm `reason`). `GET
  /subject-requests?overdue=true` liệt kê yêu cầu trễ hạn. Mọi endpoint cần `compliance.privacy.manage`.

Khi tài khoản bị xoá (`auth.user_deleted`), `compliance` xoá số điện thoại đã xác thực và mã đang chờ của người
đó, gỡ người dùng khỏi bằng chứng đồng ý cookie; bằng chứng đồng ý, văn bản đã chấp nhận và kết quả định danh giữ
trong thời gian luật yêu cầu. Bản xuất dữ liệu cá nhân của người dùng (`GET /api/v1/auth/me/export`) có phần của
`compliance`.

## Báo vi phạm và khiếu nại của người tiêu dùng

Vi phạm sở hữu trí tuệ, hàng giả, hàng cấm được báo dưới dạng **vụ việc**; khiếu nại của người tiêu
dùng cũng vậy. Một vụ việc đi: tiếp nhận → (ẩn đối tượng) → phản hồi của bên bị phản ánh → quyết định,
có hạn và lưu vết chỉ thêm. Căn cứ — cần đối chiếu văn bản gốc: Luật Thương mại điện tử 122/2025/QH15 và
NĐ 248/2026/NĐ-CP (từ 01/7/2026; gỡ khi cơ quan có thẩm quyền yêu cầu, trước đó là NĐ 85/2021/NĐ-CP), Luật Sở
hữu trí tuệ, Luật Bảo vệ quyền lợi người tiêu
dùng 19/2023/QH15 và NĐ 55/2024/NĐ-CP (khiếu nại).

| Ai | Endpoint (dưới `/api/v1/compliance`) |
| --- | --- |
| Bất kỳ ai (form công khai, khách suy từ tên miền) | `POST /public/reports`, `POST /public/complaints`, `GET /public/complaints`, `GET /public/cases/{id}?token=`, `GET /public/moderation-reasons` |
| Nhân sự (`compliance.cases.read` / `.handle`) | `GET\|POST /cases`, `GET /cases/{id}`, `POST /cases/{id}/entries`, `…/restrict`, `…/restore`, `…/decision`, `…/close` |
| Bên bị phản ánh (đăng nhập) | `GET /respondent/cases`, `POST /cases/{id}/responses` |
| Nhân sự (`compliance.disclosures.manage`) | `GET\|POST /disclosures` |

**Tiếp nhận.** Form công khai xin token form trước (`GET /api/v1/antispam/token?scope=compliance:reports`,
hay `compliance:complaints`) và bị giới hạn theo khối mạng và email mỗi giờ
(`AUTOXIDE_COMPLIANCE_PUBLIC_REPORTS_PER_IP_PER_HOUR`, mặc định 5). Đối tượng là thứ bị báo, dạng
`<module>.<type>:<id>` (vd `content.entry:…`, `comments.comment:…`; sản phẩm khi có bước 41); phải có
thật. Người gửi nhận `tracking_token` một lần — chỉ lưu SHA-256 — và thư báo đã nhận khi có để lại địa
chỉ (link: `AUTOXIDE_COMPLIANCE_CASE_TRACKING_URL` có `{case}` và `{token}`). Nhân sự ghi vụ nhận qua
thư (`POST /cases`, `reporter_kind` `rights_holder` hay `authority`).

**Hạn** lấy từ quy tắc `cases.deadlines`: số giờ để xác nhận, số ngày làm việc để phản hồi và để quyết
định theo loại (khiếu nại của người tiêu dùng: 3 và 7), và 24 giờ để quyết định yêu cầu của cơ quan.
Ngày làm việc bỏ thứ Bảy, Chủ nhật và ngày lễ ghi trong quy tắc (giờ Việt Nam); Tết âm lịch và ngày
nghỉ bù nhập mỗi năm. Lịch hằng giờ `compliance.case_deadlines` phát event `compliance.case_overdue` và
gửi thư tới `email` của chính sách `complaints.contact`, mỗi mốc hạn một lần.

**Ẩn đối tượng.** Yêu cầu của cơ quan ẩn đối tượng ngay; báo vi phạm sở hữu trí tuệ hay hàng giả cũng
vậy khi khách đặt chính sách `cases.auto_restrict` là `true`. Nhân sự ẩn hay hiện tay (`/restrict`,
`/restore`). `compliance` không bao giờ đụng bảng của module khác: nó phát `compliance.target_restricted`
/ `compliance.target_restored` (hợp đồng kernel `autoxide_kernel::unstable::moderation`), module sở hữu tự ẩn —
`content` trả **451** `content.restricted` và bỏ trang khỏi danh sách, sitemap, feed, tìm kiếm;
`comments` ẩn bình luận và khôi phục trạng thái cũ. Đối tượng chỉ hiện lại khi không còn vụ nào khác
đang ẩn nó.

**Gỡ nội dung theo yêu cầu của chủ thể quyền tác giả** (NĐ 17/2023/NĐ-CP Điều 114, sửa bởi NĐ 134/2026/NĐ-CP;
số giờ là phần `notice_and_takedown` của quy tắc `cases.deadlines`). Vụ `ip_infringement` của `rights_holder` có quyền loại `copyright` hay `related_right` (nhãn hiệu, sáng chế đi
đường thường) và có
đích được `restrict_due_at` = 72 giờ sau khi nhận: xem chứng cứ rồi tạm gỡ đích (`/restrict`) trước mốc đó — quá
hạn thì lịch hằng giờ nhắc một lần (`step` `restrict`). Tạm gỡ mở `objection_due_at` (10 ngày làm việc) và mail báo chủ đối tượng lẫn người báo; trong hạn này
người xử lý không quyết `upheld` được (`compliance.objection_pending`), sau khi bị phản đối không ẩn lại đích được
(`compliance.objection_made` — tranh chấp tiếp do cơ quan / toà án). Bên bị
phản ánh phản đối bằng `POST /cases/{id}/objections` (lý do, chứng cứ, cam kết chịu trách nhiệm pháp lý): đích
hiện lại ngay (luật cho 72 giờ) và văn bản phản đối được mail cho người báo, người báo có thể đưa tranh chấp tới
cơ quan có thẩm quyền hay toà án. Không có phản đối trước `objection_due_at` thì lịch hằng giờ quyết `upheld` — gỡ
hẳn. Phát trực tiếp (khoản 2: chứng cứ gửi trước buổi phát ít nhất 24 giờ) thì gỡ tay. Yêu cầu của cơ quan (Điều
113) đi đường 24 giờ ở trên.

**Bên bị phản ánh** là chủ đối tượng (từ sổ đối tượng của kernel, vd tác giả của trang) và người có
`compliance.cases.respond` trên nút bị phản ánh (`respondent_org_id`, người bán trên sàn). Họ thấy vụ của
mình không kèm cách liên lạc của người báo, và phản hồi trước `respond_by`; muộn hơn thì
`compliance.response_closed` (409).

**Quyết định.** Một người đăng nhập có `compliance.cases.handle` quyết định (`upheld` hay
`partially_upheld` giữ ẩn; `rejected` hiện lại); API key nhận `compliance.session_required`. Lý do hiện cho
cả hai bên và gửi thư cho người báo. Không có tool MCP để quyết định.

**Cung cấp thông tin cho cơ quan.** `POST /disclosures` (người đăng nhập, `compliance.disclosures.manage`)
ghi cơ quan, số văn bản yêu cầu, căn cứ và tên các trường đã đưa, rồi trả giá trị một lần — từ hồ sơ
pháp lý và hồ sơ định danh của người bán mà `compliance` giữ. Bản ghi và event
`compliance.disclosure_recorded` không bao giờ chứa giá trị.

Tool MCP: `compliance.list_cases`, `compliance.get_case` (đọc), `compliance.add_case_note`,
`compliance.restrict_case_target`.

### Bảo vệ người tiêu dùng

- **Ẩn đánh giá.** Nội dung của người tiêu dùng chỉ được ẩn vì các lý do của quy tắc
  `moderation.hide_reasons` (bản 2: `spam`, `illegal_content`, `personal_data`, `offensive`). Luật chỉ cho
  ẩn đánh giá của người tiêu dùng khi đánh giá vi phạm pháp luật hay trái đạo đức xã hội (Luật Bảo vệ quyền lợi
  người tiêu dùng 19/2023/QH15 Điều 10 khoản 3 điểm c), nên bản 2 bỏ `unrelated`: đánh giá về giao hàng,
  người bán hay giao dịch vẫn là đánh giá về hàng hoá, dịch vụ. Đánh giá lạc đề thì xếp xuống, không ẩn. Module kiểm duyệt đánh giá hỏi trait `ModerationPolicy` (`autoxide_kernel::unstable::moderation`) trước khi
  ẩn — `orders` ánh xạ lý do của mình (`unlawful_content` → `illegal_content`, `abusive_language` → `offensive`,
  `spam_or_advertising` → `spam`), nên lý do khách tự thêm không ẩn được
  đánh giá khi đã cài `compliance`
  (`compliance.hide_reason_not_allowed`, 422) và ghi lý do trong event của chính nó; danh sách công khai ở
  `GET /public/moderation-reasons`. Đánh giá tiêu cực mà hợp lệ vẫn hiện.
- **Điều kiện giao dịch chung** là văn bản pháp lý có phiên bản loại `general_conditions`, công khai ở
  `GET /public/documents/general_conditions`.
- **Kênh khiếu nại.** `GET /public/complaints` cho trang khiếu nại của website liên hệ (chính sách
  `complaints.contact`) và hạn xử lý; khiếu nại là vụ việc loại `consumer_complaint`.

### Nhãn AI

Nội dung viết hay sửa từ gợi ý của AI mang `ai_assisted` (`content`) và alt text của ảnh lấy từ gợi ý
mang `alt_ai_assisted` (`media`), endpoint công khai trả về để giao diện gắn nhãn (Luật Trí tuệ nhân tạo
134/2025/QH15, từ 1/3/2026 — cần đối chiếu nghị định). Xem [`CONTENT.vi.md`](CONTENT.vi.md) và
[`MEDIA.vi.md`](MEDIA.vi.md).

## Mã theo dõi quảng cáo và đồng ý cookie

Khách gắn mã đo của nền tảng quảng cáo mà không phải dán script, và mã chỉ chạy sau khi người xem đồng ý. (Luật
Bảo vệ dữ liệu cá nhân 91/2025/QH15, NĐ 356/2025/NĐ-CP, Luật Bảo vệ quyền lợi người tiêu dùng 19/2023/QH15 —
cookie đo lường có cần đồng ý không, và hồ sơ đánh giá tác động khi chuyển dữ liệu ra nước ngoài, cần đối chiếu
pháp lý; thiết kế chọn cách hiểu chặt: hỏi trước.)

### Nhà cung cấp và mã

`GET /tracking-providers` liệt kê nhà cung cấp cho sẵn; khách chỉ điền mã ID:

| `provider` | Tên | Nhóm | Dạng mã | Dữ liệu đi tới |
| --- | --- | --- | --- | --- |
| `ga4` | Google Analytics 4 | `analytics` | `G-XXXXXXXXXX` | US |
| `gtm` | Google Tag Manager | `marketing` | `GTM-XXXXXXX` | US |
| `google_ads` | Google Ads | `marketing` | `AW-123456789` | US |
| `meta` | Meta Pixel | `marketing` | chữ số | US |
| `tiktok` | TikTok Pixel | `marketing` | chữ và số | SG |
| `zalo` | Zalo Ads Pixel | `marketing` | chữ số | VN |

`POST /tracking-tags {org_id, provider, tracking_id}`, `PATCH /tracking-tags/{id}` (`status`: `active` /
`paused`), `DELETE /tracking-tags/{id}` — cần `compliance.tracking.manage` trên nút của website. Mã sai dạng trả
`compliance.tracking_id_invalid` kèm dạng mong đợi; nhà cung cấp lạ trả `compliance.tracking_provider_unknown`.

### Banner

`PUT /cookie-settings/{org_id}` đặt `enabled`, các nhóm tuỳ chọn được hỏi `categories` (`preferences`,
`analytics`, `marketing`; `necessary` luôn bật và không mang mã nào) và `position`. Nhóm của mã đang bật luôn được
hỏi. Đổi nhóm hay nhà cung cấp đang bật thì tăng `policy_version`: người xem được hỏi lại. `GET
/cookie-consents/stats?org_id=` cho số gộp 30 ngày gần nhất, không bao giờ trả bản ghi riêng.

### Cho giao diện

```http
GET  /api/v1/compliance/public/consent-config?granted=analytics&locale=vi
POST /api/v1/compliance/public/cookie-consents
{"consent_id": "<ngẫu nhiên, giữ trong cookie cần thiết>", "categories": ["analytics"], "policy_version": 3}
```

Hợp đồng với giao diện:

- **Không tải gì trước khi đồng ý.** Không có `granted` thì cấu hình không trả mã nào; có thì chỉ mã đang bật của
  các nhóm đó. Đọc lựa chọn của người xem từ cookie cần thiết của bạn rồi gửi lên.
- **Từ chối dễ như đồng ý.** Hiện `texts.reject_all` nổi bật ngang `texts.accept_all`, ngay lớp đầu; không nhóm nào
  được chọn sẵn (`preselected: false`). `texts.legal` không đổi được.
- **Ghi lựa chọn** bằng `POST /public/cookie-consents` (không cần đăng nhập; giới hạn theo khối mạng bằng
  `AUTOXIDE_COMPLIANCE_COOKIE_CONSENTS_PER_IP_PER_HOUR`). Lưu mã ngẫu nhiên, nhóm, phiên bản và bản băm của khối
  mạng — không bao giờ lưu IP thô — trong số ngày của `privacy.consent_proof_days`. Người xem đã đăng nhập thì lựa
  chọn đi vào cả sổ đồng ý (mục đích `analytics` / `marketing`, phạm vi `website:<id nút>`). `policy_version` cũ
  trả `compliance.cookie_policy_changed` (409): hiện lại banner.
- **Không làm chậm trang.** Tải mã `async`, sau khi trang đã hiện (`loading: after_consent_deferred`); thêm
  `csp_hosts` vào Content-Security-Policy; không tải mã ở trang đăng nhập và trang tài khoản; ở trang thanh toán
  chỉ gửi sự kiện chuyển đổi chuẩn (`view_item`, `add_to_cart`, `begin_checkout`, `purchase`).
- Chưa làm gửi chuyển đổi từ máy chủ tới nền tảng quảng cáo (cần đối chiếu riêng về chuyển dữ liệu cá nhân).
