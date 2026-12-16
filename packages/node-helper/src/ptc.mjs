import { readSync, writeFileSync } from "node:fs";
import variant from "@jitl/quickjs-singlefile-mjs-release-sync";
import { newQuickJSWASMModuleFromVariant, Scope } from "quickjs-emscripten-core";

const maxFrame = 192 * 1024;
// Leave room in the frame for the JSON envelope around the encoded output.
const maxOutput = maxFrame - 64;
const input = Buffer.alloc(maxFrame);
let buffered = 0;

function receive() {
  while (true) {
    const newline = input.subarray(0, buffered).indexOf(10);
    if (newline >= 0) {
      const line = input.toString("utf8", 0, newline);
      input.copyWithin(0, newline + 1, buffered);
      buffered -= newline + 1;
      return line;
    }
    if (buffered === input.length) throw new Error("Oversized host message.");
    const read = readSync(0, input, buffered, input.length - buffered);
    if (!read) throw new Error("Host closed the tool connection.");
    buffered += read;
  }
}

function send(message) {
  const frame = `${JSON.stringify(message)}\n`;
  if (Buffer.byteLength(frame) > maxFrame) throw new Error("Oversized worker message.");
  writeFileSync(1, frame);
}

// Only the interpreter receives the program text. The Node process owns the pipe.
const bootstrap = String.raw`(async (call, request) => {
  const { code, bindings } = JSON.parse(request);
  const parse = JSON.parse;
  const stringify = JSON.stringify;
  const tools = Object.create(null);
  for (const name of bindings) {
    tools[name] = async (args) => {
      const result = parse(call(name, stringify(args ?? {})));
      if (!result.ok) throw new Error(result.output);
      return result.output;
    };
  }
  Object.freeze(tools);
  const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
  const value = await new AsyncFunction("tools", '"use strict";\n' + code)(tools);
  return stringify(typeof value === "string" ? value : stringify(value) ?? "");
})`;

try {
  const request = receive();
  const runtime = (await newQuickJSWASMModuleFromVariant(variant)).newRuntime();
  const deadline = performance.now() + 16_000;
  runtime.setMemoryLimit(16 * 1024 * 1024);
  runtime.setMaxStackSize(256 * 1024);
  runtime.setInterruptHandler(() => performance.now() >= deadline);

  const output = Scope.withScope((scope) => {
    scope.manage(runtime);
    const vm = scope.manage(runtime.newContext());
    const bridge = scope.manage(
      vm.newFunction("callTool", (name, args) => {
        const encoded = vm.getString(args);
        if (Buffer.byteLength(encoded) > 24 * 1024)
          throw new Error("Tool arguments exceed 24 KiB.");
        send({ kind: "call", name: vm.getString(name), args: JSON.parse(encoded) });
        return vm.newString(receive());
      }),
    );
    const evaluate = scope.manage(vm.unwrapResult(vm.evalCode(bootstrap)));
    const input = scope.manage(vm.newString(request));
    const result = scope.manage(
      vm.unwrapResult(vm.callFunction(evaluate, vm.undefined, bridge, input)),
    );
    while (true) {
      const state = vm.getPromiseState(result);
      if (state.type === "fulfilled") {
        const value = vm.getString(scope.manage(state.value));
        if (Buffer.byteLength(value) > maxOutput)
          throw new Error("Program output exceeds the 192 KiB limit.");
        return JSON.parse(value);
      }
      if (state.type === "rejected") throw vm.unwrapResult(state);
      if (!runtime.hasPendingJob()) throw new Error("Program is waiting on an unresolved promise.");
      vm.unwrapResult(runtime.executePendingJobs(1));
    }
  });
  send({ kind: "done", output });
} catch (error) {
  send({ kind: "error", message: `run_code: ${String(error?.message ?? error).slice(0, 1000)}` });
}
