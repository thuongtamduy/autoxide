//! Bộ chạy song song của `test-affected` / `test-all`: hàng đợi chương trình test, số luồng, chia phần (`--shard`),
//! chia số test đồng thời trên Postgres. Tách khỏi `affected.rs` (chọn crate bị ảnh hưởng) theo trách nhiệm.

use std::collections::VecDeque;
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use super::without_cargo_run_env;
/// Số test chạy cùng lúc trên Postgres, cộng mọi chương trình test. Xem [`share_postgres`].
pub(super) const POSTGRES_CONCURRENT_TESTS: usize = 16;

/// Cách chạy một chương trình test.
pub(super) enum Mode {
    /// Gate nhanh: luôn SQLite, bỏ biến database và S3 người chạy lỡ đặt.
    SqliteOnly,
    /// Giữ nguyên môi trường (gate đầy đủ, lượt SQLite).
    Inherit,
    /// Giữ nguyên môi trường; mỗi chương trình chỉ chạy số test cùng lúc đã chia (`Job::threads`).
    Postgres,
}

impl Mode {
    /// Theo database của `TEST_DATABASE_URL`.
    pub(super) fn from_env() -> Mode {
        let postgres = std::env::var("TEST_DATABASE_URL")
            .is_ok_and(|url| url.starts_with("postgres:") || url.starts_with("postgresql:"));
        if postgres { Mode::Postgres } else { Mode::Inherit }
    }
}

/// Chia [`POSTGRES_CONCURRENT_TESTS`] suất cho các chương trình test theo số test của từng chương
/// trình. Mỗi test giữ tới vài chục kết nối (e2e tách / gộp khách: nhiều database mỗi bài); 16 bài
/// nặng nhất cùng lúc đo được đỉnh 513 kết nối, dưới trần 800 của gate (docs/DECISIONS.md, "Postgres trong test"). Trước đây mỗi file test là một chương trình và suất chia đều; nay test tích
/// hợp của một crate gộp thành một chương trình hàng trăm test, chia đều thì nó chỉ được một hai
/// suất và chạy gần như tuần tự. [`run_parallel`] chỉ cho chạy cùng lúc các chương trình có tổng
/// suất không vượt trần, nên số test chạy cùng lúc vẫn không vượt trần.
pub(super) fn share_postgres(jobs: &mut [Job]) -> Result<(), String> {
    let counts: Vec<usize> = jobs.iter().map(count_tests).collect::<Result<_, _>>()?;
    let total: usize = counts.iter().sum();
    for (job, count) in jobs.iter_mut().zip(counts) {
        job.threads = postgres_threads(count, total);
    }
    // Chương trình lớn chạy trước: nó quyết định tổng thời gian.
    jobs.sort_by_key(|job| std::cmp::Reverse(job.threads));
    Ok(())
}

/// Suất ít nhất của một chương trình test trên Postgres (hoặc số test của nó, nếu ít hơn).
///
/// Chia theo số test thì chương trình ít test mà mỗi test nặng chỉ được một suất và chạy tuần tự:
/// test đầu-cuối của `autoxide` (125 test, mỗi test dựng mọi module) được 1/16 suất, chạy 10 phút
/// rưỡi, sáu phút cuối chạy một mình khi các chương trình khác đã xong.
pub(super) const POSTGRES_MIN_THREADS: usize = 4;

/// Số suất của một chương trình có `count` test, trong tổng `total` test: theo tỉ lệ, nhưng không
/// dưới [`POSTGRES_MIN_THREADS`] (trừ khi nó có ít test hơn) và không quá trần.
pub(super) fn postgres_threads(count: usize, total: usize) -> usize {
    let share = (POSTGRES_CONCURRENT_TESTS * count).div_ceil(total.max(1));
    let floor = count.min(POSTGRES_MIN_THREADS);
    share.max(floor).clamp(1, POSTGRES_CONCURRENT_TESTS)
}

