# Rà pháp lý vòng 2 — 04/12/2026

[English (tóm tắt)](README.en.md)

> **Ghi chú 09/12/2026:** báo cáo này viết khi repo còn các module nghiệp vụ (`compliance`, `tax`, `ledger`, `invoices`,
> `orders`, `content`, `ai`…). Chúng đã được gỡ khỏi repo (code còn trong lịch sử Git và ở nhánh
> `claude/archive-modules-2026-12-09`); các file `docs/COMPLIANCE.md`, `docs/TAX.md`, `docs/AI.md`… nhắc dưới đây không còn.
> Báo cáo giữ nguyên như bản ghi của lần rà; phần còn áp cho core là dữ liệu cá nhân của tài khoản, thông báo và nơi lưu dữ liệu.

> **Do AI rà 04/12/2026 — không phải ý kiến pháp lý.** Một phiên AI đóng vai luật sư công nghệ (dữ liệu cá nhân,
> thương mại điện tử, an ninh mạng, sở hữu trí tuệ, AI) và chuyên gia thuế, hoá đơn điện tử, theo quyết định của chủ
> dự án giao AI rà thay chuyên gia bên ngoài (bước 71, mục G12). Đây là vòng trước bản RC. Văn bản gốc (Công báo,
> vbpl.vn, phapluat.gov.vn) phần lớn trả lỗi 403 / 503 với máy rà; mỗi điểm ghi rõ đã đọc **bản ký / bản hợp nhất
> gốc**, **bản chép toàn văn** (trang chép lại Công báo) hay chỉ **nguồn thứ cấp** (công ty luật, báo chí). Điểm nào
> nguồn không đủ thì ghi "cần đối chiếu văn bản gốc / người có chuyên môn". Không kết luận nào ở đây thay cho tư vấn
> của luật sư.

Phạm vi: core và module trên `develop` ngày 04/12/2026 (commit `23b4012f5`), nhìn từ phía người triển khai Autoxide
cho một khách thật ở Việt Nam. Vòng này đối chiếu lại mọi kết luận vòng 1
([`../review-2026-11-r1/`](../review-2026-11-r1/README.md)), căn cứ trong `docs/DECISIONS.md` và dữ liệu quy định có
ngày hiệu lực (`modules/compliance/rules/vn.json`, `modules/tax/packs/vn.json`, `modules/promotions/data/vn/*.json`,
`modules/catalog/data/vn/restrictions.json`), rồi tìm văn bản mới ban hành hay sắp hiệu lực quanh 1.0.

## Mức

| Mức | Nghĩa |
| --- | --- |
| **chặn 1.0** | Sai luật hiện hành, hay tài liệu công khai hứa điều sai, có thể gây vi phạm ngay khi khách dùng theo mặc định / hướng dẫn. Sửa trước 1.0. |
| **nên sửa** | Thiếu hay lệch so với quy định; người triển khai phải tự bù. Nên sửa trước 1.0, ít nhất tài liệu phải nói rõ. |
| **ghi nhận** | Đã kiểm thấy đúng, hay chỉ cần theo dõi mốc sắp tới. |

## Tóm tắt

- **Đã sửa trong vòng này** (dữ liệu + tài liệu EN / VI; code chỉ đổi thứ tự chân thư `newsletter`): nhãn SMS quảng cáo `QC ` → `[QC] ` và giới
  hạn 3 tin / 3 thư mỗi 24 giờ theo nguyên văn NĐ 91/2020 (R2-1, R2-3, quy tắc bản mới); căn cứ lưu dữ liệu tại Việt
  Nam theo NĐ 333/2026 (R2-5); hồ sơ chuyển dữ liệu ra nước ngoài không được miễn cho doanh nghiệp nhỏ (R2-6); nơi
  nhận và mẫu báo cáo sự cố 72 giờ; điều luật về dữ liệu trẻ em; căn cứ nhãn AI theo Luật 134/2025; thông tin người
  gửi thư quảng cáo và thứ tự chân thư `newsletter` (Điều 19 khoản 2); căn cứ trong `docs/DECISIONS.md`.
- **1 điểm chặn 1.0 còn mở:** SMS / email quảng cáo không có tin xác nhận sau khi người nhận từ chối, SMS quảng cáo
  không có hướng dẫn từ chối ở cuối tin (NĐ 91/2020 Điều 16, 20 — luật hiện hành) (R2-2). Tài liệu đã nói rõ; code cần
  phiên riêng.
- **12 điểm nên sửa** (R2-3 phần code, R2-4, R2-5, R2-6 phần code, R2-7 đến R2-14).
- **Đúng từ trước, vẫn đúng:** giảm GTGT 2% hết 31/12/2026, chưa có văn bản gia hạn — gói thuế chuyển 10% từ
  01/01/2027 là đúng; hoá đơn điện tử theo NĐ 254/2026 + TT 91/2026 không huỷ được; ngưỡng hộ kinh doanh 1 tỷ; khấu
  trừ thay của sàn; thuế TTĐB bia theo năm; NĐ 248/2026 (danh sách kiểm, Điều 18, chuyển tiếp 30/6/2027); dòng tiền
  không giữ tiền người mua; lưu chứng từ 10 năm.

