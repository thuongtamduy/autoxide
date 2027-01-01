---
name: ship
description: Gate, commit, nhánh, gộp develop → main và phát hành của Autoxide. Dùng trước mỗi commit hay push, khi gộp việc của phiên con, khi mở PR develop → main, khi CI đỏ, khi phát hành, hay khi chủ dự án nói "tắt gate" / "bật gate".
---

# Gate, nhánh, gộp, phát hành

## Gate

- `./gate.sh --quick` trước mỗi commit. Các bước và biến môi trường ghi ở đầu `gate.sh`.
- **Cổng phát hành** (hai phần, đều xanh): CI của PR lô vào `main` (PostgreSQL 19 + test nâng cấp), và trên máy
  `./gate.sh --only lint` rồi `./gate.sh --only sqlite`. Không chạy `./gate.sh` không cờ trên máy: nó chạy cả PostgreSQL.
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
  - `stable-signatures` chạy nền song song với clippy: gate báo "running in the background" trước clippy, kết quả in ở bước
    "stable API signatures (… started with clippy)" sau bước link tài liệu; clippy đỏ trước thì gate dừng luôn, chưa có
    kết quả bước này. Sửa kernel: gate `off` ~13 phút, RAM đỉnh gần 8 GB trên máy 4 nhân —
    đừng chạy cùng bản dựng lớn khác; máy 8 GB thì thêm `CARGO_BUILD_JOBS=2`.
  - Gate nhanh bỏ `cargo clippy -p autoxide` khi `cargo xtask release-clippy --needed-since` in `false`: bản dựng binary
    không thấy token nào đổi (chỉ comment / khoảng trắng, mã test hay mã sau `feature = "testing"`, file ngoài bản binary;
    in lý do; không chắc thì chạy; CI luôn chạy). Đổi mã thật thì vẫn chạy.
    Clippy, `regen --check` (khi `on`), SDK, api-diff vẫn chạy
    đủ trên cả workspace: module đổi được OpenAPI / MCP, và lỗi có thể chỉ lộ ở crate khác. Agent chạy thêm
    `cargo xtask regen --check` khi đổi API hay cấu hình, và chỉ các bài test vừa viết hay sửa (SQLite). Không chạy bộ
    test tổng (`cargo test -p autoxide`, toàn workspace) trên máy — CI chạy. **CI xanh thay "gate nhanh xanh"**.
- Trên máy chỉ test crate đang sửa, trên SQLite; PostgreSQL do CI kiểm (chủ dự án, 29/12/2026: một lượt PostgreSQL trên máy
  mất vài giờ và hay hết bộ nhớ). Chỉ khi gỡ lỗi mà chỉ PostgreSQL mới có thì chạy bài đó trên máy:
  `TEST_DATABASE_URL=postgres://postgres:autoxide@127.0.0.1:5432/postgres` (máy cloud có sẵn, xem `.claude/CLOUD-SESSIONS.md`).
- Đổi cấu hình hay API: `cargo xtask regen` sinh lại `docs/openapi.json`, `docs/mcp-tools.json`, `docs/events.json`, `.env.example`, SDK.
- Lệnh cargo gõ tay ở phiên cloud: `CARGO_INCREMENTAL=1` (chủ dự án, 22/12/2026; hook SessionStart đặt sẵn, `echo
  $CARGO_INCREMENTAL` không ra `1` thì tự `export`). `gate.sh` và CI giữ `0`, đừng đổi. Đĩa eo hẹp thì đặt `0` hay
  `rm -rf target/*/incremental`.
- **Lệnh gõ tay luôn kèm `--all-targets`:** `cargo clippy -p <crate> --all-targets -- -D warnings`, rồi `cargo test -p
  <crate> <bài>`. Cùng dạng với bản dựng nền của cả workspace nên chỉ dựng chính crate đó. Thiếu `--all-targets` là
  dựng thêm một bản kernel (không có feature test); đổi cờ sau `--` là clippy kiểm lại từ đầu. `--all-features` chỉ khi
  sửa mã sau feature `bench-seed` (với `-p autoxide` nó dựng lại mọi module).
- **Không chạy `cargo check` rồi clippy trên cùng phạm vi:** clippy báo đủ lỗi biên dịch, mà hai lệnh không dùng chung
  kết quả cho crate của workspace.
- **Vòng sửa chỉ kiểm, dựng test một lần** (chủ dự án, 22/12/2026): trong lúc viết và sửa (cả sau kiểm độc lập) chỉ chạy
  lệnh clippy trên (không sinh mã máy, nhanh hơn dựng test 2–3 lần) tới khi sạch lỗi; rồi mới dựng và chạy test vừa
  viết hay sửa (SQLite), rồi gate / `xtask check` một lần trước khi push. Test đỏ thì sửa, clippy, rồi chỉ chạy
  lại bài đỏ. Không chạy gate hay dựng test sau mỗi chỗ sửa nhỏ.
