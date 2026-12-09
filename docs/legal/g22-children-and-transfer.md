# G22 mục 4–5: dữ liệu cá nhân của trẻ em, chuyển dữ liệu cá nhân ra nước ngoài

> **Ghi chú 09/12/2026:** báo cáo này viết khi repo còn các module nghiệp vụ (`compliance`, `tax`, `ledger`, `invoices`,
> `orders`, `content`, `ai`…). Chúng đã được gỡ khỏi repo (code còn trong lịch sử Git và ở nhánh
> `claude/archive-modules-2026-12-09`); các file `docs/COMPLIANCE.md`, `docs/TAX.md`, `docs/AI.md`… nhắc dưới đây không còn.
> Báo cáo giữ nguyên như bản ghi của lần rà; phần còn áp cho core là dữ liệu cá nhân của tài khoản, thông báo và nơi lưu dữ liệu.

> **Do AI rà 08/12/2026, không phải ý kiến pháp lý.** Theo luật số hai của `CLAUDE.md`, agent tự quyết và ghi nguồn đã
> đọc. Mỗi căn cứ ghi rõ đã đọc **bản ký / Công báo** (văn bản gốc), **bản chép toàn văn** (trang chép lại văn bản, có
> chú thích sửa đổi) hay chỉ **nguồn thứ cấp** (báo chí, công ty luật). Đây là giai đoạn 1 (tra luật, thiết kế); code là
> giai đoạn 2, phải qua kiểm độc lập.

Phạm vi: mục 4 (LG-5) và mục 5 (LG-6) của G22 trong `docs/ROADMAP.md`, trên `develop` ngày 08/12/2026. Đã đọc trước:
`docs/DECISIONS.md` (phần pháp lý, dữ liệu cá nhân, `data_residency`), `modules/compliance` (`ConsentLedger`, sổ mục đích
có bên nhận + nước, doctor `compliance.data_residency`, quy tắc `rules/vn.json`), `docs/legal/review-2026-11-r1/` (LG-5,
LG-6), `docs/legal/review-2026-12-r2/` (R2-5, R2-6, R2-10).

## Nguồn đã đọc

| Văn bản | Hiệu lực | Bản đã đọc |
| --- | --- | --- |
| Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15 (thông qua 26/6/2025) | 01/01/2026 | **Bản ký** (ảnh quét bản có chữ ký, luatvietnam: `static3.luatvietnam.vn/uploaded/others/2025/08/21/luat-91-2025-qh15_2108094941.pdf`), đã đọc trang 11–14 (Điều 19–24); các điều khác đọc bản dịch tiếng Anh cùng nguồn, đối chiếu số điều với bản ký |
| NĐ 356/2025/NĐ-CP (31/12/2025) hướng dẫn Luật 91 | 01/01/2026 | **Bản chép toàn văn** luatvietnam (có chú thích sửa đổi), gồm phụ lục Mẫu 01a, 09 |
| NĐ 392/2026/NĐ-CP (20/10/2026), Chương VII sửa NĐ 356 (Điều 42–45) | 15/11/2026 | **Bản chép toàn văn** luatvietnam; ngày ký và hiệu lực đối chiếu **bản tổng hợp văn bản QPPL tháng 10/2026 của Văn phòng Chính phủ** (`datafiles.chinhphu.vn/.../tcbcvbqppl10.2026bh.signed.pdf`, mục XV) |
| Luật Trẻ em 102/2016/QH13 | 01/6/2017 | **Bản chép toàn văn** (caselaw.vn): Điều 1, 6, 21, 54 |
| NĐ 56/2017/NĐ-CP hướng dẫn Luật Trẻ em | 01/7/2017 | **Bản chép** từng điều (hethongphapluat): Điều 33–36 |
| NĐ 147/2024/NĐ-CP (Internet, thông tin trên mạng) | 25/12/2024 | **Bản chép toàn văn** luatvietnam (ghi chỉ bị sửa bởi NĐ 116/2026 ở Điều 9, 13): Điều 23, 27, 39, 48, 56 |
| Bộ luật Dân sự 91/2015/QH13 | 01/01/2017 | **Bản chép** (hethongphapluat): Điều 21, 32, 136 |
| Luật An ninh mạng 116/2025/QH15 (10/12/2025) | 01/7/2026 | **Bản chép toàn văn** (ketoananpha): Điều 25 |
| NĐ 333/2026/NĐ-CP (19/8/2026) hướng dẫn Luật An ninh mạng | 19/8/2026 | **Công báo số 499 ngày 04/9/2026** (bản PDF có chữ ký số của Công báo): Điều 19, 20, 30, 31 |

Không đọc được (mạng phiên trả 403 hay hết giờ): vbpl.vn, vbpl.moj.gov.vn (bản `.doc` NĐ 356, NĐ 147, Luật 116),
vanban.chinhphu.vn, thuvienphapluat.vn. Chưa đọc: NĐ 330/2026/NĐ-CP (xử phạt), NQ 22/2026/NQ-CP (chỉ thấy chú thích: Bộ
Công an nhận hồ sơ, chuyển Công an tỉnh), luật sửa Luật Trẻ em (Quốc hội thông qua 21/11/2026, chưa có trên Công báo —
chỉ đọc tin Báo Lào Cai 30/11/2026), dự thảo sửa NĐ 147/2024 về người dưới 16 tuổi (chỉ có tin báo về dự thảo, chưa ban
hành).

