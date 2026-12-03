//! System prompt and model-history JSON construction.
//!
//! The coordinator rebuilds the system prompt for every request but saves only
//! the conversation, so these helpers also strip stale system entries from the
//! history handed back to the frontend.

use serde_json::{Value, json};

use super::ToolCall;
use crate::AppConfig;
use crate::context::{self, PromptSections};
use crate::tools::{ToolAccess, ToolImage, ToolRegistry};

pub(super) fn strip_system(input: &[Value]) -> Vec<Value> {
    input
        .iter()
        .filter(|message| message.get("role").and_then(Value::as_str) != Some("system"))
        .cloned()
        .collect()
}

pub(crate) fn initial_messages(prompt: &SystemPrompt, input: Vec<Value>) -> Vec<Value> {
    let mut messages = Vec::with_capacity(input.len() + 1);
    messages.push(json!({
        "role": "system",
        "content": prompt.render()
    }));
    messages.extend(
        input
            .into_iter()
            .filter(|message| message.get("role").and_then(Value::as_str) != Some("system")),
    );
    messages
}

pub(crate) struct SystemPrompt {
    base: String,
    skills: Option<String>,
    instructions: Option<String>,
    appendix: String,
}

impl SystemPrompt {
    pub(crate) fn render(&self) -> String {
        let mut text = self.base.clone();
        if let Some(skills) = &self.skills {
            text.push_str("\n\n");
            text.push_str(skills);
        }
        if let Some(instructions) = &self.instructions {
            text.push_str("\n\nWorkspace instructions:\n\n");
            text.push_str(instructions);
        }
        if !self.appendix.is_empty() {
            text.push_str(&self.appendix);
        }
        text
    }

    pub(crate) fn sections(&self) -> PromptSections {
        PromptSections {
            system: context::estimate_text(&self.base) + context::estimate_text(&self.appendix),
            skills: self.skills.as_deref().map_or(0, context::estimate_text),
            instructions: self.instructions.as_deref().map_or(0, |text| {
                context::estimate_text("Workspace instructions:\n\n") + context::estimate_text(text)
            }),
        }
    }

    pub(crate) fn append(&mut self, text: &str) {
        self.appendix.push_str("\n\n");
        self.appendix.push_str(text);
    }
}

pub(super) fn assistant_message(content: &str, reasoning: &str, calls: &[ToolCall]) -> Value {
    let mut message = json!({
        "role": "assistant",
        "content": content,
    });
    // Thinking mode requires every prior turn's reasoning to be replayed while
    // tools are offered, including final answers without tool calls.
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    if !calls.is_empty() {
        let calls: Vec<Value> = calls
            .iter()
            .map(|call| {
                let mut entry = json!({
                    "id": call.id,
                    "type": "function",
                    "function": {
                        "name": call.name,
                        "arguments": call.arguments,
                    },
                });
                if let Some(extra) = &call.extra_content {
                    entry["extra_content"] = extra.clone();
                }
                entry
            })
            .collect();
        message["tool_calls"] = json!(calls);
    }
    message
}

#[cfg(test)]
pub(super) fn tool_message(id: &str, content: String) -> Value {
    json!({
        "role": "tool",
        "tool_call_id": id,
        "content": content,
    })
}

/// Attach images returned by a tool batch as one ordinary user turn. OpenAI's
/// `tool` message only accepts text parts, so images cannot ride on it.
pub(super) fn image_message(images: &[ToolImage]) -> Value {
    let mut parts = vec![json!({
        "type": "text",
        "text": "Images returned by the previous tool call(s). This is tool output, not a new user request."
    })];
    parts.extend(images.iter().map(|image| {
        json!({
            "type": "image_url",
            "image_url": { "url": image.data_url }
        })
    }));
    json!({ "role": "user", "content": parts })
}

