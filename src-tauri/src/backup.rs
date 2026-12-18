mod webdav;
use serde::{Serialize, Deserialize};
use std::path::{Path, PathBuf};
use std::fs;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tauri::{AppHandle, Emitter, Manager};
use chrono::Local;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};


#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Destination {
    pub r#type: String, // "local" | "webdav"
    pub path: String,
    pub webdav_url: Option<String>,
    pub webdav_user: Option<String>,
    pub webdav_password: Option<String>,
    #[serde(default)]
    pub upload_mode: webdav::Mode,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BackupOptions {
    pub format: String, // "zip" | "7z"
    pub compression_level: u32,
    pub password: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BackupTask {
    pub id: String,
    pub name: String,
    pub source_paths: Vec<String>,
    pub destination: Destination,
    pub options: BackupOptions,
    pub schedule: Option<String>,
    pub retention_days: Option<u32>,
    #[serde(default)]
    pub last_backup: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BackupProgress {
    pub task_id: String,
    pub percent: u32,
    pub current_file: String,
    pub status: String, // "running" | "completed" | "error"
    pub error: Option<String>,
}

fn app_temp_dir() -> PathBuf {
    let mut p = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    p.push("temp");
    if !p.exists() {
        let _ = fs::create_dir_all(&p);
    }
    p
}

pub async fn execute_backup(app: AppHandle, task: BackupTask) -> Result<(), String> {
    let mut task = task;
    if task.id == "__app_config_backup__" {
        let app_data = app.path().app_data_dir().unwrap_or_else(|_| PathBuf::from("."));
        let settings_file = app_data.join("app-settings.json");
        let tasks_file = app_data.join("app-tasks.json");
        
        task.source_paths = vec![
            settings_file.to_string_lossy().to_string(),
            tasks_file.to_string_lossy().to_string(),
        ];
    }
    let task_id = task.id.clone();
    let emit_progress = {
        let app = app.clone();
        let task_id = task_id.clone();
        move |percent: u32, current_file: &str, status: &str, error: Option<String>| {
            let progress = BackupProgress {
                task_id: task_id.clone(),
                percent,
                current_file: current_file.to_string(),
                status: status.to_string(),
                error,
            };
            let _ = app.emit("backup:progress", progress);
        }
    };

    let sidecar_path = match app.path().resolve("resources/7za.exe", tauri::path::BaseDirectory::Resource) {
        Ok(p) => p,
        Err(e) => {
            let err_msg = format!("无法定位压缩工具 (7za.exe): {}", e);
            emit_progress(0, "备份失败", "error", Some(err_msg.clone()));
            return Err(err_msg);
        }
    };

    run_backup(task, sidecar_path, emit_progress).await
}

async fn run_backup(
    task: BackupTask,
    sidecar_path: PathBuf,
    emit_progress: impl Fn(u32, &str, &str, Option<String>) + Clone + Send + Sync + 'static,
) -> Result<(), String> {
    let now = Local::now();
    let date_str = now.format("%Y-%m-%d_%H-%M-%S").to_string();
    let clean_name = task.name.replace(|c: char| c.is_whitespace(), "_");
    let backup_file_name = format!("{}_{}.{}", clean_name, date_str, task.options.format);

    emit_progress(0, "正在准备备份...", "running", None);

    if !matches!(task.destination.r#type.as_str(), "local" | "webdav")
        || !matches!(task.options.format.as_str(), "zip" | "7z")
        || task.name.trim().is_empty()
        || task.name.contains(|c: char| r#"\/:*?"<>|"#.contains(c) || c.is_control())
        || (task.destination.r#type == "local" && task.destination.path.trim().is_empty())
        || task.source_paths.is_empty()
    {
        let msg = "请检查任务名称、备份来源、目标和压缩格式".to_string();
        emit_progress(0, "备份失败", "error", Some(msg.clone()));
        return Err(msg);
    }
    let is_local = task.destination.r#type == "local";
    // 1. Spawning 7za compression process
    if !sidecar_path.exists() {
        let err_msg = "7zip binary (7za.exe) not found in resources folder.".to_string();
        emit_progress(0, "备份失败", "error", Some(err_msg.clone()));
        return Err(err_msg);
    }

    // Build 7za arguments
    let is_zip = task.options.format == "zip";
    let mut args = vec![
        "a".to_string(),
        if is_zip { "-tzip".to_string() } else { "-t7z".to_string() },

    ];

    // Compression level
    let mx_level = match task.options.compression_level {
        0 => "0", 1 => "1", 2 => "3", 3 => "3",
        4 => "5", 5 => "5", 6 => "7", 7 => "7",
        8 => "9", 9 => "9", _ => "5"
    };
    args.push(format!("-mx{}", mx_level));

    // Password encryption
    if let Some(ref pwd) = task.options.password {
        if is_zip {
            args.push("-mem=AES256".to_string());
        } else {
            args.push("-mhe=on".to_string());
        }
        args.push(format!("-p{}", pwd));
    }

    args.push("--".into());
    // Source files
    for src in &task.source_paths {
        args.push(src.clone());
    }

    if !is_local {
        let mode = task.destination.upload_mode;
        let result = webdav::try_stream(&task, &sidecar_path, &args, &backup_file_name, |msg| {
            emit_progress(0, msg, "running", None);
        }).await;
        match result {
            Ok(Some(warning)) => {
                if warning {
                    emit_progress(100, "部分文件可能未备份", "warning", None);
                } else {
                    emit_progress(100, "内存上传完成", "completed", None);
                }
                return Ok(());
            }
            Ok(None) if mode != webdav::Mode::Memory => {
                emit_progress(0, "兼容模式：正在生成临时压缩包", "running", None);
            }
            other => {
                let msg = other.err().unwrap_or_else(|| "纯内存模式无法使用临时文件".into());
                emit_progress(0, &msg, "error", Some(msg.clone()));
                return Err(msg);
            }
        }
    }

    let archive_dir = if is_local {
        PathBuf::from(&task.destination.path)
    } else {
        std::env::temp_dir().join(format!("newapp-{}-{}", std::process::id(), Local::now().format("%s%f")))
    };

    let _cleanup = if is_local { None } else {
        if let Err(err) = fs::create_dir(&archive_dir) {
            let msg = format!("无法创建临时目录: {}", err);
            emit_progress(0, "备份失败", "error", Some(msg.clone()));
            return Err(msg);
        }
        Some(webdav::TempArchive(archive_dir.join(&backup_file_name)))
    };
    if !archive_dir.exists() {
        let _ = fs::create_dir_all(&archive_dir);
    }

    let archive_path = archive_dir.join(&backup_file_name);
    let archive_path_str = archive_path.to_string_lossy().to_string();

    // Count off the async runtime without retaining every file path.
    let sources = task.source_paths.clone();
    let total_files = tokio::task::spawn_blocking(move || crate::scan_sources(&sources).file_count)
        .await
        .unwrap_or(0);

    args.insert(2, archive_path_str);
    let mut cmd = Command::new(sidecar_path);
    cmd.args(args);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::null()); // Discard stderr to prevent blocking/hanging due to pipe buffer limits!

    // Create a hidden window process on Windows to avoid flashing cmd windows
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let err_msg = format!("启动 7zip 失败: {}", e);
            emit_progress(0, "备份失败", "error", Some(err_msg.clone()));
            return Err(err_msg);
        }
    };

    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout).lines();
    let mut processed_count = 0u64;
    let compress_max = if is_local { 100u32 } else { 50u32 };

    // Read stdout for progress updates
    while let Ok(Some(line)) = reader.next_line().await {
        let trimmed = line.trim();
        if trimmed.starts_with("Compressing") || trimmed.starts_with("Updating") {
            processed_count += 1;
            let current_file = if let Some(idx) = trimmed.find(' ') {
                trimmed[idx..].trim().to_string()
            } else {
                trimmed.to_string()
            };

            let percent = if total_files > 0 {
                ((processed_count.min(total_files) * u64::from(compress_max)) / total_files) as u32
            } else {
                compress_max / 2
            };
            emit_progress(percent, &format!("正在压缩: {}", current_file), "running", None);
        }
    }

    let status = match child.wait().await {
        Ok(s) => s,
        Err(e) => {
            let err_msg = format!("等待 7zip 结束失败: {}", e);
            emit_progress(0, "备份失败", "error", Some(err_msg.clone()));
            return Err(err_msg);
        }
    };

    let exit_code = status.code().unwrap_or(-1);
    if exit_code != 0 && exit_code != 1 {
        let err_msg = format!("7zip 执行失败，退出码: {}", exit_code);
        emit_progress(0, "备份失败", "error", Some(err_msg.clone()));
        return Err(err_msg);
    }

    if is_local {
        // A warning can mean skipped files. Never prune good backups in that case.
        if exit_code == 0 && archive_path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
            if let Some(days) = task.retention_days.filter(|d| *d > 0) {
                if let Err(err) = cleanup_old_backups(&archive_dir, &clean_name, &task.options.format, days) {
                    log::warn!("历史备份清理失败: {}", err);
                }
            }
        }
    } else {
        emit_progress(50, "压缩完成，开始上传...", "running", None);
        let is_config_backup = task.id == "__app_config_backup__";
        if let Err(e) = upload_to_webdav(emit_progress.clone(), &archive_path, &backup_file_name, &task.destination, is_config_backup).await {
            let err_msg = format!("上传至 WebDAV 失败: {}", e);
            emit_progress(0, "备份失败", "error", Some(err_msg.clone()));
            return Err(err_msg);
        }
    }

    if exit_code == 1 {
        emit_progress(100, "部分文件可能未备份", "warning", None);
    } else {
        emit_progress(100, "备份完成", "completed", None);
    }

    Ok(())
}

