import {
  useCallback,
  useEffect,
  useImperativeHandle,
  useRef,
  type PointerEvent as ReactPointerEvent,
  type Ref,
  type WheelEvent as ReactWheelEvent,
} from "react";
import { Channel, invoke } from "@tauri-apps/api/core";
import { Terminal as XTerm } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
import "@xterm/xterm/css/xterm.css";
import { QuoteToChatButton } from "../../shared/SelectionActionButton";
import { useSelectionAction } from "../../shared/useSelectionAction";
import { commandForTerminal } from "./terminal-command";
import { scrollbarGeometry } from "./terminal-scrollbar";
import { selectionRect } from "./terminal-selection";
import { terminalTheme } from "./terminal-theme";
import { useResolvedTheme } from "../settings/theme";

// Tauri's postMessage fallback can deliver raw responses as a numeric array.
type TerminalMessage = ArrayBuffer | number[] | { code: number | null };

export type TerminalPaneHandle = {
  focus: () => void;
  run: (command: string) => void;
};

function getTerminalTheme() {
  const style = getComputedStyle(document.documentElement);
  return terminalTheme((property) => style.getPropertyValue(property));
}

export function newSessionId(): string {
  return (
    crypto.randomUUID?.() ??
    `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`
  );
}

/** One PTY-backed xterm instance. Kept mounted while its view is hidden. */
export function TerminalPane({
  active,
  workspace,
  onQuote,
  ref,
}: {
  active: boolean;
  workspace: string;
  onQuote?: (text: string) => void;
  ref?: Ref<TerminalPaneHandle>;
}) {
  const hostRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<XTerm | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const trackRef = useRef<HTMLDivElement>(null);
  const thumbRef = useRef<HTMLDivElement>(null);
  const dragRef = useRef<{
    pointerId: number;
    startY: number;
    startLine: number;
    travel: number;
  } | null>(null);
  const teardownRef = useRef<() => void>(() => {});
  const sessionIdRef = useRef<string | null>(null);
  const openedRef = useRef(false);
  const readyRef = useRef(false);
  const pendingRef = useRef<string[]>([]);
  const theme = useResolvedTheme();
  const readSelection = useCallback((host: HTMLElement) => {
    const term = termRef.current;
    const range = term?.getSelectionPosition();
    const screen = host.querySelector(".xterm-screen");
    if (!term || !range || !screen) return;
    const text = term.getSelection();
    if (!text) return;
    const rect = selectionRect(
      range,
      term.buffer.active.viewportY,
      term.cols,
      term.rows,
      screen.getBoundingClientRect(),
    );
    if (rect) return { text, rect };
  }, []);
  const selection = useSelectionAction({
    active: active && !!onQuote,
    containerRef: hostRef,
    readSelection,
    preferBelow: true,
  });
  const { clearSelection } = selection;

  function flushPending() {
    const sessionId = sessionIdRef.current;
    if (!sessionId) {
      pendingRef.current = [];
      return;
    }
    const pending = pendingRef.current;
    pendingRef.current = [];
    for (const data of pending) {
      void invoke("terminal_write", { id: sessionId, data });
    }
  }

  function run(command: string) {
    const data = commandForTerminal(command);
    if (!data) return;
    if (readyRef.current && sessionIdRef.current) {
      void invoke("terminal_write", { id: sessionIdRef.current, data });
    } else if (termRef.current && sessionIdRef.current === null) {
      termRef.current.write(
        "\r\n\x1b[2m[Terminal is not running; reopen the Terminal view.]\x1b[0m\r\n",
      );
    } else {
      pendingRef.current.push(data);
    }
  }

  function syncScrollbar(term: XTerm) {
    const track = trackRef.current;
    const thumb = thumbRef.current;
    if (!track || !thumb) return;
    const buffer = term.buffer.active;
    const geometry = scrollbarGeometry(
      buffer.viewportY,
      term.rows,
      buffer.baseY + term.rows,
      track.clientHeight,
    );
    track.style.visibility = geometry.hidden ? "hidden" : "visible";
    if (geometry.hidden) return;
    thumb.style.height = `${geometry.height}px`;
    thumb.style.transform = `translateY(${geometry.top}px)`;
  }

  function onThumbPointerDown(event: ReactPointerEvent<HTMLDivElement>) {
    const term = termRef.current;
    const track = trackRef.current;
    if (!term || !track) return;
    const travel = track.clientHeight - (thumbRef.current?.offsetHeight ?? 0);
    if (travel <= 0) return;
    event.preventDefault();
    event.currentTarget.setPointerCapture(event.pointerId);
    dragRef.current = {
      pointerId: event.pointerId,
      startY: event.clientY,
      startLine: term.buffer.active.viewportY,
      travel,
    };
  }

  function onThumbPointerMove(event: ReactPointerEvent<HTMLDivElement>) {
    const term = termRef.current;
    const drag = dragRef.current;
    if (!term || !drag || event.pointerId !== drag.pointerId) return;
    const range = term.buffer.active.baseY;
    if (range <= 0) return;
    const lines = ((event.clientY - drag.startY) / drag.travel) * range;
    term.scrollToLine(Math.round(drag.startLine + lines));
  }

  function onThumbPointerUp(event: ReactPointerEvent<HTMLDivElement>) {
    if (dragRef.current?.pointerId !== event.pointerId) return;
    dragRef.current = null;
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
  }

  function onTrackPointerDown(event: ReactPointerEvent<HTMLDivElement>) {
    if (event.target !== event.currentTarget) return;
    const term = termRef.current;
    const thumb = thumbRef.current;
    if (!term || !thumb) return;
    event.preventDefault();
    const above = event.clientY < thumb.getBoundingClientRect().top;
    term.scrollPages(above ? -1 : 1);
  }

  function onTrackWheel(event: ReactWheelEvent<HTMLDivElement>) {
    const term = termRef.current;
    if (!term || event.deltaY === 0) return;
    term.scrollLines(event.deltaY > 0 ? 3 : -3);
  }

  useEffect(() => {
    if (!active || termRef.current) return;
    const host = hostRef.current;
    if (!host) return;

    const term = new XTerm({
      cursorBlink: true,
      fontFamily:
        'ui-monospace, SFMono-Regular, Menlo, Monaco, "Cascadia Mono", monospace',
      fontSize: 12,
      lineHeight: 1.45,
      scrollback: 5000,
      // Reserves the right gutter that the overlay scrollbar draws in.
      overviewRuler: { width: 8 },
      theme: getTerminalTheme(),
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(host);
    termRef.current = term;
    fitRef.current = fit;
    const sync = () => syncScrollbar(term);

    const fitToHost = () => {
      if (
        host.clientWidth > 0 &&
        host.clientHeight > 0 &&
        termRef.current === term
      ) {
        fit.fit();
        sync();
      }
    };

    let webgl: WebglAddon | undefined;
    try {
      const addon = new WebglAddon();
      webgl = addon;
      addon.onContextLoss(() => {
        addon.dispose();
        fitToHost();
      });
      term.loadAddon(addon);
    } catch {
      webgl?.dispose();
    }

    let disposed = false;
    const sessionId = newSessionId();
    sessionIdRef.current = sessionId;
    openedRef.current = false;
    readyRef.current = false;
    let flushTimer: number | undefined;

    const endSession = () => {
      window.clearTimeout(flushTimer);
      openedRef.current = false;
      readyRef.current = false;
      sessionIdRef.current = null;
      pendingRef.current = [];
    };

    // Wait for startup output to settle so the command is not echoed before
    // the prompt. The shell is reading input once its output goes quiet.
    const flushWhenQuiet = () => {
      if (readyRef.current) return;
      window.clearTimeout(flushTimer);
      flushTimer = window.setTimeout(() => {
        if (disposed || readyRef.current) return;
        readyRef.current = true;
        flushPending();
      }, 50);
    };

    let receivedBytes = 0;
    const output = new Channel<TerminalMessage>((message) => {
      if (disposed || sessionIdRef.current !== sessionId) return;
      if (!(message instanceof ArrayBuffer) && !Array.isArray(message)) {
        endSession();
        const detail = message.code === null ? "" : ` with code ${message.code}`;
        term.write(`\r\n\x1b[2m[process exited${detail}]\x1b[0m\r\n`);
        return;
      }

      const data = message instanceof ArrayBuffer
        ? new Uint8Array(message)
        : Uint8Array.from(message);
      // The ordered channel makes the cumulative byte count implicit.
      receivedBytes += data.byteLength;
      const sequence = receivedBytes;
      term.write(data, () => {
        if (disposed || sessionIdRef.current !== sessionId) return;
        void invoke("terminal_ack", { id: sessionId, sequence }).catch((error) => {
          if (disposed || sessionIdRef.current !== sessionId) return;
          endSession();
          term.write(`\r\n[Terminal closed: output acknowledgement failed: ${String(error)}]\r\n`);
          void invoke("terminal_close", { id: sessionId });
        });
      });
      flushWhenQuiet();
    });

    const start = async () => {
      const { cols, rows } = term;
      try {
        await invoke("terminal_open", {
          id: sessionId,
          workspace,
          cols,
          rows,
          output,
        });
        if (disposed) {
          void invoke("terminal_close", { id: sessionId });
          return;
        }
        if (sessionIdRef.current !== sessionId) return;
        openedRef.current = true;
        if (cols !== term.cols || rows !== term.rows) {
          void invoke("terminal_resize", { id: sessionId, cols: term.cols, rows: term.rows });
        }
      } catch (error) {
        if (!disposed) {
          endSession();
          term.write(`\r\n\x1b[31m${String(error)}\x1b[0m\r\n`);
        }
      }
    };

    const stopInput = term.onData((data) => {
      if (openedRef.current) {
        void invoke("terminal_write", { id: sessionId, data });
      }
    });
    const stopResize = term.onResize(({ cols, rows }) => {
      if (openedRef.current) {
        void invoke("terminal_resize", { id: sessionId, cols, rows });
      }
      sync();
    });
    const stopScroll = term.onScroll(() => {
      sync();
      clearSelection();
    });
    const stopWrite = term.onWriteParsed(sync);
    const stopBuffer = term.buffer.onBufferChange(sync);
    const stopSelection = term.onSelectionChange(() => {
      if (!term.hasSelection()) clearSelection();
    });
    const observer = new ResizeObserver(fitToHost);
    observer.observe(host);

    teardownRef.current = () => {
      disposed = true;
      endSession();
      observer.disconnect();
      stopInput.dispose();
      stopResize.dispose();
      stopScroll.dispose();
      stopWrite.dispose();
      stopBuffer.dispose();
      stopSelection.dispose();
      void invoke("terminal_close", { id: sessionId });
      term.dispose();
      if (termRef.current === term) {
        termRef.current = null;
        fitRef.current = null;
      }
      teardownRef.current = () => {};
    };

    fitToHost();
    void start();
  }, [active]);

  useEffect(() => () => teardownRef.current(), []);

  useEffect(() => {
    if (!active) return;
    termRef.current?.focus();
    const frame = requestAnimationFrame(() => {
      const host = hostRef.current;
      const term = termRef.current;
      if (host && term && host.clientWidth > 0 && host.clientHeight > 0) {
        term.options.theme = getTerminalTheme();
        fitRef.current?.fit();
        syncScrollbar(term);
      }
    });
    return () => cancelAnimationFrame(frame);
  }, [active]);

  useEffect(() => {
    if (termRef.current) termRef.current.options.theme = getTerminalTheme();
  }, [theme]);

  useImperativeHandle(
    ref,
    () => ({
      focus: () => termRef.current?.focus(),
      run,
    }),
    [],
  );

  return (
    <div className="terminal-pane" hidden={!active}>
      <div className="terminal-screen" ref={hostRef} role="tabpanel" />
      <div
        className="terminal-scrollbar"
        ref={trackRef}
        aria-hidden="true"
        onPointerDown={onTrackPointerDown}
        onWheel={onTrackWheel}
      >
        <div
          className="terminal-scrollbar-thumb"
          ref={thumbRef}
          onPointerDown={onThumbPointerDown}
          onPointerMove={onThumbPointerMove}
          onPointerUp={onThumbPointerUp}
          onPointerCancel={onThumbPointerUp}
          onLostPointerCapture={() => {
            dragRef.current = null;
          }}
        />
      </div>
      {active && onQuote && <QuoteToChatButton selection={selection} onAction={onQuote} />}
    </div>
  );
}
