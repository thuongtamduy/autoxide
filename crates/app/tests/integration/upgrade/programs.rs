//! Hai chương trình của test nâng cấp (bản cũ, bản hiện tại): thư mục làm việc, port, biến môi trường, chạy lệnh và máy chủ.

use super::*;

/// Thư mục làm việc của một lần chạy: cả hai bản chạy với thư mục này làm thư mục hiện tại nên thấy cùng `data/`.
pub(super) struct WorkDir(pub(super) PathBuf);

impl WorkDir {
    pub(super) fn new() -> Self {
        let path = std::env::temp_dir().join(format!("autoxide-upgrade-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(path.join("data")).unwrap();
        WorkDir(path)
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Tiến trình `serve` của một bản; bị dừng khi ra khỏi phạm vi (cả lúc test hỏng giữa chừng).
pub(super) struct Server(pub(super) Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `serve` của bản cũ, log ghi ra file để in khi test hỏng.
pub(super) struct OldServer {
    pub(super) server: Server,
    pub(super) log: PathBuf,
}

impl OldServer {
    pub(super) fn start(binary: &Path, directory: &Path, environment: &[(String, String)]) -> Self {
        let log = directory.join(format!("old-serve-{}.log", uuid::Uuid::now_v7()));
        let output = std::fs::File::create(&log).unwrap();
        let child = Command::new(binary)
            .arg("serve")
            .current_dir(directory)
            .env_clear()
            .envs(environment.iter().map(|(key, value)| (key.as_str(), value.as_str())))
            .stdin(Stdio::null())
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .spawn()
            .unwrap();
        OldServer { server: Server(child), log }
    }

    pub(super) fn logs(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// Dừng êm (SIGTERM) như khi triển khai bản mới: tiến trình phải tự thoát với mã 0 trong 30 giây.
    pub(super) async fn stop(mut self) {
        // `Child::kill` chỉ gửi SIGKILL, còn gọi thẳng `kill(2)` thì cần `unsafe`: dùng lệnh `kill`.
        let pid = self.server.0.id().to_string();
        assert!(Command::new("kill").args(["-TERM", &pid]).status().unwrap().success());
        let started = Instant::now();
        let status = loop {
            if let Some(status) = self.server.0.try_wait().unwrap() {
                break status;
            }
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "the old release did not stop:\n{}",
                self.logs()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        assert_eq!(status.code(), Some(0), "{}", self.logs());
    }
}

/// Cấu hình chung của hai bản: cùng database, cùng khoá ký access token (token cũ phải còn
/// dùng được). Không đặt `AUTOXIDE_MODULES`: module mẫu đều thuộc `official` ở cả hai bản.
pub(super) fn environment(database_url: &str, port: u16) -> Vec<(String, String)> {
    [
        ("DATABASE_URL", database_url.to_owned()),
        ("AUTOXIDE_AUTH_TOKEN_SECRET", TOKEN_SECRET.to_owned()),
        ("AUTOXIDE_HTTP_ADDRESS", format!("127.0.0.1:{port}")),
        ("AUTOXIDE_LOG_FORMAT", "json".to_owned()),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value))
    .collect()
}

/// Port trống, không cấp lại port đã cấp cho test khác trong chương trình này. Port chỉ được giữ lúc hỏi, nên hệ điều
/// hành có thể đưa cùng một số cho hai test chạy song song: máy chủ thứ hai không nghe được, còn test của nó nói chuyện
/// với máy chủ của test kia (cùng email và mật khẩu quản trị), rồi hai bên ghi đè TOTP của nhau.
pub(super) fn free_port() -> u16 {
    static GIVEN: Mutex<BTreeSet<u16>> = Mutex::new(BTreeSet::new());
    loop {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        if GIVEN.lock().unwrap().insert(port) {
            return port;
        }
    }
}

// Hệ điều hành chọn trong vài nghìn port: 500 lần hỏi mà không nhớ port đã cấp thì gần như chắc chắn có số trùng.
#[test]
pub(super) fn port_cap_cho_cac_test_khong_trung() {
    let ports: BTreeSet<u16> = (0..500).map(|_| free_port()).collect();
    assert_eq!(ports.len(), 500);
}

pub(super) fn text(output: &Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Chạy một lệnh của bản cũ trong `directory`, chỉ với các biến `environment`; `input` đi vào stdin.
pub(super) fn old_release(
    binary: &Path,
    directory: &Path,
    environment: &[(String, String)],
    arguments: &[&str],
    input: Option<&str>,
) -> Output {
    use std::io::Write;

    let mut child = Command::new(binary)
        .args(arguments)
        .current_dir(directory)
        .env_clear()
        .envs(environment.iter().map(|(key, value)| (key.as_str(), value.as_str())))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    if let Some(input) = input {
        stdin.write_all(input.as_bytes()).unwrap();
    }
    drop(stdin);
    child.wait_with_output().unwrap()
}

/// Chạy binary hiện tại trong `directory`, chỉ với các biến `environment`.
pub(super) fn current(
    directory: &Path,
    environment: &[(String, String)],
    arguments: &[&str],
) -> Output {
    Command::new(env!("CARGO_BIN_EXE_autoxide"))
        .args(arguments)
        .current_dir(directory)
        .env_clear()
        .envs(environment.iter().map(|(key, value)| (key.as_str(), value.as_str())))
        // `doctor` của bản này không hỏi GitHub trong test.
        .env("AUTOXIDE_UPDATE_CHECK", "false")
        .output()
        .unwrap()
}

/// Phiên bản `(major, minor, patch)` từ dòng `autoxide 0.13.0`.
pub(super) fn parse_version(line: &str) -> (u64, u64, u64) {
    let number = line.split_whitespace().last().unwrap_or_default();
    let parts: Vec<u64> = number.split('.').filter_map(|part| part.parse().ok()).collect();
    match parts.as_slice() {
        [major, minor, patch, ..] => (*major, *minor, *patch),
        _ => panic!("cannot read a version from `{line}`"),
    }
}
