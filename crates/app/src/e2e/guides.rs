//! Ví dụ trong `docs/guides/` chạy thật: tài liệu không lệch code.
//!
//! - Mỗi khối ```bash có dòng `<!-- example: <tên> -->` ngay trước là một bước. Khối là **một** lệnh
//!   `curl` dạng hẹp: `curl -sS [-X METHOD] "$API/<đường dẫn>" [-H 'Tên: giá trị']…
//!   [--json '<JSON>' | --data-binary @<tệp mẫu>]`, kèm dòng chú thích:
//!   - `# save: TÊN=.data.access_token` (giá trị trong thân JSON) hay `# save: TÊN=header:etag`;
//!   - `# expect: 201` (mặc định: mã 2xx);
//!   - `# expect-header: idempotent-replayed: true`.
//! - Biến (`$TÊN`) theo luật shell: thay trong chuỗi `"…"` và chữ trần, không thay trong `'…'`; `$(uuidgen)` thành
//!   một UUID mới (header `Idempotency-Key`); `$(oathtool --totp -b "$TÊN")` thành mã TOTP hiện tại của secret
//!   `$TÊN` (như lệnh `oathtool` thật). `$API` là gốc của máy chủ — ở đây là chuỗi rỗng.
//! - Mỗi hướng dẫn chạy trên một app mới (mọi module của binary, đăng nhập thật của `auth`) với tài
//!   khoản quản trị `admin@example.com` / `correct horse battery staple` đã bật TOTP (role `admin` đòi MFA); secret
//!   của nó là biến `$TOTP_SECRET`.
//! - Các hướng dẫn chạy song song, mỗi cái trên một thread với database riêng; hướng dẫn không có ví dụ nào thì không
//!   dựng app. Chờ mã TOTP kế tiếp (máy chủ nhận một mã mỗi bước 30 giây) bằng cách đẩy đồng hồ của test, không ngủ.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Duration;
use autoxide_testkit::http::Method;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::Value;

use super::usable::kit::Totp;

const ADMIN_EMAIL: &str = "admin@example.com";
const ADMIN_PASSWORD: &str = "correct horse battery staple";

fn guides_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/guides")
}

/// Hướng dẫn, theo tên.
fn guides() -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(guides_dir())
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            name.ends_with(".md") && name != "README.md"
        })
        .collect();
    found.sort();
    found
}

/// Một bước: tên và nội dung khối `bash`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Step {
    name: String,
    script: String,
}

fn steps(text: &str) -> Vec<Step> {
    let mut found = Vec::new();
    let mut pending: Option<String> = None;
    let mut current: Option<(String, String)> = None;
    for line in text.lines() {
        if let Some((_, script)) = &mut current {
            if line.trim_start().starts_with("```") {
                let (name, script) = current.take().unwrap();
                found.push(Step { name, script });
            } else {
                script.push_str(line);
                script.push('\n');
            }
            continue;
        }
        let trimmed = line.trim();
        if let Some(name) =
            trimmed.strip_prefix("<!-- example:").and_then(|rest| rest.strip_suffix("-->"))
        {
            pending = Some(name.trim().to_owned());
        } else if trimmed == "```bash" {
            if let Some(name) = pending.take() {
                current = Some((name, String::new()));
            }
        } else if !trimmed.is_empty() {
            pending = None;
        }
    }
    found
}

/// Lệnh trong `$(…)` mà runner làm thay: `uuidgen`, `oathtool --totp -b <secret>`.
fn substitute(
    command: &str,
    vars: &HashMap<String, String>,
    totp: &Totp,
) -> Result<String, String> {
    if command == "uuidgen" {
        return Ok(uuid::Uuid::new_v4().to_string());
    }
    if let Some(secret) = command.strip_prefix("oathtool --totp -b ") {
        let name = secret.trim().trim_matches('"').trim_start_matches('$');
        let secret = vars
            .get(name)
            .ok_or_else(|| format!("variable `${name}` is used before it is saved"))?;
        // Mọi hướng dẫn chỉ dùng secret của quản trị viên; bước mã đã dùng giữ trong `totp`.
        if secret != totp.secret() {
            return Err(format!("`${name}` is not the administrator's TOTP secret"));
        }
        return totp.code();
    }
    Err(format!(
        "only `$(uuidgen)` and `$(oathtool --totp -b \"$VAR\")` may be substituted, not `$({command})`"
    ))
}