## A. Đối chiếu kết luận vòng 1

| Mã | Vòng 1 | Hiện trạng 04/12/2026 | Kết luận vòng 2 |
| --- | --- | --- | --- |
| LG-1 | Căn cứ TMĐT cũ | Quy tắc `moit.checklist.*` v5, `cases.deadlines` v2 theo NĐ 248/2026 (đọc Công báo số 407). Chưa có nghị định sửa NĐ 248, chưa có thông tư biểu mẫu / logo (danh mục văn bản Chính phủ tháng 7–10/2026, nguồn gốc) | Đúng. Logo sau NĐ 248 vẫn chưa rõ |
| LG-2 | Ngày lập hoá đơn theo UTC | Đã sửa, quy tắc `tax_date.time_zone`; NĐ 254/2026 Điều 9 không đổi | Đúng |
| LG-3 | Định danh người bán | Hồ sơ đủ mục NĐ 248 Điều 18 (khớp bản dịch toàn văn); cổng chặn bán trên sàn từ 01/01/2027 | Đúng; xem R2-14 (NĐ 320/2026, VNeID) |
| LG-4 | Hạn yêu cầu chủ thể dữ liệu | `privacy.subject_requests` v3: trả lời 72 giờ, thực hiện 15 / 10 / 20 ngày thường | Đúng, nay khớp toàn văn NĐ 356 Điều 5 (bản chép luatvietnam): trả lời 2 **ngày làm việc**, thực hiện tính **ngày** (lịch); có bên thứ ba 20 / 15 / 30 ngày — hệ thống dùng hạn ngắn hơn, an toàn |
| LG-5 | Dữ liệu trẻ em | Tài liệu xong, code sau 1.0 | Điều luật nay xác định: Luật 91/2025 **Điều 24**, trẻ em dưới 16 tuổi, công bố đời tư trẻ từ đủ 7 tuổi cần đồng ý của cả trẻ (nguồn thứ cấp trích nguyên văn). Tài liệu đã sửa |
| LG-6 | AI / bên xử lý gửi dữ liệu ra nước ngoài | Tài liệu xong, code sau 1.0 | Đúng; bổ sung R2-6 |
| LG-7 | Thuế hộ kinh doanh | Gói `vn` bản 9 | Đúng; ngưỡng 1 tỷ không đổi (NĐ 141/2026). Xem R2-9 |
| LG-8 | Khấu trừ thay của sàn | Tài liệu xong, code sau 1.0 | Đúng; NĐ 252/2026 Điều 43–44 không bị sửa |
| LG-9 | Huỷ hoá đơn SePay | Không huỷ được, hướng sang điều chỉnh / thay thế | Đúng (TT 91/2026 Điều 10). Mẫu 04/SS vẫn còn cho sai sót không trọng yếu (tên, địa chỉ người mua) — `MONEY.md` đã ghi người bán tự gửi ở cổng |
| LG-10 | Hoá đơn tính lại thuế | Đã có cờ chênh lệch | Đúng. Mốc 01/01/2027 xảy ra thật (không gia hạn 8%) |
| LG-11 | Hạn mức khuyến mại | Gói bản 2 giữ 50% / 120 ngày / thông báo | Còn chặt hơn luật — xem R2-7 |
| LG-12 | Ẩn đánh giá | `orders` hỏi `ModerationPolicy` | Đúng về cơ chế; danh sách lý do — xem R2-8 |
| LG-13 | Căn cứ an ninh mạng | Tài liệu ghi NĐ 333/2026 "chưa xác nhận" | Đã sửa — R2-5 |
| LG-14 | Mẫu 09 / Mẫu 10 | Chưa làm | Còn khuyến nghị; xem R2-6 về phạm vi miễn |
| LG-15 | Dữ liệu nhạy cảm mở rộng | Chưa làm | Nâng lên **nên sửa** — R2-10 |
| LG-16 | Xác thực tài khoản đăng nội dung | Chưa thấy cảnh báo `doctor` | Còn khuyến nghị. NĐ 147/2024 chưa sửa; dự thảo sửa (8/2026) hạn chế người dưới 16 tuổi đăng bài |
| LG-17 | Thời hạn lưu, báo cáo NĐ 248 | Mục tay trong danh sách kiểm v3–v5 | Đúng (Điều 18 khoản 2 điểm đ: dữ liệu hợp đồng 3 năm; hàng đã đăng ít nhất 1 năm) |
| LG-18 | Số hiệu gói GTGT 8% | Đã ghi NQ 204/2025, NĐ 174/2025 | Đúng |
| LG-19 | Nghị định thay NĐ 91/2020 | Dự thảo của Bộ Công an 08/9/2026, dự kiến hiệu lực 01/01/2027 — chưa ban hành tới 04/12/2026 | Theo dõi. Phát hiện thêm: dữ liệu NĐ 91/2020 hiện hành sai — R2-1 |
| LG-20 | Năm lưu hoá đơn theo năm dương lịch | `invoices` `retention_until` vẫn theo năm dương lịch | Còn khuyến nghị. Luật sửa Luật Kế toán (thông qua 21/11/2026, hiệu lực 01/3/2027) theo tờ trình không đụng Điều 41 |
| LG-21–24 | Sự cố 72 giờ, sổ đồng ý, dòng tiền, lưu chứng từ | — | Đúng. NĐ 52/2024 (thanh toán) chưa bị sửa (dự thảo của NHNN 6/2026); Luật 96/2025 sửa Luật Các TCTD không chạm ví / sàn |

