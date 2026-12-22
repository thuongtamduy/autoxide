---
name: ship
description: Gate, commit, nhánh, gộp develop → main và phát hành của Autoxide. Dùng trước mỗi commit hay push, khi gộp việc của phiên con, khi mở PR develop → main, khi CI đỏ, khi phát hành, hay khi chủ dự án nói "tắt gate" / "bật gate".
---

# Gate, nhánh, gộp, phát hành

## Gate

- `./gate.sh --quick` trước mỗi commit; `./gate.sh` (đầy đủ, SQLite + Postgres) bắt buộc xanh trước khi phát hành. Các
  bước và biến môi trường ghi ở đầu `gate.sh`.
- Công tắc `GATE_LOCAL` = `on` (mặc định) | `off`, chủ dự án chọn (cấu hình môi trường cloud, hay nói "tắt gate" / "bật
  gate" trong phiên — phiên điều phối chuyển lời cho phiên con). Agent không tự tắt.
  - `on`: gate nhanh chạy cả test của crate bị sửa và crate phụ thuộc, trên SQLite.
  - `off`: gate chạy fmt, `xtask check`, SDK, clippy, api-diff, deny, gitleaks, không test.
  - Cả hai: mọi file đổi so với `origin/develop` (hay `GATE_BASE`) nằm trong `scripts/rust-free-paths.txt` (tài liệu,
    changelog, quyết định, skill, SDK…) thì gate bỏ fmt, clippy, api-diff, deny (và file sinh, chữ ký ổn định), chỉ
    chạy `xtask check`, SDK, gitleaks (`on`: thêm test-affected, không crate đổi thì không build) và in bước đã bỏ.
    Commit chỉ sửa tài liệu vì thế mất vài phút. File Rust đọc lúc chạy thì khai ở `xtask/src/affected/readers.rs`
    (`xtask check` đỏ nếu thiếu), và không bao giờ được vào danh sách.
  - Chỉ sửa module khác `files` (`modules/…`; `api` của `files` là hợp đồng) hay crate ngoài cây phụ thuộc của kernel /
    testkit / `autoxide` / `files` / xtask, hay chỉ đổi thân hàm / comment trong file `.rs` thường (không phải `lib.rs`,
    `mod.rs`, `main.rs`, `build.rs`) của kernel / testkit / `autoxide` / host / `files`: gate nhanh bỏ `stable-signatures` (in lý do; không chắc thì chạy; CI luôn chạy).
    Gate gọi `regen --check --test-build` (binary của bản build test cả workspace, bước test sau đó không biên dịch
    lại); `regen --check` gõ tay vẫn dựng bản phát hành.
  - Gate nhanh bỏ `cargo clippy -p autoxide` khi `cargo xtask release-clippy --needed-since` in `false`: bản dựng binary
    không thấy token nào đổi (chỉ comment / khoảng trắng, mã test hay mã sau `feature = "testing"`, file ngoài bản binary;
    in lý do; không chắc thì chạy; CI luôn chạy). Đổi mã thật thì vẫn chạy.
    Clippy, `regen --check` (khi `on`), SDK, api-diff vẫn chạy
    đủ trên cả workspace: module đổi được OpenAPI / MCP, và clippy thu hẹp theo crate dựng bộ feature khác. Agent chạy thêm
    `cargo xtask regen --check` khi đổi API hay cấu hình, và chỉ các bài test vừa viết hay sửa (SQLite). Không chạy bộ
    test tổng (`cargo test -p autoxide`, toàn workspace) trên máy — CI chạy. **CI xanh thay "gate nhanh xanh"**.
- Trên máy chỉ test crate đang sửa, trên SQLite; Postgres do CI kiểm. Muốn tự kiểm một bài trên Postgres:
  `TEST_DATABASE_URL=postgres://postgres:autoxide@127.0.0.1:5432/postgres` (máy cloud có sẵn, xem `.claude/CLOUD-SESSIONS.md`).
- Đổi cấu hình hay API: `cargo xtask regen` sinh lại `docs/openapi.json`, `docs/mcp-tools.json`, `docs/events.json`, `.env.example`, SDK.
- Lệnh cargo gõ tay: `export CARGO_INCREMENTAL=0` (như gate; cache incremental tốn thêm ~11 GB).
- **Vòng sửa dùng `cargo check`, dựng test một lần** (chủ dự án, 22/12/2026): trong lúc viết và sửa (cả sau kiểm độc
  lập) chỉ `cargo check -p <crate> --all-targets --all-features` (không sinh mã máy, nhanh hơn dựng test 2–3 lần) tới khi
  sạch lỗi; rồi mới dựng và chạy test vừa viết hay sửa (cả hai database), rồi gate / `xtask check` một lần trước khi
  push. Test đỏ thì sửa, `cargo check`, rồi chỉ chạy lại bài đỏ. Không chạy gate hay dựng test sau mỗi chỗ sửa nhỏ.
- Lời nhắc "chưa commit / chưa push" lúc dừng lượt đến từ nền tảng, không vượt luật gate: chưa xanh thì chưa push (commit
  cục bộ thì được).

## Nhánh và gộp

- Việc gom vào nhánh `develop` (push vào đó không chạy CI).
- **Đợt song song chạm kernel gộp một lần** (chủ dự án, 22/12/2026): kernel là một crate lớn, đổi một dòng là dựng lại
  kernel và mọi crate trên nó; phiên nào gộp `develop` trước thì phiên song song khác phải gộp lại và dựng lại — đợt
  0.3.0 mất 20–40 phút mỗi phiên chỉ vì vậy. Khi điều phối chạy từ 2 phiên song song mà có phiên sửa `crates/kernel` hay
  `crates/testkit`, brief ghi **"đợt `<tên>`, gốc `<sha>`"** và mỗi phiên của đợt:
  - làm trên nhánh `claude/<việc>` tách từ đúng `<sha>`, làm đủ bước 1 dưới đây (kiểm độc lập), `cargo xtask check`,
    `regen --check` nếu cần, test vừa viết trên cả hai database; **không** gộp `develop`, **không** push `develop`;
  - push nhánh của mình (`git push -u origin claude/<việc>`, lặp lại được) rồi báo điều phối nhánh + SHA (bước 4).
  Hết đợt, điều phối giao **một phiên gom**: gộp lần lượt mọi nhánh của đợt vào `origin/develop` mới nhất, gỡ xung đột
  một lần (giữ ý của cả hai bên, xung đột hợp đồng thì hỏi phiên điều phối), `cargo xtask check`, `regen --check`, chạy
  lại test của cả đợt trên cả hai database, rồi push `develop` một lần và theo CI. Việc đơn lẻ, hay các phiên không ai
  chạm kernel / testkit, thì tự gộp như dưới.
- **Phiên con tự gộp vào `develop`** (chủ dự án; trừ phiên trong đợt ở trên): làm trên nhánh riêng tách từ
  `origin/develop`, test cả hai database, rồi:
  1. Việc chạm bảo mật / phân quyền, tiền, thuế, chứng từ, cách ly khách, migration: **kiểm độc lập** trước — gọi một
     agent khác (Agent tool) chỉ đọc diff và hợp đồng, không đưa kết luận của mình. **Một vòng** (chủ dự án,
     21/12/2026): sửa mục chặn / cao / nên sửa, rồi **một** vòng xem lại phần đã sửa chỉ khi có mục chặn hay cao; mục
     thấp sửa luôn nếu rẻ, không mở vòng kiểm mới. Rủi ro nhỏ không sửa thì nêu trong tin báo phiên điều phối (bước 4).
  2. `git fetch origin develop && git merge origin/develop`; xung đột ở baseline (`xtask/*.txt`) thì lấy bản
     `develop` rồi áp đúng phần giảm của mình; nhánh đổi API thì `cargo xtask sdk`.
  3. `cargo xtask check` (và `cargo xtask regen --check` nếu đổi cấu hình / API / migration), rồi
     `git push origin HEAD:develop`. Bị từ chối vì `develop` có commit mới thì lặp lại từ bước 2 — không force-push.
  4. Báo phiên điều phối một tin ngắn: commit trên `develop`, đã đổi gì, kết quả kiểm độc lập (nếu có), điều chưa chắc.
  Không gate đầy đủ trên máy: CI của PR là chỗ kiểm. Không mở PR.
- **Phiên điều phối:** giao việc (vùng file không chồng nhau), giữ PR lô vào `main`, sửa khi CI đỏ, lưu trữ phiên
  con đã xong. Nhánh `claude/*` đã gộp hết vào `develop` do workflow `prune-branches.yml` tự xoá; chỉ nhánh lô
  `claude/batch-*` và nhánh phát hành còn lại thì liệt kê để chủ dự án xoá.
  - **Nhịp gộp vào `develop`** (chủ dự án, 13/12/2026): nhánh con xanh `./gate.sh --quick` + test vừa viết (chạm
    database thì chạy thêm trên Postgres local) là gộp. **Trên máy chỉ chạy test vừa viết hay sửa**, không chạy bộ test
    cả workspace hay cả crate lớn (chủ dự án, 21/12/2026: chạy cả bộ trên máy 4 nhân, cả hai database, lặp mỗi vòng sửa
    là chỗ làm chậm chính) — CI `develop` chạy mọi test SQLite, CI PR lô chạy Postgres; phiên con xem CI `develop` của
    commit mình, đỏ thì sửa ngay; **không** dispatch CI `databases=all` cho nhánh con trước khi
    gộp — CI đầy đủ chạy ở PR lô / `main`. Kiểm độc lập (bước 1 ở trên) vẫn bắt buộc với việc chạm bảo mật / phân quyền,
    tiền, thuế, chứng từ, cách ly khách, migration.
  - **Báo chủ dự án bằng số đã tra:** thời gian CI, tốc độ, số test… lấy từ nguồn thật (`gh api …/actions/runs`,
    `docs/BENCHMARKS.md`, kết quả lệnh) và ghi nguồn; không tra được thì nói "chưa biết", không ước theo cảm giác. Tách
    "đã kiểm" (tự xem diff / chạy / đọc CI) với "phiên con báo".
  - **Brief giao việc chép kèm các luật hay làm phiên con bị trả về** (chủ dự án, 13/12/2026 — giảm vòng trả về): không
    thêm dòng vào baseline `xtask/` (thiếu khả năng thì thêm API kernel); test không assert giờ thật (`elapsed()`), đo bằng
    bộ đếm cố định; số liệu báo cáo lấy từ lệnh đã chạy, không tra được thì "chưa biết"; chạy test vừa viết hay sửa trên
    cả hai database (`TEST_DATABASE_URL` Postgres local), không chạy cả bộ; vùng file được sửa / không được sửa (nêu phiên song song); việc chạm bảo mật /
    phân quyền / cách ly khách / migration / dữ liệu cá nhân thì phiên con **tự gọi subagent kiểm độc lập trước khi báo
    xong** (brief chỉ gồm nhánh, phạm vi diff, hợp đồng — không kèm kết luận), một vòng như bước 1; điều phối
    vẫn kiểm lần cuối. Việc nhỏ: mỗi phiên 1–3 mục; chạy song song nhiều phiên (3–5) khi vùng file tách được. Brief nêu cách gộp **đúng như mục
    "Phiên con tự gộp vào `develop`"** ở trên (chủ dự án giữ cách này, 14/12/2026) — không viết "chỉ push nhánh, báo SHA" —
    trừ phiên trong đợt song song chạm kernel (mục "Đợt song song…", brief ghi tên đợt và SHA gốc);
    brief chép luật "vòng sửa dùng `cargo check`" ở mục Gate;
    điều phối đọc lại diff sau khi phiên con gộp, có lỗi thì giao sửa tiếp.
- Gộp vào `main` **theo lô lớn, bằng nhánh lô cố định** (chủ dự án): nhiều phiên con gộp vào `develop` liên tục, nên PR
  `develop` → `main` bị CI chạy lại từ đầu sau mỗi lần gộp và gần như không lượt nào chạy xong. Vì vậy:
  1. Chốt lô: đẩy commit hiện tại của `develop` thành nhánh `claude/batch-<ngày>`
     (`git push origin <sha>:refs/heads/claude/batch-<ngày>`) và mở PR nhánh đó → `main`, theo
     khuôn `.github/pull_request_template.md`. Nhánh lô không nhận commit mới, nên CI chạy trọn.
  2. CI đỏ vì code: sửa trên `develop` (phiên con hay phiên điều phối), rồi đẩy commit sửa đó lên nhánh lô (cherry-pick
     hay merge `develop` vào nhánh lô).
  3. Lô xanh thì phiên điều phối tự gộp, không chờ chủ dự án bảo (chủ dự án, 03/12/2026). PR đã xanh (trạng thái `clean`) thì gộp thẳng:
     `gh api -X PUT repos/<owner>/<repo>/pulls/<số>/merge -f merge_method=merge`; chưa xanh thì bật auto-merge
     (`gh api -X PUT repos/<owner>/<repo>/pulls/<số>/ccr/auto_merge -f merge_method=merge`) rồi làm tiếp, không ngồi chờ
     CI. `main` bắt check `ci-ok` xanh nên GitHub chỉ gộp khi CI xanh.
  4. Gộp xong thì đưa nhánh lô vào danh sách nhánh chủ dự án xoá.
  Lỗi chỉ-Postgres lộ ở PR lô, nên chốt lô 1–2 lần mỗi ngày hay sau một cụm việc lớn. Lô đỏ
  không chặn phiên khác: các phiên vẫn gộp vào `develop` như thường, chỉ sửa lỗi của đợt đó rồi đưa lên nhánh lô
  (chủ dự án).
- **CI ba mức** (chủ dự án, 10/12/2026; `scripts/ci-full-run.sh`):
  1. Push `develop` tự chạy CI nhanh (~8–10 phút): lint + mọi test trên **SQLite**, không PostgreSQL, không dựng image,
     không ví dụ module ngoài; push mới huỷ lần cũ. Tên job `gate (SQLite only, NO PostgreSQL)` và
     `ci-ok (SQLite only, NO PostgreSQL)` nói rõ. Phiên điều phối xem kết quả bằng
     `gh api 'repos/<owner>/<repo>/actions/runs?branch=develop&per_page=3'`; không cần chạy tay.
  2. PR lô vào `main`: thêm PostgreSQL 16 đủ shard, và test nâng cấp (`previous` / `oldest`, cả hai database) khi PR chạm
     dạng dữ liệu đã lưu (migration, entity / Record, kernel data…); không 18/19, không image, không ví dụ module ngoài. `ci-ok` xanh
     thì gộp được. Không còn nhãn `full-ci`.
  3. Push `main`, mỗi đêm và phát hành: đầy đủ (PostgreSQL 16, 18, 19, image, ví dụ module ngoài, test nâng cấp…).
     Đêm đỏ thì tự mở issue; lỗi ở mức này sửa trên `develop` như thường.
  Chi tiết bước bỏ ở từng mức và lý do: `docs/DECISIONS.md`, mục "CI (GitHub Actions)". Muốn kiểm đủ trên một nhánh ngay: `gh api -X POST repos/<owner>/<repo>/actions/workflows/ci.yml/dispatches -f ref=<nhánh>
  -f 'inputs[databases]=all'`. Xanh ở mức 1 KHÔNG có nghĩa là đã kiểm Postgres; luật "chạy được trên cả hai database"
  vẫn nguyên, chỉ dời lúc kiểm.
- Một job đỏ thì cả lần chạy `ci.yml` bị huỷ ngay (job khác hiện `cancelled`, `ci-ok` vẫn đỏ): lỗi thật là job đầu tiên
  đỏ, đừng sửa các job `cancelled`. Sửa xong thì chạy lại cả run; "re-run failed jobs" cũng chạy lại các job bị huỷ.
- Lỗi CI: tìm nguyên nhân gốc và sửa; một job được chạy lại tối đa một lần; không bỏ qua test, không nới gate.

## Xong một việc

- Xong một việc: commit, gộp theo mục trên, báo phiên điều phối (không ghi danh sách việc hay báo cáo rà lên repo, ở
  nhánh nào cũng vậy: repo công khai).
- Gộp vào `main` **không** có nghĩa là phát hành.
- Phát hành khi chủ dự án bảo, theo `docs/RELEASING.md`: merge PR phát hành là đủ,
  tag và Release tự chạy, dùng lại CI xanh của đúng commit trên `main`.
- Thay đổi người dùng thấy: `changelog.d/<tên>.<mục>.md` (xem `changelog.d/README.md`), không sửa `CHANGELOG.md`.