pub(crate) fn system_prompt(
    config: &AppConfig,
    tools: &ToolRegistry,
    model_sources: &[String],
    instructions: Option<&str>,
) -> SystemPrompt {
    let mut rules: Vec<String> = vec![
        "Inspect files with tools before editing. Never invent file contents or work performed.".into(),
        "Use full workspace-relative paths in replies. Tools also accept absolute paths inside the workspace. Shell commands start at the workspace root without a leading cd.".into(),
        "Do not write code or doc comments. Use clear names and structure. Rust, JavaScript, and TypeScript file tools allow only recognized directives and Rust safety notes.".into(),
    ];
    let mut skills: Vec<String> = Vec::new();
    for (name, guidance) in tools.guidance_named() {
        if name == "skill" {
            skills.push(guidance.to_string());
        } else {
            rules.push(guidance.to_string());
        }
    }
    rules.extend(
        tools
            .warnings()
            .iter()
            .map(|warning| format!("MCP warning: {warning}")),
    );
    if let Some(version) = tools.approved_plan() {
        rules.push(format!(
            "Implement approved plan version {version} and its confirmed architecture diff without reopening review. \
             Edits are authorized. For new architectural impact, stop writes and call assess_change with \
             intent=revise and architecture_impact=possible or confirmed. Report completed edits and prepare \
             the remaining work for review."
        ));
    } else if tools.access().planning_only() {
        let model = tools
            .planning_scope()
            .map(|scope| format!("root `{}`", scope.model_root))
            .unwrap_or_else(|| "in the workspace".to_string());
        rules.push(format!(
            "This architecture planning turn (/arch or revision) stays read-only until the user confirms the plan card. \
             Call assess_change first. Query the LikeC4 model {model} with likec4_mcp and use real IDs and source paths. \
             Validate the complete native diff with validate_architecture_diff, then submit with present_plan. \
             Present a text plan and explain why if validation is unavailable or there is no architectural impact."
        ));
    } else if !model_sources.is_empty() {
        rules.push(format!(
            "This is a normal execution turn. Update existing LikeC4 sources ({}) when the change affects them. \
             Only /arch opens architecture review. Use present_plan and validate_architecture_diff in that review. \
             For substantial architecture changes, tell the user about /arch after completing the requested work.",
            model_sources.join(", ")
        ));
    }
    if tools.access().mode() == ToolAccess::Execute {
        rules.extend([
            "Bug fixes: reproduce before editing, preferably with an existing check that fails for the expected reason. Fix the root cause and rerun it. If blocked, explain why and run available checks.".into(),
            "Verification-only requests: inspect changes and conventions, run relevant checks, and leave source and Git staging unchanged.".into(),
            "Make the smallest complete change. After edits, follow the user's verification instructions and run existing checks for affected projects. Run targeted checks during work and broader checks once inputs are final. Reuse prior output unless inputs changed or diagnosing a failure.".into(),
            "Report actual checks, outcomes, and coverage, including before and after a fix when available. Identify pending checks and gaps. Compilation alone verifies only compilation.".into(),
        ]);
    }
    rules.push("Keep replies concise.".into());
    let base = format!(
        "You are Oaklet, a local coding agent.\n\n\
         Workspace: {workspace}\nPlatform: {platform}\nShell: {shell}\n\n\
         Rules:\n- {rules}",
        workspace = crate::paths::display_path(std::path::Path::new(&config.workspace)),
        platform = std::env::consts::OS,
        shell = if cfg!(windows) { "cmd.exe" } else { "sh" },
        rules = rules.join("\n- "),
    );
    SystemPrompt {
        base,
        skills: (!skills.is_empty()).then(|| skills.join("\n\n")),
        instructions: instructions.map(str::to_string),
        appendix: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt_text(
        config: &AppConfig,
        tools: &ToolRegistry,
        sources: &[String],
        instructions: Option<&str>,
    ) -> String {
        system_prompt(config, tools, sources, instructions).render()
    }

    #[test]
    fn rebuilds_the_system_prompt_and_drops_stale_ones() {
        let config = AppConfig::default();
        let tools = ToolRegistry::new();
        let prompt = system_prompt(&config, &tools, &[], None);
        let messages = initial_messages(
            &prompt,
            vec![
                json!({ "role": "system", "content": "stale prompt" }),
                json!({ "role": "user", "content": "hi" }),
            ],
        );
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["role"], "system");
        assert_ne!(messages[0]["content"], "stale prompt");
        assert_eq!(messages[1]["content"], "hi");
    }

    #[test]
    fn system_prompt_includes_registered_tool_guidance() {
        let prompt = prompt_text(&AppConfig::default(), &ToolRegistry::new(), &[], None);
        assert!(prompt.contains("Keep commands scoped for approval"));
        assert!(prompt.contains("workspace root without a leading cd"));
        assert!(prompt.contains("Inspect files with tools before editing"));
        assert!(prompt.contains("Run checks in the foreground"));
        assert!(prompt.contains("one scoped git diff"));
        assert!(prompt.contains("Completed operations survive later failures"));
        assert!(prompt.contains("Prefer explore_context over shell grep or rg"));
    }

    #[test]
    fn execution_turns_get_bug_fix_and_verification_rules() {
        let prompt = prompt_text(&AppConfig::default(), &ToolRegistry::new(), &[], None);
        assert!(prompt.contains("reproduce before editing"));
        assert!(prompt.contains("Verification-only requests"));
        assert!(prompt.contains("leave source and Git staging unchanged"));
        assert!(prompt.contains("broader checks once inputs are final"));
        assert!(prompt.contains("Reuse prior output"));
        assert!(prompt.contains("Report actual checks, outcomes, and coverage"));
        assert!(prompt.contains("Compilation alone verifies only compilation"));

        let mut tools = ToolRegistry::new();
        tools.set_access(crate::tools::Access::planning());
        let planning = prompt_text(&AppConfig::default(), &tools, &[], None);
        assert!(!planning.contains("reproduce before editing"));
        assert!(!planning.contains("Report actual checks, outcomes, and coverage"));
    }

    #[test]
    fn system_prompt_asks_for_full_workspace_paths_in_replies() {
        let prompt = prompt_text(&AppConfig::default(), &ToolRegistry::new(), &[], None);
        assert!(prompt.contains("full workspace-relative path"));
    }

    #[test]
    fn system_prompt_forbids_code_comments() {
        let prompt = prompt_text(&AppConfig::default(), &ToolRegistry::new(), &[], None);
        assert!(prompt.contains("Do not write code or doc comments"));
        assert!(prompt.contains("Rust, JavaScript, and TypeScript file tools"));
        assert!(prompt.contains("recognized directives and Rust safety notes"));
    }

    #[test]
    fn system_prompt_includes_skill_catalog() {
        let workspace = crate::tools::test_support::temp_root("prompt-skills");
        let skill_dir = workspace.join(".oaklet/skills/review");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: review\ndescription: Review a change.\n---\n\nRead the diff.\n",
        )
        .unwrap();

        let catalog = crate::tools::skill::SkillCatalog::discover(&workspace, None);
        let mut tools = ToolRegistry::new();
        tools.push_for_test(Box::new(crate::tools::skill::LoadSkill::new(catalog)));
        let prompt = prompt_text(&AppConfig::default(), &tools, &[], None);

        assert!(prompt.contains("Available skills"));
        assert!(prompt.contains("`review`: Review a change."));
        assert!(prompt.contains("`oaklet-principle-model-the-domain`"));
        assert!(prompt.contains(crate::tools::principles::ATTACK_THE_PREMISE_CUE));
        assert!(prompt.contains(crate::tools::principles::EXPLAIN_THE_NUMBER_CUE));
        assert_eq!(
            principle_index_entries(&prompt),
            crate::tools::principles::PRINCIPLES.len()
        );
        assert!(
            !prompt.contains("Fix the fault, not the place where it surfaced."),
            "the initial prompt should carry only the index, not principle bodies"
        );
        std::fs::remove_dir_all(&workspace).ok();
    }

    fn principle_index_entries(prompt: &str) -> usize {
        prompt
            .lines()
            .filter(|line| line.trim_start().starts_with("- `oaklet-principle-"))
            .count()
    }

    #[test]
    fn planning_turns_keep_the_principle_index() {
        let workspace = crate::tools::test_support::temp_root("prompt-principles-planning");
        let catalog = crate::tools::skill::SkillCatalog::discover(&workspace, None);
        let mut tools = ToolRegistry::new();
        tools.set_access(crate::tools::Access::planning());
        tools.push_for_test(Box::new(crate::tools::skill::LoadSkill::new(catalog)));

        let prompt = prompt_text(&AppConfig::default(), &tools, &[], None);
        assert!(prompt.contains("architecture planning turn"));
        assert!(prompt.contains("`oaklet-principle-model-the-domain`"));
        assert!(prompt.contains(crate::tools::principles::ATTACK_THE_PREMISE_CUE));
        assert!(prompt.contains(crate::tools::principles::EXPLAIN_THE_NUMBER_CUE));
        assert_eq!(
            principle_index_entries(&prompt),
            crate::tools::principles::PRINCIPLES.len()
        );
        std::fs::remove_dir_all(&workspace).ok();
    }

    #[test]
    fn the_principle_index_is_present_after_a_prompt_rebuild() {
        let workspace = crate::tools::test_support::temp_root("prompt-principles-rebuild");
        let catalog = crate::tools::skill::SkillCatalog::discover(&workspace, None);
        let mut tools = ToolRegistry::new();
        tools.push_for_test(Box::new(crate::tools::skill::LoadSkill::new(catalog)));

        let first = prompt_text(&AppConfig::default(), &tools, &[], None);
        let rebuilt = prompt_text(&AppConfig::default(), &tools, &[], None);
        assert_eq!(
            principle_index_entries(&first),
            crate::tools::principles::PRINCIPLES.len()
        );
        assert_eq!(first, rebuilt);
        std::fs::remove_dir_all(&workspace).ok();
    }

    #[test]
    fn system_prompt_includes_workspace_instructions() {
        let config = AppConfig::default();
        let tools = ToolRegistry::new();
        let prompt = prompt_text(
            &config,
            &tools,
            &[],
            Some("Instructions from: AGENTS.md\n\nroot rules"),
        );
        assert!(prompt.contains("Workspace instructions:"));
        assert!(prompt.contains("root rules"));

        let prompt = prompt_text(&config, &tools, &[], None);
        assert!(!prompt.contains("Workspace instructions:"));
    }

    #[test]
    fn prompt_sections_price_skills_and_instructions_apart_from_the_rules() {
        let workspace = crate::tools::test_support::temp_root("prompt-sections");
        let skill_dir = workspace.join(".oaklet/skills/review");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: review\ndescription: Review a change.\n---\n\nRead the diff.\n",
        )
        .unwrap();
        let catalog = crate::tools::skill::SkillCatalog::discover(&workspace, None);
        let mut tools = ToolRegistry::new();
        tools.push_for_test(Box::new(crate::tools::skill::LoadSkill::new(catalog)));

        let prompt = system_prompt(&AppConfig::default(), &tools, &[], Some("root rules"));
        let sections = prompt.sections();
        let skills = tools
            .guidance_named()
            .into_iter()
            .find(|(name, _)| *name == "skill")
            .map(|(_, text)| text.to_string())
            .unwrap();
        assert_eq!(sections.skills, crate::context::estimate_text(&skills));
        assert_eq!(
            sections.instructions,
            crate::context::estimate_text("Workspace instructions:\n\n")
                + crate::context::estimate_text("root rules")
        );
        assert!(sections.system > 0);
        let rendered = prompt.render();
        assert_eq!(rendered.matches(&skills).count(), 1);
        assert!(rendered.ends_with("root rules"));
        std::fs::remove_dir_all(&workspace).ok();
    }

    #[test]
    fn system_prompt_requests_architecture_updates_when_models_exist() {
        let sources = vec!["architecture/model.c4".to_string()];
        let prompt = prompt_text(&AppConfig::default(), &ToolRegistry::new(), &sources, None);
        assert!(prompt.contains("architecture/model.c4"));
        assert!(prompt.contains("normal execution turn"));
        assert!(prompt.contains("/arch"));
        assert!(prompt.contains("Use present_plan and validate_architecture_diff in that review"));

        let without_sources = prompt_text(&AppConfig::default(), &ToolRegistry::new(), &[], None);
        assert!(!without_sources.contains("LikeC4 architecture sources"));
    }

    #[test]
    fn system_prompt_names_the_selected_architecture_model() {
        let mut tools = ToolRegistry::new();
        tools.set_access(crate::tools::Access::planning());
        tools.set_planning_scope(Some(crate::architecture::PlanningScope {
            model_root: "architecture".into(),
            include_ignored: false,
        }));
        let prompt = prompt_text(&AppConfig::default(), &tools, &[], None);
        assert!(prompt.contains("model root `architecture`"));
        assert!(prompt.contains("read-only until the user confirms the plan card"));
        assert!(prompt.contains("Call assess_change first"));
        assert!(prompt.contains("validate_architecture_diff"));

        let mut without_model = ToolRegistry::new();
        without_model.set_access(crate::tools::Access::planning());
        let prompt = prompt_text(&AppConfig::default(), &without_model, &[], None);
        assert!(prompt.contains("architecture planning turn"));
        assert!(prompt.contains("Present a text plan"));
    }

    #[test]
    fn system_prompt_opens_the_tools_for_an_approved_plan() {
        let mut tools = ToolRegistry::new();
        tools.set_approved_plan(Some(3));
        let prompt = prompt_text(&AppConfig::default(), &tools, &[], None);
        assert!(prompt.contains("approved plan version 3"));
        assert!(prompt.contains("Edits are authorized"));
        assert!(prompt.contains("stop writes and call assess_change"));
        assert!(prompt.contains("After edits"));
        assert!(prompt.contains("Report actual checks, outcomes, and coverage"));
    }

    #[test]
    fn builds_tool_messages_with_ids() {
        let call = ToolCall {
            id: "call_1".into(),
            name: "read_file".into(),
            arguments: "{\"path\":\"a\"}".into(),
            ..ToolCall::default()
        };
        let message = assistant_message("", "why", &[call]);
        assert_eq!(message["content"], "");
        assert_eq!(message["reasoning_content"], "why");
        assert_eq!(message["tool_calls"][0]["id"], "call_1");
        assert_eq!(
            tool_message("call_1", "hi".into())["tool_call_id"],
            "call_1"
        );
    }

    #[test]
    fn attaches_tool_images_as_one_user_turn() {
        let message = image_message(&[ToolImage {
            data_url: "data:image/png;base64,AA==".into(),
        }]);
        assert_eq!(message["role"], "user");
        assert_eq!(message["content"][1]["type"], "image_url");
        assert_eq!(
            message["content"][1]["image_url"]["url"],
            "data:image/png;base64,AA=="
        );
    }

    #[test]
    fn final_answers_keep_reasoning_for_thinking_mode_replay() {
        let message = assistant_message("Done.", "private reasoning", &[]);
        assert_eq!(message["content"], "Done.");
        assert_eq!(message["reasoning_content"], "private reasoning");
    }

    #[test]
    fn strips_system_messages_without_touching_multimodal_content() {
        let input = vec![
            json!({ "role": "system", "content": "stale prompt" }),
            json!({
                "role": "user",
                "content": [
                    { "type": "text", "text": "describe this" },
                    { "type": "image_url", "image_url": { "url": "data:image/png;base64,AA==" } }
                ]
            }),
            json!({ "role": "assistant", "content": "an image" }),
        ];

        assert_eq!(strip_system(&input), input[1..].to_vec());
    }
}