## B. Phát hiện vòng 2

### R2-1 · Nhãn SMS quảng cáo sai dạng — **chặn 1.0, đã sửa**

- **Căn cứ:** NĐ 91/2020/NĐ-CP (ký 14/8/2020, hiệu lực 01/10/2020) Điều 15: mọi tin nhắn quảng cáo gắn nhãn ở vị trí
  đầu tiên, "Nhãn có dạng [QC] hoặc [AD]"; Điều 18 cùng dạng cho thư điện tử. Đọc bản ký của nghị định (bản PDF đăng
  lại trên qtsc.com.vn). "ADV" là nhãn của NĐ 90/2008 đã bị thay.
- **Hiện trạng trước sửa:** `notifications.marketing_labels` v1 đặt SMS `QC ` (không ngoặc), căn cứ ghi "QC hoặc ADV";
  `docs/NOTIFICATIONS*.md` ghi `QC `; `docs/NEWSLETTER*.md` ghi "có nguồn ghi `[ADV]`".
- **Đã sửa:** quy tắc `notifications.marketing_labels` **v2** (cùng ngày 01/10/2020, thắng v1): SMS `[QC] `, căn cứ Điều
  15, 18; tài liệu EN + VI.

### R2-2 · Không có hướng dẫn từ chối trong SMS, không gửi xác nhận khi từ chối — **chặn 1.0, chưa sửa code**

- **Căn cứ:** NĐ 91/2020 Điều 16 (SMS quảng cáo phải có phần từ chối ở cuối tin, hướng dẫn từ chối bằng tin nhắn và
  gọi điện; ngay khi nhận yêu cầu từ chối phải gửi tin xác nhận đã nhận, nêu thời điểm nhận và thời điểm ngừng gửi,
  gửi một lần, không chứa quảng cáo); Điều 20 (thư điện tử: từ chối qua web, thư điện tử và điện thoại; thư xác nhận
  như trên). Đọc bản ký.
- **Hiện trạng:** `notifications` chỉ gắn nhãn SMS, không thêm phần từ chối; không module nào gửi tin / thư xác nhận
  sau khi rút đồng ý (`notifications` huỷ tin chờ; `newsletter` chuyển `unsubscribed`). Dùng theo hướng dẫn thì vi phạm
  ngay Điều 16 khoản 3, Điều 20 khoản 3.
- **Đã làm:** tài liệu `NOTIFICATIONS*.md`, `NEWSLETTER*.md` nói rõ việc người vận hành phải tự làm. Chân thư của
  `newsletter` đặt thông tin người gửi **liền trước** phần từ chối (Điều 19 khoản 2; trước đây đứng sau link huỷ),
  có test thứ tự.
- **Đề xuất (phiên riêng):** `notifications` và `newsletter` gửi tin / thư xác nhận một lần khi nhận event
  `compliance.consent_withdrawn` cho kênh quảng cáo (không quảng cáo, có hai mốc thời gian); SMS quảng cáo tự thêm
  dòng hướng dẫn từ chối (mẫu i18n, số / cú pháp từ cài đặt của khách); test cả hai database. Dự thảo thay NĐ 91 giữ
  cả hai nghĩa vụ này.

### R2-3 · Giới hạn 3 tin / 3 thư trong 24 giờ — **nên sửa (dữ liệu đã sửa, code chưa)**

- **Căn cứ:** NĐ 91/2020 Điều 13 khoản 5 (03 tin nhắn, 03 thư điện tử, 01 cuộc gọi quảng cáo tới một người nhận trong
  24 giờ, trừ khi đã thoả thuận khác). Đọc bản ký.
- **Hiện trạng:** `notifications.send_windows` v1 có `max_marketing_per_day.sms: null`, không code nào đọc. `newsletter`
  tự giới hạn 3 thư (`AUTOXIDE_NEWSLETTER_ADVERTISING_MAX_PER_DAY`), nhưng không cộng với email quảng cáo của
  `notifications` tới cùng người.
- **Đã sửa:** `notifications.send_windows` **v2**: `max_marketing_per_day` = `{"sms": 3, "email": 3}`, căn cứ Điều 13;
  tài liệu nói rõ chưa có code chặn.
- **Đề xuất:** `notifications` đọc giới hạn (24 giờ trượt, theo người nhận và kênh), hoãn tin vượt sang khung kế tiếp.

### R2-4 · Gỡ nội dung xâm phạm quyền tác giả theo NĐ 17/2023 sửa bởi NĐ 134/2026 — **nên sửa**