---

## Mục 4 — Dữ liệu cá nhân của trẻ em

### Nghĩa vụ và căn cứ

1. **Trẻ em là người dưới 16 tuổi.** Luật Trẻ em 102/2016 Điều 1: "Trẻ em là người dưới 16 tuổi." Luật 91/2025 không định
   nghĩa lại; Điều 5 khoản 1 cho áp luật liên quan.
2. **Người đại diện theo pháp luật thay mặt thực hiện quyền của trẻ** — gồm quyền đồng ý / không đồng ý / rút đồng ý
   (Điều 4 khoản 1 điểm b). Luật 91/2025 Điều 24 khoản 2 (bản ký, trang 14): "Đối với trẻ em, người bị mất hoặc hạn chế
   năng lực hành vi dân sự hoặc người có khó khăn trong nhận thức, làm chủ hành vi thì người đại diện theo pháp luật thay
   mặt thực hiện các quyền của chủ thể dữ liệu cá nhân, trừ các trường hợp quy định tại khoản 1 Điều 19 của Luật này."
   Người đại diện theo pháp luật: cha, mẹ đối với con chưa thành niên; người giám hộ; người do Toà án chỉ định (BLDS 2015
   Điều 136).
3. **Công bố, tiết lộ đời tư của trẻ từ đủ 7 tuổi cần đồng ý của cả trẻ và người đại diện.** Luật 91/2025 Điều 24 khoản 2
   câu 2: "Việc xử lý dữ liệu cá nhân của trẻ em nhằm công bố, tiết lộ thông tin về đời sống riêng tư, bí mật cá nhân của
   trẻ em từ đủ 07 tuổi trở lên thì phải có sự đồng ý của trẻ em và người đại diện theo pháp luật." Cùng ý: Luật Trẻ em
   Điều 6 khoản 11 (cấm công bố, tiết lộ đời tư của trẻ "mà không được sự đồng ý của trẻ em từ đủ 07 tuổi trở lên và của
   cha, mẹ, người giám hộ"); NĐ 56/2017 Điều 36 khoản 1 (đưa thông tin bí mật đời sống riêng tư của trẻ lên mạng phải có
   đồng ý của cha, mẹ, người chăm sóc và trẻ từ đủ 07 tuổi). NĐ 56/2017 Điều 33 liệt kê thông tin đó rộng: tên, tuổi, đặc
   điểm nhận dạng, hình ảnh, thành viên gia đình, số điện thoại, địa chỉ, trường lớp, bạn bè, "thông tin về dịch vụ cung
   cấp cho cá nhân trẻ em".
4. **Ngừng xử lý** khi người đã đồng ý (khoản 2) rút đồng ý, hay khi cơ quan có thẩm quyền yêu cầu có đủ căn cứ — trừ khi
   luật khác quy định (Luật 91/2025 Điều 24 khoản 3).
5. **Đồng ý phải kiểm chứng được và bên kiểm soát chịu trách nhiệm chứng minh.** Luật 91/2025 Điều 9 (tự nguyện, biết rõ
   loại dữ liệu, mục đích, bên kiểm soát, quyền; rõ ràng, in / sao chép được; từng mục đích; im lặng không là đồng ý;
   còn hiệu lực tới khi chủ thể đổi); NĐ 356/2025 Điều 6 khoản 1 ("bảo đảm khả năng kiểm chứng được về việc xác định chủ
   thể dữ liệu cá nhân đã thực hiện sự đồng ý, thời điểm và nội dung được đồng ý"), khoản 2 (lưu sự đồng ý; tranh chấp thì
   bên kiểm soát chứng minh), khoản 3 (không mặc định đồng ý).
6. **Mạng xã hội, trò chơi điện tử (NĐ 147/2024, luật hiện hành):** lưu họ tên, ngày sinh, số điện thoại Việt Nam khi đăng
   ký; "trường hợp người sử dụng dịch vụ mạng xã hội là trẻ em (dưới 16 tuổi) thì cha, mẹ hoặc người giám hộ ... đăng ký
   tài khoản bằng thông tin của cha, mẹ hoặc người giám hộ ... và có trách nhiệm giám sát, quản lý nội dung trẻ em truy
   cập, đăng tải và chia sẻ" (Điều 27 khoản 3 điểm a cho mạng xã hội trong nước; Điều 23 cho bên nước ngoài; Điều 56 khoản 1
   cho người chơi trò chơi điện tử; Điều 39, 48 cho doanh nghiệp game). Dự thảo sửa NĐ 147 (cấm người dưới 16 đăng bài,
   giới hạn 60 phút game) **chưa ban hành** — theo dõi.
