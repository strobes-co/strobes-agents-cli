//! Workflows on this computer.
//!
//! The agents of a workflow are started by the server, one task after another.
//! Marked with this computer's id, their commands and browsers run here: the
//! client asks what there is and connects to each task. While no client is there
//! the server pauses the workflow, and goes on with it afterwards.

use crate::api::ApiClient;
use crate::local_models::device;
use anyhow::{anyhow, Result};
use serde_json::{json, Value};

const OLD_SERVER: &str = "Your Strobes server needs an update before workflows can run on this computer.";

/// Says that this computer is there, or that it is leaving, and gives the tasks
/// to connect to: `{"workflows": n, "threads": [{thread_id, run_id, workspace_id, title}]}`.
pub async fn look(api: &ApiClient, is_leaving: bool) -> Result<Value> {
    api.cli_json("POST", "/cli/local-work/", Some(json!({"device": device(), "leaving": is_leaving}))).await
}

/// The same of one workspace, for a view that serves only that.
pub async fn look_in(api: &ApiClient, workspace_id: &str, is_leaving: bool) -> Result<Value> {
    api.cli_json("POST", "/cli/local-work/", Some(json!({"device": device(), "leaving": is_leaving, "workspace_id": workspace_id}))).await
}

/// Leaves, but for these workspaces, whose workflows a terminal here goes on with.
pub async fn leave_all_but(api: &ApiClient, workspaces: &[String]) -> Result<Value> {
    api.cli_json("POST", "/cli/local-work/", Some(json!({"device": device(), "leaving": true, "except": workspaces}))).await
}

/// What a program marks itself with (`pulse::RunsHere`) while it serves the
/// workflows of an organization, or of a workspace.
pub fn mark_of(id: &str) -> String {
    format!("workflows-{id}")
}

pub fn is_old_server(e: &anyhow::Error) -> bool {
    crate::api::is_missing(e)
}

/// Starts one here. In a workspace that isn't set up yet it waits for the task in
/// "setupThreadId", which the caller has to begin with [`setup_message`].
pub async fn start(api: &ApiClient, workspace_id: &str, slug: &str, variables: &Value) -> Result<Value> {
    // Else it would run in the cloud, or wait for a computer that never hears of it.
    look(api, false).await.map_err(|e| if is_old_server(&e) { anyhow!(OLD_SERVER) } else { e })?;
    let body = json!({"template_slug": slug, "variables": variables, "device": device()});
    api.cli_json("POST", &format!("/cli/workspaces/{workspace_id}/workflow/"), Some(body)).await
}

/// What the task that sets a workspace up is told. `started` is what [`start`] gave.
pub fn setup_message(workflow: &str, started: &Value, variables: &Value) -> String {
    let given: Vec<String> = variables
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some(format!("- {}: {}", k.replace('_', " "), v.as_str()?.trim())))
        .collect();
    let given = if given.is_empty() { String::new() } else { format!("\n\nIt works with:\n{}", given.join("\n")) };
    let name = started["workspaceName"].as_str().unwrap_or("");
    let name = if name.is_empty() { "Keep the workspace's name as it is.".to_string() } else { format!("Keep the workspace's name: “{name}”.") };
    format!(
        "Set up this workspace for the workflow “{workflow}”. It starts by itself as soon as the setup is finished.{given}\n\n\
         {name} What is given above is the scope. Do this, once each:\n\
         1. Write the scope to docs/scope.md.\n\
         2. Add what is to be worked on as an asset.\n\
         3. Call finalize_workspace.\n\n\
         Don't test, probe or scan anything: that is the workflow's part. Ask me only for what it can't start without."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setup_knows_what_it_is_for() {
        let m = setup_message("Web App Pentest", &json!({"workspaceName": "Portal"}), &json!({"target": " https://a.example.com ", "custom_instructions": "Be careful", "n": 1}));
        assert!(m.contains("“Web App Pentest”") && m.contains("- target: https://a.example.com\n") && m.contains("- custom instructions: Be careful"));
        assert!(m.contains("finalize_workspace") && m.contains("“Portal”") && !m.contains("- n:"));
        assert!(!setup_message("x", &json!({}), &json!({})).contains("It works with"));
    }
}
