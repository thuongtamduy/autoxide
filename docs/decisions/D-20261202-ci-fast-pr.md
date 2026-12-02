## D-20261202-ci-fast-pr · CI bản nhanh cho PR thường, auto-merge `develop` → `main`, không ngồi chờ CI — 2026-12-02 — chủ dự án quyết

Chủ đề: Quy trình, gate, lộ trình

Chủ dự án yêu cầu ngày 2/12/2026: dev tính năng nhanh hơn, bớt chờ CI và merge `main`; làm triệt để rồi đo.

Số đo trước khi đổi (CI ngày 1/12/2026): mỗi lần CI của PR mất 26–46 phút, 38 job. Đường dài nhất: `gate / build tests`
11–16 phút (biên dịch 43 crate của workspace và link chương trình test; thư viện ngoài đã có trong cache, sccache trúng 0%
vì crate bị sửa), rồi shard test 6–18 phút. Repo công khai dùng máy miễn phí của GitHub, tối đa 20 job cùng lúc: một lần chạy
một mình vẫn có job chờ máy tới 10 phút; nhiều PR cùng lúc thì shard chờ thêm. Một lần tải archive test (1,6 GB) mất 9 phút
(GitHub chậm bất thường, không lặp lại).

Quyết định:

1. **Không ngồi chờ CI.** Làm liên tục trên `develop`. Gộp `develop` → `main` bằng PR bật auto-merge (ruleset "Protect main"
   bắt check `ci-ok` xanh, nên GitHub chỉ gộp khi CI xanh — vẫn đúng luật "không merge khi CI chưa xanh"), gom 1–2 lần mỗi
   ngày. Đỏ thì sửa trên `develop`, push lại; auto-merge giữ nguyên. Kiểu gộp: merge commit (như các PR lô trước).
2. **PR thường chạy CI bản nhanh** (`scripts/ci-full-run.sh` quyết, dùng chung cho `ci.yml` và `gate.yml`): bỏ các job chỉ
   cần trước phát hành — semver (5 job; còn `0.x` chỉ cảnh báo), test nâng cấp (4), dựng image, MCP OAuth, chữ ký phần ổn
   định, MSRV, ví dụ module ngoài (dựng lại cả core, 11–13 phút), AVIF. Giữ: lint (fmt, clippy, `xtask check`, api-diff,
   SDK, deny, gitleaks), build test, test SQLite **và** Postgres (luật số một; D-20261201-sqlite-local-until-1-0), SDK
   TypeScript, workflows, secrets, DCO, giấy phép, REUSE, luật cảnh báo.
3. **Chạy đủ** khi: push `main` (ngay sau mỗi lần gộp; bản phát hành dùng lại CI xanh của đúng commit trên `main`,
   D-20261121-auto-release, nên không phát hành được khi phần đã bỏ ở PR đỏ), chạy tay, tag, PR phát hành (đổi `version`),
   hay PR mang nhãn `full-ci`.
4. **Postgres của PR chia tối đa 8 máy** thay 6 (`xtask/src/test_shards.rs`, ngân sách ~20700 / 8 giây): máy đã trống nhờ
   mục 2, Postgres là shard dài nhất. Gate đầy đủ giữ 4 + 6.

Cái giá: lỗi ở phần đã bỏ (vd test nâng cấp, MSRV) lộ ra ở push `main` sau khi gộp thay vì trước; sửa ở lần gộp kế. Chấp
nhận trước 1.0 (D-20261129-faster-pre-1-0); thay đổi chạm migration, dạng dữ liệu hay phụ thuộc thì gắn nhãn `full-ci`.

Không đổi: CodeQL vẫn chạy trên PR (một máy, ~17 phút, không nằm trên đường của gate; bỏ thì điểm SAST của OpenSSF
Scorecard giảm). Gate đầy đủ trước phát hành (D-300).

Đã cân nhắc: chỉ chạy SQLite ở PR, Postgres ở push `main` (trái luật của chủ dự án, D-20261201-sqlite-local-until-1-0);
máy CI lớn hơn (tốn tiền); `sccache` qua R2 (không giúp phần chậm nhất: crate của workspace bị sửa thì phải dựng lại).