- **Căn cứ:** Luật SHTT sửa bởi Luật 131/2025/QH15 (hiệu lực 01/4/2026) Điều 198b (thêm "chủ quản nền tảng số", giữ
  miễn trách khi gỡ kịp); NĐ 17/2023/NĐ-CP sửa bởi NĐ 134/2026/NĐ-CP (hiệu lực 09/4/2026) — đọc **văn bản hợp nhất gốc**
  của Bộ VHTTDL: Điều 110 khoản 1 điểm c (dịch vụ lưu trữ nội dung theo yêu cầu), Điều 111 (công cụ tiếp nhận yêu cầu,
  đầu mối liên lạc công khai), Điều 113 (cơ quan yêu cầu bằng văn bản: gỡ không chậm hơn 24 giờ, báo kết quả trong 24
  giờ), Điều 114 (chủ thể quyền gửi đủ chứng cứ: tạm gỡ trong 72 giờ và báo hai bên; sau 10 ngày làm việc không bị phản
  đối thì gỡ hẳn; bị phản đối thì khôi phục trong 72 giờ và chuyển phản đối; phát trực tiếp: tạm gỡ ngay khi chủ thể
  quyền đã gửi chứng cứ trước buổi phát ít nhất 24 giờ — khoản 2). Không làm đúng thì liên đới bồi thường (Điều 112).
- **Hiện trạng:** `cases.deadlines` cho `ip_infringement` trả lời 5, quyết 10 ngày làm việc; nhân viên ẩn / hiện lại
  được đích của vụ việc khi vụ còn mở (`restrict_case_target` / `restore_case_target`, event `TARGET_RESTRICTED` /
  `TARGET_RESTORED`), tự ẩn khi khách bật `cases.auto_restrict`. Thiếu: bước phản đối của bên bị yêu cầu, hạn tính bằng
  giờ (72 giờ tạm gỡ, 72 giờ khôi phục), tự gỡ hẳn sau 10 ngày làm việc không bị phản đối. Yêu cầu của cơ quan (24 giờ)
  đã đúng.
- **Đề xuất:** vụ việc `ip_infringement` có luồng thông báo – phản đối theo Điều 114 (hạn tính bằng giờ, 10 ngày làm
  việc), quy tắc `cases.deadlines` bản mới; tài liệu cho khách vận hành sàn / bình luận. Chạm cách ly khách và dữ liệu
  cá nhân của hai bên — kiểm độc lập.

### R2-5 · Lưu dữ liệu tại Việt Nam theo Luật An ninh mạng 116/2025 và NĐ 333/2026 — **nên sửa, tài liệu đã sửa**

- **Căn cứ:** Luật An ninh mạng 116/2025/QH15 (10/12/2025, hiệu lực 01/7/2026) Điều 25; NĐ 333/2026/NĐ-CP (19/8/2026,
  một trong bảy nghị định 327–333/2026 cùng ngày) Điều 19 khoản 2: doanh nghiệp trong nước cung cấp dịch vụ trên
  không gian mạng tại Việt Nam, thu dữ liệu cá nhân hay dữ liệu người dùng tạo ra, phải lưu tại Việt Nam, không chờ
  yêu cầu; doanh nghiệp nước ngoài chỉ khi Bộ trưởng Bộ Công an quyết định (Điều 19 khoản 3, 6); log hệ thống, log IP
  ít nhất 12 tháng (Điều 20 khoản 3, Điều 22 khoản 3). Nguồn thứ cấp (EY 18/9/2026, mva.vn); phapluat.gov.vn trả 403 —
  **cần đối chiếu văn bản gốc**, nhất là log 12 tháng áp cho ai.
- **Hiện trạng:** `COMPLIANCE*.md` ghi NĐ 333 "chưa xác nhận"; `data_residency` không đặt mặc định; IP của `comments`,
  `forms` giữ 90 ngày (`AUTOXIDE_COMMENTS_IP_RETENTION_DAYS`…).
- **Đã sửa:** `COMPLIANCE.md` / `.vi.md` mục "Nơi lưu dữ liệu", `DECISIONS.md`.
- **Đề xuất:** `autoxide doctor` cảnh báo khi vùng pháp lý `vn` mà khách chưa đặt `data_residency` hay placement
  không ở `VN`; quyết định (sau khi đối chiếu Điều 20, 22) mặc định giữ log IP ≥ 12 tháng hay để người vận hành chọn —
  hai luật (tối thiểu hoá dữ liệu / lưu log) kéo ngược nhau.

### R2-6 · Hồ sơ chuyển dữ liệu ra nước ngoài không được miễn cho doanh nghiệp nhỏ — **nên sửa, tài liệu đã sửa**

- **Căn cứ:** Luật 91/2025/QH15 Điều 20 (hồ sơ đánh giá tác động chuyển dữ liệu, nộp bản chính trong 60 ngày kể từ lần
  chuyển đầu), Điều 38 + NĐ 356/2025 Điều 41 (doanh nghiệp nhỏ, khởi nghiệp được chọn không làm Điều 21, 22, 33 khoản
  2 trong 5 năm từ 01/01/2026; hộ kinh doanh, doanh nghiệp siêu nhỏ không thời hạn; không miễn khi xử lý dữ liệu
  nhạy cảm hay từ 100.000 chủ thể). Điều 20 không nằm trong danh sách miễn. NĐ 356 Điều 18 (Mẫu 09). Bản chép toàn văn
  (luatvietnam, ketoananpha) — **cần đối chiếu văn bản gốc**.
