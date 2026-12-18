use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

// Capture the wire format, including whether the client retried with a length.
async fn serve(listener: TcpListener, reject: u16) -> (Vec<bool>, Vec<u8>) {
    let mut attempts = vec![];
    loop {
        let (socket, _) = listener.accept().await.unwrap();
        let mut io = BufReader::new(socket);
        let mut line = String::new();
        io.read_line(&mut line).await.unwrap();
        let put = line.starts_with("PUT ");
        let mut length = None;
        loop {
            line.clear();
            assert!(io.read_line(&mut line).await.unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                length = Some(n.trim().parse::<usize>().unwrap());
            }
        }
        let mut body = vec![];
        let mut code = 201;
        if put {
            attempts.push(length.is_some());
            if let Some(n) = length {
                body.resize(n, 0);
                io.read_exact(&mut body).await.unwrap();
            } else {
                loop {
                    line.clear();
                    io.read_line(&mut line).await.unwrap();
                    let n = usize::from_str_radix(line.trim(), 16).unwrap();
                    let start = body.len();
                    body.resize(start + n, 0);
                    io.read_exact(&mut body[start..]).await.unwrap();
                    assert_eq!(io.read_u16().await.unwrap(), 0x0d0a);
                    if n == 0 {
                        break;
                    }
                }
                code = reject;
            }
        }
        let reply =
            format!("HTTP/1.1 {code} Test\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        io.get_mut().write_all(reply.as_bytes()).await.unwrap();
        if put && code == 201 {
            return (attempts, body);
        }
    }
}

async fn check(mode: &str, format: &str, response: u16, expected: &[bool]) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(serve(listener, response));
    let exe = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/7za.exe");
    let mut data = serde_json::json!({
        "name":"测试","id":"test","sourcePaths":["Cargo.toml","build.rs"],
        "destination":{"type":"webdav","path":"/","webdavUrl":url},
        "options":{"format":format,"compressionLevel":5,"password":"fixture"}
    });
    if !mode.is_empty() {
        data["destination"]["uploadMode"] = mode.into();
    }
    // Exercise backpressure with a low-compressibility source larger than the 8 MiB queue.
    let large = mode == "smart" && format == "zip" && response == 201;
    let source = std::env::temp_dir().join(format!("newapp-source-{}.bin", std::process::id()));
    if large {
        let mut state = 1u32;
        let mut sample = vec![0u8; 12 * 1024 * 1024];
        for bytes in sample.chunks_exact_mut(4) {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            bytes.copy_from_slice(&state.to_le_bytes());
        }
        fs::write(&source, sample).unwrap();
        data["sourcePaths"] = serde_json::json!([source]);
        data["options"]["compressionLevel"] = 1.into();
        data["options"]["password"] = serde_json::Value::Null;
    }
    if format == "store" {
        data["options"]["format"] = "zip".into();
        data["options"]["compressionLevel"] = 0.into();
    }
    let task: BackupTask = serde_json::from_value(data).unwrap();
    let used_disk = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = used_disk.clone();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        run_backup(task, exe.clone(), move |_, message, _, _| {
            if message.contains("兼容模式：正在生成") {
                flag.store(true, Ordering::SeqCst);
            }
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        used_disk.load(Ordering::SeqCst),
        expected.contains(&true),
        "{result:?}"
    );
    if expected.is_empty() {
        assert!(result.is_err());
        server.abort();
        return;
    }
    result.unwrap();
    let (attempts, body) = server.await.unwrap();
    assert_eq!(attempts, expected);
    let path = std::env::temp_dir().join(format!(
        "newapp-test-{}-{}-{}.{}",
        std::process::id(),
        mode,
        response,
        if format == "store" { "zip" } else { format }
    ));
    if large {
        assert!(body.len() > 12 * 1024 * 1024);
    }
    fs::write(&path, body).unwrap();
    let out = Command::new(exe)
        .args(["x", "-so", "-pfixture"])
        .arg(&path)
        .arg(if large {
            source.file_name().unwrap()
        } else {
            std::ffi::OsStr::new("Cargo.toml")
        })
        .output()
        .await
        .unwrap();
    fs::remove_file(path).unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    if large {
        assert_eq!(out.stdout, fs::read(&source).unwrap());
        fs::remove_file(source).unwrap();
    } else {
        assert_eq!(out.stdout, fs::read("Cargo.toml").unwrap());
    }
}

#[tokio::test]
async fn encrypted_zip_streams_without_length() {
    check("memory", "zip", 201, &[false]).await;
}
#[tokio::test]
async fn existing_task_falls_back_after_411() {
    check("", "zip", 411, &[false, true]).await;
}
#[tokio::test]
async fn compatible_sends_length_first() {
    check("compatible", "zip", 201, &[true]).await;
}
#[tokio::test]
async fn seven_zip_needs_seekable_file() {
    check("smart", "7z", 201, &[true]).await;
    check("memory", "7z", 201, &[]).await;
}
#[tokio::test]
async fn memory_never_falls_back() {
    check("memory", "zip", 411, &[]).await;
}
#[tokio::test]
async fn smart_does_not_fallback_on_auth_error() {
    check("smart", "zip", 401, &[]).await;
}

#[tokio::test]
async fn smart_streams_beyond_queue_capacity() {
    check("smart", "zip", 201, &[false]).await;
}

#[tokio::test]
async fn store_only_zip_needs_seekable_file() {
    check("smart", "store", 201, &[true]).await;
    check("memory", "store", 201, &[]).await;
}
