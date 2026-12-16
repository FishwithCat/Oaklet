import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import { relative } from "node:path";
import test from "node:test";

const helper = fileURLToPath(new URL("../src/mcp.mjs", import.meta.url));
const fixture = fileURLToPath(new URL("fixtures/valid", import.meta.url));

function query(request, workspace = fixture) {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [helper, workspace], { timeout: 15_000 });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk) => (stdout += chunk));
    child.stderr.on("data", (chunk) => (stderr += chunk));
    child.on("error", reject);
    child.on("close", (code) => {
      if (code !== 0) return reject(new Error(stderr || `Exit ${code}`));
      try {
        resolve(JSON.parse(stdout));
      } catch (error) {
        reject(error);
      }
    });
    child.stdin.end(JSON.stringify(request));
  });
}

test("discovers official tool schemas within the agent's output limit", async () => {
  const result = await query({});
  assert.ok(JSON.stringify(result).length < 30_000);
  const read = result.tools.find((tool) => tool.name === "read-element");
  assert.ok(read.description);
  assert.ok(read.inputSchema.properties.id);
});

test("queries a real project and its elements over MCP", async () => {
  const listed = await query({ tool: "list-projects" });
  assert.equal(listed.structuredContent.projects[0].id, "oaklet-fixture");
  const summary = await query({
    tool: "read-project-summary",
    arguments: { project: "oaklet-fixture" },
  });
  assert.equal(summary.isError, undefined);
  assert.ok(summary.structuredContent.elements.length > 0);
});

test("read-only discovery hides mutating tools and refuses their calls", async () => {
  const result = await query({ readOnly: true });
  assert.ok(result.tools.length > 0);
  assert.ok(result.tools.every((tool) => tool.annotations?.readOnlyHint === true));
  assert.ok(!result.tools.some((tool) => tool.name === "apply-semantic-layout"));

  const listed = await query({ readOnly: true, tool: "list-projects" });
  assert.equal(listed.structuredContent.projects[0].id, "oaklet-fixture");
  await assert.rejects(query({ readOnly: true, tool: "apply-semantic-layout" }), /not read-only/);
});

test("preserves MCP tool errors for unknown tools and invalid arguments", async () => {
  assert.equal((await query({ tool: "nonexistent" })).isError, true);
  assert.equal((await query({ tool: "read-element", arguments: {} })).isError, true);
});

test("an empty workspace remains queryable", async () => {
  const workspace = fileURLToPath(new URL("fixtures/no-model", import.meta.url));
  const result = await query({ tool: "list-projects" }, workspace);
  assert.notEqual(result.isError, true);
});

test("scattered files share the default project and resolve cross-directory references", async () => {
  const workspace = fileURLToPath(new URL("fixtures/scattered", import.meta.url));
  const result = await query({ tool: "list-projects" }, workspace);
  const projects = result.structuredContent.projects;
  assert.equal(projects.length, 1);
  assert.equal(projects[0].id, "default");
  assert.deepEqual(
    projects[0].sources.map((path) => relative(workspace, path).replaceAll("\\", "/")).sort(),
    ["docs/views.likec4", "services/api/model.c4", "web/model.c4"],
  );
  const element = await query(
    { tool: "read-element", arguments: { id: "web", project: "default" } },
    workspace,
  );
  assert.notEqual(element.isError, true);
  assert.equal(element.structuredContent.relationships.outgoing[0].target.id, "api");
});