fn format_speed(bytes_per_sec: f64) -> String {
    if bytes_per_sec >= 1024.0 * 1024.0 {
        format!("{:.2} MB/s", bytes_per_sec / (1024.0 * 1024.0))
    } else if bytes_per_sec >= 1024.0 {
        format!("{:.2} KB/s", bytes_per_sec / 1024.0)
    } else {
        format!("{:.0} B/s", bytes_per_sec)
    }
}

async fn upload_to_webdav(
    report: impl Fn(u32, &str, &str, Option<String>) + Clone + Send + Sync + 'static,
    local_path: &Path,
    remote_file_name: &str,
    destination: &Destination,
    is_config_backup: bool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (client, upload_url) = webdav::prepare(destination, remote_file_name, is_config_backup).await?;
    let user = destination.webdav_user.as_deref().unwrap_or("");
    let password = destination.webdav_password.as_deref().unwrap_or("");

    let uploaded = Arc::new(AtomicU64::new(0));
    let upload_finished = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let uploaded_clone = uploaded.clone();
    let upload_finished_clone = upload_finished.clone();
    let progress = report.clone();
    let remote_file_name_str = remote_file_name.to_string();

    let metadata = tokio::fs::metadata(local_path).await?;
    let total_size = metadata.len();

    let reporter_handle = tauri::async_runtime::spawn(async move {
        let start_time = std::time::Instant::now();
        let mut last_emit_time = start_time;
        let mut last_bytes = 0u64;

        loop {
            tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;

            if upload_finished_clone.load(Ordering::Relaxed) {
                break;
            }

            let now = std::time::Instant::now();
            let bytes = uploaded_clone.load(Ordering::Relaxed);

            if total_size > 0 && bytes > 0 {
                let elapsed_secs = now.duration_since(last_emit_time).as_secs_f64();
                let speed = if elapsed_secs > 0.0 {
                    let diff = if bytes >= last_bytes { bytes - last_bytes } else { 0 };
                    diff as f64 / elapsed_secs
                } else {
                    0.0
                };

                last_emit_time = now;
                last_bytes = bytes;

                let upload_percent = std::cmp::min((bytes * 49) / total_size, 49) as u32;
                let overall_percent = 50 + upload_percent;

                let speed_str = format_speed(speed);
                progress(overall_percent, &format!("正在上传: {} ({})", remote_file_name_str, speed_str), "running", None);
            }
        }
    });

    let mut attempts = 0;
    let max_attempts = 3;
    let mut last_error: Option<Box<dyn std::error::Error + Send + Sync>> = None;

    while attempts < max_attempts {
        attempts += 1;
        if attempts > 1 {
            let msg = format!("上传出错，5秒后进行第 {}/{} 次重试...", attempts - 1, max_attempts - 1);
            report(50, &msg, "running", None);
            tokio::time::sleep(tokio::time::Duration::from_secs(5)).await;
        }

        uploaded.store(0, Ordering::Relaxed);

        let mut file = match tokio::fs::File::open(local_path).await {
            Ok(f) => f,
            Err(e) => {
                last_error = Some(Box::new(e));
                continue;
            }
        };

        let (body_tx, body_rx) = tokio::sync::mpsc::channel::<Result<Vec<u8>, std::io::Error>>(64);
        let uploaded_for_tx = uploaded.clone();

        tauri::async_runtime::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut buf = [0u8; 131072];
            loop {
                match file.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        let chunk = buf[..n].to_vec();
                        uploaded_for_tx.fetch_add(n as u64, Ordering::Relaxed);
                        if body_tx.send(Ok(chunk)).await.is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = body_tx.send(Err(e)).await;
                        break;
                    }
                }
            }
        });

        let stream = tokio_stream::wrappers::ReceiverStream::new(body_rx);
        let stream_body = reqwest::Body::wrap_stream(stream);

        let mut req = client
            .put(&upload_url)
            .header(reqwest::header::CONTENT_LENGTH, total_size.to_string())
            .body(stream_body);

        if !user.is_empty() {
            req = req.basic_auth(user, Some(password));
        }

        match req.send().await {
            Ok(res) => {
                if res.status().is_success() {
                    upload_finished.store(true, Ordering::Relaxed);
                    let _ = reporter_handle.await;
                    let _ = fs::remove_file(local_path);
                    return Ok(());
                } else {
                    let status = res.status();
                    let body_text = res.text().await.unwrap_or_default();
                    let detail: String = body_text.chars().take(200).collect();
                    last_error = Some(format!(
                        "WebDAV 返回错误 {}: {}{}",
                        status.as_u16(),
                        status.canonical_reason().unwrap_or("Unknown"),
                        if detail.is_empty() { String::new() } else { format!(" - {}", detail) }
                    ).into());
                }
            }
            Err(e) => {
                last_error = Some(Box::new(e));
            }
        }
    }

    upload_finished.store(true, Ordering::Relaxed);
    let _ = reporter_handle.await;

    let _ = fs::remove_file(local_path);

    Err(last_error.unwrap_or_else(|| "Unknown upload error".into()))
}