- **Hiện trạng:** `COMPLIANCE.md` ghi "miễn trừ cho doanh nghiệp nhỏ cần đối chiếu"; module `ai`, mail, SMS, lưu trữ
  gửi dữ liệu ra nước ngoài khi khách chọn nhà cung cấp nước ngoài.
- **Đã sửa:** `COMPLIANCE*.md`. Code (`Module::processors`, `doctor`) vẫn là nợ sau 1.0 của LG-6.

### R2-7 · Gói khuyến mại chặt hơn NĐ 239/2026 — **nên sửa**

- **Căn cứ:** NĐ 239/2026/NĐ-CP (26/6/2026, hiệu lực ngay) sửa NĐ 81/2018: bãi bỏ hạn mức giá trị hàng khuyến mại, mức
  giảm giá tối đa **và trần tổng thời gian giảm giá trong năm**; chương trình khách hàng thường xuyên không phải thông
  báo; chỉ còn phải thông báo Sở Công Thương chương trình bán hàng kèm phiếu dự thi có giải từ 100 triệu đồng không
  thực hiện trên nền tảng trực tuyến (chậm nhất 3 ngày làm việc trước); khuyến mại may rủi vẫn đăng ký. TT 39/2025/TT-BCT
  (50%, 100% cho đợt tập trung) Bộ Công Thương vẫn ghi còn hiệu lực; VCCI (27/10/2026) nêu Điều 10 sau sửa vẫn dẫn
  "Điều 7". Nguồn: KPMG (đọc toàn văn), LuatVietnam, VCCI — thứ cấp; **chưa đọc bản gốc NĐ 239**.
- **Hiện trạng:** `legal_limits.json` v2 giữ 50% và 120 ngày / năm; `notice_rules.json` v2 buộc thông báo giảm giá, quà,
  phiếu… và **chặn bật** khi chưa ghi nhận đã thông báo. Không vi phạm (chặt hơn) nhưng chặn người bán vô ích.
- **Đề xuất:** đọc bản Công báo NĐ 239, nhập gói `legal_limits` / `notice_rules` bản 3 từ 26/6/2026: bỏ 120 ngày, giữ
  50% theo TT 39 (cảnh báo), thông báo chỉ cho trường hợp còn lại.

### R2-8 · Lý do ẩn đánh giá rộng hơn ngoại lệ của luật — **nên sửa**

- **Căn cứ:** Luật BVQLNTD 19/2023/QH15 Điều 10 khoản 3 điểm c: cấm "sử dụng biện pháp ngăn hiển thị hoặc hiển thị không
  trung thực kết quả phản hồi, đánh giá của người tiêu dùng… trừ trường hợp phản hồi, đánh giá đó vi phạm quy định của
  pháp luật, trái đạo đức xã hội" (bản chép hethongphapluat, trích nguyên văn).
- **Hiện trạng:** `moderation.hide_reasons` cho `spam`, `illegal_content`, `personal_data`, `unrelated`, `offensive`;
  `orders` ánh xạ `not_about_product` → `unrelated`. `illegal_content`, `personal_data`, `offensive` nằm trong ngoại lệ;
  `spam` (quảng cáo trá hình) có thể coi là không phải đánh giá; `unrelated` dễ bị dùng để ẩn đánh giá tiêu cực về
  giao hàng, người bán — những thứ vẫn là "phản hồi, đánh giá" được bảo vệ.
- **Đề xuất:** quy tắc bản mới bỏ `unrelated` (hoặc chỉ cho nội dung không nói về hàng, dịch vụ, người bán, giao dịch,
  kèm ghi chú bắt buộc); `orders` đổi mô tả lý do. Đổi hành vi — phiên riêng, có test.

### R2-9 · Giảm 30% thuế TNCN 2026–2027 cho cá nhân kinh doanh — **nên sửa, cần đối chiếu**

- **Căn cứ:** NQ 43/2026/QH16 (thông qua 24/8/2026, hiệu lực ngay): giảm 30% thuế TNCN phải nộp của kỳ 2026, 2027 cho
  cá nhân kinh doanh cư trú có doanh thu không quá 10 tỷ đồng / năm (báo chí, chưa đọc toàn văn). Luật sửa thuế TNDN, thuế
  sử dụng đất phi nông nghiệp, TNCN (thông qua 20/11/2026, hiệu lực 01/01/2027; số hiệu chưa xác minh): hộ trên ngưỡng tới
  10 tỷ (trước 3 tỷ) được chọn tính theo thu nhập hay theo doanh thu từ kỳ 2027.
- **Hiện trạng:** gói `vn` bản 9 và `POST /api/v1/tax/withholding` không có mức giảm. Core không tính quyết toán TNCN của
  hộ (chỉ khấu trừ thay của sàn).
- **Đề xuất:** đọc toàn văn NQ 43/2026: mức giảm có áp vào số sàn khấu trừ thay theo từng giao dịch không; nếu có thì gói
  bản mới (kiểm độc lập). Ghi nhận luật 20/11/2026 cho LG-8 sau 1.0.

