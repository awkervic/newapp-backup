import { useState, useEffect, useCallback, useRef } from "react";
import { TaskList } from "./components/TaskList";
import { CreateTaskModal } from "./components/CreateTaskModal";
import { SettingsPanel } from "./components/SettingsPanel";

import type { BackupTaskConfig } from "./global";
import { taskConfig } from "./taskConfig";

export interface Task extends BackupTaskConfig {
  status?: "idle" | "running" | "completed" | "warning" | "error";
  progress?: { percent: number; currentFile: string };
}

function generateId(): string {
  return Date.now().toString(36) + Math.random().toString(36).slice(2, 8);
}

export default function App() {
  const [tasks, setTasks] = useState<Task[]>([]);
  const normalTasks = tasks.filter(t => t.id !== "__app_config_backup__");
  const [selectedTaskIds, setSelectedTaskIds] = useState<Set<string>>(new Set());
  const [showCreateModal, setShowCreateModal] = useState(false);
  const [editingTask, setEditingTask] = useState<Task | undefined>(undefined);
  const [showSettings, setShowSettings] = useState(false);
  const [backingUp, setBackingUp] = useState(false);
  const [draggedPaths, setDraggedPaths] = useState<string[] | undefined>(undefined);

  const latest = useRef<Task[]>([]);
  const pendingSave = useRef(Promise.resolve());
  const [loaded, setLoaded] = useState(false);
  const [message, setMessage] = useState("");

  // Serialize snapshots outside React state updaters, which StrictMode may replay.
  const changeTasks = useCallback((update: (prev: Task[]) => Task[], save = false) => {
    const next = update(latest.current);
    latest.current = next;
    setTasks(next);
    if (!save) return Promise.resolve();
    const snapshot = next.map(taskConfig);
    pendingSave.current = pendingSave.current
      .then(() => window.api.backup.saveTasks(snapshot))
      .then(() => setMessage(""))
      .catch(() => setMessage("任务未能保存到磁盘，请检查写入权限和磁盘空间。"));
    return pendingSave.current;
  }, []);

  useEffect(() => {
    let active = true;
    window.api.backup.listTasks().then(items => {
      if (!active) return;
      changeTasks(() => items);
      setLoaded(true);
    }).catch(() => {
      if (active) setMessage("读取任务失败，请重新启动应用。");
    });
    return () => { active = false; };
  }, [changeTasks]);

  // Listen for file drop events
  useEffect(() => {
    const unsubscribe = window.api.app.onFileDrop((paths) => {
      if (paths && paths.length > 0) {
        setDraggedPaths(paths);
        setShowCreateModal(true);
      }
    });
    return unsubscribe;
  }, []);

  useEffect(() => window.api.app.onBackupProgress(progress => {
    if (!latest.current.some(task => task.id === progress.taskId)) return;
    const completed = progress.status === "completed";
    changeTasks(prev => prev.map(task => task.id !== progress.taskId ? task : {
      ...task,
      status: progress.status,
      progress: progress.status === "running" || progress.status === "error"
        ? { percent: progress.percent, currentFile: progress.currentFile }
        : undefined,
      lastBackup: completed ? new Date().toLocaleString() : task.lastBackup,
    }), completed);
  }), [changeTasks]);

  const addTask = (task: Omit<Task, "id" | "status">) => {
    changeTasks(prev => [...prev, { ...task, id: generateId(), status: "idle" }], true);
  };

  const updateTask = (id: string, updates: Omit<Task, "id" | "status">) => {
    changeTasks(prev => prev.map(t => t.id === id ? { ...t, ...updates } : t), true);
  };

  const deleteTask = (id: string) => {
    changeTasks(prev => prev.filter(t => t.id !== id), true);
    setSelectedTaskIds(prev => {
      const next = new Set(prev);
      next.delete(id);
      return next;
    });
  };

  const startBackup = useCallback(async (id: string) => {
    const task = latest.current.find(t => t.id === id);
    if (!task || task.status === "running") return;
    changeTasks(prev => prev.map(t => t.id === id
      ? { ...t, status: "running", progress: { percent: 0, currentFile: "准备中..." } }
      : t));
    try {
      const result = await window.api.backup.start(taskConfig(task));
      if (result.success) return;
    } catch {
      // A rejected IPC request never emits progress.
    }
    changeTasks(prev => prev.map(t => t.id === id
      ? { ...t, status: "error", progress: undefined } : t));
  }, [changeTasks]);

  const runAllBackups = useCallback(async () => {
    setBackingUp(true);
    const mTasks = tasks.filter(t => t.id !== "__app_config_backup__");
    for (const task of mTasks) {
      if (task.status !== "running") {
        await startBackup(task.id);
      }
    }
    setBackingUp(false);
  }, [tasks, startBackup]);

  const handleSelectTask = useCallback((id: string) => {
    setSelectedTaskIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }, []);

  const backupSelected = useCallback(async () => {
    setBackingUp(true);
    for (const id of selectedTaskIds) {
      const task = tasks.find((t) => t.id === id);
      if (task && task.status !== "running") {
        await startBackup(id);
      }
    }
    setBackingUp(false);
  }, [selectedTaskIds, tasks, startBackup]);

  const openEdit = useCallback((task: Task) => {
    setEditingTask(task);
  }, []);

  if (!loaded) return <p className="p-6">{message || "正在读取任务…"}</p>;

  return (
    <div className="h-screen flex flex-col">
      {message && <p role="alert" className="px-6 py-2 text-red-400">{message}</p>}
      <header className="flex items-center justify-between px-6 py-4 border-b border-gray-800 bg-gray-900/50 backdrop-blur-sm">
        <div className="flex items-center gap-3">
          <div className="w-8 h-8 rounded-lg bg-blue-600 flex items-center justify-center text-sm font-bold">
            B
          </div>
          <h1 className="text-lg font-semibold text-gray-100">NewApp Backup</h1>
        </div>
        <div className="flex items-center gap-2">
          {normalTasks.length > 0 && (
            <>
              <button
                onClick={runAllBackups}
                disabled={backingUp}
                className="px-3 py-1.5 text-sm bg-green-600 hover:bg-green-500 text-white rounded-lg disabled:opacity-50 transition-colors flex items-center gap-1.5"
              >
                {backingUp && (
                  <svg className="w-3.5 h-3.5 animate-spin" viewBox="0 0 24 24" fill="none">
                    <circle className="opacity-25" cx="12" cy="12" r="10" stroke="currentColor" strokeWidth="4" />
                    <path className="opacity-75" fill="currentColor" d="M4 12a8 8 0 018-8V0C5.373 0 0 5.373 0 12h4z" />
                  </svg>
                )}
                全部备份
              </button>
              <button
                onClick={backupSelected}
                disabled={backingUp || selectedTaskIds.size === 0}
                className="px-3 py-1.5 text-sm bg-amber-600 hover:bg-amber-500 text-white rounded-lg disabled:opacity-50 transition-colors flex items-center gap-1.5"
              >
                备份所选项
              </button>
            </>
          )}
          <button
            onClick={() => setShowSettings(true)}
            className="px-3 py-1.5 text-sm text-gray-400 hover:text-gray-200 transition-colors"
          >
            设置
          </button>
          <button
            onClick={() => setShowCreateModal(true)}
            className="px-4 py-1.5 text-sm bg-blue-600 hover:bg-blue-500 text-white rounded-lg transition-colors"
          >
            + 新建任务
          </button>
        </div>
      </header>

      {/* Main content */}
      <main className="flex-1 overflow-auto p-6">
        {normalTasks.length === 0 ? (
          <div className="flex flex-col items-center justify-center h-full text-center">
            <div className="w-16 h-16 rounded-2xl bg-gray-800 flex items-center justify-center mb-4">
              <svg className="w-8 h-8 text-gray-500" fill="none" viewBox="0 0 24 24" stroke="currentColor">
                <path strokeLinecap="round" strokeLinejoin="round" strokeWidth={1.5} d="M4 16v1a3 3 0 003 3h10a3 3 0 003-3v-1m-4-8l-4-4m0 0L8 8m4-4v12" />
              </svg>
            </div>
            <h2 className="text-xl font-medium text-gray-300 mb-2">还没有备份任务</h2>
            <p className="text-gray-500 mb-6 max-w-md">
              点击"新建任务"按钮创建您的第一个本地或 WebDAV 备份任务
            </p>
            <button
              onClick={() => setShowCreateModal(true)}
              className="px-6 py-2 bg-blue-600 hover:bg-blue-500 text-white rounded-lg transition-colors"
            >
              创建第一个任务
            </button>
          </div>
        ) : (
          <TaskList
            tasks={normalTasks}
            selectedTaskIds={selectedTaskIds}
            onSelectTask={handleSelectTask}
            onStart={startBackup}
            onDelete={deleteTask}
            onEdit={openEdit}
          />
        )}
      </main>

      {/* Status bar */}
      <footer className="flex items-center justify-between px-6 py-2 border-t border-gray-800 bg-gray-900/50 text-xs text-gray-500">
        <span>{normalTasks.length} 个任务</span>
        <span>{backingUp ? "正在备份..." : "就绪"}</span>
      </footer>

      {showCreateModal && (
        <CreateTaskModal
          initialSourcePaths={draggedPaths}
          onClose={() => {
            setShowCreateModal(false);
            setDraggedPaths(undefined);
          }}
          onSave={addTask}
        />
      )}

      {editingTask && (
        <CreateTaskModal
          task={editingTask}
          onClose={() => setEditingTask(undefined)}
          onSave={(updated) => updateTask(editingTask.id, updated)}
        />
      )}

      {showSettings && (
        <SettingsPanel 
          onClose={() => setShowSettings(false)} 
          configBackupTask={tasks.find(t => t.id === "__app_config_backup__")}
          onSaveConfigBackup={config => changeTasks(prev => {
            const id = "__app_config_backup__";
            if (!config) return prev.filter(t => t.id !== id);
            if (!prev.some(t => t.id === id)) return [...prev, { ...config, id, status: "idle" }];
            return prev.map(t => t.id === id ? { ...t, ...config } : t);
          }, true)}
          onStartConfigBackup={async () => {
            await startBackup("__app_config_backup__");
          }}
        />
      )}
    </div>
  );
}