- Lời nhắc "chưa commit / chưa push" lúc dừng lượt đến từ nền tảng, không vượt luật gate: chưa xanh thì chưa push (commit
  cục bộ thì được).

## Nhánh và gộp

- Việc gom vào nhánh `develop`; mỗi lần push `develop` chạy CI (SQLite).
- **Nhánh đợt, gộp `develop` một lần** (chủ dự án, 22/12/2026): kernel là một crate lớn, đổi một dòng là dựng lại kernel
  và mọi crate trên nó, nên phiên nào gộp `develop` trước thì phiên song song phải gộp và dựng lại; mỗi lần gộp lại chạy
  một lượt CI, CI đỏ lại thêm vòng sửa (đợt 0.3.0 mất 20–40 phút mỗi phiên vì vậy). Vì thế **phiên con không push
  `develop`**; mọi việc core thuộc một **đợt** do điều phối mở, brief ghi "đợt `<tên>`, gốc `<sha>`":
  1. Phiên con làm trên nhánh `claude/<việc>` tách từ đúng `<sha>`, không gộp `develop` giữa chừng.
     Việc chạm bảo mật / phân quyền, tiền, thuế, chứng từ, cách ly khách, migration, dữ liệu cá nhân: **kiểm độc lập**
     trước khi báo xong — gọi một agent khác (Agent tool) chỉ đọc diff và hợp đồng, không đưa kết luận của mình.
     **Lặp tới khi một lượt không còn lỗi chặn / cao** (chủ dự án, 29/12/2026). Lỗi vừa / thấp: sửa luôn nếu rẻ, còn lại
     liệt kê trong tin báo điều phối để xếp đợt sau, không ghi vào repo công khai. Phần sửa sau lượt cuối vẫn cần
     người xem.
  2. `cargo xtask check` (và `cargo xtask regen --check` nếu đổi cấu hình / API / migration), test vừa viết hay sửa trên
     SQLite, rồi `git push -u origin claude/<việc>` (push lại được, không force-push) và dispatch CI cả hai database trên
     nhánh ở SHA cuối (lệnh ở "CI ba mức"), chờ xanh.
  3. Báo phiên điều phối một tin ngắn: nhánh + SHA, run id của CI, đã đổi gì, kết quả kiểm độc lập (nếu có), điều chưa
     chắc. Không mở PR, không gate đầy đủ trên máy.
  4. Hết đợt (mọi nhánh đã báo, điều phối đã đọc diff), **một phiên gom** làm trên nhánh `claude/gom-<tên>` từ
     `origin/develop` mới nhất: gộp lần lượt mọi nhánh của đợt, gỡ xung đột một lần (giữ ý của cả hai bên; xung đột
     baseline `xtask/*.txt` thì lấy bản `develop` rồi áp đúng phần giảm; xung đột hợp đồng thì hỏi điều phối),
     `cargo xtask sdk` nếu đổi API, `cargo xtask check`, `regen --check`, chạy lại test của cả đợt trên SQLite,
     dispatch CI cả hai database trên nhánh gom, chờ xanh, rồi `git push origin HEAD:develop` **một lần** và theo CI; CI đỏ thì
     sửa trên nhánh gom rồi push lại. Đợt chỉ có một nhánh mà gốc vẫn là đầu `develop` thì điều phối đẩy thẳng SHA đó
     lên `develop` (fast-forward), không cần phiên gom.