/// Tách một dòng lệnh thành các từ theo luật shell (nháy đơn, nháy kép, thay `$TÊN` và `$(…)` của [`substitute`]).
fn words(
    command: &str,
    vars: &HashMap<String, String>,
    totp: &Totp,
) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = command.chars().peekable();
    let expand = |chars: &mut std::iter::Peekable<std::str::Chars<'_>>, word: &mut String| {
        // `$(uuidgen)`: một UUID mới mỗi lần (key chống gọi trùng của mỗi request); `$(oathtool …)`: mã TOTP; lệnh khác
        // không chạy được.
        if chars.peek() == Some(&'(') {
            chars.next();
            let command: String = chars.by_ref().take_while(|c| *c != ')').collect();
            word.push_str(&substitute(&command, vars, totp)?);
            return Ok(());
        }
        let braced = chars.peek() == Some(&'{');
        if braced {
            chars.next();
        }
        let mut name = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_ascii_alphanumeric() || c == '_' {
                name.push(c);
                chars.next();
            } else {
                break;
            }
        }
        if braced {
            chars.next();
        }
        match vars.get(&name) {
            Some(value) => {
                word.push_str(value);
                Ok(())
            }
            None => Err(format!("variable `${name}` is used before it is saved")),
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                for c in chars.by_ref() {
                    if c == '\'' {
                        break;
                    }
                    word.push(c);
                }
            }
            '"' => {
                in_word = true;
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => {
                            if let Some(next) = chars.next() {
                                word.push(next);
                            }
                        }
                        '$' => expand(&mut chars, &mut word)?,
                        _ => word.push(c),
                    }
                }
            }
            '$' => {
                in_word = true;
                expand(&mut chars, &mut word)?;
            }
            c if c.is_whitespace() => {
                if in_word {
                    out.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            _ => {
                in_word = true;
                word.push(c);
            }
        }
    }
    if in_word {
        out.push(word);
    }
    Ok(out)
}

/// Lệnh `curl` đã đọc.
#[derive(Debug, Default)]
struct Curl {
    method: Option<String>,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    json: bool,
}

fn curl(script: &str, vars: &HashMap<String, String>, totp: &Totp) -> Result<Curl, String> {
    let command: String = script
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .map(|line| line.strip_suffix('\\').unwrap_or(line))
        .collect::<Vec<_>>()
        .join(" ");
    let words = words(&command, vars, totp)?;
    let mut words = words.iter();
    if words.next().map(String::as_str) != Some("curl") {
        return Err("the block must hold one `curl` command".to_owned());
    }
    let mut parsed = Curl::default();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-sS" | "-s" | "-S" | "-i" | "--fail-with-body" => {}
            "-X" => parsed.method = words.next().cloned(),
            "-H" => {
                let header = words.next().ok_or("-H needs a value")?;
                let (name, value) = header.split_once(':').ok_or("a header is `Name: value`")?;
                parsed.headers.push((name.trim().to_owned(), value.trim().to_owned()));
            }
            "--json" => {
                parsed.body =
                    Some(words.next().ok_or("--json needs a value")?.clone().into_bytes());
                parsed.json = true;
            }
            "--data-binary" => {
                let file = words.next().ok_or("--data-binary needs a value")?;
                let file = file.strip_prefix('@').ok_or("--data-binary takes @<file>")?;
                let path = guides_dir().join("files").join(file);
                parsed.body =
                    Some(std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?);
            }
            url if parsed.url.is_empty() && url.starts_with('/') => parsed.url = url.to_owned(),
            other => return Err(format!("`{other}` is not part of the narrow curl form")),
        }
    }
    if parsed.url.is_empty() {
        return Err("no \"$API/…\" address".to_owned());
    }
    Ok(parsed)
}

/// Dòng `# key: value` của khối.
fn directives<'a>(script: &'a str, key: &str) -> Vec<&'a str> {
    script
        .lines()
        .filter_map(|line| line.trim().strip_prefix(&format!("# {key}:")).map(str::trim))
        .collect()
}

