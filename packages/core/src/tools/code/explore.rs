mod candidates;

use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::tools::outline::FileOutline;
use crate::tools::search::{self, GrepArgs, GrepMode};
use crate::tools::{Tool, ToolAccess, ToolContext, ToolError, ToolOutput, parse_args};

pub(in crate::tools) struct ExploreContext;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Intent {
    Candidates,
    /// Models sometimes put a text mode here; treat it as one.
    Content,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    query: Option<String>,
    path: Option<String>,
    include: Option<String>,
    mode: Option<GrepMode>,
    intent: Option<Intent>,
    limit: Option<usize>,
}

impl Tool for ExploreContext {
    fn name(&self) -> &str {
        "explore_context"
    }

    fn description(&self) -> &'static str {
        "Search code by text or by the behavior it implements. Set mode for plain text, a regular expression, unique matching files, or per-file counts. Use intent=candidates when you only know the behavior. A file path alone lists its declarations."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "minLength": 1, "description": "Plain text or a regular expression with mode. With intent=candidates, describe the behavior instead, for example where a printer writes its output."},
                "path": {"type": "string", "description": "File or directory scope. A file alone lists its declarations."},
                "include": {"type": "string", "description": "Filter searched paths by glob (e.g. *.rs)."},
                "mode": {"type": "string", "enum": ["content", "files", "count"], "description": "Text results: content ranks file cards with defining lines first, files lists unique matching paths, count reports matches per file. Defaults to content when query is present."},
                "intent": {"type": "string", "enum": ["candidates"], "description": "Use candidates for a plain-language behavior description. Use mode for exact text or regular expressions."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 500, "description": "Maximum preview locations. Behavior searches show 8 by default and cap at 12."}
            },
            "additionalProperties": false
        })
    }

    fn guidance(&self) -> &'static str {
        "Prefer explore_context over shell grep or rg. Use mode=content for an exact string or regex, mode=files to list matching files, and intent=candidates when you only know the behavior. A file path alone lists declarations; read the file before changing it."
    }

    fn summary(&self, args: &Value) -> String {
        if let Some(query) = args["query"].as_str() {
            return query.into();
        }
        args["path"].as_str().unwrap_or_default().into()
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::ReadOnly
    }

    fn is_concurrency_safe(&self) -> bool {
        true
    }

    fn timeout(&self) -> Option<Duration> {
        Some(search::SEARCH_TIMEOUT * 2 + Duration::from_secs(5))
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: Value,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move { self.run(ctx, parse_args(args)?).await.map(ToolOutput::text) })
    }
}

impl ExploreContext {
    async fn run(&self, ctx: &ToolContext, args: Args) -> Result<String, ToolError> {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        // A text mode wins over intent: models mix the two, and the regex is
        // unambiguous evidence of what they want.
        let text_mode = match (args.mode, args.intent) {
            (Some(mode), _) => Some(mode),
            (None, Some(Intent::Content)) => Some(GrepMode::Content),
            _ => None,
        };
        if let Some(mode) = text_mode {
            return text_search(ctx, args, mode).await;
        }
        if matches!(args.intent, Some(Intent::Candidates)) {
            return candidates::search(ctx, args).await;
        }
        if let Some(query) = &args.query {
            // A question is a behavior request; a single term is an exact search.
            if query.split_whitespace().nth(1).is_some() {
                return candidates::search(ctx, args).await;
            }
            return text_search(ctx, args, GrepMode::Content).await;
        }
        let path = args.path.ok_or_else(|| {
            ToolError::InvalidArguments("Supply a query, a mode, or a source file path.".into())
        })?;
        if !ctx.workspace.resolve(&path)?.is_file() {
            return Err(ToolError::InvalidArguments(
                "Supply a query to search a directory, or pass a source file to list its declarations."
                    .into(),
            ));
        }
        let outline = FileOutline.execute(ctx, json!({"path": path})).await?;
        Ok(outline.text)
    }
}

async fn text_search(ctx: &ToolContext, args: Args, mode: GrepMode) -> Result<String, ToolError> {
    let pattern = args
        .query
        .ok_or_else(|| ToolError::InvalidArguments("Text mode requires a query.".into()))?;
    search::grep(
        ctx,
        GrepArgs {
            pattern,
            path: args.path,
            include: args.include,
            mode,
            whole_identifier: false,
            limit: args.limit,
        },
    )
    .await
}
