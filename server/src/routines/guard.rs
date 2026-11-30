//! Fail-closed read-only enforcement for routine runs (§1.4).
//!
//! Enforcement follows the execution's [`RunContext`] — stamped onto
//! `CallContext`, `ShellCallToken`, `Job`, and `JobNotice` when the run starts —
//! never the conversation. Checking is a field read; only a Plugin Action's
//! necessity still needs the live catalog. A missing catalog fails closed.
use super::types::RunContext;
use crate::{plugins, state::AppState};

/// Canonical §1.4 refusal message shown to the model when a mutative call is
/// refused during a read-only routine's run.
pub fn format_read_only_refusal(action: &str, routine_name: &str) -> String {
    format!(
        "Refused: `{action}` makes changes, and this turn is part of a run of the \
         read-only routine \"{routine_name}\". Runs of this routine can't make changes \
         with Plugin Actions or file tools. Don't make this change another way (with \
         `gh`, `curl`, git, or a different Action). If the user asked for this change, \
         tell them it can be made once this run ends: they can ask again then, and \
         turns they start outside a run can make changes."
    )
}

/// Refuses `write_files`, `edit_files`, and `delete` during a read-only run.
/// `cancel_job` and `multi_tool_use_parallel` itself stay allowed (each wrapped
/// child call is checked on its own).
pub fn refusal_for_native_tool(run: &RunContext, tool_name: &str) -> Option<String> {
    if !matches!(tool_name, "write_files" | "edit_files" | "delete") {
        return None;
    }
    run.read_only
        .then(|| format_read_only_refusal(tool_name, &run.routine_name))
}

/// Refuses mutative Plugin Actions invoked through `squire action` inside shell
/// during a read-only run. Fails closed if the plugin catalog or action cannot
/// be looked up.
pub fn refusal_for_plugin_action(
    state: &AppState,
    run: &RunContext,
    action_id: &str,
) -> Option<String> {
    if !run.read_only {
        return None;
    }
    let Ok(catalog) = plugins::catalog(state) else {
        return Some(format_read_only_refusal(action_id, &run.routine_name));
    };
    let Some((plugin_id, action_name)) = action_id.split_once('.') else {
        return Some(format_read_only_refusal(action_id, &run.routine_name));
    };
    let Some((_, action)) = plugins::find_action(&catalog, plugin_id, action_name) else {
        return Some(format_read_only_refusal(action_id, &run.routine_name));
    };
    action
        .mutative
        .then(|| format_read_only_refusal(action_id, &run.routine_name))
}

/// Refuses a read-only run creating, editing, or running a mutative routine (§1.4, §5.3).
pub fn refusal_for_routine_mutation(
    run: &RunContext,
    action: &str,
    target_read_only: bool,
) -> Option<String> {
    (run.read_only && !target_read_only)
        .then(|| format_read_only_refusal(action, &run.routine_name))
}
