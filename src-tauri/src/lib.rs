mod backup;
mod settings;
mod scheduler;

use std::sync::Mutex;
use std::collections::HashMap;
use tauri::{AppHandle, Manager};
use backup::{BackupTask, execute_backup, config_restore_local, config_list_webdav_backups, config_restore_webdav};
use settings::AppSettings;
use scheduler::Scheduler;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{TrayIconBuilder, TrayIconEvent};

pub struct AppState {
    pub tasks: Mutex<HashMap<String, BackupTask>>,
    pub scheduler: Scheduler,
}

#[tauri::command]
async fn backup_start(config: BackupTask, app: AppHandle) -> Result<serde_json::Value, String> {
    // Execute backup asynchronously in a separate task
    let app_clone = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = execute_backup(app_clone, config).await;
    });

    Ok(serde_json::json!({ "success": true }))
}

#[tauri::command]
async fn backup_run_all(app: AppHandle, state: tauri::State<'_, AppState>) -> Result<serde_json::Value, String> {
    let tasks_to_run: Vec<BackupTask> = {
        let tasks = state.tasks.lock().unwrap();
        tasks.values().cloned().collect()
    };

    for task in tasks_to_run {
        let app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = execute_backup(app_clone, task).await;
        });
    }

    Ok(serde_json::json!({ "success": true }))
}

#[tauri::command]
fn backup_list_tasks(state: tauri::State<'_, AppState>) -> Vec<BackupTask> {
    let tasks = state.tasks.lock().unwrap();
    tasks.values().cloned().collect()
}

#[tauri::command]
async fn backup_save_tasks(tasks: Vec<BackupTask>, app: AppHandle, state: tauri::State<'_, AppState>) -> Result<(), String> {
    replace_tasks(&app, &state, tasks)
}

fn replace_tasks(app: &AppHandle, state: &AppState, tasks: Vec<BackupTask>) -> Result<(), String> {
    let mut current = state.tasks.lock().map_err(|_| "任务列表不可用".to_string())?;
    backup::save_tasks(app, &tasks)?;
    state.scheduler.replace_all(&tasks);
    *current = tasks.into_iter().map(|task| (task.id.clone(), task)).collect();
    Ok(())
}

#[tauri::command]
fn scheduler_get_jobs(state: tauri::State<'_, AppState>) -> Vec<serde_json::Value> {
    state.scheduler.get_jobs()
}

#[tauri::command]
fn settings_load(app: AppHandle) -> AppSettings {
    settings::load(&app)
}

#[tauri::command]
fn settings_save(settings: AppSettings, app: AppHandle) {
    settings::save(&app, settings);
}

#[tauri::command]
fn dialog_open_directory() -> Vec<String> {
    let dialog = rfd::FileDialog::new();
    if let Some(paths) = dialog.pick_folders() {
        paths.into_iter().map(|p| p.to_string_lossy().to_string()).collect()
    } else {
        Vec::new()
    }
}

#[tauri::command]
fn dialog_open_file() -> Vec<String> {
    let dialog = rfd::FileDialog::new();
    if let Some(paths) = dialog.pick_files() {
        paths.into_iter().map(|p| p.to_string_lossy().to_string()).collect()
    } else {
        Vec::new()
    }
}

#[tauri::command]
fn app_minimize_to_tray(app: AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
}

#[derive(serde::Serialize)]
struct TaskStats {
    total_size: u64,
    file_count: u64,
}

#[tauri::command]
async fn get_task_stats(paths: Vec<String>) -> Result<TaskStats, String> {
    tokio::task::spawn_blocking(move || scan_sources(&paths))
        .await
        .map_err(|e| e.to_string())
}

fn scan_sources(paths: &[String]) -> TaskStats {
    let mut stats = TaskStats { total_size: 0, file_count: 0 };
    let mut dirs = Vec::new();
    let mut inspect = |path: std::path::PathBuf, dirs: &mut Vec<std::path::PathBuf>| {
        let Ok(meta) = path.symlink_metadata() else { return };
        // Skip directory junctions and symlinks to avoid traversal cycles.
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
            if meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return;
            }
        }
        if meta.is_file() {
            stats.file_count += 1;
            stats.total_size += meta.len();
        } else if meta.is_dir() {
            dirs.push(path);
        }
    };
    for path in paths {
        inspect(std::path::PathBuf::from(path), &mut dirs);
    }
    while let Some(dir) = dirs.pop() {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                inspect(entry.path(), &mut dirs);
            }
        }
    }
    stats
}

fn setup_tray(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle();
    
    let show = MenuItem::with_id(handle, "show", "打开主界面", true, None::<&str>)?;
    let run_all = MenuItem::with_id(handle, "run_all", "立即备份所有任务", true, None::<&str>)?;
    let quit = MenuItem::with_id(handle, "quit", "退出", true, None::<&str>)?;
    
    let menu = Menu::with_items(handle, &[
        &show,
        &run_all,
        &quit,
    ])?;

    let _tray = TrayIconBuilder::new()
        .icon(app.default_window_icon().unwrap().clone())
        .menu(&menu)
        .on_menu_event(|app, event| {
            match event.id.as_ref() {
                "show" => {
                    if let Some(window) = app.get_webview_window("main") {
                        let _ = window.show();
                        let _ = window.set_focus();
                    }
                }
                "run_all" => {
                    let state = app.state::<AppState>();
                    let tasks_to_run: Vec<BackupTask> = {
                        let tasks = state.tasks.lock().unwrap();
                        tasks.values().cloned().collect()
                    };
                    for task in tasks_to_run {
                        let app_clone = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let _ = execute_backup(app_clone, task).await;
                        });
                    }
                }
                "quit" => {
                    app.exit(0);
                }
                _ => {}
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::DoubleClick { .. } = event {
                let app = tray.app_handle();
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
        })
        .build(app)?;

    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .setup(|app| {
            if cfg!(debug_assertions) {
                app.handle().plugin(
                    tauri_plugin_log::Builder::default()
                        .level(log::LevelFilter::Info)
                        .build(),
                )?;
            }

            // Initialize app state
            let loaded_tasks = backup::load_tasks(app.handle());
            let mut tasks_map = HashMap::new();
            let scheduler = Scheduler::new();

            for task in loaded_tasks {
                scheduler.schedule_task(task.clone());
                tasks_map.insert(task.id.clone(), task);
            }

            let state = AppState {
                tasks: Mutex::new(tasks_map),
                scheduler,
            };

            // Start scheduler background loop
            state.scheduler.start_loop(app.handle().clone());

            // Manage state in Tauri
            app.manage(state);

            // Set up native tray icon
            let _ = setup_tray(app);

            // Handle start minimized command argument for autostart
            let args: Vec<String> = std::env::args().collect();
            if args.contains(&"--minimized".to_string()) {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.hide();
                }
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            backup_start,
            backup_run_all,
            backup_list_tasks,
            backup_save_tasks,
            scheduler_get_jobs,
            settings_load,
            settings_save,
            dialog_open_directory,
            dialog_open_file,
            app_minimize_to_tray,
            get_task_stats,
            config_restore_local,
            config_list_webdav_backups,
            config_restore_webdav
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