### R2-10 · Dữ liệu nhạy cảm theo NĐ 356/2025 Điều 4 — **nên sửa** (nâng LG-15)

- **Căn cứ:** NĐ 356/2025 Điều 4 khoản 1 (bản chép toàn văn): dữ liệu nhạy cảm gồm vị trí cá nhân xác định qua dịch vụ
  định vị; dữ liệu ngân hàng (tài khoản, thẻ, lịch sử giao dịch); **dữ liệu sử dụng dịch vụ viễn thông, mạng xã hội,
  truyền thông trực tuyến và dịch vụ trực tuyến khác kèm lịch sử hoạt động trực tuyến**. Xử lý dữ liệu nhạy cảm làm mất
  quyền miễn của doanh nghiệp nhỏ (R2-6). NĐ 330/2026/NĐ-CP (19/8/2026) phạt quảng cáo theo hành vi không có đồng ý 50–70
  triệu đồng (thứ cấp).
- **Hiện trạng:** `DataCategory::Sensitive` chỉ cho KYC, ghi âm, câu trả lời tự do; analytics gắn tài khoản, lịch sử mua,
  lịch sử phiên xếp `basic` / `security`.
- **Đề xuất:** rà phân loại `Manifest::retention` / `x-data-class` theo Điều 4; analytics gắn tài khoản chỉ chạy sau đồng
  ý riêng; tài liệu cho khách biết hệ quả với quyền miễn. Chạm dữ liệu cá nhân — phiên riêng, kiểm độc lập.

### R2-11 · Thuế TTĐB nước giải khát có đường từ 01/01/2027 — **nên sửa**

- **Căn cứ:** Luật Thuế TTĐB 66/2025/QH15 (hiệu lực 01/01/2026) Điều 8: nước giải khát theo TCVN có hàm lượng đường trên
  5 g / 100 ml chịu 8% từ 01/01/2027, 10% từ 01/01/2028; người nộp là cơ sở sản xuất, gia công, nhập khẩu (Điều 4), không
  phải nhà bán lẻ. Bản chép toàn văn (expertis). Luật 09/2026/QH16 chỉ sửa thuế suất ô tô điện.
- **Hiện trạng:** gói `vn` có `excise.beer`, không có danh mục nước giải khát có đường.
- **Đề xuất:** gói bản mới thêm danh mục `excise.sugary_drinks` (8% từ 2027, 10% từ 2028) cho khách sản xuất / nhập
  khẩu, GTGT tính trên giá đã có TTĐB như bia; chạm thuế — kiểm độc lập. Không gấp với khách bán lẻ.

### R2-12 · Nhãn hàng hoá: NĐ 37/2026 thay NĐ 43/2017 — **nên sửa**

- **Căn cứ:** NĐ 37/2026/NĐ-CP (23/01/2026, hiệu lực ngay, hướng dẫn Luật Chất lượng sản phẩm, hàng hoá) thay NĐ 43/2017 và
  NĐ 111/2021; nhãn in trước đó dùng tối đa 2 năm (Điều 98, tới 23/01/2028); lần đầu cho nhãn điện tử. Nguồn: EY (đọc
  toàn văn), Luật Việt An, hethongphapluat — thứ cấp.
- **Hiện trạng:** `restrictions.json` (`origin`, `responsible_party`, `expiry_date`, `ingredients`, `net_quantity`) dẫn
  NĐ 43/2017 Điều 10, Phụ lục I, không có ngày hiệu lực.
- **Đề xuất:** đọc điều khoản nội dung bắt buộc của NĐ 37/2026, nhập gói `restrictions` bản mới có dòng từ 23/01/2026.

### R2-13 · Hệ thống AI: phân loại rủi ro và hạn chuyển tiếp 01/3/2027 — **nên sửa, cần đối chiếu**

- **Căn cứ:** Luật Trí tuệ nhân tạo 134/2025/QH15 (10/12/2025, hiệu lực 01/3/2026; đọc văn bản gốc) Điều 9–10 (nhà cung
  cấp tự phân loại; hệ thống rủi ro trung bình — người dùng có thể không biết đang tương tác với AI — phải có hồ sơ và báo
  Bộ KH&CN qua Cổng một cửa trước khi dùng), Điều 11 (minh bạch, nhãn), Điều 35 (hệ thống có trước 01/3/2026 tuân thủ trước
  01/3/2027). Điều 33 bãi bỏ chương AI của Luật Công nghiệp công nghệ số 71/2025. NĐ 142/2026/NĐ-CP (30/4/2026, hiệu lực
  01/5/2026) Điều 18 khoản 4 miễn nhãn cho văn bản AI chỉ sửa lỗi, tóm tắt, diễn đạt lại, dịch (thứ cấp).
- **Hiện trạng:** nhãn `ai_generated` / `ai_assisted` / `auto_reply` đã có; tài liệu `AI.md` chỉ dẫn EU AI Act. Trả lời tự
  động của `support` gắn nhãn nên người dùng biết là AI (giảm rủi ro), mô hình chỉ phân loại.
