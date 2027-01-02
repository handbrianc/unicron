/**
 * Playwright coverage for the host shell terminal UI.
 *
 * The default-enabled dashboard (`UNICRON_TERMINAL` unset, enabled by default)
 * and the disabled dashboard (`UNICRON_TERMINAL=0`) are both started by
 * global-setup; `.state.json` carries both ports.
 */

import { expect, test, type Page } from "@playwright/test";

import { state } from "./helpers";

const stateFile = ".state.json";

const enabledUrl = () => `http://127.0.0.1:${state(stateFile).serverPort}`;
const disabledUrl = () => `http://127.0.0.1:${state(stateFile).disabledServerPort!}`;

function rgbChannels(color: string): [number, number, number] {
  const match = color.match(/rgba?\(\s*(\d+)[,\s]+(\d+)[,\s]+(\d+)/);
  if (!match) {
    throw new Error(`unsupported color: ${color}`);
  }
  return [Number(match[1]), Number(match[2]), Number(match[3])];
}

function luminance(color: string): number {
  const [r, g, b] = rgbChannels(color).map((value) => {
    const channel = value / 255;
    return channel <= 0.03928 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrastRatio(foreground: string, background: string): number {
  const first = luminance(foreground);
  const second = luminance(background);
  const lighter = Math.max(first, second);
  const darker = Math.min(first, second);
  return (lighter + 0.05) / (darker + 0.05);
}

async function openTerminal(page: Page): Promise<void> {
  const toggle = page.getByTestId("terminal-toggle");
  const panel = page.getByTestId("terminal-panel");
  await expect(toggle).toBeVisible();
  await expect(toggle).toHaveAttribute("aria-expanded", "false");
  await expect(toggle).toHaveAccessibleName(/Host shell/i);

  await toggle.click();

  await expect(panel).toBeVisible();
  await expect(toggle).toHaveAttribute("aria-expanded", "true");
  await expect(panel).toHaveAttribute("role", "dialog");
  await expect(panel).toHaveAttribute("aria-modal", "false");
  await expect(panel).toHaveAccessibleName("Host shell");
  await expect(page.getByTestId("terminal-status")).toHaveAttribute(
    "data-state",
    "connected",
    { timeout: 20_000 },
  );
  // Focus moves into the terminal on open.
  await expect
    .poll(() =>
      page.evaluate(() => {
        const active = document.activeElement;
        const currentPanel = document.querySelector('[data-testid="terminal-panel"]');
        return !!active && !!currentPanel && currentPanel.contains(active);
      }),
    )
    .toBe(true);
}

interface TerminalPalette {
  theme: string | null;
  panelBg: string;
  panelText: string;
  mountBg: string;
  mountFg: string;
  xtermBg: string;
  xtermFg: string;
}

async function readTerminalPalette(page: Page): Promise<TerminalPalette> {
  return page.evaluate(() => {
    const panel = document.querySelector('[data-testid="terminal-panel"]')!;
    const mount = document.querySelector('[data-testid="terminal-mount"]')!;
    const xterm = mount.querySelector(".xterm")!;
    const panelStyle = getComputedStyle(panel);
    const mountStyle = getComputedStyle(mount);
    const xtermStyle = xterm ? getComputedStyle(xterm) : null;
    return {
      theme: mount.getAttribute("data-terminal-theme"),
      panelBg: panelStyle.backgroundColor,
      panelText: panelStyle.color,
      mountBg: mountStyle.backgroundColor,
      mountFg: mountStyle.color,
      xtermBg: xtermStyle ? xtermStyle.backgroundColor : mountStyle.backgroundColor,
      xtermFg: xtermStyle ? xtermStyle.color : mountStyle.color,
    };
  });
}

test.describe("host shell terminal UI", () => {
  test.describe.configure({ timeout: 90_000 });

  test("enabled board opens the terminal, runs a typed command, schedules local assets, and Escape tears it down", async ({
    page,
  }) => {
    const requests: string[] = [];
    const sockets: import("@playwright/test").WebSocket[] = [];
    page.on("request", (request) => requests.push(request.url()));
    page.on("websocket", (socket) => sockets.push(socket));

    const hydrated = page.waitForResponse((response) =>
      response.url().includes("/fn/board"),
    );
    await page.goto(enabledUrl());
    await hydrated;

    const xtermLoaded = () =>
      requests.some(
        (url) =>
          url.includes("/assets/terminal/xterm.js") ||
          url.includes("/assets/terminal/addon-fit.js") ||
          url.includes("/assets/terminal/xterm.css"),
      );
    // The xterm bundle is loaded lazily, only when the panel is opened.
    expect(xtermLoaded()).toBe(false);

    const [socket] = await Promise.all([
      page.waitForEvent("websocket"),
      page.getByTestId("terminal-toggle").click(),
    ]);
    expect(socket.url()).toBe(
      `ws://127.0.0.1:${state(stateFile).serverPort}/api/terminal`,
    );

    const panel = page.getByTestId("terminal-panel");
    await expect(panel).toBeVisible();
    await expect(page.getByTestId("terminal-status")).toHaveAttribute(
      "data-state",
      "connected",
      { timeout: 20_000 },
    );
    await expect
      .poll(() =>
        page.evaluate(() => {
          const active = document.activeElement;
          const currentPanel = document.querySelector('[data-testid="terminal-panel"]');
          return !!active && !!currentPanel && currentPanel.contains(active);
        }),
      )
      .toBe(true);

    expect(xtermLoaded()).toBe(true);
    // All terminal assets are same-origin; no external CDN/network calls.
    const origin = new URL(enabledUrl()).origin;
    for (const url of requests) {
      if (url.startsWith("data:") || url.startsWith("blob:")) {
        continue;
      }
      expect(new URL(url).origin).toBe(origin);
    }

    const marker = `UNICRON_TERMINAL_E2E_${Date.now().toString(36)}_${Math.random()
      .toString(36)
      .slice(2, 7)}`;
    await page.keyboard.type(`echo ${marker}`);
    await page.keyboard.press("Enter");

    // xterm's accessibility tree carries the rendered rows as text, giving a
    // deterministic observable for the shell output in the real DOM.
    const accessibleRows = panel.locator(".xterm-accessibility-tree");
    await expect(accessibleRows).toContainText(marker, { timeout: 15_000 });

    let socketClosed!: () => void;
    const closed = new Promise<void>((resolve) => {
      socketClosed = resolve;
    });
    socket.once("close", () => socketClosed());

    await page.keyboard.press("Escape");

    await expect(panel).toBeHidden();
    await expect(panel).toHaveAttribute("data-state", "closed");
    await expect(page.getByTestId("terminal-toggle")).toHaveAttribute(
      "aria-expanded",
      "false",
    );
    await expect(page.getByTestId("terminal-status")).toHaveAttribute(
      "data-state",
      "closed",
    );
    await expect(page.getByTestId("terminal-mount")).toHaveJSProperty(
      "childElementCount",
      0,
    );
    await closed;
    await expect
      .poll(() =>
        page.evaluate(() => document.activeElement?.getAttribute("data-testid")),
      )
      .toBe("terminal-toggle");

    // Reopening gets a fresh shell and a fresh WebSocket, and the close button
    // tears the panel down and returns focus to the toggle.
    const [secondSocket] = await Promise.all([
      page.waitForEvent("websocket"),
      page.getByTestId("terminal-toggle").click(),
    ]);
    expect(secondSocket).not.toBe(socket);
    await expect(page.getByTestId("terminal-status")).toHaveAttribute(
      "data-state",
      "connected",
      { timeout: 20_000 },
    );

    let secondClosed!: () => void;
    const secondClosedPromise = new Promise<void>((resolve) => {
      secondClosed = resolve;
    });
    secondSocket.once("close", () => secondClosed());

    await page.getByTestId("terminal-close").click();
    await expect(panel).toBeHidden();
    await expect(page.getByTestId("terminal-toggle")).toHaveAttribute(
      "aria-expanded",
      "false",
    );
    await secondClosedPromise;
    await expect
      .poll(() =>
        page.evaluate(() => document.activeElement?.getAttribute("data-testid")),
      )
      .toBe("terminal-toggle");
  });

  test("terminal follows light and dark appearance with readable token colors", async ({
    page,
  }) => {
    await page.emulateMedia({ colorScheme: "light" });
    await page.goto(enabledUrl());
    await expect(page.getByTestId("theme-toggle")).toHaveAttribute(
      "data-theme-ready",
      "true",
      { timeout: 45_000 },
    );

    await openTerminal(page);
    await expect
      .poll(async () => (await readTerminalPalette(page)).theme)
      .toBe("light");
    const light = await readTerminalPalette(page);

    expect(contrastRatio(light.panelText, light.panelBg)).toBeGreaterThan(7);
    expect(contrastRatio(light.mountFg, light.mountBg)).toBeGreaterThan(7);
    expect(luminance(light.mountBg)).toBeGreaterThan(0.8);

    await page.getByTestId("theme-toggle").click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
    await expect
      .poll(async () => (await readTerminalPalette(page)).theme)
      .toBe("dark");

    // The xterm palette is updated live through term.options.theme.
    await expect
      .poll(async () => (await readTerminalPalette(page)).mountBg)
      .not.toBe(light.mountBg);
    const dark = await readTerminalPalette(page);

    expect(contrastRatio(dark.panelText, dark.panelBg)).toBeGreaterThan(7);
    expect(contrastRatio(dark.mountFg, dark.mountBg)).toBeGreaterThan(7);
    expect(luminance(dark.mountBg)).toBeLessThan(0.15);
    expect(dark.mountBg).not.toBe(light.mountBg);
    expect(dark.panelBg).not.toBe(light.panelBg);
    await expect
      .poll(async () => (await readTerminalPalette(page)).xtermBg)
      .not.toBe(light.xtermBg);

    // Switch back to light while the panel stays open: both directions update.
    await page.getByTestId("theme-toggle").click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
    await expect
      .poll(async () => (await readTerminalPalette(page)).theme)
      .toBe("light");
    const backToLight = await readTerminalPalette(page);
    expect(backToLight.mountBg).toBe(light.mountBg);
    expect(luminance(backToLight.panelBg)).toBeGreaterThan(0.8);

    await page.keyboard.press("Escape");
    await expect(page.getByTestId("terminal-panel")).toBeHidden();
  });

  test("narrow viewport: panel resizes (PTY resize reported), fits without horizontal overflow, and is dismissible", async ({
    page,
  }) => {
    await page.goto(enabledUrl());
    await openTerminal(page);

    const panel = page.getByTestId("terminal-panel");
    const colsBefore = Number(await panel.getAttribute("data-cols"));
    expect(colsBefore).toBeGreaterThan(0);

    await page.setViewportSize({ width: 390, height: 844 });
    await expect(panel).toBeVisible();
    await expect
      .poll(async () => Number(await panel.getAttribute("data-cols")))
      .toBeLessThan(colsBefore);

    const box = await panel.boundingBox();
    expect(box).not.toBeNull();
    expect(box!.x).toBeGreaterThanOrEqual(-0.5);
    expect(box!.y).toBeGreaterThanOrEqual(-0.5);
    expect(box!.x + box!.width).toBeLessThanOrEqual(390.5);
    expect(box!.y + box!.height).toBeLessThanOrEqual(844.5);

    const overflow = await page.evaluate(() => ({
      root: document.documentElement.scrollWidth,
      body: document.body.scrollWidth,
      width: window.innerWidth,
    }));
    expect(overflow.root).toBeLessThanOrEqual(overflow.width + 1);
    expect(overflow.body).toBeLessThanOrEqual(overflow.width + 1);

    await expect(page.getByTestId("terminal-close")).toBeVisible();
    await page.getByTestId("terminal-close").click();
    await expect(panel).toBeHidden();

    const afterClose = await page.evaluate(
      () => document.documentElement.scrollWidth <= window.innerWidth + 1,
    );
    expect(afterClose).toBe(true);
  });

  test("connection or spawn error stays visible in the open panel", async ({
    page,
  }) => {
    await page.routeWebSocket("**/api/terminal", (ws) => {
      ws.send(JSON.stringify({ type: "error", message: "simulated PTY spawn failure" }));
      ws.close();
    });

    await page.goto(enabledUrl());
    await page.getByTestId("terminal-toggle").click();

    const panel = page.getByTestId("terminal-panel");
    await expect(panel).toBeVisible();
    const status = page.getByTestId("terminal-status");
    await expect(status).toHaveAttribute("data-state", "error");
    await expect(status).toContainText("simulated PTY spawn failure");
    // The panel remains open so the error is readable and dismissible.
    await page.keyboard.press("Escape");
    await expect(panel).toBeHidden();
  });

  test("disabled dashboard renders no terminal UI, loads no xterm assets, and refuses /api/terminal", async ({
    page,
  }) => {
    const requests: string[] = [];
    page.on("request", (request) => requests.push(request.url()));

    await page.goto(disabledUrl());
    await expect(page.getByTestId("terminal-toggle")).toHaveCount(0);
    await expect(page.getByTestId("terminal-panel")).toHaveCount(0);
    await expect(page.getByTestId("terminal-mount")).toHaveCount(0);
    await expect(page.locator('[data-terminal-enabled="true"]')).toHaveCount(0);
    // The persisted settings toggle ("Host shell opt-out") may still render,
    // but the terminal launcher button itself must not.
    await expect(page.getByRole("button", { name: "Host shell", exact: true })).toHaveCount(0);

    // The board itself still renders.
    await expect(page.locator(".board-wrap")).toBeVisible();

    expect(
      requests.some(
        (url) =>
          url.includes("/assets/terminal/xterm.js") ||
          url.includes("/assets/terminal/addon-fit.js") ||
          url.includes("/assets/terminal/xterm.css"),
      ),
    ).toBe(false);

    const response = await fetch(`${disabledUrl()}/api/terminal`);
    expect(response.status).toBe(404);
    const body = await response.text();
    expect(body.toLowerCase()).toContain("disabled");
    expect(body).toContain("UNICRON_TERMINAL");
  });

  test("persisted host shell opt-out hides the UI and disables the endpoint until reverted", async ({
    page,
  }) => {
    const hydrated = page.waitForResponse((response) =>
      response.url().includes("/fn/board"),
    );
    await page.goto(enabledUrl());
    await hydrated;

    const optOut = page.getByTestId("terminal-opt-out-toggle");
    await expect(optOut).toBeVisible();
    await expect(optOut).toHaveAttribute("aria-pressed", "false");
    await expect(page.getByTestId("terminal-toggle")).toBeVisible();

    await optOut.click();
    await expect(optOut).toHaveAttribute("aria-pressed", "true");
    await expect(page.getByTestId("terminal-opt-out-hint")).toContainText(
      "Effective: disabled",
    );
    // The launcher disappears immediately without a reload, and the endpoint
    // refuses with the persisted-settings/environment message.
    await expect(page.getByTestId("terminal-toggle")).toHaveCount(0);
    await expect(page.getByTestId("host-terminal")).toHaveCount(0);
    const disabled = await fetch(`${enabledUrl()}/api/terminal`);
    expect(disabled.status).toBe(404);
    const disabledBody = await disabled.text();
    expect(disabledBody.toLowerCase()).toContain("disabled");
    expect(disabledBody).toContain("UNICRON_TERMINAL");

    // Reloading shows the server-resolved disabled board.
    const rehydrated = page.waitForResponse((response) =>
      response.url().includes("/fn/board"),
    );
    await page.reload();
    await rehydrated;
    await expect(page.getByTestId("terminal-toggle")).toHaveCount(0);
    await expect(page.getByTestId("host-terminal")).toHaveCount(0);

    // The settings toggle remains available so the operator can re-enable;
    // the launcher reappears immediately without a reload.
    const revert = page.getByTestId("terminal-opt-out-toggle");
    await expect(revert).toHaveAttribute("aria-pressed", "true");
    await revert.click();
    await expect(revert).toHaveAttribute("aria-pressed", "false");
    await expect(page.getByTestId("terminal-toggle")).toBeVisible();

    // Reloading persists the re-enabled state.
    const rehydratedAgain = page.waitForResponse((response) =>
      response.url().includes("/fn/board"),
    );
    await page.reload();
    await rehydratedAgain;
    await expect(page.getByTestId("terminal-toggle")).toBeVisible();
  });
});