/// Số test của một chương trình test (`--list`, không chạy gì).
fn count_tests(job: &Job) -> Result<usize, String> {
    if let Some(tests) = &job.tests {
        return Ok(tests.len());
    }
    Ok(list_tests(job)?.len())
}

/// Tên mọi test của một chương trình test (`--list`, không chạy gì), theo thứ tự nó in ra.
fn list_tests(job: &Job) -> Result<Vec<String>, String> {
    let output = without_cargo_run_env(&mut Command::new(&job.executable))
        .args(["--list", "--format", "terse"])
        .current_dir(&job.dir)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| {
            format!("cannot list the tests of {}: {error}", job.executable.display())
        })?;
    if !output.status.success() {
        return Err(format!("cannot list the tests of {}", job.executable.display()));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.strip_suffix(": test"))
        .map(str::to_owned)
        .collect())
}

/// Phần thứ `index` (từ 1) trong `count` phần của mọi test: CI chạy các phần trên nhiều máy cùng lúc
/// (`./gate.sh --shard`). Mỗi chương trình test chia đều theo kiểu chia bài
/// (test thứ i vào phần i mod n), nên chương trình nặng cũng được chia ra, không dồn vào một máy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shard {
    pub index: usize,
    pub count: usize,
}

impl Shard {
    /// Không chia: chạy mọi test.
    pub const WHOLE: Shard = Shard { index: 1, count: 1 };

    /// Đọc `k/n` với 1 ≤ k ≤ n.
    pub fn parse(text: &str) -> Option<Shard> {
        let (index, count) = text.split_once('/')?;
        let (index, count) = (index.parse().ok()?, count.parse().ok()?);
        (1..=count).contains(&index).then_some(Shard { index, count })
    }

    pub(super) fn is_whole(self) -> bool {
        self.count == 1
    }

    /// Test thứ `position` (từ 0) của một chương trình có thuộc phần này không.
    pub(super) fn holds(self, position: usize) -> bool {
        position % self.count == self.index - 1
    }

    /// Giữ phần test của shard này trong mỗi chương trình; bỏ chương trình không còn test nào.
    pub(super) fn apply(self, jobs: Vec<Job>) -> Result<Vec<Job>, String> {
        if self.is_whole() {
            return Ok(jobs);
        }
        let mut kept = Vec::new();
        for mut job in jobs {
            let tests: Vec<String> = list_tests(&job)?
                .into_iter()
                .enumerate()
                .filter(|(position, _)| self.holds(*position))
                .map(|(_, name)| name)
                .collect();
            if !tests.is_empty() {
                job.tests = Some(tests);
                kept.push(job);
            }
        }
        println!(
            "shard {}/{}: {} test binaries have tests in this part",
            self.index,
            self.count,
            kept.len()
        );
        Ok(kept)
    }
}

pub(super) fn workers() -> usize {
    std::thread::available_parallelism().map_or(1, NonZero::get).min(MAX_WORKERS)
}

/// Trần số file test chạy cùng lúc. Mỗi file test tự chạy các test của nó trên nhiều thread,
/// nên không cần nhiều hơn số nhân; trần giữ RAM vừa phải trên máy nhiều nhân.
pub(super) const MAX_WORKERS: usize = 8;

pub(super) struct Job {
    pub(super) name: String,
    pub(super) dir: PathBuf,
    pub(super) executable: PathBuf,
    /// Trên Postgres: số test chạy cùng lúc của chương trình này (`--test-threads`); 0: mặc định.
    pub(super) threads: usize,
    /// Chỉ chạy các test này (`--shard`); `None`: mọi test.
    pub(super) tests: Option<Vec<String>>,
}