7. **Người 16–17 tuổi** không còn là "trẻ em" theo Luật Trẻ em nên Điều 24 Luật 91 không áp; họ tự thực hiện quyền chủ thể
   (BLDS Điều 21 khoản 4: người từ đủ 15 đến dưới 18 tự xác lập giao dịch dân sự, trừ bất động sản, động sản phải đăng ký
   và trường hợp luật đòi). Xem "Chỗ chưa chắc".
8. **Xác minh tuổi:** luật hiện hành **không quy định phương thức**. NĐ 13/2023 (Điều 20, buộc "xác minh tuổi") đã hết hiệu
   lực từ 01/01/2026 (NĐ 356 Điều 42 khoản 2); NĐ 356 không có điều riêng về trẻ em. Chỉ có NĐ 147 buộc mạng xã hội /
   game lưu ngày sinh. Luật 91 Điều 29 khoản 2 cấm mạng xã hội đòi ảnh giấy tờ tuỳ thân để xác thực tài khoản.

### Ai chịu nghĩa vụ gì

- **Khách dùng Autoxide (bên kiểm soát dữ liệu):** quyết dịch vụ có dành cho / có thể có trẻ em không; soạn câu xin đồng
  ý; xin đồng ý của người đại diện (và của trẻ ≥ 7 tuổi khi công bố đời tư); giữ và chứng minh đồng ý; ngừng xử lý khi rút
  hay khi cơ quan yêu cầu; nếu là mạng xã hội / game thì thêm nghĩa vụ NĐ 147. Người vận hành nền tảng SaaS chạy Autoxide
  cho khách là bên xử lý.
- **Core phải cung cấp công cụ:** cấu hình theo khách; hỏi ngày sinh khi đăng ký; luồng người đại diện xác nhận trước khi
  tài khoản của người dưới 16 hoạt động; sổ đồng ý ghi người đồng ý thay (vai, quan hệ, cách xác minh); đồng ý kép cho
  mục đích công bố đời tư; rút đồng ý từ cả hai phía; dữ liệu độ tuổi là quy tắc có ngày hiệu lực.

### Dữ liệu cần lưu để chứng minh đồng ý

Theo NĐ 356 Điều 6 khoản 1–2: ai đồng ý (định danh kiểm chứng được), lúc nào, nội dung gì. Với người đồng ý thay thêm:
đồng ý thay cho ai, với vai gì. Cụ thể mỗi bản ghi đồng ý của người dưới 16:

- chủ thể (tài khoản của trẻ) và nhóm tuổi lúc đồng ý (`under_7` / `from_7`), tính từ ngày sinh tự khai;
- người đồng ý: tài khoản / email / số điện thoại **đã xác thực** của người đại diện (khoá băm như sổ hiện có);
- vai: `parent` / `guardian` / `court_appointed`; quan hệ tự khai (≤ 64 ký tự); người đại diện tự khai đủ 18 tuổi;
- cách xác minh người đại diện: `verified_email` / `verified_phone` / `staff_recorded` (nhân sự ghi tay khi nhận hồ sơ
  giấy — cho người bị hạn chế năng lực hành vi, người do Toà án chỉ định);
- câu đã hiển thị + phiên bản, kênh, nguồn, thời điểm, IP băm (như bằng chứng hiện có);
- với mục đích công bố đời tư và trẻ từ đủ 7 tuổi: thêm bản ghi đồng ý của chính trẻ, cùng nhóm.

---

## Mục 5 — Chuyển dữ liệu cá nhân ra nước ngoài

### Khi nào là "chuyển xuyên biên giới"

Luật 91/2025 Điều 20 khoản 1 (bản ký, trang 11): (a) chuyển dữ liệu đang lưu ở Việt Nam đến hệ thống lưu trữ đặt ngoài
lãnh thổ; (b) tổ chức, cá nhân tại Việt Nam chuyển dữ liệu cho tổ chức, cá nhân ở nước ngoài; (c) dùng nền tảng ở ngoài
lãnh thổ để xử lý dữ liệu thu thập tại Việt Nam. NĐ 356/2025 Điều 17 khoản 1 cụ thể hoá (a): "... đến hệ thống máy chủ đặt
ngoài lãnh thổ ... **hoặc trên dịch vụ điện toán đám mây của nhà cung cấp dịch vụ ở nước ngoài**"; Mẫu 09 mục II.1 thêm
1.4 "chuyển ... thông qua đối tác, đại lý trung gian tại Việt Nam".

Áp vào Autoxide (do AI quyết):

| Bên nhận | Chuyển xuyên biên giới? |
| --- | --- |
| Module `ai` gọi Anthropic / OpenAI / Gemini / OpenRouter… với nội dung có dữ liệu cá nhân (tin nhắn hội thoại, đánh giá, email) | Có — (b) / (c) |
| Ollama, vLLM tự chạy trên máy ở Việt Nam | Không |
| Mail qua nhà cung cấp SMTP / API đặt hay là pháp nhân ở nước ngoài (địa chỉ email người nhận là dữ liệu cá nhân) | Có |
| SMS qua eSMS (Việt Nam) | Không, trừ khi nhà cung cấp tự chuyển tiếp — khách khai |
| File / media / backup trên S3 vùng ngoài Việt Nam, hay của nhà cung cấp nước ngoài kể cả vùng đặt tại Việt Nam (đọc chặt "nhà cung cấp dịch vụ ở nước ngoài") | Có |
| Mã theo dõi (GA4, Meta Pixel…) | Có (đã vào sổ mục đích có nước) |
| Thanh toán MoMo / SePay, vận chuyển GHN, hoá đơn SePay | Không (nhà cung cấp Việt Nam) |
| Webhook tới URL khách tự đặt | Không biết — khách tự khai nước |

