/*
 * Host shell terminal glue: lazy-loads the vendored xterm.js assets on first
 * open and connects the dashboard panel to the same-origin `/api/terminal`
 * WebSocket. No external network requests, no build step.
 *
 * Wire protocol (mirrored by the Rust endpoint):
 *   client -> server binary: raw terminal input bytes
 *   client -> server text:   {"type":"resize","cols":N,"rows":N} /
 *                            {"type":"ack","bytes":N}
 *   server -> client binary: raw PTY output bytes
 *   server -> client text:   {"type":"error","message":"..."} / {"type":"exit","code":N|null}
 */
(function () {
  "use strict";

  var XTERM_JS = "/assets/terminal/xterm.js";
  var FIT_JS = "/assets/terminal/addon-fit.js";
  var XTERM_CSS = "/assets/terminal/xterm.css";
  var TERMINAL_CSS = "/assets/terminal/terminal.css";

  var encoder = typeof TextEncoder !== "undefined" ? new TextEncoder() : null;
  var stylePromises = {};
  var scriptPromises = {};
  var assetsPromise = null;

  function loadStyle(href) {
    if (stylePromises[href]) {
      return stylePromises[href];
    }
    stylePromises[href] = new Promise(function (resolve, reject) {
      var existing = document.querySelector('link[href="' + href + '"], link[href$="' + href + '"]');
      if (existing) {
        var sheet = existing.sheet;
        if (sheet || existing.getAttribute("data-terminal-loaded") === "true") {
          resolve();
          return;
        }
      }
      var link = document.createElement("link");
      link.rel = "stylesheet";
      link.href = href;
      link.setAttribute("data-terminal-asset", href);
      link.addEventListener("load", function () {
        link.setAttribute("data-terminal-loaded", "true");
        resolve();
      });
      link.addEventListener("error", function () {
        delete stylePromises[href];
        if (link.parentNode) {
          link.parentNode.removeChild(link);
        }
        reject(new Error("Failed to load " + href));
      });
      document.head.appendChild(link);
    });
    return stylePromises[href];
  }

  function loadScript(src, globalName) {
    if (globalName && window[globalName]) {
      return Promise.resolve();
    }
    if (scriptPromises[src]) {
      return scriptPromises[src];
    }
    scriptPromises[src] = new Promise(function (resolve, reject) {
      var script = document.createElement("script");
      script.src = src;
      script.async = true;
      script.setAttribute("data-terminal-asset", src);
      script.addEventListener("load", function () {
        if (globalName && !window[globalName]) {
          delete scriptPromises[src];
          reject(new Error("Loaded " + src + " without global " + globalName));
          return;
        }
        resolve();
      });
      script.addEventListener("error", function () {
        delete scriptPromises[src];
        if (script.parentNode) {
          script.parentNode.removeChild(script);
        }
        reject(new Error("Failed to load " + src));
      });
      document.head.appendChild(script);
    });
    return scriptPromises[src];
  }

  function ensureAssets() {
    if (assetsPromise) {
      return assetsPromise;
    }
    var styles = [loadStyle(XTERM_CSS)];
    if (!document.querySelector('link[href$="/assets/terminal/terminal.css"]')) {
      styles.push(loadStyle(TERMINAL_CSS));
    }
    assetsPromise = Promise.all(styles)
      .then(function () {
        return loadScript(XTERM_JS, "Terminal");
      })
      .then(function () {
        return loadScript(FIT_JS, "FitAddon");
      })
      .then(function () {
        if (typeof terminalCtor() !== "function") {
          throw new Error("xterm.js did not expose a Terminal constructor");
        }
        if (typeof fitAddonCtor() !== "function") {
          throw new Error("addon-fit.js did not expose a FitAddon constructor");
        }
      });
    assetsPromise.catch(function () {
      assetsPromise = null;
    });
    return assetsPromise;
  }

  function terminalCtor() {
    var exported = window.Terminal;
    if (typeof exported === "function") {
      return exported;
    }
    if (exported && typeof exported.Terminal === "function") {
      return exported.Terminal;
    }
    return null;
  }

  function fitAddonCtor() {
    var exported = window.FitAddon;
    if (typeof exported === "function") {
      return exported;
    }
    if (exported && typeof exported.FitAddon === "function") {
      return exported.FitAddon;
    }
    return null;
  }

  function cssValue(name, fallback) {
    var value = window.getComputedStyle(document.documentElement).getPropertyValue(name);
    value = value ? value.trim() : "";
    return value || fallback;
  }

  function currentThemeName() {
    var explicit = document.documentElement.getAttribute("data-theme");
    if (explicit === "light" || explicit === "dark") {
      return explicit;
    }
    if (window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches) {
      return "dark";
    }
    return "light";
  }

  function readPalette() {
    var fg = cssValue("--term-fg", cssValue("--text", "currentColor"));
    var bg = cssValue("--term-bg", cssValue("--surface", "transparent"));
    return {
      background: bg,
      foreground: fg,
      cursor: cssValue("--term-cursor", cssValue("--accent", fg)),
      cursorAccent: bg,
      selectionBackground: cssValue("--term-selection", "transparent"),
      black: cssValue("--term-black", fg),
      red: cssValue("--term-red", fg),
      green: cssValue("--term-green", fg),
      yellow: cssValue("--term-yellow", fg),
      blue: cssValue("--term-blue", fg),
      magenta: cssValue("--term-magenta", fg),
      cyan: cssValue("--term-cyan", fg),
      white: cssValue("--term-white", fg),
      brightBlack: cssValue("--term-bright-black", fg),
      brightRed: cssValue("--term-bright-red", fg),
      brightGreen: cssValue("--term-bright-green", fg),
      brightYellow: cssValue("--term-bright-yellow", fg),
      brightBlue: cssValue("--term-bright-blue", fg),
      brightMagenta: cssValue("--term-bright-magenta", fg),
      brightCyan: cssValue("--term-bright-cyan", fg),
      brightWhite: cssValue("--term-bright-white", fg)
    };
  }

  function watchTheme(apply) {
    var observer = new MutationObserver(function () {
      apply();
    });
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-theme"]
    });

    var query = window.matchMedia ? window.matchMedia("(prefers-color-scheme: dark)") : null;
    var onChange = function () {
      apply();
    };
    if (query) {
      if (query.addEventListener) {
        query.addEventListener("change", onChange);
      } else if (query.addListener) {
        query.addListener(onChange);
      }
    }
    return {
      disconnect: function () {
        observer.disconnect();
        if (query) {
          if (query.removeEventListener) {
            query.removeEventListener("change", onChange);
          } else if (query.removeListener) {
            query.removeListener(onChange);
          }
        }
      }
    };
  }

  function initHostTerminal(host) {
    if (host.getAttribute("data-terminal-ready") === "true") {
      return;
    }
    var toggle = host.querySelector('[data-testid="terminal-toggle"]');
    var panel = host.querySelector('[data-testid="terminal-panel"]');
    var closeButton = host.querySelector('[data-testid="terminal-close"]');
    var statusEl = host.querySelector('[data-testid="terminal-status"]');
    var mount = host.querySelector('[data-testid="terminal-mount"]');
    if (!toggle || !panel || !closeButton || !statusEl || !mount) {
      return;
    }
    host.setAttribute("data-terminal-ready", "true");

    var term = null;
    var fitAddon = null;
    var socket = null;
    var resizeObserver = null;
    var themeWatch = null;
    var resizeTimer = null;
    var windowResizeHandler = null;
    var sessionToken = 0;
    var lastResizeKey = null;
    var exitNoticeSeen = false;
    var errorNoticeSeen = false;

    function setStatus(state, text) {
      statusEl.setAttribute("data-state", state);
      statusEl.textContent = text;
      statusEl.classList.toggle("terminal-status-error", state === "error");
      statusEl.classList.toggle("terminal-status-ok", state === "connected");
      panel.setAttribute("data-state", state);
    }

    function applyTheme() {
      var themeName = currentThemeName();
      var palette = readPalette();
      panel.setAttribute("data-terminal-theme", themeName);
      mount.setAttribute("data-terminal-theme", themeName);
      mount.setAttribute("data-terminal-background", palette.background);
      mount.setAttribute("data-terminal-foreground", palette.foreground);
      mount.style.backgroundColor = palette.background;
      mount.style.color = palette.foreground;
      if (term) {
        term.options.theme = palette;
      }
    }

    function sendResize(cols, rows) {
      if (!socket || socket.readyState !== 1) {
        return;
      }
      var safeCols = Math.max(1, Math.min(1000, Math.round(Number(cols) || 80)));
      var safeRows = Math.max(1, Math.min(1000, Math.round(Number(rows) || 24)));
      var key = safeCols + "x" + safeRows;
      if (key === lastResizeKey) {
        return;
      }
      lastResizeKey = key;
      panel.setAttribute("data-cols", String(safeCols));
      panel.setAttribute("data-rows", String(safeRows));
      try {
        socket.send(JSON.stringify({ type: "resize", cols: safeCols, rows: safeRows }));
      } catch (error) {
        // A closing socket may refuse sends; its close path reports the state.
      }
    }

    function scheduleFit() {
      if (resizeTimer !== null) {
        return;
      }
      resizeTimer = window.setTimeout(function () {
        resizeTimer = null;
        if (!term || !fitAddon || panel.hidden) {
          return;
        }
        try {
          fitAddon.fit();
        } catch (error) {
          return;
        }
        sendResize(term.cols, term.rows);
      }, 60);
    }

    function focusToggle() {
      try {
        toggle.focus({ preventScroll: true });
      } catch (error) {
        toggle.focus();
      }
    }

    function closePanel() {
      sessionToken += 1;
      var wasOpen = !panel.hidden;

      if (resizeTimer !== null) {
        window.clearTimeout(resizeTimer);
        resizeTimer = null;
      }
      if (resizeObserver) {
        resizeObserver.disconnect();
        resizeObserver = null;
      }
      if (windowResizeHandler) {
        window.removeEventListener("resize", windowResizeHandler);
        windowResizeHandler = null;
      }
      if (themeWatch) {
        themeWatch.disconnect();
        themeWatch = null;
      }

      var activeSocket = socket;
      socket = null;
      if (activeSocket) {
        activeSocket.onopen = null;
        activeSocket.onmessage = null;
        activeSocket.onerror = null;
        activeSocket.onclose = null;
        try {
          activeSocket.close(1000, "panel closed");
        } catch (error) {
          // already closing/closed
        }
      }

      if (term) {
        try {
          term.dispose();
        } catch (error) {
          // disposal is best effort during teardown
        }
        term = null;
      }
      if (fitAddon) {
        try {
          fitAddon.dispose();
        } catch (error) {
          // disposal is best effort during teardown
        }
        fitAddon = null;
      }
      mount.innerHTML = "";
      mount.removeAttribute("data-terminal-theme");
      mount.removeAttribute("data-terminal-background");
      mount.removeAttribute("data-terminal-foreground");
      mount.style.backgroundColor = "";
      mount.style.color = "";

      panel.hidden = true;
      panel.setAttribute("data-state", "closed");
      panel.removeAttribute("data-terminal-theme");
      panel.removeAttribute("data-cols");
      panel.removeAttribute("data-rows");
      toggle.setAttribute("aria-expanded", "false");
      statusEl.setAttribute("data-state", "closed");
      statusEl.textContent = "Closed";
      statusEl.classList.remove("terminal-status-error", "terminal-status-ok");

      lastResizeKey = null;
      exitNoticeSeen = false;
      errorNoticeSeen = false;

      if (wasOpen) {
        focusToggle();
      }
    }

    function wireTerminal(token) {
      if (token !== sessionToken || panel.hidden) {
        return;
      }
      var TerminalCtor = terminalCtor();
      var FitCtor = fitAddonCtor();
      if (!TerminalCtor || !FitCtor) {
        setStatus("error", "Could not load the terminal emulator.");
        return;
      }

      applyTheme();

      term = new TerminalCtor({
        allowTransparency: false,
        cursorBlink: true,
        convertEol: false,
        fontFamily: cssValue("--mono", 'ui-monospace, "SF Mono", Menlo, Consolas, monospace'),
        fontSize: 13,
        lineHeight: 1.2,
        scrollback: 5000,
        screenReaderMode: true,
        theme: readPalette()
      });
      fitAddon = new FitCtor();
      term.loadAddon(fitAddon);
      term.open(mount);
      try {
        fitAddon.fit();
      } catch (error) {
        // xterm can fail to measure before layout settles; scheduleFit retries.
      }
      term.focus();

      if (typeof ResizeObserver !== "undefined") {
        resizeObserver = new ResizeObserver(function () {
          scheduleFit();
        });
        resizeObserver.observe(panel);
        resizeObserver.observe(mount);
      }
      windowResizeHandler = function () {
        scheduleFit();
      };
      window.addEventListener("resize", windowResizeHandler, { passive: true });

      themeWatch = watchTheme(function () {
        applyTheme();
      });

      function sendTerminalInput(payload) {
        if (!socket || socket.readyState !== 1) {
          return;
        }
        try {
          socket.send(payload);
        } catch (error) {
          // Socket closed concurrently; onclose/status handles the state.
        }
      }

      term.onData(function (data) {
        sendTerminalInput(encoder ? encoder.encode(data) : data);
      });

      // Default-encoded mouse reports come through onBinary as characters whose
      // code points are single byte values; send them as bytes directly rather
      // than UTF-8 re-encoding them.
      term.onBinary(function (data) {
        var payload = new Uint8Array(data.length);
        for (var i = 0; i < data.length; i += 1) {
          payload[i] = data.charCodeAt(i) & 0xff;
        }
        sendTerminalInput(payload);
      });

      term.onResize(function (size) {
        sendResize(size.cols, size.rows);
      });

      setStatus("connecting", "Connecting to host shell…");
      panel.setAttribute("data-state", "connecting");

      var protocol = window.location.protocol === "https:" ? "wss:" : "ws:";
      var url = protocol + "//" + window.location.host + "/api/terminal";
      var ws;
      try {
        ws = new WebSocket(url);
      } catch (error) {
        setStatus("error", "Could not open a WebSocket to the host shell.");
        return;
      }
      socket = ws;
      ws.binaryType = "arraybuffer";
      lastResizeKey = null;
      exitNoticeSeen = false;
      errorNoticeSeen = false;

      ws.onopen = function () {
        if (socket !== ws || token !== sessionToken) {
          return;
        }
        setStatus("connected", "Connected — bash runs as the Unicron server user.");
        panel.setAttribute("data-state", "connected");
        try {
          fitAddon.fit();
        } catch (error) {
          // keep current dimensions
        }
        term.focus();
        sendResize(term.cols, term.rows);
      };

      function writeOutput(bytes) {
        if (!term || token !== sessionToken) {
          return;
        }
        try {
          term.write(bytes, function () {
            // Acknowledge only after xterm has consumed (parsed) the chunk so
            // the Rust relay can bound its unacknowledged output window.
            if (socket !== ws || token !== sessionToken || ws.readyState !== 1) {
              return;
            }
            try {
              ws.send(JSON.stringify({ type: "ack", bytes: bytes.length }));
            } catch (error) {
              // Socket closed concurrently; onclose/status handles the state.
            }
          });
        } catch (error) {
          // Bounded server outstanding output stays well below xterm's limit.
        }
      }

      ws.onmessage = function (event) {
        if (socket !== ws || token !== sessionToken) {
          return;
        }
        var data = event.data;
        if (typeof data === "string") {
          var notice;
          try {
            notice = JSON.parse(data);
          } catch (error) {
            return;
          }
          if (!notice || typeof notice !== "object") {
            return;
          }
          if (notice.type === "error") {
            errorNoticeSeen = true;
            var errorMessage = notice.message ? String(notice.message) : "Host shell failed to start.";
            setStatus("error", errorMessage);
            panel.setAttribute("data-state", "error");
            if (term) {
              term.write("\r\n\x1b[31m" + errorMessage + "\x1b[0m\r\n");
            }
            return;
          }
          if (notice.type === "exit") {
            exitNoticeSeen = true;
            var code = notice.code === null || notice.code === undefined ? null : Number(notice.code);
            var exitMessage =
              code === null || isNaN(code)
                ? "Shell exited."
                : "Shell exited with code " + code + ".";
            setStatus("exited", exitMessage + " Close and reopen for a fresh shell.");
            panel.setAttribute("data-state", "exited");
            if (term) {
              term.write("\r\n\x1b[2m[" + exitMessage + "]\x1b[0m\r\n");
            }
            return;
          }
          return;
        }
        if (data instanceof ArrayBuffer) {
          if (term && socket === ws && token === sessionToken) {
            writeOutput(new Uint8Array(data));
          }
          return;
        }
        if (typeof Blob !== "undefined" && data instanceof Blob) {
          data.arrayBuffer().then(function (buffer) {
            if (term && socket === ws && token === sessionToken) {
              writeOutput(new Uint8Array(buffer));
            }
          });
        }
      };

      ws.onerror = function () {
        if (socket !== ws || token !== sessionToken) {
          return;
        }
        if (!exitNoticeSeen && !errorNoticeSeen) {
          setStatus(
            "error",
            "Connection error — the host terminal may be disabled or unreachable.",
          );
          panel.setAttribute("data-state", "error");
        }
      };

      ws.onclose = function (event) {
        if (socket !== ws) {
          return;
        }
        socket = null;
        if (panel.hidden || token !== sessionToken) {
          return;
        }
        if (exitNoticeSeen || errorNoticeSeen) {
          return;
        }
        var detail = "";
        if (event && event.code) {
          detail += " (code " + event.code + ")";
        }
        if (event && event.reason) {
          detail += " " + event.reason;
        }
        setStatus(
          "error",
          "Host shell connection closed" + detail + ". Close and reopen to retry.",
        );
        panel.setAttribute("data-state", "error");
      };
    }

    function openPanel() {
      if (!panel.hidden) {
        return;
      }
      sessionToken += 1;
      var token = sessionToken;
      panel.hidden = false;
      toggle.setAttribute("aria-expanded", "true");
      setStatus("loading", "Loading terminal…");
      applyTheme();

      // Move focus into the panel immediately, then into xterm once mounted.
      try {
        mount.focus({ preventScroll: true });
      } catch (error) {
        mount.focus();
      }

      ensureAssets()
        .then(function () {
          wireTerminal(token);
        })
        .catch(function (error) {
          if (token !== sessionToken || panel.hidden) {
            return;
          }
          var reason = error && error.message ? error.message : "assets unavailable";
          setStatus("error", "Could not load the terminal: " + reason + ".");
          panel.setAttribute("data-state", "error");
          mount.setAttribute("data-terminal-error", reason);
          try {
            closeButton.focus();
          } catch (focusError) {
            // keep whatever focus is available
          }
        });
    }

    toggle.addEventListener("click", function () {
      if (panel.hidden) {
        openPanel();
      } else {
        closePanel();
      }
    });
    closeButton.addEventListener("click", function () {
      closePanel();
    });
    document.addEventListener(
      "keydown",
      function (event) {
        if (event.key !== "Escape" || panel.hidden) {
          return;
        }
        event.preventDefault();
        event.stopPropagation();
        closePanel();
      },
      true,
    );
    host._unicronClose = closePanel;
  }

  function init() {
    var hosts = document.querySelectorAll('[data-testid="host-terminal"]');
    for (var i = 0; i < hosts.length; i += 1) {
      initHostTerminal(hosts[i]);
    }
  }

  // Immediate launcher visibility when the persisted host-shell opt-out is
  // toggled from the hydrated board: remove an open host terminal (closing its
  // panel/socket first) when disabled, or clone and wire the inert template
  // when re-enabled without a page reload.
  function setEnabled(enabled) {
    var existing = document.querySelector('[data-testid="host-terminal"]');
    if (!enabled) {
      if (existing) {
        if (typeof existing._unicronClose === "function") {
          existing._unicronClose();
        }
        if (existing.parentNode) {
          existing.parentNode.removeChild(existing);
        }
      }
      return;
    }
    if (existing) {
      return;
    }
    var slot = document.getElementById("host-terminal-slot");
    var template = document.getElementById("host-terminal-template");
    if (!slot || !template) {
      return;
    }
    var fragment = template.content
      ? template.content.cloneNode(true)
      : template.cloneNode(true);
    slot.appendChild(fragment);
    var created = slot.querySelector('[data-testid="host-terminal"]');
    if (created) {
      initHostTerminal(created);
    }
  }
  window.unicronHostTerminalSetEnabled = setEnabled;

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