/// Chạy các file test, `workers` file cùng lúc; trả tên các file đỏ.
///
/// Output của từng file được giữ lại và chỉ in khi file đó đỏ, để log không trộn lẫn nhau.
pub(super) fn run_parallel(
    root: &Path,
    jobs: Vec<Job>,
    workers: usize,
    mode: &Mode,
) -> Result<Vec<String>, String> {
    // Hàng đợi chung kèm tổng suất Postgres đang dùng; `Condvar` đánh thức thread đang chờ suất.
    let queue = Mutex::new(Queue { jobs: jobs.into(), used: 0 });
    let freed = Condvar::new();
    let failed = Mutex::new(Vec::new());
    let errors = Mutex::new(Vec::new());
    // `thread::scope`: các thread mượn được `queue`, `failed`… vì scope chờ chúng xong mới
    // trả về — Rust biết các biến sống lâu hơn thread, không cần `Arc`.
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                // Guard của `lock()` bị huỷ ngay trong closure: lấy việc xong là nhả hàng đợi,
                // không giữ nó suốt lúc chạy test.
                while let Some(job) = next_job(&queue, &freed) {
                    let display = job
                        .executable
                        .strip_prefix(root)
                        .unwrap_or(&job.executable)
                        .display()
                        .to_string();
                    let started = Instant::now();
                    match run_one(&job, mode) {
                        Ok(output) if output.status.success() => {
                            println!(
                                "     ok {display} ({}) {}",
                                job.name,
                                seconds(started.elapsed())
                            );
                        }
                        Ok(output) => {
                            // Cả khối in một lần, giữ lock của stdout cho khỏi xen dòng file khác.
                            let mut text = format!(
                                "\n---- FAILED {display} ({}) {} ----\n",
                                job.name,
                                seconds(started.elapsed())
                            );
                            text.push_str(&String::from_utf8_lossy(&output.stdout));
                            text.push_str(&String::from_utf8_lossy(&output.stderr));
                            println!("{text}");
                            if let Ok(mut failed) = failed.lock() {
                                failed.push(display);
                            }
                        }
                        Err(error) => {
                            if let Ok(mut errors) = errors.lock() {
                                errors.push(format!("cannot run {display}: {error}"));
                            }
                        }
                    }
                    if let Ok(mut queue) = queue.lock() {
                        queue.used -= job.threads;
                    }
                    freed.notify_all();
                }
            });
        }
    });
    let errors = errors.into_inner().unwrap_or_default();
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    Ok(failed.into_inner().unwrap_or_default())
}

struct Queue {
    jobs: VecDeque<Job>,
    /// Tổng `threads` của các chương trình đang chạy.
    used: usize,
}

/// Lấy chương trình kế tiếp còn vừa suất (đang không chạy gì thì luôn vừa); hết việc thì `None`.
fn next_job(queue: &Mutex<Queue>, freed: &Condvar) -> Option<Job> {
    let mut queue = queue.lock().ok()?;
    loop {
        if queue.jobs.is_empty() {
            return None;
        }
        let used = queue.used;
        let fits = |job: &Job| used == 0 || used + job.threads <= POSTGRES_CONCURRENT_TESTS;
        if let Some(index) = queue.jobs.iter().position(fits) {
            let job = queue.jobs.remove(index)?;
            queue.used += job.threads;
            return Some(job);
        }
        // `wait` nhả lock trong lúc chờ và lấy lại khi được đánh thức.
        queue = freed.wait(queue).ok()?;
    }
}

fn run_one(job: &Job, mode: &Mode) -> std::io::Result<Output> {
    let mut command = Command::new(&job.executable);
    without_cargo_run_env(&mut command)
        .current_dir(&job.dir)
        .env("CARGO_MANIFEST_DIR", &job.dir)
        .env("CARGO_PKG_NAME", &job.name)
        .stdin(Stdio::null());
    match mode {
        Mode::SqliteOnly => {
            command.env_remove("TEST_DATABASE_URL").env_remove("TEST_S3_ENDPOINT");
        }
        Mode::Inherit => {}
        Mode::Postgres => {
            command.arg(format!("--test-threads={}", job.threads.max(1)));
        }
    }
    if let Some(tests) = &job.tests {
        // Nhiều tên sau `--exact`: chạy đúng các test có tên đó.
        command.arg("--exact").args(tests);
    }
    command.output()
}

fn seconds(elapsed: Duration) -> String {
    format!("{:.1}s", elapsed.as_secs_f64())
}
