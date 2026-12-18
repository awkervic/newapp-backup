import type { UploadMode } from "../global";

interface Props {
  value: UploadMode;
  onChange: (mode: UploadMode) => void;
  compressionLevel?: number;
  format: "zip" | "7z";
}

export function UploadModeSelect({value, onChange, format, compressionLevel}: Props) {
  const hint = value === "compatible" ? "先写入本地临时压缩包，再按已知大小上传。请预留空间。"
    : format === "7z" || compressionLevel === 0 ? value === "memory" ? "纯内存需要 ZIP 和快速、标准或极限压缩。" : "当前格式或压缩等级需要临时文件，将使用兼容模式。"
    : value === "memory" ? "不生成临时压缩包。服务器拒绝流式上传时，任务会失败。"
    : "优先边压缩边上传。服务器拒绝流式请求时，改用本地临时压缩包。";
  return (
    <label className="block space-y-1.5 text-xs text-gray-400">
      <span>WebDAV 上传模式</span>
      <select value={value} onChange={e => onChange(e.target.value as UploadMode)}
        className="block w-full rounded-lg border border-gray-700 bg-gray-800 px-3 py-2 text-sm text-gray-100">
        <option value="smart">智能模式（默认）</option>
        <option value="memory">纯内存模式</option>
        <option value="compatible">兼容模式</option>
      </select>
      <span className="block leading-5">{hint}</span>
    </label>
  );
}
