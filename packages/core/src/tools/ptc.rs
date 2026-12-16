use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};

use super::{
    RegisteredCall, Tool, ToolAccess, ToolContext, ToolError, ToolOutcome, ToolOutput, parse_args,
};

const BINDINGS: [&str; 3] = ["glob", "grep", "read_file"];
const MAX_CALLS: usize = 24;
const MAX_CODE_BYTES: usize = 24 * 1024;
const MAX_FRAME_BYTES: usize = 192 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);

pub(super) struct RunCode {
    node: PathBuf,
    worker: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    code: String,
    description: String,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum WorkerMessage {
    Call { name: String, args: Value },
    Done { output: String },
    Error { message: String },
}

impl RunCode {
    pub(super) fn from_helper(node: &Path, helper: &Path) -> Option<Self> {
        let worker = helper.join("src/ptc.mjs");
        worker.is_file().then(|| Self {
            node: node.to_path_buf(),
            worker,
        })
    }

    async fn run(
        &self,
        ctx: &ToolContext,
        args: Args,
        call: RegisteredCall<'_>,
    ) -> Result<ToolOutput, ToolError> {
        if args.code.trim().is_empty() || args.code.len() > MAX_CODE_BYTES {
            return Err(ToolError::InvalidArguments(
                "Provide JavaScript code up to 24 KiB.".into(),
            ));
        }
        if args.description.trim().is_empty() || args.description.len() > 256 {
            return Err(ToolError::InvalidArguments(
                "Provide a description up to 256 bytes.".into(),
            ));
        }
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let mut child = crate::shared::launcher::async_command(&self.node)
            .arg("--max-old-space-size=64")
            .arg(&self.worker)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| ToolError::Failed(format!("Could not start run_code: {error}")))?;
        let stdin = child.stdin.take().expect("piped worker stdin");
        let stdout = child.stdout.take().expect("piped worker stdout");
        let result = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
            result = tokio::time::timeout(TIMEOUT, exchange(ctx, args.code, call, stdin, stdout)) => {
                result.unwrap_or(Err(ToolError::Timeout(TIMEOUT)))
            }
        };
        let _ = child.kill().await;
        result
    }
}

impl Tool for RunCode {
    fn name(&self) -> &str {
        "run_code"
    }

    fn description(&self) -> &str {
        "Run JavaScript to combine workspace searches and file reads in one call. The tools object exposes glob, grep, and read_file using the same arguments as the native tools. Each returns bounded text or throws on failure. Use the bindings from an async function body and return only the selected text or JSON. Each run starts fresh, with at most 24 tool calls and 15 seconds."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "description": {"type": "string", "description": "Short summary of the reads to perform."},
                "code": {"type": "string", "description": "JavaScript async function body, e.g. return (await tools.grep({pattern: 'TODO', mode: 'files'})).split('\\n').slice(0, 5);"}
            },
            "required": ["description", "code"],
            "additionalProperties": false
        })
    }

    fn summary(&self, args: &Value) -> String {
        args["description"]
            .as_str()
            .unwrap_or_default()
            .chars()
            .take(128)
            .collect()
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::ReadOnly
    }

    fn execute<'a>(
        &'a self,
        _ctx: &'a ToolContext,
        _args: Value,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async {
            Err(ToolError::Failed(
                "run_code requires the tool registry.".into(),
            ))
        })
    }

    fn execute_registered<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: Value,
        call: RegisteredCall<'a>,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move { self.run(ctx, parse_args(args)?, call).await })
    }
}

async fn exchange(
    ctx: &ToolContext,
    code: String,
    mut call: RegisteredCall<'_>,
    mut stdin: ChildStdin,
    stdout: ChildStdout,
) -> Result<ToolOutput, ToolError> {
    let visible = call.registry.visible_names();
    let bindings: Vec<_> = BINDINGS
        .into_iter()
        .filter(|name| visible.iter().any(|item| item == name))
        .collect();
    send(&mut stdin, json!({"code": code, "bindings": bindings})).await?;
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    let mut count = 0;
    loop {
        line.clear();
        (&mut reader)
            .take((MAX_FRAME_BYTES + 1) as u64)
            .read_until(b'\n', &mut line)
            .await
            .map_err(protocol_error)?;
        if line.len() > MAX_FRAME_BYTES || !line.ends_with(b"\n") {
            return Err(protocol_error("missing or oversized worker message"));
        }
        match serde_json::from_slice(&line).map_err(protocol_error)? {
            WorkerMessage::Done { output } => return Ok(ToolOutput::text(output)),
            WorkerMessage::Error { message } => return Err(ToolError::Failed(message)),
            WorkerMessage::Call { name, args } => {
                count += 1;
                if count > MAX_CALLS {
                    return Err(ToolError::Failed(
                        "run_code exceeded its limit of 24 tool calls.".into(),
                    ));
                }
                let outcome = if !bindings.contains(&name.as_str()) {
                    ToolOutcome::failure(format!("Tool `{name}` is not available inside run_code."))
                } else {
                    dispatch(ctx, &mut call, &name, args, count).await
                };
                send(
                    &mut stdin,
                    json!({"ok": outcome.ok, "output": outcome.output}),
                )
                .await?;
            }
        }
    }
}

async fn dispatch(
    ctx: &ToolContext,
    call: &mut RegisteredCall<'_>,
    name: &str,
    args: Value,
    count: usize,
) -> ToolOutcome {
    let touched = match (name, args["path"].as_str()) {
        ("read_file", Some(path)) => ctx.workspace.resolve(path).ok(),
        _ => None,
    };
    let id = format!("{}:ptc:{count}", call.id);
    let outcome = call
        .registry
        .execute_call(
            ctx,
            name,
            args,
            RegisteredCall {
                registry: call.registry,
                approver: call.approver,
                id: &id,
                instruction_touches: call.instruction_touches,
                nested: true,
            },
        )
        .await;
    if outcome.ok {
        call.instruction_touches.extend(touched);
    }
    outcome
}

