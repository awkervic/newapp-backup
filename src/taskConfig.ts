import type { BackupTaskConfig } from "./global";
import type { Task } from "./App";

export function taskConfig({ status, progress, ...config }: Task): BackupTaskConfig {
  return config;
}

export function validSchedule(cron: string) {
  const fields = cron.trim().split(/\s+/);
  const limits = [[0, 59], [0, 23], [1, 31], [1, 12], [0, 6]];
  return fields.length === 5 && fields.every((field, index) => {
    const [min, max] = limits[index];
    return field === "*" || field.split(",").every(value =>
      /^\d+$/.test(value) && Number(value) >= min && Number(value) <= max);
  });
}

export function schedulePreset(cron: string) {
  const [minute, hour, day, month, weekday] = cron.trim().split(/\s+/);
  if (!validSchedule(cron) || cron.includes(",") || day !== "*" || month !== "*" || minute === "*") return "custom";
  if (hour === "*") return weekday === "*" ? "hourly" : "custom";
  return weekday === "*" ? "daily" : "weekly";
}
