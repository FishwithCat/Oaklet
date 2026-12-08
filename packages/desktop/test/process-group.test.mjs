import assert from "node:assert/strict";
import test, { after } from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";

const vite = await createServer({
  configFile: false,
  server: { middlewareMode: true },
  appType: "custom",
  logLevel: "silent",
});
after(() => vite.close());
const { ProcessGroup } = await vite.ssrLoadModule("/src/features/chat/Process.tsx");

test("activity starts collapsed and leaves pending approval available", () => {
  for (const status of ["running", "error", "awaiting"]) {
    const html = renderToStaticMarkup(React.createElement(ProcessGroup, {
      items: [{ kind: "tool", id: "1", runId: "1", name: "run_command", status }],
      live: status !== "error",
      onApproval: () => {},
    }));

    assert.match(html, /aria-expanded="false"/);
    assert.match(html, /class="process-chevron"/);
    assert.doesNotMatch(html, /class="process-body"/);
    assert.equal(html.includes('class="approval"'), status === "awaiting");
  }
});