/// Giá trị theo đường `.data.items.0.id`.
fn pick<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    path.trim_start_matches('.').split('.').filter(|part| !part.is_empty()).try_fold(
        value,
        |current, part| match part.parse::<usize>() {
            Ok(index) => current.get(index),
            Err(_) => current.get(part),
        },
    )
}

/// Ứng dụng của một hướng dẫn: mọi module, tài khoản quản trị đã bật TOTP; trả cả TOTP.
async fn app(test: &TestDatabase) -> (TestApp, Totp) {
    let dir = std::env::temp_dir().join(format!("autoxide-guides-{}", uuid::Uuid::now_v7()));
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string());
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    let app = builder.build().await.unwrap();
    let tenant = TenantContext::default_on(app.database().clone());
    let account = NewAccount::new(ADMIN_EMAIL.to_owned(), "Admin".to_owned())
        .password(Some(ADMIN_PASSWORD.to_owned()))
        .admin(true);
    app.api::<dyn Accounts>().unwrap().create(&tenant, account).await.unwrap();
    let slug = tenant.slug().to_owned();
    let post = async |path: &str, token: Option<&str>, body: Value| {
        let mut request = app.post(path).header("autoxide-tenant", &slug).json(body);
        if let Some(token) = token {
            request = request.token(token);
        }
        let answer = request.send().await.unwrap();
        (answer.status_code().as_u16(), answer.json())
    };
    let totp = super::usable::kit::turn_on_totp(&post, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    (app, totp)
}

/// Worker và dispatcher của server chạy giữa các request (job, event):
/// chạy tới khi hết việc, trước mỗi bước.
async fn settle(app: &TestApp) -> Result<(), String> {
    let worker = app.modules().worker(8).unwrap();
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..10 {
        let ran = worker.run_once().await.map_err(|error| error.to_string())?;
        let delivered = dispatcher.run_once().await.map_err(|error| error.to_string())?;
        if ran == 0 && delivered == 0 {
            break;
        }
    }
    Ok(())
}

async fn run_guide(test: &TestDatabase, path: &Path, steps: &[Step]) -> Result<(), String> {
    let guide = path.file_name().unwrap().to_string_lossy().into_owned();
    let (app, totp) = app(test).await;
    let mut vars = HashMap::from([
        ("API".to_owned(), String::new()),
        ("TOTP_SECRET".to_owned(), totp.secret().to_owned()),
    ]);
    for step in steps {
        let here = format!("{guide}, example `{}`", step.name);
        settle(&app).await.map_err(|error| format!("{here}: {error}"))?;
        // Đủ mã TOTP cho ví dụ này, chuẩn bị trước vì `curl` không chờ được. Máy chủ đọc giờ từ đồng hồ của test, nên
        // đẩy đồng hồ sang bước sau thay vì ngủ.
        let codes = step.script.matches("oathtool --totp").count() as u64;
        while totp.must_wait(codes) {
            test.clock().advance(Duration::from_secs(30));
        }
        let parsed =
            curl(&step.script, &vars, &totp).map_err(|error| format!("{here}: {error}"))?;
        let method = parsed.method.clone().unwrap_or_else(|| {
            if parsed.body.is_some() { "POST".to_owned() } else { "GET".to_owned() }
        });
        let expected: Option<u16> =
            directives(&step.script, "expect").first().map(|code| code.parse().unwrap());
        let mut request = app.request(Method::from_name(&method).unwrap(), &parsed.url);
        if parsed.json {
            request = request.header("content-type", "application/json");
        }
        for (name, value) in &parsed.headers {
            request = request.header(name, value);
        }
        if let Some(body) = parsed.body.clone() {
            request = request.bytes(body);
        }
        // 304 không khai trong tài liệu của từng endpoint (lớp HTTP của kernel trả cho mọi `GET`
        // có `ETag`): không kiểm theo hợp đồng.
        if expected == Some(304) {
            request = request.unchecked();
        }
        let answer = request.send().await.map_err(|error| format!("{here}: {error}"))?;
        let status = answer.status_code().as_u16();
        let ok = match expected {
            Some(code) => status == code,
            None => (200..300).contains(&status),
        };
        if !ok {
            return Err(format!(
                "{here}: answered {status}, expected {}: {}",
                expected.map_or_else(|| "2xx".to_owned(), |code| code.to_string()),
                answer.text()
            ));
        }
        for header in directives(&step.script, "expect-header") {
            let (name, value) = header.split_once(':').unwrap();
            let got = answer.header(name.trim());
            if got != value.trim() {
                return Err(format!(
                    "{here}: header `{}` is `{got}`, not `{}`",
                    name.trim(),
                    value.trim()
                ));
            }
        }
        let json = answer.json();
        for save in directives(&step.script, "save") {
            let (name, source) = save.split_once('=').unwrap();
            let value = match source.strip_prefix("header:") {
                Some(header) => answer.header(header).to_owned(),
                None => match pick(&json, source) {
                    Some(Value::String(text)) => text.clone(),
                    Some(other) => other.to_string(),
                    None => return Err(format!("{here}: the answer has no `{source}`: {json}")),
                },
            };
            vars.insert(name.trim().to_owned(), value);
        }
    }
    Ok(())
}

