import test from "node:test";
import assert from "node:assert/strict";
import { taskConfig, schedulePreset, validSchedule } from "../src/taskConfig.ts";

test("手动执行和保存均保留配置，剔除运行状态", () => {
  const config = {
    id: "1", name: "资料", sourcePaths: ["C:/data"],
    destination: { type: "local", path: "D:/archives" },
    options: { format: "zip", compressionLevel: 5 },
    retentionDays: 7, lastBackup: "2026-06-05", schedule: "0 0 * * 0",
  };
  assert.deepEqual(taskConfig({ ...config, status: "running", progress: { percent: 50 } }), config);
});

test("周日和午夜不回退，常用预设能还原", () => {
  assert.equal(schedulePreset("0 0 * * 0"), "weekly");
  assert.equal(schedulePreset("59 * * * *"), "hourly");
  assert.equal(schedulePreset("0 23 * * *"), "daily");
});

test("列表、月份限制和通配符保持自定义", () => {
  for (const cron of ["0 9 * * 0,2", "0 9 * 7 1", "* * * * *", "1,2 9 * * *", "0 * * * 0"]) {
    assert.ok(validSchedule(cron));
    assert.equal(schedulePreset(cron), "custom");
  }
});

test("拒绝调度器不支持的语法和越界值", () => {
  for (const cron of ["", "0 9 * *", "0 0 * * * *", "*/5 * * * *", "0 24 * * *", "60 8 * * *",
    "0 8 0 * *", "0 8 * 13 *", "0 8 * * 7", "0 8 * * 2,", "0 8 * * 1-5"]) {
    assert.equal(validSchedule(cron), false, cron);
  }
});

test("WebDAV 上传模式在手动执行和持久化时保留", () => {
  for (const uploadMode of ["smart", "memory", "compatible"]) {
    const task = { destination: { type: "webdav", path: "/", uploadMode }, status: "running" };
    assert.equal(taskConfig(task).destination.uploadMode, uploadMode);
  }
});