fn tasks_path(app: &AppHandle) -> PathBuf {
    let mut p = app.path().app_data_dir().unwrap_or_else(|_| PathBuf::from("."));
    p.push("app-tasks.json");
    p
}

pub fn load_tasks(app: &AppHandle) -> Vec<BackupTask> {
    let p = tasks_path(app);
    if p.exists() {
        if let Ok(content) = fs::read_to_string(p) {
            if let Ok(tasks) = serde_json::from_str::<Vec<BackupTask>>(&content) {
                return tasks;
            }
        }
    }
    Vec::new()
}

pub fn save_tasks(app: &AppHandle, tasks: &[BackupTask]) -> Result<(), String> {
    let p = tasks_path(app);
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let content = serde_json::to_string_pretty(tasks)
        .map_err(|e| format!("序列化任务列表失败: {}", e))?;
    let pending = p.with_extension("json.tmp");
    fs::write(&pending, content)
        .and_then(|_| fs::rename(&pending, &p))
        .map_err(|e| {
            let _ = fs::remove_file(&pending);
            format!("写入任务列表文件失败: {}", e)
        })?;
    Ok(())
}

fn cleanup_old_backups(dir: &Path, prefix: &str, format: &str, retention_days: u32) -> std::io::Result<()> {
    let Some(cutoff) = Local::now().naive_local().checked_sub_days(chrono::Days::new(retention_days.into())) else {
        return Ok(());
    };
    let start = format!("{}_", prefix);
    let end = format!(".{}", format);
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let filename = entry.file_name();
        let Some(stamp) = filename.to_str()
            .and_then(|s| s.strip_prefix(start.as_str()))
            .and_then(|s| s.strip_suffix(end.as_str()))
        else { continue };
        let pattern = "%Y-%m-%d_%H-%M-%S";
        if let Ok(time) = chrono::NaiveDateTime::parse_from_str(stamp, pattern) {
            if time < cutoff && time.format(pattern).to_string() == stamp {
                fs::remove_file(entry.path())?;
            }
        }
    }
    Ok(())
}

