mod agent;
mod app;
mod chat;
mod compaction;
mod economizer;
mod shared;
mod store;
mod tasks;
mod terminal;
mod tools;
pub mod tui;
mod workspace;

pub use agent::approval::PendingApproval;
pub use app::config::{AppConfig, EconomizerConfig, McpServerConfig, McpTransport, ToolPruneMode};
pub use app::windows::WindowRegistry;
pub use app::{AppState, SharedState};
pub use terminal::TerminalSession;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            app::windows::handle_second_instance(app, &args, Some(std::path::Path::new(&cwd)));
        }))
        .on_window_event(app::windows::handle_window_event)
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(workspace::preview::PreviewSessions::default())
        .manage(workspace::git::review::ReviewPatches::default())
        .on_page_load(|webview, payload| {
            use tauri::Manager;

            if payload.event() == tauri::webview::PageLoadEvent::Started {
                webview
                    .state::<workspace::preview::PreviewSessions>()
                    .close_window(webview.label());
            }
        })
        .setup(app::setup)
        .invoke_handler(tauri::generate_handler![
            #[cfg(target_os = "macos")]
            app::cli::install_cli,
            app::config::load_config,
            app::windows::window_workspace,
            app::windows::open_workspace,
            app::shutdown::workspace_busy,
            app::shutdown::close_workspace,
            app::config::save_config,
            app::connection::test_connection,
            app::update::app_version,
            app::update::check_for_update,
            app::update::install_update,
            app::storage::storage_usage,
            app::storage::storage_purge,
            app::economizer::economizer_status,
            app::economizer::economizer_apply_tools,
            app::economizer::economizer_restore_tools,
            app::economizer::economizer_forget_fact,
            app::economizer::economizer_refresh_prefix,
            chat::commands::session_create,
            chat::commands::session_list,
            chat::commands::session_get,
            chat::commands::session_send,
            chat::commands::session_edit_message,
            chat::commands::session_remove_pending,
            chat::worktree::session_worktree,
            chat::worktree::session_worktree_recover,
            chat::worktree::session_archive,
            chat::commands::session_confirm_plan,
            chat::commands::session_plan_baseline,
            chat::commands::session_plan_compare,
            tasks::push::task_push,
            tasks::push::task_push_cancel,
            tasks::task_list,
            tasks::worktree::task_merge_targets,
            tasks::worktree::task_merge,
            tasks::worktree::task_remove,
            tasks::execution::task_execute,
            tasks::execution::task_stop,
            tasks::worktree::task_step_diff,
            chat::commands::session_stop,
            chat::commands::session_compact,
            chat::commands::session_compact_cancel,
            agent::approval::approve_tool,
            agent::approval::command_allow_all_active,
            agent::approval::revoke_command_allow_all,
            agent::approval::grant_command_allow_all,
            tools::skill::skills_list,
            workspace::files::files_list,
            workspace::files::files_find,
            workspace::files::files_read,
            workspace::files::files_read_dropped,
            workspace::files::files_read_image,
            workspace::files::files_save,
            workspace::files::files_rename,
            workspace::files::files_delete,
            workspace::preview::files_preview_start,
            workspace::preview::files_preview_stop,
            workspace::git::git_log,
            workspace::git::git_branches,
            workspace::git::git_switch,
            workspace::git::git_changes,
            workspace::git::git_diff,
            workspace::git::review::git_commit_files,
            workspace::git::review::git_review_diff,
            workspace::git::review::git_review_details,
            workspace::git::review::git_review_context,
            workspace::git::review::git_review_image,
            workspace::architecture::architecture_discover,
            workspace::architecture::architecture_load,
            terminal::commands::terminal_open,
            terminal::commands::terminal_write,
            terminal::commands::terminal_ack,
            terminal::commands::terminal_resize,
            terminal::commands::terminal_close,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(app::shutdown::handle_run_event);
}