### Hồ sơ đánh giá tác động chuyển dữ liệu (CTIA)

- **Phải lập và nộp** 01 bản chính trong **60 ngày kể từ ngày đầu tiên chuyển** (Luật 91 Điều 20 khoản 2), làm **một lần
  cho suốt thời gian hoạt động**, cập nhật theo Điều 22 (khoản 3).
- **Thành phần** (NĐ 356 Điều 18 khoản 2–3): báo cáo theo **Mẫu 09**; bản sao hợp đồng / văn bản chuyển giao ràng buộc bên
  chuyển và bên nhận; chính sách, quy trình bảo vệ dữ liệu. Báo cáo gồm: thông tin liên lạc các bên (chuyển, nhận, xử lý,
  khác); bộ phận / nhân sự bảo vệ dữ liệu; mục đích, loại dữ liệu, hoạt động chuyển, sơ đồ luồng; cách xin đồng ý, chính
  sách lưu trữ / xoá; phương án an toàn sau khi chuyển; sơ đồ hệ thống bên nhận; quy trình bên nhận chuyển tiếp cho bên
  thứ ba; kết quả tự đánh giá tuân thủ; đánh giá mức bảo vệ của bên nhận và rủi ro. Mẫu 09 Phần A mục II.3 bắt tích từng
  loại dữ liệu cơ bản (NĐ 356 Điều 3) và nhạy cảm (Điều 4), mục II.1 ghi số lượng chủ thể theo nhóm; Phần B bảng bên
  nhận (tên, mã số thuế, nhân sự bảo vệ dữ liệu, số / ngày hợp đồng, dịch vụ). Mục III.2.3 (tác động an ninh quốc gia)
  chỉ bắt khi chuyển dữ liệu cơ bản của trên 100.000 chủ thể hay nhạy cảm của trên 10.000 chủ thể.
- **Nộp cho ai, cách nộp, hạn trả lời** (NĐ 356 Điều 18 khoản 4–6, sửa bởi NĐ 392/2026 Điều 43, hiệu lực 15/11/2026):
  Cơ quan chuyên trách bảo vệ dữ liệu cá nhân thuộc Bộ Công an, kèm **Mẫu 01a** (tổ chức) / **01b** (cá nhân), trực tuyến,
  trực tiếp hay bưu chính. Bộ Công an phân loại, chuyển Công an cấp tỉnh theo địa bàn, quy mô, lĩnh vực; trả kết quả "đạt
  / đạt cần bổ sung / không đạt" trong **11 ngày làm việc**; hồ sơ chưa đủ thì bên chuyển hoàn thiện trong **30 ngày**.
  Hồ sơ phải luôn có sẵn cho kiểm tra.
- **Cập nhật** (NĐ 356 Điều 20; khoản 3 sửa bởi NĐ 392 Điều 45): định kỳ **6 tháng kể từ lần nộp đầu** khi có mục đích
  chuyển mới hay phát sinh / thay đổi bên kiểm soát, bên xử lý, bên thứ ba; **trong 10 ngày** khi tổ chức lại / giải thể,
  đổi bên cung cấp dịch vụ bảo vệ dữ liệu, đổi ngành nghề liên quan. Theo **Mẫu 03a / 03b**, qua Cổng dịch vụ công quốc
  gia, trực tiếp hay bưu chính.
- **Kiểm tra**: định kỳ tối đa 1 lần / năm, đột xuất khi có vi phạm hay sự cố (Luật 91 Điều 20 khoản 4). Phạt hành chính
  tổ chức vi phạm về chuyển xuyên biên giới tối đa **5% doanh thu năm trước** (Luật 91 Điều 8 khoản 4).
- Hồ sơ nộp theo NĐ 13/2023 trước 01/01/2026 vẫn còn giá trị, cập nhật theo luật mới (Luật 91 Điều 39 khoản 2).

### Ngoại lệ

- Luật 91 Điều 20 khoản 6: cơ quan nhà nước; tổ chức lưu dữ liệu **người lao động của mình** trên điện toán đám mây; chủ
  thể tự chuyển dữ liệu của mình.
- NĐ 356 Điều 17 khoản 3: báo chí; việc chuyển đã được công khai theo luật; khẩn cấp bảo vệ tính mạng, sức khoẻ, tài sản
  hay thực hiện nghĩa vụ luật định; quản lý nhân sự xuyên biên giới theo quy chế lao động; **cung cấp dữ liệu xuyên biên
  giới để ký hợp đồng hay làm thủ tục về vận chuyển xuyên biên giới, hậu cần, chuyển tiền, thanh toán, khách sạn, thị thực,
  học bổng**.
