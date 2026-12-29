# Phiên agent trên cloud (Claude Code)

Mỗi phiên trên cloud là một máy mới, repo được clone lại. Mục tiêu: mở phiên là chạy được `./gate.sh --quick` ngay.

## Thứ gì cần cho gate

| Công cụ        | Cần cho                                  | Có sẵn trên máy cloud? | Phiên bản (khớp CI) |
| -------------- | ---------------------------------------- | ---------------------- | ------------------- |
| toolchain Rust | mọi thứ                                  | chỉ `stable`; bản ghim phải tải | `rust-toolchain.toml` |
| `cargo-deny`   | `./gate.sh --quick` và gate đầy đủ (lint) | không                  | 0.22.0              |
| `gitleaks`     | gate (binary; không có thì gate cần Docker, mà daemon không chạy sẵn) | không                  | 8.30.1              |
| `cargo-nextest`| `--only build`, `--archive` (CI); bước test của gate nhanh (tự dùng khi có, từ 0.9.85; nhanh hơn ~7 phút khi sửa kernel) | không | 0.9.152 |
| `cargo-semver-checks` | `cargo xtask semver` (hợp đồng Rust của kernel) | không | 0.51.0 |
| Docker         | Postgres/S3 của gate đầy đủ              | có CLI, nhưng daemon không chạy sẵn (`docker info` lỗi) | —  |
| PostgreSQL 19  | test trên Postgres lúc làm việc  | setup script của môi trường cài từ apt.postgresql.org; script của repo bật | 19 |

`scripts/cloud-setup.sh` cài bốn công cụ thiếu bằng binary dựng sẵn, kiểm SHA-256 ghim trong script, và cài đúng toolchain.
Máy cloud còn clone nông (shallow) nên `cargo xtask api-diff` không thấy tag phát hành; script chạy `git fetch --unshallow --tags` khi cần.
Chạy lại nhiều lần được; thứ đã có thì bỏ qua. Không cần secret.

```bash
scripts/cloud-setup.sh          # toolchain + công cụ
scripts/cloud-setup.sh --warm   # thêm cargo fetch và build trước xtask (vài chục giây)
scripts/cloud-setup.sh --prebuild   # thêm build trước test cả workspace (~13 phút, ~12 GB): chạy nền, xem mục Build lạnh
scripts/cloud-setup.sh --prebuild-bg  # thêm biên dịch NỀN clippy + test cả workspace (lệnh gõ tay, gate nhẹ), thoát ngay; hook SessionStart dùng
scripts/cloud-setup.sh --prebuild-budget=240  # dựng chính các thứ đó ngay, dừng khi script chạy đủ 240 giây (setup script dùng)
```

## Chạy test trên Postgres ở máy cloud

Chỉ để gỡ lỗi mà chỉ PostgreSQL mới có; còn lại PostgreSQL do CI kiểm (skill `ship`).

Setup script của môi trường cloud cài PostgreSQL 19 (không cần Docker). `scripts/cloud-setup.sh` bật cụm `19/main`, đặt mật khẩu cho role `postgres`
(chỉ nghe loopback, container dùng xong bỏ) và in giá trị cần đặt. Test chạm database lấy `TEST_DATABASE_URL` (mỗi test một
database trống, tự tạo và xoá):

```bash
export TEST_DATABASE_URL=postgres://postgres:autoxide@127.0.0.1:5432/postgres
cargo test -p autoxide-<crate> --locked                          # chạy riêng bài vừa viết trên Postgres
```

Chưa bật (vd script chưa chạy): `pg_ctlcluster 19 main start`, rồi
`su postgres -c "psql -c \"alter user postgres password 'autoxide'\""`. Không cần `initdb` thư mục riêng. Gate đầy đủ
(`./gate.sh`) tự dựng Postgres bằng Docker; không có daemon thì đặt `GATE_POSTGRES_URL` bằng URL trên.

## Chạy test lưu file (S3 giả lập) ở máy cloud

Test upload của `files` (và tool MCP tương ứng) cần một dịch vụ S3; thiếu `TEST_S3_ENDPOINT` thì chúng bị bỏ qua và
`cargo xtask coverage-api --check` báo thiếu vài mục. Máy cloud không có Docker daemon, nhưng `moto` (cùng loại với image CI
`motoserver/moto`) chạy được bằng Python, không cần tài khoản thật:

```bash
python3 -m venv /tmp/moto-venv && /tmp/moto-venv/bin/pip install -q 'moto[server]==5.2.5'
/tmp/moto-venv/bin/moto_server -p 5000 &                   # chạy nền
curl -X PUT http://127.0.0.1:5000/autoxide-test             # tạo bucket
export TEST_S3_ENDPOINT=http://127.0.0.1:5000 TEST_S3_BUCKET=autoxide-test
cargo xtask coverage-api --run --check                      # chạy toàn bộ test (~20 phút trên 4 nhân), rồi kiểm 100%
```

CI đã dựng sẵn moto ở job test (`gate.yml`, service `s3`) nên job `api coverage` không cần thêm gì.

## Build lạnh và `--warm`

Lần biên dịch đầu của một máy lạnh là phần tốn nhất của gate nhanh. Đo trên máy 4 CPU, `CARGO_INCREMENTAL=0` như gate
: `cargo test --workspace --no-run` mất **13 phút 28 giây** và chiếm **~12 GB** `target/`;
`cargo clippy --workspace --all-targets` thêm 5 phút 41 giây (gate nhanh bỏ clippy). Có `target/` nóng thì dựng lại không đổi gì
mất **4,6 giây**. `--prebuild` build sẵn phần test (bỏ qua khi đĩa trống dưới 25 GB).

### Incremental cho lệnh gõ tay

Hook SessionStart ghi `export CARGO_INCREMENTAL=1` vào `CLAUDE_ENV_FILE` (nền tảng có đặt biến này, lệnh Bash sau đó nhận
được); `gate.sh`, CI và các bước dựng trước của script tự đặt `0`. Vì sao và số đo tốc độ: `docs/DECISIONS.md`, mục "Gate
trên máy". Cần biết khi làm:

- Bản incremental và bản của gate nằm cạnh nhau, không đè nhau (đo: clippy `=0` sau `cargo check` `=1` mất 1 giây, không
  dựng lại), nhưng cũng không dùng chung crate của workspace: lần gate sau khi sửa code vẫn dựng lại một lần.
- Khi sửa kernel, chọn một lệnh rồi lặp lại; đổi qua lại giữa `-p …` và `--workspace` giữ thêm một bản kernel mỗi kiểu.
- Đĩa, đo trên máy 4 CPU (commit 2e9c37e8), cộng dồn theo thứ tự:

  | Sau bước                                                 | `target/` | trong đó incremental |
  | -------------------------------------------------------- | --------- | -------------------- |
  | biên dịch nền (clippy + binary, `=0`)                     | 3,0 GB    | 0,1 GB               |
  | `cargo check --workspace --all-targets` (`=1`, 199 giây)  | 5,6 GB    | 2,7 GB               |
  | `cargo test --workspace --no-run` (`=1`, 598 giây)        | 18,2 GB   | 10,2 GB              |
  | `cargo test --workspace --no-run` (`=0`, như gate)        | 23,4 GB   | 10,2 GB              |
  | `./gate.sh --quick` đủ bước Rust (`GATE_LOCAL=off`)       | 25 GB     | 10,2 GB              |

  Sửa nhiều thì lên tới ~31 GB. Gate dọn `target/` khi vượt `GATE_TARGET_MAX_GB` (40; cache incremental trước). Script
  cảnh báo khi đĩa trống cộng `target/` dưới 35 GB.

**Không đặt `--prebuild` trong setup script của môi trường.** Mục dưới nói setup script chỉ được snapshot nếu xong trong khoảng 5 phút;
con số đó **chưa kiểm chứng** — tài liệu môi trường của nền tảng (topic `environment.setup_script`) chỉ nói script lỗi thì báo
chủ dự án sửa, không nêu giới hạn thời gian — nên không thể chắc điều gì xảy ra khi vượt: có thể snapshot không được lưu, hoặc script
bị cắt. Bước dựng ~13 phút chắc chắn vượt 5 phút. Vì vậy setup script chỉ gọi `--warm` (nhanh). Muốn có build sẵn thì chạy nền sau khi
phiên mở, vd `nohup scripts/cloud-setup.sh --prebuild >/tmp/prebuild.log 2>&1 &`, hay dán thêm vào setup script **chỉ khi** chủ dự
án đã xác nhận giới hạn thời gian của nó cho phép. Lần gate đầu chạy song song với bản dựng nền sẽ tranh CPU; tốt nhất để nền
chạy xong trước.

## Hai chỗ gọi script

