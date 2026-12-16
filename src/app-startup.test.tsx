// @vitest-environment jsdom
import { act } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import startupHtml from "../index.html?raw";
import { installDesktopRuntime } from "../tests/desktop-runtime";
import { startRecoveryShell } from "./recovery-shell";
import { mountBusiness } from "./business-entry";

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
let stop: (() => void) | undefined;
let shell: ReturnType<typeof startRecoveryShell> | undefined;
afterEach(async () => {
  await act(async () => { stop?.(); });
  shell?.dispose();
  vi.restoreAllMocks();
});

async function start(options: Parameters<typeof installDesktopRuntime>[0] = {}) {
  document.documentElement.innerHTML = startupHtml;
  const fixture = installDesktopRuntime(options);
  shell = startRecoveryShell(document);
  await act(async () => {
    stop = mountBusiness(document.getElementById("root")!, shell!.ready, shell!.fail);
  });
  return fixture;
}

describe("complete desktop startup and independent recovery", () => {
  it("loads nonempty business config, built-ins, installed apps and managed tools", async () => {
    const fixture = await start();
    const root = document.getElementById("root")!;
    expect(root.textContent).toContain("测试应用");
    expect(root.textContent).toContain("测试 CLI");
    expect(root.textContent).toContain("桌面控制");
    expect(root.textContent).toContain("Shell");
    expect(document.getElementById("desktop-recovery")!.hidden).toBe(true);
    expect(fixture.calls.indexOf("mark_frontend_ready")).toBeGreaterThan(fixture.calls.indexOf("load_config"));
  });
  it("shows market failure on the app page and clears it after a successful retry", async () => {
    const fixture = await start({ marketError: true });
    const root = document.getElementById("root")!;
    expect(root.textContent).toContain("应用更新检查失败，无法确认最新版本");
    expect(root.textContent).toContain("HTTP 404");
    expect(root.textContent).toContain("测试应用");
    expect(root.textContent).toContain("已安装版本 1.0.0");
    fixture.options.marketError = false;
    const retry = Array.from(root.querySelectorAll("button"))
      .find((button) => button.textContent === "重试检查更新");
    expect(retry).toBeDefined();
    const checksBeforeRetry = fixture.calls.filter((call) => call === "list_market_connector_apps").length;
    await act(async () => { retry!.click(); });
    expect(fixture.calls.filter((call) => call === "list_market_connector_apps").length)
      .toBeGreaterThan(checksBeforeRetry);
    expect(root.textContent).not.toContain("应用更新检查失败，无法确认最新版本");
    expect(root.textContent).toContain("测试应用");
  });
  it("keeps CLI checks available after market failure and reports manual check failure", async () => {
    const fixture = await start({ marketError: true });
    const root = document.getElementById("root")!;
    const card = Array.from(root.querySelectorAll<HTMLButtonElement>("button.local-app-card"))
      .find((button) => button.textContent?.includes("测试 CLI"));
    await act(async () => { card!.click(); });
    const check = () => Array.from(root.querySelectorAll<HTMLButtonElement>("button"))
      .find((button) => button.textContent === "检查更新");
    expect(check()).toBeDefined();
    await act(async () => { check()!.click(); });
    expect(root.textContent).toContain("检查更新失败：");
    expect(root.textContent).not.toContain("的市场版本信息已刷新");
    fixture.options.marketError = false;
    await act(async () => { check()!.click(); });
    expect(root.textContent).toContain("测试 CLI 的市场版本信息已刷新");
    expect(fixture.calls).not.toContain("install_baijimu_cli_update");
  });
  it.each([
    [{ authorized: false }, "欢迎使用百积木，请授权这台设备", "未授权", "去授权"],
    [{ identityIncomplete: true }, "设备授权信息不完整", "授权信息不完整", "去授权"],
    [{ relayRejected: true }, "需要重新授权这台设备", "需重新授权", "重新授权"]
  ] as const)("shows the correct gate and status for %j", async (options, title, label, action) => {
    await start(options);
    const root = document.getElementById("root")!;
    expect(root.querySelector("#authorization-title")?.textContent).toBe(title);
    expect(root.querySelector(".device-authorization-gate .primary")?.textContent).toBe(action);
    expect(root.querySelector(".desktop-sidebar")?.textContent).toContain("Agent " + label);
    expect(root.textContent?.includes("授权已失效")).toBe(action === "重新授权");
    expect(root.querySelector(".local-app-card")).toBeNull();
  });

  it("discards an expired browser link and unlocks apps only after successful retry", async () => {
    const fixture = await start({ authorized: false, authPoll: "expired" });
    const root = document.getElementById("root")!;
    const authorize = () => root.querySelector<HTMLButtonElement>(".device-authorization-gate .primary")!;
    vi.useFakeTimers();
    try {
      await act(async () => { authorize().click(); });
      expect(root.textContent).toContain("请在浏览器中完成设备授权");
      expect(root.querySelector('input[aria-label="授权链接"]')).not.toBeNull();
      await act(async () => { await vi.advanceTimersByTimeAsync(1100); });
      expect(root.textContent).toContain("本次授权请求已过期");
      expect(root.querySelector('input[aria-label="授权链接"]')).toBeNull();
      expect(root.textContent).not.toContain("ABC-123");
      expect(authorize().textContent).toBe("重新发起授权");
      fixture.options.authPoll = "authorized";
      await act(async () => { authorize().click(); });
      await act(async () => { await vi.advanceTimersByTimeAsync(1100); });
      expect(fixture.calls.filter((call) => call === "start_browser_auth")).toHaveLength(2);
      expect(root.querySelector(".device-authorization-gate")).toBeNull();
      expect(root.textContent).toContain("测试应用");
    } finally {
      vi.useRealTimers();
    }
  });
  it("continues to render with DNS failure and nonempty config", async () => {
    await start({ dnsError: true });
    expect(document.getElementById("root")!.textContent).toContain("测试应用");
    expect(document.getElementById("root")!.hidden).toBe(false);
  });
  it("retains update actions when configuration cannot load", async () => {
    const fixture = await start({ configError: true });
    expect(document.getElementById("root")!.textContent).toContain("配置读取失败");
    expect(fixture.calls).not.toContain("mark_frontend_ready");
  });
  it("catches render failure and installs updates without loading business state", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const fixture = await start({ crash: true });
    expect(document.getElementById("desktop-recovery")!.hidden).toBe(false);
    expect(document.getElementById("recovery-title")!.textContent).toContain("无法显示");
    expect(fixture.calls).toContain("report_frontend_failure");
    expect(fixture.calls).not.toContain("mark_frontend_ready");
    await act(async () => { document.getElementById("recovery-install")!.click(); });
    expect(fixture.calls).toContain("install_app_update");
    expect(document.getElementById("recovery-status")!.textContent).toContain("更新已安装");
  });
  it("keeps recovery visible and retryable after an update-network error", async () => {
    const fixture = await start({ dnsError: true });
    shell!.fail(new Error("injected runtime failure"));
    await act(async () => { document.getElementById("recovery-check")!.click(); });
    expect(document.getElementById("recovery-status")!.textContent).toContain("dns error");
    fixture.options.dnsError = false;
    await act(async () => { document.getElementById("recovery-check")!.click(); });
    expect(document.getElementById("recovery-status")!.textContent).toContain("发现新版本");
    expect(document.getElementById("desktop-recovery")!.hidden).toBe(false);
  });
});
