//! The integration tests of forge-server, one test binary (fewer links; see CONTRIBUTING.md). One module per topic.
mod common;

mod access_control;
mod activity;
mod api_tokens;
mod attachments;
mod backlog_archive;
mod backlog_mcp;
mod backlogs;
mod chat_context;
mod deploy_scripts;
mod grants;
mod install_checks;
mod library;
mod mcp_surfaces;
mod pins;
mod pins_mcp;
mod release_workflow;
mod reviews;
mod route_policy;
mod screenshots;
mod sub_runs;
mod triggers;
mod usage_hold;
mod vscode_download;
mod workspaces;
mod worktrees;