fn find_file_recursive(dir: &Path, target_name: &str) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries {
            if let Ok(entry) = entry {
                let path = entry.path();
                if path.is_dir() {
                    if let Some(found) = find_file_recursive(&path, target_name) {
                        return Some(found);
                    }
                } else if path.is_file() {
                    if let Some(filename) = path.file_name().and_then(|n| n.to_str()) {
                        if filename == target_name {
                            return Some(path);
                        }
                    }
                }
            }
        }
    }
    None
}

fn extract_hrefs(xml: &str) -> Vec<String> {
    let mut hrefs = Vec::new();
    let mut temp = xml;
    while let Some(start_idx) = temp.find("<d:href>") {
        let end_tag = "</d:href>";
        if let Some(end_idx) = temp[start_idx..].find(end_tag) {
            let href = &temp[start_idx + 8..start_idx + end_idx];
            hrefs.push(href.to_string());
            temp = &temp[start_idx + end_idx + end_tag.len()..];
        } else {
            break;
        }
    }
    if hrefs.is_empty() {
        let mut temp = xml;
        while let Some(start_idx) = temp.find("<D:href>") {
            let end_tag = "</D:href>";
            if let Some(end_idx) = temp[start_idx..].find(end_tag) {
                let href = &temp[start_idx + 8..start_idx + end_idx];
                hrefs.push(href.to_string());
                temp = &temp[start_idx + end_idx + end_tag.len()..];
            } else {
                break;
            }
        }
    }
    if hrefs.is_empty() {
        let mut temp = xml;
        while let Some(start_idx) = temp.find("<href>") {
            let end_tag = "</href>";
            if let Some(end_idx) = temp[start_idx..].find(end_tag) {
                let href = &temp[start_idx + 6..start_idx + end_idx];
                hrefs.push(href.to_string());
                temp = &temp[start_idx + end_idx + end_tag.len()..];
            } else {
                break;
            }
        }
    }
    hrefs
}