- **Không miễn cho doanh nghiệp nhỏ, khởi nghiệp, hộ kinh doanh, doanh nghiệp siêu nhỏ.** Luật 91 Điều 38 khoản 2–3 và
  NĐ 356 Điều 41 chỉ cho chọn không làm Điều 21, 22 và khoản 2 Điều 33 (và mất quyền đó khi xử lý dữ liệu nhạy cảm, kinh
  doanh dịch vụ xử lý dữ liệu, hay từ 100.000 chủ thể tích luỹ). Điều 20 không nằm trong danh sách — khớp R2-6.

### Nghĩa vụ đi kèm

- **Thoả thuận chuyển giao** với bên nhận (NĐ 356 Điều 7 khoản 1, áp cả chuyển cho bên xử lý theo Luật 91 Điều 17 khoản 1
  điểm d): mục đích; nhóm chủ thể và loại dữ liệu; thời hạn xử lý, xoá sau khi xong; cơ sở pháp lý; trách nhiệm bảo vệ;
  trách nhiệm thực hiện quyền của chủ thể; phối hợp khi có vi phạm. Dữ liệu nhạy cảm chuyển giao phải mã hoá / ẩn danh
  (khoản 2).
- **Điện toán đám mây** (NĐ 356 Điều 12 khoản 2, 4): hợp đồng nêu tuân thủ luật Việt Nam, luồng xử lý, vai trò các bên,
  biện pháp bảo mật, thời hạn xoá; dữ liệu cá nhân trên đám mây mã hoá khi nghỉ và khi truyền.
- **AI xử lý tự động** (NĐ 356 Điều 10 khoản 3): thông báo cho chủ thể việc xử lý tự động, giải thích nguyên tắc, cho chọn
  không tham gia. Ghi nhận để rà module `ai` (ngoài phạm vi G22).

### Lưu dữ liệu tại Việt Nam (an ninh mạng)

- Luật An ninh mạng 116/2025 Điều 25 khoản 3: doanh nghiệp trong nước và nước ngoài cung cấp dịch vụ trên mạng tại Việt
  Nam có thu thập, xử lý thông tin cá nhân, dữ liệu do người dùng tại Việt Nam tạo ra phải lưu dữ liệu này tại Việt Nam
  trong thời gian Chính phủ quy định.
- NĐ 333/2026 Điều 19 (Công báo 499): dữ liệu phải lưu tại Việt Nam gồm **thông tin cá nhân của người dùng tại Việt Nam**
  và dữ liệu họ tạo ra (tên tài khoản, thời gian sử dụng, thông tin thẻ tín dụng, email, IP đăng nhập / đăng xuất gần nhất,
  số điện thoại) (khoản 1); **doanh nghiệp trong nước lưu tại Việt Nam** (khoản 2) — không chờ yêu cầu; doanh nghiệp nước
  ngoài chỉ khi Bộ trưởng Bộ Công an quyết định, hạn 12 tháng (khoản 3, 6); hình thức lưu do doanh nghiệp quyết (khoản 5).
  Điều 20 khoản 1: thời gian lưu theo Điều 19 tính từ khi nhận yêu cầu, tối thiểu 24 tháng.
- Hệ quả: lưu tại Việt Nam **không cấm** gửi bản sao ra nước ngoài, nhưng bản chính phải ở Việt Nam và việc gửi ra ngoài
  là chuyển xuyên biên giới (phải có hồ sơ). `data_residency = VN` (doctor đã có) là điều kiện cần; sổ bên xử lý là phần
  còn thiếu.
- **Phát hiện ngoài phạm vi — nhật ký hệ thống 12 tháng:** Luật An ninh mạng Điều 25 khoản 2 điểm b buộc **mọi** doanh
  nghiệp trong nước và nước ngoài cung cấp dịch vụ trên mạng tại Việt Nam "lưu nhật ký hệ thống để phục vụ xác minh, điều
  tra"; NĐ 333 Điều 20 khoản 3: **tối thiểu 12 tháng**. Luật 116 Điều 2 khoản 11 định nghĩa nhật ký hệ thống: bản ghi thời
  gian, người dùng, hoạt động, trạng thái của hệ thống. Câu hỏi còn mở ở R2-5 ("áp cho ai") nay rõ: áp cho khách vận hành
  dịch vụ. Cần một mục lộ trình riêng xét mặc định giữ log đăng nhập / phiên (`auth`) và log request ≥ 12 tháng — giao
  điều phối, không làm ở đây.

### Core cần cung cấp để khách lập hồ sơ

Sổ bên xử lý tự gộp theo cấu hình đang chạy của từng khách: tên bên nhận, dịch vụ, nước của pháp nhân và nơi đặt dữ liệu,
loại dữ liệu (theo danh mục NĐ 356 Điều 3–4), mục đích, nhóm chủ thể, có ngoại lệ không; ngày lần đầu thấy dùng (mốc 60
ngày), ngày đổi (mốc cập nhật); bản nháp các phần Mẫu 09 core biết được (II.1, II.3, Phần B); doctor cảnh báo. Phần còn
lại (hợp đồng, nhân sự bảo vệ dữ liệu, đánh giá rủi ro, chữ ký) là của khách.

---

