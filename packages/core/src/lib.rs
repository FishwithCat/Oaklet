mod agent;
mod app;
mod architecture;
mod chat;
mod compaction;
mod config;
mod connection;
mod context;
mod files;
mod git;
mod http;
mod instructions;
mod launcher;
mod log;
mod lsp;
mod paths;
mod process_tree;
mod repeat;
mod shell_env;
mod shutdown;
mod spill;
mod storage;
mod store;
mod syntax;
mod terminal;
mod tools;
mod update;
mod windows;
mod worktrees;

pub use agent::approval::PendingApproval;
pub use app::{AppState, SharedState};
pub use config::{AppConfig, McpServerConfig, McpTransport};
pub use terminal::TerminalSession;
pub use windows::WindowRegistry;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            windows::handle_second_instance(app, &args, Some(std::path::Path::new(&cwd)));
        }))
        .on_window_event(windows::handle_window_event)
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(app::setup)
        .invoke_handler(tauri::generate_handler![
            config::load_config,
            windows::window_workspace,
            windows::open_workspace,
            shutdown::close_workspace,
            config::save_config,
            connection::test_connection,
            update::app_version,
            update::check_for_update,
            update::install_update,
            storage::storage_usage,
            storage::storage_purge,
            lsp::lsp_server_statuses,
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
            chat::commands::session_stop,
            chat::commands::session_compact,
            chat::commands::session_compact_cancel,
            agent::approval::approve_tool,
            agent::approval::command_allow_all_active,
            agent::approval::revoke_command_allow_all,
            agent::approval::grant_command_allow_all,
            tools::skill::skills_list,
            files::files_list,
            files::files_find,
            files::files_read,
            files::files_outline,
            files::files_read_dropped,
            files::files_read_image,
            files::files_save,
            files::files_rename,
            files::files_delete,
            git::git_log,
            git::git_switch,
            git::git_changes,
            git::git_diff,
            git::review::git_commit_files,
            git::review::git_review_diff,
            git::review::git_review_details,
            git::review::git_review_context,
            git::review::git_review_image,
            architecture::architecture_discover,
            architecture::architecture_load,
            terminal::commands::terminal_open,
            terminal::commands::terminal_write,
            terminal::commands::terminal_ack,
            terminal::commands::terminal_resize,
            terminal::commands::terminal_close,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(shutdown::handle_run_event);
}