/// Số hướng dẫn chạy cùng lúc, nhiều nhất (test khác của crate cũng đang chạy song song).
const PARALLEL: usize = 4;

/// Mọi ví dụ `curl` của `docs/guides/*.md` chạy được, theo thứ tự trong từng hướng dẫn, trên database gate đang chọn —
/// mỗi hướng dẫn một database trống.
#[test]
fn moi_vi_du_curl_cua_huong_dan_chay_duoc() {
    let guides: Vec<(PathBuf, Vec<Step>)> = guides()
        .into_iter()
        .map(|path| {
            let found = steps(&std::fs::read_to_string(&path).unwrap());
            (path, found)
        })
        .filter(|(_, found)| !found.is_empty())
        .collect();
    let total: usize = guides.iter().map(|(_, found)| found.len()).sum();
    assert!(total >= 20, "only {total} examples found");

    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(PARALLEL);
    // Mỗi thread một runtime như `#[tokio::test]`: future của bài test không cần `Send`, mà việc vẫn chạy song song thật.
    // `scope` chờ mọi thread; thread nào panic thì bài test panic.
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let runtime =
                    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                while let Some((path, found)) = guides.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let ran = runtime
                        .block_on(TestDatabase::run(async |test| {
                            run_guide(test, path, found).await
                        }))
                        .unwrap();
                    if let Err(failure) = ran {
                        failures.lock().unwrap().push(failure);
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tach_tu_theo_luat_shell() {
        let totp = Totp::new("JBSWY3DPEHPK3PXP".to_owned());
        let vars =
            HashMap::from([("API".to_owned(), String::new()), ("T".to_owned(), "abc".to_owned())]);
        let line = r#"curl -sS "$API/x" -H "Authorization: Bearer $T" --json '{"t":"'"$T"'"}'"#;
        assert_eq!(
            words(line, &vars, &totp).unwrap(),
            ["curl", "-sS", "/x", "-H", "Authorization: Bearer abc", "--json", r#"{"t":"abc"}"#]
        );
        assert!(words("curl $NOPE", &vars, &totp).is_err());
        assert!(words("curl $(rm -rf x)", &vars, &totp).is_err());
        let parsed = curl(
            "curl -sS -X DELETE \"$API/a/$T\" \\\n  -H 'If-Match: *'\n# expect: 204\n",
            &vars,
            &totp,
        )
        .unwrap();
        assert_eq!((parsed.method.as_deref(), parsed.url.as_str()), (Some("DELETE"), "/a/abc"));
        assert_eq!(parsed.headers, [("If-Match".to_owned(), "*".to_owned())]);
    }

    #[test]
    fn doc_buoc_va_lay_gia_tri() {
        let text = "<!-- example: login -->\n```bash\ncurl -sS \"$API/x\"\n# save: T=.data.items.0.id\n```\n```bash\ncurl ignored\n```\n";
        let found = steps(text);
        assert_eq!(found.len(), 1);
        assert_eq!(directives(&found[0].script, "save"), ["T=.data.items.0.id"]);
        let value = serde_json::json!({"data": {"items": [{"id": "x"}]}});
        assert_eq!(pick(&value, ".data.items.0.id"), Some(&Value::String("x".to_owned())));
    }
}