1. **Setup script của môi trường** (chủ dự án làm một lần, repo không tự bật được). Mở môi trường trên claude.ai
   (menu môi trường ở thanh tiêu đề phiên → Edit → **Setup script**) và dán:

   ```bash
   #!/bin/bash
   # Setup script môi trường cloud của Autoxide: chỉ thứ đáng lưu vào snapshot (toolchain, công cụ gate, cargo fetch,
   # build xtask, và `target/` dựng trước trong hạn 240 giây — phần dựng xong vào snapshot, hook SessionStart làm nốt nền).
   # Không chạy nền ở đây: phiên mở từ snapshot không chạy lại script này.
   # Mỗi dòng log kèm số giây từ lúc bắt đầu, lưu ở /tmp/autoxide-setup.log để biết bước nào chậm.
   # Tìm repo có scripts/cloud-setup.sh (Autoxide); repo khác dùng chung môi trường thì không đụng tới.
   t0=$(date +%s)
   stamp() { while IFS= read -r line; do printf '[%4ss] %s\n' "$(( $(date +%s) - t0 ))" "$line"; done; }
   for d in "$PWD" /home/user/*/; do
     if [ -f "$d/scripts/cloud-setup.sh" ] && [ -f "$d/rust-toolchain.toml" ]; then
       { (cd "$d" && bash scripts/cloud-setup.sh --warm --prebuild-budget=240) ||
           echo "cloud-setup lỗi, bỏ qua (hook SessionStart sẽ thử lại)"; } 2>&1 | stamp | tee /tmp/autoxide-setup.log
       break
     fi
   done
   echo "setup script xong sau $(( $(date +%s) - t0 )) giây ($(date -u +%FT%TZ))" | tee -a /tmp/autoxide-setup.log
   exit 0
   ```

   Script chạy với quyền root, bắt đầu ở thư mục ngay trên repo, trước khi Claude Code khởi động; repo đã được clone
   trước đó. Dòng `exit 0` cuối là cố ý: setup script thoát khác 0 thì phiên không khởi động được, và môi trường này có
   thể dùng chung cho repo khác.
   Xong trong khoảng 5 phút thì Anthropic snapshot đĩa và các phiên sau bỏ qua bước này; snapshot dựng lại khi đổi nội
   dung setup script hoặc sau khoảng 7 ngày. Hạn 240 giây của `--prebuild-budget` chừa chỗ cho giới hạn đó (chưa kiểm chứng); đo
   thật ở `/tmp/autoxide-setup.log` (dòng cuối ghi tổng số giây). Snapshot vẫn không được dùng (log ghi giờ của phiên này
   chứ không phải giờ cũ) thì hạ con số hay bỏ cờ. Mạng: mức **Limited** với ô **Allow package managers** đã bật là đủ
   (`static.rust-lang.org`, `crates.io`, `github.com` và `release-assets.githubusercontent.com` nằm trong danh sách mặc định).
2. **SessionStart hook** (đã có trong `.claude/settings.json`, chỉ chạy khi `CLAUDE_CODE_REMOTE=true`): gọi cùng script
   mỗi phiên, với `--prebuild-bg`. Khi mọi thứ đã có thì dưới một giây; khi snapshot cũ hay chưa dán setup script thì nó
   cài bù. Rồi nó khởi động **biên dịch nền**: clippy và bản build test của cả workspace
   cho lệnh gõ tay (`CARGO_INCREMENTAL=1`), rồi clippy cho gate (`0`); đĩa trống dưới 30 GB thì bỏ bản build test. Log ở `/tmp/autoxide-prebuild.log` (dòng cuối "biên dịch nền xong" hay "… lỗi"). Máy lạnh
   mất vài phút; lệnh cargo gõ trong lúc đó chờ khoá rồi dùng lại kết quả. Biên dịch nền đặt ở hook chứ không ở setup
   script vì setup script không chạy ở các phiên mở từ snapshot.

Đổi script trong repo (nâng phiên bản công cụ) không làm snapshot dựng lại; hook bắt kịp ở phiên kế tiếp.
Nâng công cụ ở CI thì nâng cả ba dòng (phiên bản, URL, SHA-256) của công cụ đó trong script.

## Giới hạn của máy cloud (theo tài liệu Claude Code)

4 vCPU, 16 GB RAM, 30 GB đĩa (máy đo ngày 22/12/2026 còn trống ~55 GB sau khi cài công cụ; xem `df -h .`); lệnh foreground tối đa 10 phút (lệnh dài hơn chuyển sang nền, tối đa thêm 30 phút).
`./gate.sh` đầy đủ nên chạy nền và đọc log.
