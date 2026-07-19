import type { HostInfo, NetworkMode } from "./types";

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  const index = Math.min(
    Math.floor(Math.log(bytes) / Math.log(1024)),
    units.length - 1,
  );
  const value = bytes / 1024 ** index;
  return `${value.toFixed(index > 1 ? 1 : 0)} ${units[index]}`;
}

export function formatDate(value: string): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return new Intl.DateTimeFormat(undefined, {
    dateStyle: "medium",
    timeStyle: "short",
  }).format(date);
}

export function errorMessage(error: unknown): string {
  if (typeof error === "string") return error;
  if (error instanceof Error) return error.message;
  return "An unexpected error occurred";
}

export function recommendedRam(host?: HostInfo): number {
  if (!host?.memoryBytes) return 4;
  const hostGiB = Math.floor(host.memoryBytes / 1024 ** 3);
  return Math.max(2, Math.min(8, Math.floor(hostGiB / 2)));
}

export function recommendedCpu(host?: HostInfo): number {
  return Math.max(1, Math.min(4, Math.floor((host?.cpuThreads ?? 4) / 2)));
}

export function networkLabel(mode: NetworkMode): string {
  if (mode === "local") return "This computer only";
  if (mode === "lan") return "Local network";
  return "All interfaces";
}
