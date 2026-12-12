//! The self-contained brief one card starts with.

use std::path::Path;

use crate::store::{TaskStepStatus, TaskStepView, TaskView};
use crate::workspace::worktrees::Checkout;

use super::super::truncate_chars;

const MAX_BRIEF_CHARS: usize = 8_000;
const MAX_SUMMARY_CHARS: usize = 400;

/// The self-contained brief for one card: the plan, prior handoffs, and the
/// current worktree state. It deliberately carries no earlier transcript.
fn git_summary(worktree: &Checkout) -> String {
    let mut brief = String::new();
    let path = Path::new(&worktree.path);
    match crate::workspace::git::log_oneline(path, worktree.base_commit.as_deref(), 20) {
        Ok(commits) if !commits.is_empty() => {
            brief.push_str("Recent commits:\n");
            for commit in commits {
                brief.push_str(&format!("  {commit}\n"));
            }
        }
        Ok(_) => {}
        Err(error) => brief.push_str(&format!("Recent commits: unavailable ({error})\n")),
    }
    match crate::workspace::git::status_porcelain(path) {
        Ok(status) if status.is_empty() => brief.push_str("Worktree status: clean\n"),
        Ok(status) => {
            brief.push_str("Worktree status:\n");
            for line in status.lines().take(30) {
                brief.push_str(&format!("  {line}\n"));
            }
        }
        Err(error) => brief.push_str(&format!("Worktree status: unavailable ({error})\n")),
    }

    brief
}

pub(super) async fn card_brief(
    task: &TaskView,
    current: &TaskStepView,
    resume: bool,
    worktree: &Checkout,
) -> String {
    let checkout = worktree.clone();
    let summary = tauri::async_runtime::spawn_blocking(move || git_summary(&checkout))
        .await
        .unwrap_or_else(|error| format!("Worktree status: unavailable ({error})\n"));
    let render = |limit| render_card_brief(task, current, resume, worktree, &summary, limit);
    let mut brief = render(MAX_SUMMARY_CHARS);
    if brief.chars().count() > MAX_BRIEF_CHARS {
        brief = render(200);
    }
    if brief.chars().count() > MAX_BRIEF_CHARS {
        brief = render(80);
    }
    truncate_chars(&brief, MAX_BRIEF_CHARS)
}