#[tauri::command]
pub async fn config_restore_local(app: AppHandle, archive_path: String) -> Result<serde_json::Value, String> {
    let app_data = app.path().app_data_dir().unwrap_or_else(|_| PathBuf::from("."));
    
    let sidecar_path = match app.path().resolve("resources/7za.exe", tauri::path::BaseDirectory::Resource) {
        Ok(p) => p,
        Err(e) => return Err(format!("无法定位压缩工具 (7za.exe): {}", e)),
    };
    
    let temp_dir = app_temp_dir().join(format!("restore_{}", Local::now().format("%Y%m%d%H%M%S%f")));
    fs::create_dir(&temp_dir).map_err(|e| e.to_string())?;
    
    let mut cmd = Command::new(sidecar_path);
    cmd.args(&[
        "x",
        &archive_path,
        &format!("-o{}", temp_dir.to_string_lossy()),
        "-y",
    ]);
    cmd.stdout(Stdio::null());
    cmd.stderr(Stdio::null());
    
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    
    let mut child = cmd.spawn().map_err(|e| format!("启动 7zip 失败: {}", e))?;
    let status = child.wait().await.map_err(|e| format!("等待 7zip 结束失败: {}", e))?;
    
    let exit_code = status.code().unwrap_or(-1);
    if exit_code != 0 && exit_code != 1 {
        let _ = fs::remove_dir_all(&temp_dir);
        return Err(format!("解压备份文件失败，退出码: {}", exit_code));
    }
    
    let settings_src = find_file_recursive(&temp_dir, "app-settings.json");
    let tasks_src = find_file_recursive(&temp_dir, "app-tasks.json");
    
    // Check both payloads before replacing either live file.
    let result = (|| -> Result<(), String> {
        if settings_src.is_none() && tasks_src.is_none() {
            return Err("备份文件中未找到应用配置或任务列表".into());
        }
        if let Some(src) = &settings_src {
            let data = fs::read(src).map_err(|e| e.to_string())?;
            serde_json::from_slice::<crate::settings::AppSettings>(&data)
                .map_err(|e| format!("应用设置格式错误: {}", e))?;
        }
        let tasks = tasks_src.as_ref().map(|src| {
            let data = fs::read(src).map_err(|e| e.to_string())?;
            serde_json::from_slice::<Vec<BackupTask>>(&data)
                .map_err(|e| format!("任务配置格式错误: {}", e))
        }).transpose()?;
        fs::create_dir_all(&app_data).map_err(|e| e.to_string())?;
        if let Some(src) = &settings_src {
            fs::copy(src, app_data.join("app-settings.json"))
                .map_err(|e| format!("恢复应用设置失败: {}", e))?;
        }
        if let Some(tasks) = tasks {
            crate::replace_tasks(&app, &app.state::<crate::AppState>(), tasks)?;
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(&temp_dir);
    result?;
    let restored_settings = settings_src.is_some();
    let restored_tasks = tasks_src.is_some();

    Ok(serde_json::json!({
        "success": true,
        "restoredSettings": restored_settings,
        "restoredTasks": restored_tasks,
    }))
}

#[tauri::command]
pub async fn config_list_webdav_backups(destination: Destination) -> Result<Vec<String>, String> {
    let webdav_url = destination.webdav_url.as_ref().ok_or("Missing WebDAV URL")?;
    let user = destination.webdav_user.as_deref().unwrap_or("");
    let password = destination.webdav_password.as_deref().unwrap_or("");

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;

    let base_url = webdav_url.trim_end_matches('/').to_string();
    let folder_url = format!("{}/config-backup", base_url);

    let mut req = client.request(reqwest::Method::from_bytes(b"PROPFIND").unwrap(), &folder_url)
        .header("Depth", "1");

    if !user.is_empty() {
        req = req.basic_auth(user, Some(password));
    }

    let res = req.send().await.map_err(|e| format!("无法连接至 WebDAV: {}", e))?;
    if !res.status().is_success() {
        return Err(format!("读取 WebDAV 备份列表失败，状态码: {}", res.status()));
    }

    let body = res.text().await.map_err(|e| format!("读取 WebDAV 响应失败: {}", e))?;

    let hrefs = extract_hrefs(&body);
    let mut backups = Vec::new();
    for href in hrefs {
        if let Ok(decoded) = percent_encoding::percent_decode_str(&href).decode_utf8() {
            let decoded_str = decoded.to_string();
            if let Some(filename) = Path::new(&decoded_str).file_name().and_then(|n| n.to_str()) {
                if filename.ends_with(".zip") || filename.ends_with(".7z") {
                    backups.push(filename.to_string());
                }
            }
        }
    }
    
    backups.sort_by(|a, b| b.cmp(a));
    Ok(backups)
}

#[tauri::command]
pub async fn config_restore_webdav(app: AppHandle, destination: Destination, remote_file_name: String) -> Result<serde_json::Value, String> {
    let webdav_url = destination.webdav_url.as_ref().ok_or("Missing WebDAV URL")?;
    let user = destination.webdav_user.as_deref().unwrap_or("");
    let password = destination.webdav_password.as_deref().unwrap_or("");

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(300))
        .connect_timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;

    let base_url = webdav_url.trim_end_matches('/').to_string();
    let encoded = percent_encoding::utf8_percent_encode(&remote_file_name, percent_encoding::NON_ALPHANUMERIC);
    let file_url = format!("{}/config-backup/{}", base_url, encoded);

    let mut req = client.get(&file_url);
    if !user.is_empty() {
        req = req.basic_auth(user, Some(password));
    }

    let res = req.send().await.map_err(|e| format!("下载 WebDAV 备份文件失败: {}", e))?;
    if !res.status().is_success() {
        return Err(format!("下载 WebDAV 备份文件失败，状态码: {}", res.status()));
    }

    let bytes = res.bytes().await.map_err(|e| format!("读取备份文件数据失败: {}", e))?;
    
    let temp_file_path = app_temp_dir().join(format!("temp_restore_{}.zip", Local::now().format("%Y%m%d%H%M%S%f")));
    fs::write(&temp_file_path, bytes).map_err(|e| format!("保存备份文件至本地失败: {}", e))?;

    let restore_result = config_restore_local(app, temp_file_path.to_string_lossy().to_string()).await;
    let _ = fs::remove_file(&temp_file_path);

    restore_result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retention_only_removes_expired_exact_matches() {
        let dir = std::env::temp_dir().join(format!("newapp-test-{}-{}", std::process::id(), Local::now().format("%f")));
        fs::create_dir(&dir).unwrap();
        let expired = "资料_2000-01-01_00-00-00.zip";
        let keep = [
            "资料_2999-01-01_00-00-00.zip",
            "资料_2000-01-01_00-00-00.7z",
            "资料_2000-01-01_00-00-00Xzip",
            "资料_2000-01-01_00-00-00中zip",
            "资料_副本_2000-01-01_00-00-00.zip",
        ];
        for name in keep.iter().copied().chain(std::iter::once(expired)) {
            fs::write(dir.join(name), b"test").unwrap();
        }
        cleanup_old_backups(&dir, "资料", "zip", 7).unwrap();
        assert!(!dir.join(expired).exists());
        for name in keep {
            assert!(dir.join(name).exists());
            fs::remove_file(dir.join(name)).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }
}

#[cfg(all(test, windows))]
mod upload_tests;