- **Đã sửa:** `AI.md` / `.vi.md`, `DECISIONS.md` thêm căn cứ Luật 134 và NĐ 142.
- **Đề xuất:** tài liệu hướng dẫn khách tự phân loại (thấp / trung bình) cho trả lời tự động và chatbot, nêu thủ tục Cổng
  một cửa nếu là trung bình — cần người có chuyên môn xác nhận phân loại.

### R2-14 · Xác thực điện tử người bán từ 01/01/2027 và NĐ 320/2026 — **nên sửa, cần đối chiếu**

- **Căn cứ:** NĐ 248/2026 Điều 52 khoản 2 (xác thực điện tử người bán, người livestream từ 01/01/2027), Điều 18 (khớp hồ
  sơ hiện có). NĐ 320/2026/NĐ-CP (13/8/2026, hiệu lực 28/9/2026) và NĐ 392/2026/NĐ-CP (20/10/2026) sửa NĐ 69/2024 về định
  danh điện tử; một nguồn báo chí (cafef) nói tài khoản người bán, livestream, tiếp thị liên kết phải liên kết VNeID, tài
  khoản cũ xong trước 31/12/2026 — **chưa xác nhận bằng văn bản**; không thấy văn bản buộc "định danh mức 2".
- **Hiện trạng:** `IdentityVerifier` chưa có bộ nối thật; người duyệt nhập tay mục Điều 18.
- **Đề xuất:** đọc NĐ 320/2026; nếu buộc VNeID thì tài liệu nói rõ duyệt tay không đủ và bộ nối VNeID / eKYC là điều kiện
  của module sàn (đóng băng tới sau 1.0 — chủ dự án quyết).

## C. Ghi nhận (đã kiểm, đúng hay chỉ theo dõi)

- **GTGT 8% hết 31/12/2026.** NQ 204/2025/QH15 Điều 2; kỳ họp thứ 2 Quốc hội khoá XVI (NQ 64/2026/QH16 ngày 01/12/2026,
  38 luật, 18 nghị quyết) không gia hạn; LuatVietnam 03/12/2026 xác nhận trở về 10% từ 01/01/2027 (thứ cấp). Gói `vn`
  đúng. **Tra lại ngày 30–31/12/2026** phòng văn bản phút chót.
- **Hoá đơn điện tử.** NĐ 254/2026 và TT 91/2026 (hiệu lực 01/7/2026) chưa bị sửa (Công văn 4831/CT-CS chỉ hướng dẫn).
- **Luật Quản lý thuế 108/2025** (hiệu lực 01/7/2026); Luật 15/2026/QH16 sửa nhỏ Điều 37, 38 từ 01/3/2027 — không ảnh hưởng.
- **Thanh toán.** NĐ 52/2024/NĐ-CP chưa sửa; Điều 8 khoản 7 cấm trung gian thanh toán không phép, thu hộ chi hộ là dịch vụ
  trung gian (Điều 3 khoản 17) — thiết kế "tiền đi qua đối tác có giấy phép" đúng. Không thấy quy định cấm COD.
- **NĐ 330/2026/NĐ-CP** (19/8/2026, hiệu lực ngay) xử phạt an ninh mạng và dữ liệu cá nhân: tổ chức tới 3 tỷ đồng, chuyển
  dữ liệu ra nước ngoài tới 5% doanh thu tại Việt Nam năm trước; ra quyết định tự động bằng AI không có người xem lại
  50–100 triệu — core không để AI tự quyết về người dùng (trả lời tự động chỉ phân loại câu mẫu).
- **Luật Quảng cáo sửa đổi 75/2025/QH15** (hiệu lực 01/01/2026) và NĐ 342/2025/NĐ-CP (15/02/2026): nhận diện quảng cáo
  trên mạng, gỡ trong 24 giờ khi cơ quan yêu cầu — nghĩa vụ của khách; core trung lập.
- **Luật Giao dịch điện tử 20/2023/QH15** đã sửa nhiều lần (hợp nhất 36/VBHN-VPQH; Luật 20/2026/QH16 từ 01/3/2027 chỉ đổi
  cơ quan quản lý dịch vụ tin cậy) — khái niệm thông điệp dữ liệu, chữ ký điện tử không đổi.
- **Luật Dữ liệu 60/2024 + NĐ 165/2025:** thủ tục chuyển dữ liệu cốt lõi / quan trọng gần như không chạm doanh nghiệp TMĐT
  thường.
- **Thuốc lá, rượu, N2O** (`restrictions.json`): N2O cấm từ 01/01/2027 đúng (Luật 24/2026/QH16). Luật sửa Luật PCTH thuốc
  lá thông qua 21/11/2026, hiệu lực 01/7/2027, cấm bán trên sàn TMĐT, giao dịch điện tử khác, máy bán tự động, trừ giao
  dịch giữa các bên kinh doanh thuốc lá hợp pháp — số hiệu chưa có; gói đang chọn mức chặt (mục lộ trình còn mở). Nghị
  quyết kỳ họp thứ 2 cho kéo dài văn bản theo NQ 206/2025/QH15 (gồm NQ 66.18/2026) từ 01/3/2027 tới khi có luật thay, chậm
  nhất 31/12/2027; Chính phủ công bố danh mục trước 01/3/2027 — dòng thuốc lá hết 01/3/2027 của gói có thể phải kéo dài.
