use super::{BackupTask, Destination};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{io::AsyncReadExt, process::Command};
use tokio_stream::wrappers::ReceiverStream;

#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Smart,
    Memory,
    Compatible,
}

pub struct TempArchive(pub PathBuf);
impl Drop for TempArchive {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        if let Some(dir) = self.0.parent() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

fn auth(req: reqwest::RequestBuilder, dest: &Destination) -> reqwest::RequestBuilder {
    match dest.webdav_user.as_deref() {
        Some(user) if !user.is_empty() => req.basic_auth(user, dest.webdav_password.as_deref()),
        _ => req,
    }
}

pub async fn prepare(
    dest: &Destination,
    name: &str,
    config: bool,
) -> Result<(Client, String), String> {
    let mut base = dest
        .webdav_url
        .as_deref()
        .ok_or("缺少 WebDAV 地址")?
        .trim_end_matches('/')
        .to_string();
    if config {
        base.push_str("/config-backup");
    }
    let client = Client::builder()
        .timeout(Duration::from_secs(3600))
        .connect_timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;
    // An existing directory may reject MKCOL while accepting PUT.
    let mkcol = reqwest::Method::from_bytes(b"MKCOL").unwrap();
    let _ = auth(client.request(mkcol, &base), dest).send().await;
    let encoded = percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC);
    Ok((client, format!("{base}/{encoded}")))
}

// None requests the file-backed path. Some(true) denotes a 7-Zip warning.
pub async fn try_stream(
    task: &BackupTask,
    exe: &Path,
    args: &[String],
    name: &str,
    report: impl Fn(&str),
) -> Result<Option<bool>, String> {
    let dest = &task.destination;
    let mode = dest.upload_mode;
    if mode == Mode::Compatible {
        return Ok(None);
    }
    if task.options.format != "zip" || task.options.compression_level == 0 {
        return if mode == Mode::Memory {
            Err("纯内存模式需要 ZIP 和非零压缩等级".into())
        } else {
            Ok(None)
        };
    }
    let (client, url) = prepare(dest, name, task.id == "__app_config_backup__").await?;
    for attempt in 1..=3 {
        report(&format!("正在压缩并上传 ZIP（第 {attempt} 次）"));
        match stream_once(exe, args, auth(client.put(&url), dest), &report).await {
            Ok(warning) => return Ok(Some(warning)),
            Err(Failure::Rejected) if mode == Mode::Smart => return Ok(None),
            Err(Failure::Rejected) => {
                return Err("服务器拒绝流式 PUT，请改用兼容模式。未生成临时压缩包。".into())
            }
            Err(Failure::Fatal(msg)) => return Err(msg),
            Err(Failure::Retry(msg)) => {
                if attempt == 3 {
                    return Err(msg);
                }
                report("上传中断，5 秒后重新压缩上传");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
    unreachable!()
}

#[derive(Debug)]
enum Failure {
    Rejected,
    Retry(String),
    Fatal(String),
}

async fn stream_once(
    exe: &Path,
    args: &[String],
    req: reqwest::RequestBuilder,
    report: &impl Fn(&str),
) -> Result<bool, Failure> {
    // Switches must precede the end-of-options marker.
    let mut process = Command::new(exe);
    process
        .args(["a", "-so", "-an"])
        .args(&args[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    process.creation_flags(0x08000000);
    let mut child = process
        .spawn()
        .map_err(|e| Failure::Fatal(format!("无法启动 7-Zip: {e}")))?;
    let mut stdout = child.stdout.take().unwrap();
    // Bounded queue: 64 x 128 KiB. Slow PUTs apply backpressure to 7-Zip.
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Vec<u8>, std::io::Error>>(64);
    let mut put = Box::pin(
        req.body(reqwest::Body::wrap_stream(ReceiverStream::new(rx)))
            .send(),
    );
    let mut sent = 0u64;
    let mut last = Instant::now();
    let mut buf = vec![0; 128 * 1024];
    // Keep the sender open until the compressor exits successfully. Never
    // terminate a truncated archive with a normal HTTP end-of-body.
    let produce = async {
        loop {
            let n = stdout
                .read(&mut buf)
                .await
                .map_err(|_| Failure::Fatal("读取压缩流失败".into()))?;
            if n == 0 {
                break;
            }
            if tx.send(Ok(buf[..n].to_vec())).await.is_err() {
                return Ok(None);
            }
            sent += n as u64;
            if last.elapsed() >= Duration::from_millis(500) {
                report(&format!(
                    "内存流式上传 · 已输出 {:.1} MiB",
                    sent as f64 / 1048576.0
                ));
                last = Instant::now();
            }
        }
        let status = child
            .wait()
            .await
            .map_err(|_| Failure::Fatal("无法读取压缩结果".into()))?;
        if sent == 0 || !matches!(status.code(), Some(0 | 1)) {
            return Err(Failure::Fatal("ZIP 压缩失败，上传已中止".into()));
        }
        Ok(Some(!status.success()))
    };
    let (result, warning) = tokio::select! {
        res = &mut put => (res,None),
        done = produce => {
            let warning = done?;
            drop(tx);
            (put.await,warning)
        }
    };
    let response = result.map_err(|e| {
        if e.is_builder() {
            Failure::Fatal("请检查 WebDAV 地址".into())
        } else {
            Failure::Retry("流式上传中断，请检查网络或改用兼容模式".into())
        }
    })?;
    let status = response.status();
    if status.is_success() {
        return warning
            .ok_or_else(|| Failure::Fatal("服务器提前结束上传，无法确认文件完整性".into()));
    }
    match status {
        StatusCode::LENGTH_REQUIRED | StatusCode::NOT_IMPLEMENTED | StatusCode::BAD_REQUEST => {
            Err(Failure::Rejected)
        }
        s if s.is_server_error() || s == StatusCode::REQUEST_TIMEOUT => {
            Err(Failure::Retry(format!("WebDAV HTTP {s}")))
        }
        _ => Err(Failure::Fatal(format!("WebDAV HTTP {status}"))),
    }
}