fn render_card_brief(
    task: &TaskView,
    current: &TaskStepView,
    resume: bool,
    worktree: &Checkout,
    git_summary: &str,
    summary_limit: usize,
) -> String {
    let mut brief = String::new();
    brief.push_str("You are executing one card in a queued task. Work only on the current card and leave later and completed cards untouched.\n\n");
    brief.push_str(&format!(
        "Task: {}\nObjective: {}\nChanges: {}\n\n",
        task.title, task.objective, task.changes
    ));
    brief.push_str(&format!(
        "\nCurrent card {:02}: {}\n  Outcome: {}\n",
        current.number, current.title, current.outcome
    ));
    if !current.files.is_empty() {
        brief.push_str(&format!("  Files: {}\n", current.files.join(", ")));
    }
    if !current.depends_on.is_empty() {
        brief.push_str(&format!(
            "  Depends on: {}\n",
            current
                .depends_on
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    brief.push_str(&format!("  Verification: {}\n", current.verification));
    brief.push_str(&format!("  Attempt: {}\n", current.attempt.max(1)));
    if let Some(note) = current.note.as_deref().filter(|note| !note.is_empty()) {
        brief.push_str(&format!("  Previous note: {note}\n"));
    }
    if resume {
        brief.push_str("  This is a retry of the same card. Inspect existing changes first and leave completed cards untouched.\n");
    }

    brief.push_str("\nWorktree: ");
    match task.branch.as_deref().or(worktree.branch.as_deref()) {
        Some(branch) => brief.push_str(&format!("branch {branch}")),
        None => brief.push_str("unknown branch"),
    }
    if let Some(base) = worktree.base_commit.as_deref() {
        brief.push_str(&format!(", base {}", short_sha(base)));
    }
    brief.push('\n');

    brief.push_str(git_summary);

    brief.push_str(
        "\nRules:\n\
         - Work only on the current card. Leave later and completed cards untouched.\n\
         - Call task_step(started) before working. Once verification passes, call task_step(done, summary=..., commit_subject=...).\n\
         - Use summary to explain what changed, how you verified it, and what the next card needs to know. Keep it within 800 characters.\n\
         - Use commit_subject to describe the feature or fix delivered by this card in one line. Follow the repository's commit conventions and keep it within 100 characters. Omit the task title, step number, and verification details.\n\
         - Handle and verify every Card steer before completing the card. In steer_results, report how you handled and verified each steer by number. If any cannot be completed, call task_step(failed, note).\n\
         - done automatically stages and commits the current worktree. Do not run git commit yourself.\n\
         - End the turn after done. The next card starts automatically.\n\
         - If this is the final card, summarize the whole task in one paragraph after done.\n\
         - Make all changes in the current worktree. Do not create or switch worktrees.\n\
         - If the card requires an architecture change or the plan has a problem, call task_step(failed, note), stop, and explain the blocker.\n",
    );
    brief.push_str(&format!("\nPlan ({} cards):\n", task.steps.len()));
    for step in &task.steps {
        let marker = if step.number == current.number {
            " [current]"
        } else if step.status == TaskStepStatus::Done {
            " [done]"
        } else {
            ""
        };
        brief.push_str(&format!("{:02}{marker} {}\n", step.number, step.title));
        if step.status == TaskStepStatus::Done {
            let summary = step
                .summary
                .as_deref()
                .map(str::trim)
                .filter(|summary| !summary.is_empty())
                .map(|summary| truncate_chars(summary, summary_limit))
                .unwrap_or_else(|| step.title.clone());
            let commit = step
                .commit_sha
                .as_deref()
                .map(|sha| format!(" (commit {})", short_sha(sha)))
                .unwrap_or_default();
            brief.push_str(&format!("    — {summary}{commit}\n"));
        }
    }
    brief
}

fn short_sha(sha: &str) -> String {
    sha.chars().take(7).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::NewTask;

    use crate::tasks::test_support::{head_sha, initialized_repository, two_card_plan};
    use crate::tools::test_support::temp_root;

    #[tokio::test]
    async fn card_brief_describes_only_the_current_card_and_prior_handoffs() {
        let root = temp_root("task-card-brief");
        initialized_repository(&root);
        let base = head_sha(&root);
        let store = crate::store::Store::in_memory().unwrap();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: root.to_string_lossy().into_owned(),
                source_session_id: None,
                title: "Ship the queue".into(),
                plan: two_card_plan(),
                created_at: 1,
            })
            .unwrap();
        store
            .claim_task(&root.to_string_lossy(), &task.id, 2)
            .unwrap();
        store.claim_step(&task.id, 1, 3).unwrap();
        store
            .finish_task_step(
                &task.id,
                1,
                Some("abcdef0123456789"),
                None,
                "The first card changed the store.",
                4,
            )
            .unwrap();
        store.claim_step(&task.id, 2, 5).unwrap();
        store
            .fail_task_step(&task.id, 2, Some("Compiler failed"), 6)
            .unwrap();
        store.claim_step(&task.id, 2, 7).unwrap();
        store
            .fail_task_step(&task.id, 2, Some("Compiler failed again"), 8)
            .unwrap();
        let task = store.task_by_id(&task.id).unwrap().unwrap();
        let checkout = Checkout {
            path: root.to_string_lossy().into_owned(),
            source: root.to_string_lossy().into_owned(),
            common_dir: root.join(".git").to_string_lossy().into_owned(),
            branch: Some("main".into()),
            base_commit: Some(base),
        };
        let brief = card_brief(&task, &task.steps[1], true, &checkout).await;

        assert!(brief.contains("02 [current] Second"), "{brief}");
        assert!(brief.contains("Outcome: Second works"), "{brief}");
        assert!(brief.contains("Files: src/second.rs"), "{brief}");
        assert!(brief.contains("Depends on: 1"), "{brief}");
        assert!(brief.contains("Verification: pnpm test"), "{brief}");
        assert!(
            brief.contains("The first card changed the store."),
            "{brief}"
        );
        assert!(brief.contains("(commit abcdef0)"), "{brief}");
        assert!(brief.contains("Attempt: 2"), "{brief}");
        assert!(
            brief.contains("Previous note: Compiler failed again"),
            "{brief}"
        );
        assert!(!brief.contains("Outcome: First works"), "{brief}");
        assert!(brief.contains("commit_subject=..."), "{brief}");
        assert!(brief.contains("Do not run git commit yourself"), "{brief}");

        let mut task = task;
        let template = task.steps[1].clone();
        let title = "An implementation step ".repeat(12);
        task.steps.extend((3..=40).map(|number| TaskStepView {
            number,
            title: format!("{title}{number}"),
            ..template.clone()
        }));
        let brief = card_brief(&task, &task.steps[1], true, &checkout).await;
        assert!(brief.ends_with('…'));
        assert!(brief.contains("Verification: pnpm test"));
        assert!(brief.contains("commit_subject=..."));
        assert!(brief.contains("The first card changed the store."));
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn card_brief_falls_back_to_the_title_for_a_done_card_without_a_summary() {
        let root = temp_root("task-card-brief-legacy");
        initialized_repository(&root);
        let store = crate::store::Store::in_memory().unwrap();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: root.to_string_lossy().into_owned(),
                source_session_id: None,
                title: "Ship the queue".into(),
                plan: two_card_plan(),
                created_at: 1,
            })
            .unwrap();
        store
            .claim_task(&root.to_string_lossy(), &task.id, 2)
            .unwrap();
        store.claim_step(&task.id, 1, 3).unwrap();
        store
            .finish_task_step(&task.id, 1, Some("abcdef0123456789"), None, "First done", 4)
            .unwrap();
        let mut task = store.task_by_id(&task.id).unwrap().unwrap();
        task.steps[0].summary = None;
        let checkout = Checkout {
            path: root.to_string_lossy().into_owned(),
            source: root.to_string_lossy().into_owned(),
            common_dir: root.join(".git").to_string_lossy().into_owned(),
            branch: Some("main".into()),
            base_commit: None,
        };
        let brief = card_brief(&task, &task.steps[1], false, &checkout).await;
        assert!(brief.contains("01 [done] First"), "{brief}");
        assert!(brief.contains("— First (commit abcdef0)"), "{brief}");
        std::fs::remove_dir_all(root).ok();
    }
}
