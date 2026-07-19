import { describe, expect, it } from "vitest";
import { formatBytes, networkLabel, recommendedCpu, recommendedRam } from "./utils";

describe("display helpers", () => {
  it("formats storage without decimal noise", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(64 * 1024 ** 3)).toBe("64.0 GiB");
  });

  it("keeps host recommendations conservative", () => {
    const host = { memoryBytes: 16 * 1024 ** 3, cpuThreads: 12 } as never;
    expect(recommendedRam(host)).toBe(8);
    expect(recommendedCpu(host)).toBe(4);
  });

  it("uses clear network labels", () => {
    expect(networkLabel("local")).toBe("This computer only");
    expect(networkLabel("lan")).toBe("Local network");
  });
});