## Thiết kế giai đoạn 2 (đề xuất)

Nguyên tắc: core trung lập nghiệp vụ — chỉ biết "người dưới ngưỡng tuổi cần người đại diện", "mục đích có công bố đời
tư", "bên xử lý ở nước nào"; khái niệm "mạng xã hội", "game", "trường học" thuộc module hay cấu hình của khách. Con số luật
(16, 7, 60 ngày, 6 tháng, 10 ngày) là quy tắc có ngày hiệu lực trong gói `vn`, không viết cứng.

### Kernel (`autoxide-kernel`, khoảng 200–300 dòng + test)

- `privacy::Processor` (công khai, `#[non_exhaustive]`, builder): `key` (`<module>.<tên>`, vd `ai.text`), `name` (vd
  `Anthropic`), `service` (`ai` / `mail` / `sms` / `storage` / `payment` / `shipping` / `tracking` / `webhook` /
  `other`), `data_categories` (mã loại dữ liệu theo NĐ 356 Điều 3–4, vd `email`, `phone`, `name`, `free_text`,
  `online_activity`), `subjects` (`customers` / `staff` / `subscribers`…), `provider_country` và `data_country`
  (`Option<CountryCode>`, `None` = chưa biết), `exemption` (`Option<TransferExemption>`: `payment_or_shipping`,
  `own_staff_cloud`, …).
- Trait `privacy::DataProcessors { async fn for_tenant(&self, tenant: &TenantContext) -> Result<Vec<Processor>, Error> }`,
  module nộp bằng `context.contribute::<dyn DataProcessors>(…)`, kernel gộp vào registry như `PersonalDataExport` (thêm
  một dòng `route!` ở `module/contribute.rs`). **Chọn `contribute` + trait theo khách thay vì `Module::processors()` tĩnh**
  (lộ trình ghi `Module::processors()`): tài khoản nhà cung cấp là của từng khách (`<module>.connection.*`, SMTP riêng của
  khách), nên danh sách bên xử lý phụ thuộc khách; một hàm tĩnh trên manifest không đọc được cài đặt của khách. Module không
  nộp = không có bên xử lý (mặc định rỗng như lộ trình muốn).
- Quy ước: là chuyển ra nước ngoài khi `provider_country` hay `data_country` khác `VN` **hoặc chưa biết** (chặt), trừ khi
  có `exemption`.

### Module khai bên xử lý (mỗi module 20–60 dòng)

- `ai`: theo `AUTOXIDE_AI_PROVIDER` / `AUTOXIDE_EMBEDDING_PROVIDER`; `anthropic`, `openai` với địa chỉ mặc định → `US`;
  `AUTOXIDE_AI_BASE_URL` tự đặt → nước lấy từ setting mới `AUTOXIDE_AI_DATA_COUNTRY` (thiếu thì `None`).
- `mail`: SMTP của máy chủ → `AUTOXIDE_MAIL_DATA_COUNTRY`; SMTP riêng của khách → cài đặt khách `mail.connection.smtp.country`.
- `files` / `media`: S3 → `AUTOXIDE_FILES_DATA_COUNTRY` (nhà cung cấp và vùng); lưu đĩa cục bộ → không khai.
- `esms`, `sepay`, `momo`, `ghn`, `einvoice_sepay`: hằng `VN` theo tài liệu công khai của nhà cung cấp; thanh toán, vận
  chuyển ghi `exemption = payment_or_shipping` chỉ khi chuyển thật ra ngoài (ở đây đều `VN`).
- `webhooks`: mỗi endpoint khai nước khi tạo (trường mới `country`, bắt buộc với khách vùng `vn`), thiếu → `None`.
- `compliance` (mã theo dõi): chuyển nguồn bên nhận `tracking` hiện có sang cùng cơ chế.

### `compliance` (khoảng 1.000–1.300 dòng + test; file mới, vì `privacy.rs` đã 1.163 dòng)

LG-6 (`processors.rs`, `http_transfers.rs`, tool MCP tương ứng):

- Bảng `compliance_processors` (`tenant_id`, `key`, `name`, `provider_country`, `data_country`, `abroad`, `exemption`,
  `first_seen_at`, `changed_at`, `removed_at`; index `(tenant_id, key)` duy nhất, `(tenant_id, abroad, first_seen_at, id)`):
  job hằng ngày chụp `DataProcessors::for_tenant` của từng khách, ghi khi thấy mới / đổi / mất (bỏ tuỳ chọn ghi thủ công).
- Bảng `compliance_transfer_filings` (`tenant_id`, `kind` = `initial` / `update`, `submitted_at`, `reference`,
  `processor_keys`, `recorded_by`): khách ghi đã nộp Mẫu 01a / 03a.
- `GET /api/v1/compliance/processors` (`Page<T>`, permission `compliance.privacy.read`); sổ xử lý
  `GET /processing-register` gộp nguồn `processor`.
- `GET /api/v1/compliance/transfer-assessment`: bản nháp JSON các phần Mẫu 09 core điền được (II.1 tích ô theo `service`,
  II.3 loại dữ liệu, Phần B bảng bên nhận), kèm `DISCLAIMER`; không AI.