- **An toàn thực phẩm:** NĐ 46/2026 vẫn tạm ngưng (NQ 15/2026/NQ-CP) tới khi Luật ATTP sửa đổi có hiệu lực; luật này để kỳ
  họp thứ 3 (2027) — dòng `health_supplements` vẫn đúng.
- **NĐ xử phạt TMĐT mới:** chưa ban hành tới hết tháng 10/2026 (QĐ 776/QĐ-TTg giao quý IV/2026) — vẫn NĐ 98/2020 sửa bởi
  NĐ 17/2022, NĐ 24/2025.
- **Khiếu nại người tiêu dùng:** không thấy hạn "7 ngày làm việc" trong Luật 19/2023 (mốc 7 ngày làm việc ở Điều 26 là cấp
  bản sao hợp đồng); `cases.deadlines` ghi 7 ngày là mặc định, xác nhận tiếp nhận 24 giờ — chặt hơn. Điều về hạn xác nhận
  tiếp nhận khiếu nại **cần đối chiếu**.

## D. Mốc sắp tới (trước / ngay sau 1.0)

| Ngày | Việc | Ảnh hưởng |
| --- | --- | --- |
| 30–31/12/2026 | Tra lại gia hạn GTGT 8% | Có thì nhập gói thuế mới |
| 01/01/2027 | Nghị định thay NĐ 91/2020 (dự thảo: nhãn `[QC]` / `[AD]` đầu tiêu đề, gọi 08–17, lưu bằng chứng đồng ý ≥ 1 năm, xác nhận từ chối, kiểm "Danh sách không quảng cáo") — nếu ban hành | Quy tắc `notifications.*` bản mới; R2-2 |
| 01/01/2027 | Xác thực điện tử người bán, người livestream (NĐ 248 Điều 52.2); TTĐB nước có đường 8%; N2O cấm; luật sửa TNCN (hộ tới 10 tỷ) | R2-11, R2-14 |
| trước 01/3/2027 | Danh mục văn bản theo NQ 206 được kéo dài (NQ 66.18) | `restrictions.json` dòng thuốc lá, rượu |
| 01/3/2027 | Hạn chuyển tiếp hệ thống AI (Luật 134 Điều 35); Luật sửa Luật Kế toán; Luật 20/2026/QH16 | R2-13 |
| 30/6/2027 | Hết chuyển tiếp website TMĐT đã xác nhận trước 01/7/2026 (NĐ 248 Điều 53) | Đã có trong danh sách kiểm |
| 01/7/2027 | Luật sửa 4 luật (gồm BVQLNTD: đồng ý riêng từng mục đích; thông qua 13/11/2026); Luật sửa PCTH thuốc lá; Luật An ninh dữ liệu (5 mức rủi ro) | Sổ đồng ý đã theo mục đích; `restrictions.json` |
| 2027 (chưa ngày) | NĐ sửa NĐ 147/2024 (dưới 16 tuổi); Luật ATTP sửa đổi; NĐ xử phạt TMĐT | Theo dõi |

## E. Cần người có chuyên môn / văn bản gốc

1. NĐ 333/2026 Điều 19–22: phạm vi "doanh nghiệp trong nước" và log 12 tháng — R2-5.
2. Bản gốc NĐ 239/2026 (thông báo, trần 50% còn hiệu lực không) — R2-7.
3. NQ 43/2026/QH16 có áp vào khấu trừ thay theo giao dịch không; số hiệu luật sửa TNCN 20/11/2026 — R2-9.
4. NĐ 320/2026 và VNeID cho người bán trên sàn — R2-14.
5. Phân loại rủi ro AI của trả lời tự động / chatbot theo Luật 134 Điều 9–10 — R2-13.
6. Luật 91/2025 (bản Công báo) Điều 20, 23, 24, 38 và NĐ 356/2025 Điều 4, 5, 18, 28, 29, 41 — đang dựa bản chép.
7. Số hiệu Luật sửa PCTH thuốc lá, Luật sửa 4 luật, Luật An ninh dữ liệu khi lên Công báo.

## Cách làm vòng này

Bốn agent tra cứu song song (thuế / hoá đơn; dữ liệu cá nhân / an ninh mạng / AI; TMĐT / khuyến mại / người tiêu dùng;
thanh toán / SHTT / tin nhắn rác), mỗi agent nhận danh sách kết luận đang có trong repo và phải ghi loại nguồn (gốc /
chép / thứ cấp) và độ tin cậy. Phiên chính đọc lại nguyên văn những chỗ dẫn tới sửa dữ liệu (NĐ 91/2020 bản ký; NĐ
17/2023 hợp nhất; Luật 19/2023 Điều 10 khoản 3), rà code của `compliance`, `notifications`, `newsletter`, `orders`,
`invoices`, `tax`, `audit`, `comments`, `forms` và tài liệu `COMPLIANCE`, `NOTIFICATIONS`, `NEWSLETTER`, `AI`, `MONEY`,
`TAX`. Vòng cuối (trên bản RC) nên kiểm lại các điểm "chặn 1.0", mốc 31/12/2026 và các mục ở phần E.
