use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio::process::Command;

use crate::domain::error::ToolError;
use crate::domain::tool::{Tool, ToolContext, ToolOutput};
use crate::tools::schema_for_tool;

pub struct ShellTool {
    workspace_root: PathBuf,
    max_output_bytes: usize,
    timeout_secs: u64,
}

impl ShellTool {
    pub fn new(workspace_root: PathBuf, max_output_bytes: usize) -> Self {
        Self {
            workspace_root,
            max_output_bytes,
            timeout_secs: 15,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ShellArgs {
    /// Shell command to execute inside workspace_root. Admin only.
    pub command: String,
}

#[async_trait]
impl Tool for ShellTool {
    fn name(&self) -> &str {
        "shell"
    }

    fn description(&self) -> &str {
        "Executes a shell command in workspace_root with a strict timeout. Restricted to admin users."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for_tool::<ShellArgs>()
    }

    fn requires_admin(&self) -> bool {
        true
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        if !ctx.is_admin {
            return Err(ToolError::PermissionDenied("shell".into()));
        }

        let parsed: ShellArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArguments(e.to_string()))?;

        let cwd = if ctx.workspace_root.as_os_str().is_empty() {
            &self.workspace_root
        } else {
            &ctx.workspace_root
        };

        #[cfg(unix)]
        let mut cmd = {
            let mut c = Command::new("sh");
            c.arg("-c").arg(&parsed.command);
            c
        };

        #[cfg(windows)]
        let mut cmd = {
            let mut c = Command::new("cmd");
            c.arg("/C").arg(&parsed.command);
            c
        };

        cmd.current_dir(cwd)
            .stdin(Stdio::null())
            .kill_on_drop(true);

        let output = tokio::time::timeout(Duration::from_secs(self.timeout_secs), cmd.output())
            .await
            .map_err(|_| ToolError::Timeout(self.timeout_secs))?
            .map_err(|e| ToolError::ExecutionFailed(format!("gagal menjalankan command: {e}")))?;

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let mut combined = format!(
            "exit_code: {}\n--- stdout ---\n{}\n--- stderr ---\n{}",
            output.status.code().unwrap_or(-1),
            stdout.trim_end(),
            stderr.trim_end()
        );

        if combined.len() > self.max_output_bytes {
            let mut end = self.max_output_bytes;
            while end > 0 && !combined.is_char_boundary(end) {
                end -= 1;
            }
            combined.truncate(end);
            combined.push_str("\n...[truncated]");
        }

        Ok(ToolOutput {
            content: combined,
            is_error: !output.status.success(),
        })
    }
}