- `POST /api/v1/compliance/transfer-filings` (`Created`, idempotency key, permission `compliance.privacy.manage`).
- Doctor mới `compliance.cross_border` (khách vùng `vn`): có bên nhận ở nước ngoài / chưa biết nước mà chưa ghi nộp hồ sơ →
  cảnh báo kèm hạn `first_seen_at + transfer.filing_days`; có bên mới / đổi sau lần nộp cuối → nhắc cập nhật (6 tháng / 10
  ngày theo quy tắc); bên chưa biết nước → nhắc khai nước. Chỉ cảnh báo: core không biết khách có thuộc ngoại lệ khác (vd
  chỉ dữ liệu nhân viên) — khách đánh dấu ngoại lệ trên bản ghi nộp.
- Quy tắc `vn` mới `privacy.cross_border` v1 từ 01/01/2026: `filing_days: 60`, `update_every_months: 6`,
  `urgent_update_days: 10`, `review_working_days: 15` → v2 từ 15/11/2026 `review_working_days: 11` (NĐ 392); `exemptions`
  (danh sách mã), `legal_basis`, `needs_legal_review: false`.

LG-5 (`minors.rs`, mở rộng `consents.rs`):

- Chính sách khách `privacy.minors`: `not_directed` (mặc định; không hỏi tuổi — điều khoản của khách tự nêu độ tuổi) /
  `age_gate` (hỏi ngày sinh; dưới ngưỡng thì cần người đại diện) / `child_directed` (dịch vụ hướng tới trẻ em; như
  `age_gate` và cho người đại diện tự tạo tài khoản cho trẻ bằng thông tin của mình — đáp NĐ 147).
- Quy tắc `vn` mới `privacy.minors` v1 từ 01/01/2026: `child_below_age: 16`, `child_also_consents_from_age: 7`,
  `child_also_consents_for: ["disclose_private_life"]`, `representative_roles: ["parent","guardian","court_appointed"]`,
  `representative_min_age: 18`, `legal_basis` dẫn Luật 91 Điều 24, Luật Trẻ em Điều 1, 6, BLDS Điều 21, 136.
- Sổ đồng ý: `ConsentEvidence` thêm `given_by: Option<ConsentGiver>` (`subject: ConsentSubject`, `role`, `relationship`,
  `verification`) và nhóm tuổi; migration mới thêm cột nullable vào bảng bản ghi đồng ý (`given_by_kind`, `given_by_key`
  băm, `given_by_value`, `given_by_role`, `given_by_relationship`, `given_by_verification`, `subject_age_band`). Bảng mục
  đích thêm `discloses_private_life` (bool). `is_granted` với chủ thể là trẻ từ đủ 7 tuổi và mục đích
  `discloses_private_life`: cần cả bản ghi của người đại diện và của trẻ còn hiệu lực; rút ở bên nào cũng thắng.
  `FakeConsentLedger` theo cùng luật.
- Trait mới trong `compliance::api`: `MinorPolicy::assess(tenant, birth_date, at) -> MinorStatus { Adult, Child { age,
  needs_own_consent_for } }` đọc quy tắc theo ngày; `auth` gọi khi đăng ký (auth đã dùng `AcceptanceGate` của compliance).

### `auth` (khoảng 500–800 dòng + test)

- Cột `auth_users.birth_date` (nullable, loại `personal`, che như email, vào xuất dữ liệu, xoá theo `USER_DELETED`) và
  migration mới.
- `POST /registrations`, `POST /phone-signups` nhận `birth_date` (bắt buộc khi `privacy.minors` ≠ `not_directed`); dưới
  ngưỡng → đăng ký ở trạng thái chờ người đại diện: gửi link xác nhận tới email / số điện thoại người đại diện (trẻ nhập);
  người đại diện tự khai đủ 18 tuổi, vai, quan hệ, bấm xác nhận → tài khoản hoạt động và ghi đồng ý `given_by`. Chưa xác
  nhận thì không tạo tài khoản; dòng chờ xoá sau 30 ngày (như đăng ký hết hạn).
- `child_directed`: người đại diện đã đăng nhập tạo tài khoản con (`POST /me/dependents`), đăng nhập bằng thông tin của
  người đại diện; quản lý / rút đồng ý thay tới khi trẻ đủ 16.
- Job hằng ngày: trẻ đủ 16 tuổi (tính theo giờ Việt Nam) → phát event `auth.user_reached_majority`; người đại diện thôi
  quản lý; đồng ý cũ giữ hiệu lực (Luật 91 Điều 9 khoản 4 điểm c) và người dùng được nhắc xem lại.
- Lời mời nhân sự, OIDC, SCIM: không hỏi tuổi (nhân viên là người lao động).

### Doctor, tài liệu

- Doctor `compliance.cross_border` như trên; không thêm doctor cho LG-5 (cấu hình là quyết định của khách).
- `docs/COMPLIANCE.md` + `.vi.md`, `docs/AI.md` + `.vi.md` (chuyển ra nước ngoài khi dùng nhà cung cấp AI nước ngoài),
  `changelog.d/`, `cargo xtask regen` (API, cấu hình mới).

