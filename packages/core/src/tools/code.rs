//! Code exploration and extraction tools.
//!
//! `explore_context` answers with text search, ranked behavior candidates and
//! tree-sitter outlines; `code_extract_function` rewrites a Rust function with
//! tree-sitter. Neither needs a language server.

mod explore;
pub(super) mod extract;

pub(super) use explore::ExploreContext;

use super::ToolError;

fn failure(error: impl std::fmt::Display) -> ToolError {
    ToolError::Failed(error.to_string())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::tools::Tool;
    use crate::tools::test_support::context;

    #[tokio::test]
    async fn explore_ranks_behavior_with_scope_and_fresh_source() {
        let (ctx, root, _owner) = context("explore-behavior");
        let source = concat!(
            "// Keep pending work until the timer fires.\n",
            "export function retryAfterTimeout() { return scheduleWork(); }\n",
            "export function getTimeout() { return 30; }\n",
        );
        std::fs::create_dir(root.join("queue")).unwrap();
        std::fs::write(root.join("queue/worker.ts"), source).unwrap();
        std::fs::write(root.join(".gitignore"), "ignored.ts\n").unwrap();
        std::fs::write(root.join("ignored.ts"), source).unwrap();
        std::fs::write(
            root.join("unrelated.rs"),
            "fn pending_work_timer_timeout() {}\n",
        )
        .unwrap();

        let tool = ExploreContext;
        let args = json!({"query": "Where is pending work kept until a timer fires after a timeout?",
            "include": "*.ts", "limit": 1});
        let result = tool.execute(&ctx, args.clone()).await.unwrap();
        assert!(
            result.text.contains("Candidate queue/worker.ts:2:17"),
            "{}",
            result.text
        );
        assert!(result.text.contains("L1 | // Keep pending work"));
        assert_eq!(result.text.matches("\nCandidate ").count(), 1);
        assert!(result.diffs.is_empty());

        let mut scoped = args.clone();
        scoped["intent"] = json!("candidates");
        scoped["path"] = json!("queue");
        let result = tool.execute(&ctx, scoped).await.unwrap();
        assert!(result.text.contains("Candidate queue/worker.ts:2:17"));

        std::fs::write(root.join("queue/worker.ts"), format!("\n{source}")).unwrap();
        let result = tool.execute(&ctx, args).await.unwrap();
        assert!(result.text.contains("Candidate queue/worker.ts:3:17"));

        let ignored = tool
            .execute(
                &ctx,
                json!({"query": "Where is pending work kept until the timer fires?",
            "include": "ignored.ts"}),
            )
            .await
            .unwrap();
        assert!(ignored.text.starts_with("No code candidates matched"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn explore_searches_text_and_lists_file_declarations() {
        let (ctx, root, _owner) = context("explore-text");
        std::fs::write(
            root.join("source.ts"),
            "const old_name = 1;\nconst old_name_backup = 2;\n",
        )
        .unwrap();
        let tool = ExploreContext;

        let content = tool
            .execute(&ctx, json!({"query": "old_name"}))
            .await
            .unwrap();
        assert!(content.text.contains("old_name_backup"), "{}", content.text);

        let counted = tool
            .execute(&ctx, json!({"query": "old_name", "mode": "count"}))
            .await
            .unwrap();
        assert!(counted.text.contains("source.ts"), "{}", counted.text);

        let files = tool
            .execute(&ctx, json!({"query": "old_name_backup", "mode": "files"}))
            .await
            .unwrap();
        assert!(files.text.contains("source.ts"), "{}", files.text);

        let outline = tool
            .execute(&ctx, json!({"path": "source.ts"}))
            .await
            .unwrap();
        assert!(
            outline.text.contains("Outline of source.ts"),
            "{}",
            outline.text
        );

        let directory = tool.execute(&ctx, json!({"path": "."})).await.unwrap_err();
        assert!(
            directory.to_string().contains("Supply a query"),
            "{directory}"
        );

        let unknown = tool
            .execute(&ctx, json!({"query": "old_name", "references": true}))
            .await
            .unwrap_err();
        assert!(unknown.to_string().contains("unknown field"), "{unknown}");
        std::fs::remove_dir_all(root).unwrap();
    }
}