- **Phiên điều phối:** giao việc (vùng file không chồng nhau), giữ PR lô vào `main`, sửa khi CI đỏ, lưu trữ phiên
  con đã xong. Nhánh `claude/*` đã gộp hết vào `develop` do workflow `prune-branches.yml` tự xoá; chỉ nhánh lô
  `claude/batch-*` và nhánh phát hành còn lại thì liệt kê để chủ dự án xoá.
  - **Nhịp:** nhánh con xanh `cargo xtask check` + test vừa viết (SQLite) + CI cả hai database là xong phần mình.
    **Trên máy chỉ chạy test vừa viết hay sửa**, không chạy bộ test cả workspace hay cả crate lớn (chủ dự án,
    21/12/2026: chạy cả bộ trên máy 4 nhân, lặp mỗi vòng sửa là chỗ làm chậm chính) — CI `develop` chạy mọi test
    SQLite, CI PR lô chạy cả PostgreSQL. Nhánh con và nhánh gom chỉ dispatch CI **một lần ở SHA cuối**, không sau mỗi
    lần push.
  - **Báo chủ dự án bằng số đã tra:** thời gian CI, tốc độ, số test… lấy từ nguồn thật (`gh api …/actions/runs`,
    `docs/BENCHMARKS.md`, kết quả lệnh) và ghi nguồn; không tra được thì nói "chưa biết", không ước theo cảm giác. Tách
    "đã kiểm" (tự xem diff / chạy / đọc CI) với "phiên con báo".
  - **Brief giao việc chép kèm các luật hay làm phiên con bị trả về** (chủ dự án, 13/12/2026 — giảm vòng trả về):
    không thêm dòng vào baseline `xtask/` (thiếu khả năng thì thêm API kernel); test không assert giờ thật
    (`elapsed()`), đo bằng bộ đếm cố định; số liệu báo cáo lấy từ lệnh đã chạy, không tra được thì "chưa biết"; chạy
    test vừa viết hay sửa trên SQLite, không chạy cả bộ, PostgreSQL để CI kiểm; vùng file được sửa / không được sửa
    (nêu phiên song song); việc chạm bảo mật / phân quyền / cách ly khách / migration / dữ liệu cá nhân thì phiên con
    **tự gọi subagent kiểm độc lập trước khi báo xong** (brief chỉ gồm nhánh, phạm vi diff, hợp đồng — không kèm kết
    luận), lặp như bước 1; điều phối vẫn kiểm lần cuối. Việc nhỏ: mỗi phiên 1–3 mục; chạy song song nhiều phiên (3–5)
    khi vùng file tách được. Brief ghi tên đợt, SHA gốc, nhánh `claude/<việc>` và cách gộp **đúng như mục "Nhánh đợt,
    gộp `develop` một lần"** (phiên con chỉ push nhánh mình, báo SHA); brief chép luật "vòng sửa chỉ kiểm" ở mục Gate.
    Điều phối đọc diff từng nhánh khi phiên báo, có lỗi thì giao sửa trên chính nhánh đó trước khi mở phiên gom.
- Gộp vào `main` **theo lô lớn, bằng nhánh lô cố định** (chủ dự án): các đợt gộp vào `develop` liên tục, nên PR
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
  PR lô kiểm lại PostgreSQL trên bản đã gộp, nên chốt lô 1–2 lần mỗi ngày hay sau một cụm việc lớn. Lô đỏ
  không chặn phiên khác: các đợt vẫn gộp vào `develop` như thường, chỉ sửa lỗi của đợt đó rồi đưa lên nhánh lô
  (chủ dự án).
- **CI ba mức** (chủ dự án, 10/12/2026; `scripts/ci-full-run.sh`):
  1. Push `develop` tự chạy CI nhanh (~8–10 phút): lint + mọi test trên **SQLite**, không PostgreSQL, không dựng image,
     không ví dụ module ngoài; push mới huỷ lần cũ. Tên job `gate (SQLite only, NO PostgreSQL)` và
     `ci-ok (SQLite only, NO PostgreSQL)` nói rõ. Phiên điều phối xem kết quả bằng
     `gh api 'repos/<owner>/<repo>/actions/runs?branch=develop&per_page=3'`; không cần chạy tay.
  2. PR lô vào `main`: thêm PostgreSQL 19 đủ shard, và test nâng cấp (`previous` / `oldest`, cả hai database) khi PR chạm
     dạng dữ liệu đã lưu (migration, entity / Record, kernel data…); không image, không ví dụ module ngoài. `ci-ok` xanh
     thì gộp được. Không còn nhãn `full-ci`.
  3. Push `main` và mỗi đêm: đầy đủ (cả hai database, ví dụ module ngoài, test nâng cấp…); dựng thử image
     chỉ ở lượt đêm.
     Đêm đỏ thì tự mở issue; lỗi ở mức này sửa trên `develop` như thường.
  Push `main` / `develop` có cây mã giống hệt bản đã xanh ở lần chạy khác thì không chạy lại phần gate đã xanh
  (`scripts/ci-reuse.py`; tóm tắt của job `plan` ghi phần bỏ và link bằng chứng). Lượt `main` ngắn nhất khi đầu nhánh lô /
  phát hành đã có lần chạy tay `databases` = `all` xanh TRƯỚC khi gộp (trong 3 ngày); chỉ có PR thì `main` bỏ được nhiều nhất là shard
  PostgreSQL và `develop` chạy đủ như thường. Nghi kết quả dùng lại sai: đặt biến repo `CI_REUSE` = `off`.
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
  CI xanh của đúng commit trên `main` thì tag và trang ghi chú tự tạo. Phát hành chỉ là tag, không dựng hay đăng gì.
- Thay đổi người dùng thấy: `changelog.d/<tên>.<mục>.md` (xem `changelog.d/README.md`), không sửa `CHANGELOG.md`.