### Test cần có (cả SQLite và Postgres)

- Quy tắc theo ngày hiệu lực (`review_working_days` 15 → 11 qua mốc 15/11/2026).
- Đăng ký dưới 16 chờ người đại diện; 16 tuổi tự đăng ký; ranh giới sinh nhật theo giờ Việt Nam; người đại diện xác nhận
  hai lần đồng thời → một tài khoản, một bản ghi (test đồng thời); link hết hạn.
- Đồng ý kép: trẻ 7–15 với mục đích `discloses_private_life` thiếu một bên → `false`; rút ở bên nào cũng dừng; trẻ dưới 7
  chỉ cần người đại diện.
- Sổ bên xử lý: gộp từ nhiều module; nước chưa biết tính là nước ngoài; ngoại lệ; hai khách khác cấu hình không lẫn nhau
  (cách ly khách); job ghi `first_seen_at` một lần, đổi nước → `changed_at`.
- Doctor: chưa nộp → cảnh báo kèm hạn 60 ngày; nộp rồi thêm bên mới → nhắc cập nhật; quyết định "hết việc" đọc
  `read_latest()` (`TestDatabase::freeze_reads`).
- REST và MCP cho cùng kết quả (gate `mcp-principal`); che `birth_date` khi thiếu quyền; xuất và xoá dữ liệu.

### Ước lượng phần chạm

| Phần | Khối lượng | Rủi ro |
| --- | --- | --- |
| Kernel: `Processor`, `DataProcessors`, registry | nhỏ (~250 dòng) | hợp đồng công khai mới — ổn định từ 1.0 |
| `compliance`: sổ bên xử lý, hồ sơ, doctor, quy tắc, đồng ý thay, đồng ý kép | lớn (~1.200 dòng, 2 migration) | pháp lý, đồng ý — kiểm độc lập |
| `auth`: ngày sinh, luồng người đại diện, tài khoản con, job 16 tuổi | trung bình (~700 dòng, 1 migration) | bảo mật, đăng ký — kiểm độc lập |
| 10 module khai bên xử lý | nhỏ (~20–60 dòng mỗi module) | thấp |

Nên chia hai phiên (LG-6 trước vì độc lập với `auth`; LG-5 sau), mỗi phiên một kiểm độc lập.

---

## Chỗ chưa chắc

1. **Người 16–17 tuổi:** chọn cho tự đồng ý (không còn là "trẻ em"). Nhưng BLDS Điều 136 vẫn coi cha mẹ là người đại
   diện tới 18 tuổi, và Điều 24 Luật 91 dùng "người đại diện theo pháp luật" chỉ cho trẻ em và người bị hạn chế năng lực.
   Nếu cơ quan hiểu rộng (dưới 18) thì chỉ cần đổi `child_below_age` trong quy tắc.
2. **"Công bố, tiết lộ đời tư":** chọn chặt — mọi mục đích làm dữ liệu của trẻ hiện ra cho công chúng hay người dùng khác
   (hồ sơ công khai, bình luận có tên / ảnh, đánh giá) là `discloses_private_life`; khách tự đánh dấu mục đích của mình.
   NĐ 56/2017 Điều 33 liệt kê rộng (cả tên, tuổi, ảnh). Chưa xác nhận NĐ 56/2017 còn hiệu lực đầy đủ sau luật sửa Luật Trẻ
   em 2026 (luật sửa chưa lên Công báo, chưa rõ ngày hiệu lực; theo tin báo không sửa Điều 1, 6, 54).
3. **Đám mây của nhà cung cấp nước ngoài đặt vùng tại Việt Nam:** chọn chặt — vẫn là chuyển xuyên biên giới (NĐ 356 Điều
   17 khoản 1 điểm a nêu "nhà cung cấp dịch vụ ở nước ngoài"). Có thể cơ quan chỉ xét nơi đặt máy chủ.
4. **Doanh nghiệp nhỏ và cập nhật hồ sơ:** được chọn không làm Điều 22 (cập nhật cả hai hồ sơ) nhưng vẫn phải làm Điều 20
   — vênh nhau; chọn chặt, doctor vẫn nhắc cập nhật.
5. **"Ngày đầu tiên chuyển":** core chỉ biết ngày đầu thấy bên xử lý được cấu hình (job hằng ngày), không phải lần gửi dữ
   liệu thật đầu tiên — sớm hơn hay bằng, tức là chặt hơn.
6. **Người vận hành SaaS** chạy Autoxide cho nhiều khách có thể là "kinh doanh dịch vụ xử lý dữ liệu cá nhân" (NĐ 356 Điều
   21–22, cần giấy chứng nhận; Mẫu 09 mục II.8 hỏi riêng) — chưa xét, nên thêm vào `COMPLIANCE.md` ở giai đoạn 2.
7. Chưa đọc bản Công báo của NĐ 356, NĐ 392, NĐ 147 (dùng bản chép luatvietnam có chú thích sửa đổi), chưa đọc NĐ 330/2026
   (mức phạt cụ thể), NQ 22/2026/NQ-CP; Luật An ninh mạng 116/2025 đọc bản chép.