async fn send(stdin: &mut ChildStdin, message: Value) -> Result<(), ToolError> {
    let mut encoded = serde_json::to_vec(&message).map_err(protocol_error)?;
    encoded.push(b'\n');
    if encoded.len() > MAX_FRAME_BYTES {
        return Err(protocol_error("oversized host message"));
    }
    stdin.write_all(&encoded).await.map_err(protocol_error)
}

fn protocol_error(error: impl std::fmt::Display) -> ToolError {
    ToolError::Failed(format!("run_code worker protocol error: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::test_support::{Allow, context, temp_root};
    use crate::tools::{Access, ProcessOutcome, ToolRegistry};

    fn registry() -> ToolRegistry {
        let helper = Path::new(env!("CARGO_MANIFEST_DIR")).join("../architecture-helper/dist");
        let node = crate::workspace::architecture::run_node().expect("Node runtime for PTC tests");
        let tool =
            RunCode::from_helper(&node, &helper).expect("build the architecture helper first");
        let mut registry = ToolRegistry::new();
        assert!(registry.get("run_code").is_none());
        registry.push(Box::new(tool));
        registry.set_access(Access::locked_read_only());
        registry
    }

    fn program(code: &str) -> Value {
        json!({"description": "Check workspace notes", "code": code})
    }

    #[tokio::test]
    async fn selects_output_from_native_calls_and_tracks_reads() {
        let registry = registry();
        let (ctx, root, _cancel) = context("ptc-read");
        std::fs::write(
            root.join("notes.md"),
            format!("alpha\ninternal\n{}\n", "x".repeat(16_000)),
        )
        .unwrap();
        let mut touched = Vec::new();
        let outcome = registry
            .execute_with_touches(
                &ctx,
                &Allow,
                "run_code",
                "test",
                program(
                    r#"
                const paths = await tools.grep({pattern: "alpha", mode: "files"});
                if (!paths.includes("notes.md")) throw new Error(paths);
                const text = await tools.read_file({path: "notes.md"});
                    return text.includes("internal") && text.includes("[truncated]")
                        ? { matched: "alpha" } : null;
            "#,
                ),
                &mut touched,
            )
            .await;
        assert!(outcome.ok, "{}", outcome.output);
        assert_eq!(outcome.output, r#"{"matched":"alpha"}"#);
        assert_eq!(touched, [root.join("notes.md")]);
        assert!(!ctx.spill_root.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn confines_bindings_and_file_reads() {
        let mut registry = registry();
        registry.set_pruned(["glob".to_owned()]);
        let (mut ctx, root, _cancel) = context("ptc-boundaries");
        let outside = temp_root("ptc-outside");
        ctx.spill_root = outside.clone();
        let path = outside.join("notes.md");
        std::fs::write(&path, "outside").unwrap();
        let path_literal = serde_json::to_string(&path).unwrap();
        let code = format!(
            r#"
            if (typeof process !== "undefined" || typeof fetch !== "undefined") throw new Error("host API");
            if (Object.keys(tools).join(",") !== "grep,read_file") throw new Error("wrong bindings");
            try {{ await import("node:fs"); }} catch {{
                return await tools.read_file({{path: {path_literal}}});
            }}
            throw new Error("host import");
        "#
        );
        let outcome = registry
            .execute(&ctx, &Allow, "run_code", "test", program(&code))
            .await;
        assert!(!outcome.ok);
        assert!(
            outcome.output.contains("outside the workspace"),
            "{}",
            outcome.output
        );
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[tokio::test]
    async fn returns_large_output_for_the_tool_output_pipeline() {
        let registry = registry();
        let (ctx, root, _cancel) = context("ptc-output");
        // 6,000 characters are under the tool-output threshold but over 12 KiB
        // as UTF-8, so the worker must not apply its own byte cap.
        let outcome = registry
            .execute(
                &ctx,
                &Allow,
                "run_code",
                "wide",
                program(r#"return "日".repeat(6000);"#),
            )
            .await;
        assert!(outcome.ok, "{}", outcome.output);
        assert_eq!(outcome.output, "日".repeat(6_000));

        // Longer outputs are spilled by the registry instead of failing the program.
        let outcome = registry
            .execute(
                &ctx,
                &Allow,
                "run_code",
                "long",
                program(r#"return "x".repeat(20000);"#),
            )
            .await;
        assert!(outcome.ok, "{}", outcome.output);
        let path = crate::tools::spill_pointer(&outcome.output).expect("spill pointer");
        assert_eq!(std::fs::read_to_string(path).unwrap(), "x".repeat(20_000));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn caps_subcalls_and_cancels_a_running_program() {
        let registry = registry();
        let (ctx, root, cancel) = context("ptc-cancel");
        let over_budget = registry
            .execute(
                &ctx,
                &Allow,
                "run_code",
                "budget",
                program(
                    r#"for (let i = 0; i < 25; i++) { try { await tools.glob({}); } catch {} }"#,
                ),
            )
            .await;
        assert!(!over_budget.ok);
        assert!(
            over_budget.output.contains("24 tool calls"),
            "{}",
            over_budget.output
        );

        let (outcome, ()) = tokio::join!(
            registry.execute(
                &ctx,
                &Allow,
                "run_code",
                "cancel",
                program("while (true) {}")
            ),
            async {
                tokio::time::sleep(Duration::from_millis(400)).await;
                cancel.cancel();
            },
        );
        assert_eq!(outcome.outcome, Some(ProcessOutcome::Cancelled));
        std::fs::remove_dir_all(root).unwrap();
    }
}
