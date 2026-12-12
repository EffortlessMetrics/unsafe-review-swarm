//! Machine agent protocol, first slice: the compact task index
//! (`agent tasks`, #2311 PR1).
//!
//! The index is assembled over the same local-scope analysis as `work`
//! (same change set, same bytes) and projects one bounded row per actionable
//! card with canonical identities and closed-vocabulary values. Read queries
//! never execute commands and never write: selection, filtering, and the cap
//! only omit rows. The selected packet behind each row's `packet_command`
//! and the result/recheck envelope arrive in PR2/PR3.

use crate::command::{AgentCommand, AgentTasksOptions, Format};
use unsafe_review_core::{
    LocalSourceSnapshot, TaskIndexOptions, TaskReadiness, TaskRole, assemble_task_index,
    render_task_index_human,
};

use super::work;

/// Rebuild the exact command that reproduces this index, so a consumer can
/// recheck the same scope, filters, and cap after editing.
fn recheck_command(options: &AgentTasksOptions, scope: &str, root: &str) -> String {
    let mut command = format!("unsafe-review agent tasks --scope {scope} --root {root}");
    if let Some(role) = options.role.as_deref() {
        command.push_str(&format!(" --role {role}"));
    }
    if let Some(readiness) = options.readiness.as_deref() {
        command.push_str(&format!(" --readiness {readiness}"));
    }
    if options.human_only {
        command.push_str(" --human-only");
    }
    if options.changed_only {
        command.push_str(" --changed-only");
    }
    if options.max_tasks != unsafe_review_core::DEFAULT_MAX_TASKS {
        command.push_str(&format!(" --max-tasks {}", options.max_tasks));
    }
    if matches!(options.format, Format::Human) {
        command.push_str(" --format human");
    }
    command
}

fn index_options(options: &AgentTasksOptions) -> Result<TaskIndexOptions, String> {
    Ok(TaskIndexOptions {
        role: options.role.as_deref().map(TaskRole::parse).transpose()?,
        readiness: options
            .readiness
            .as_deref()
            .map(TaskReadiness::parse)
            .transpose()?,
        human_only: options.human_only,
        changed_only: options.changed_only,
        max_tasks: options.max_tasks,
    })
}

fn run_tasks(options: &AgentTasksOptions) -> Result<(), String> {
    let filters = index_options(options)?;
    let snapshot = LocalSourceSnapshot::acquire(&options.root, work::local_scope(&options.scope)?)?;
    let output = snapshot.analyze(None)?;
    let set = snapshot.change_set();
    let root = work::command_root(set)?;
    let scope = set.scope.as_str();
    let packet_prefix = output
        .local_source
        .as_ref()
        .and_then(|local| local.context_command_prefix.as_deref())
        .ok_or("local context command requires a representable working selection")?;
    let index = assemble_task_index(
        &output,
        &set.digest,
        &recheck_command(options, scope, &root),
        packet_prefix,
        &filters,
    );
    let rendered = match options.format {
        Format::Json => {
            let raw = serde_json::to_string(&index)
                .map_err(|err| format!("serialize task index failed: {err}"))?;
            work::with_identity(&raw, set)?
        }
        Format::Human => format!(
            "{}{}",
            work::build_header(&options.scope, set),
            render_task_index_human(&index)
        ),
        _ => return Err("agent tasks supports human and JSON output".to_string()),
    };
    snapshot.verify_current()?;
    println!("{rendered}");
    Ok(())
}

pub(crate) fn run(command: &AgentCommand) -> Result<(), crate::RunFailure> {
    match command {
        AgentCommand::Tasks(options) => run_tasks(options).map_err(crate::RunFailure::Tool),
        AgentCommand::Help => {
            print_agent_help();
            Ok(())
        }
    }
}

pub(crate) fn print_agent_help() {
    println!("unsafe-review agent: stable machine task protocol for LLM consumers");
    println!();
    println!("Usage:");
    println!(
        "  unsafe-review agent tasks [--staged|--unstaged|--worktree] [--scope staged|unstaged|worktree] [--root .] \\\n         [--role production|test|generated|unknown] [--readiness ready|needs_human|requires_witness_receipt|unsupported] \\\n         [--human-only] [--changed-only] [--max-tasks <N>] [--format human|json]"
    );
    println!();
    println!("Read-only: one bounded row per actionable card with exact analysis,");
    println!("change-set, and subject identities plus the packet and recheck commands.");
    println!("The default worktree scope includes untracked Rust. Staged review reads");
    println!("the index. Packet commands pin the selected scope and change set.");
    println!("Filters omit rows without reclassifying. The cap truncates visibly with");
    println!("an expansion path. No source excerpts, prompts, secrets, or execution.");
}
