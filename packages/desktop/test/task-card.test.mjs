import assert from "node:assert/strict";
import test, { after } from "node:test";
import { mockIPC } from "@tauri-apps/api/mocks";
import { Window } from "happy-dom";
import { act, createElement, StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { createServer } from "vite";

const window = new Window();
const { document } = window;
Object.assign(globalThis, { window, document, IS_REACT_ACT_ENVIRONMENT: true });

const vite = await createServer({
  configFile: false,
  server: { middlewareMode: true },
  appType: "custom",
  logLevel: "silent",
});
after(async () => {
  await vite.close();
  await window.close();
});
const { TaskCard } = await vite.ssrLoadModule(
  "/src/features/queue/TaskCard.tsx",
);

async function renderCard(t) {
  const response = Promise.withResolvers();
  const requests = [];
  mockIPC((command, args) => {
    requests.push([command, args]);
    return response.promise;
  });

  const step = {
    number: 1,
    title: "Add a file",
    outcome: "The file is committed.",
    status: "done",
    files: [],
    components: [],
    dependsOn: [],
    commitSha: "1234567890abcdef",
  };
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  t.after(async () => {
    await act(() => root.unmount());
    container.remove();
  });
  await act(() =>
    root.render(
      createElement(
        StrictMode,
        null,
        createElement(TaskCard, {
          task: { id: "task-1", status: "done", steps: [step] },
          step,
          draft: "",
        }),
      ),
    ),
  );
  const details = container.querySelector("details");
  const toggle = () => act(() => details.querySelector("summary").click());
  return { details, toggle, response, requests };
}

test("opening Commit diff shows the patch once the request completes", async (t) => {
  const { details, toggle, response, requests } = await renderCard(t);
  assert.deepEqual(requests, []);
  await toggle();
  assert.equal(details.open, true);
  assert.deepEqual(requests, [
    ["task_step_diff", { taskId: "task-1", step: 1 }],
  ]);
  assert.match(details.textContent, /Loading diff…/);

  const patch = "diff --git a/report.txt b/report.txt\n+Report";
  await act(() => response.resolve({ patch, truncated: false }));
  assert.doesNotMatch(details.textContent, /Loading diff…/);
  assert.equal(details.querySelector("pre")?.textContent, patch);

  await toggle();
  await toggle();
  assert.equal(details.querySelector("pre")?.textContent, patch);
  assert.equal(requests.length, 1);
});

test("a failed Commit diff request replaces the loading message with the error", async (t) => {
  const { details, toggle, response } = await renderCard(t);
  await toggle();
  assert.match(details.textContent, /Loading diff…/);

  await act(() => response.reject("Could not read the commit."));
  assert.match(details.textContent, /Could not read the commit\./);
  assert.doesNotMatch(details.textContent, /Loading diff…/);
});

test("closing Commit diff while loading keeps the pending request", async (t) => {
  const { details, toggle, response, requests } = await renderCard(t);
  await toggle();
  await toggle();
  assert.equal(details.open, false);

  await act(() => response.resolve({ patch: "+Report", truncated: false }));
  await toggle();
  assert.equal(details.querySelector("pre")?.textContent, "+Report");
  assert.equal(requests.length, 1);
});
