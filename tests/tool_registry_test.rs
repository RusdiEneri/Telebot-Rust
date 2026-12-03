use std::path::PathBuf;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;

use telebot_rust::domain::error::ToolError;
use telebot_rust::domain::tool::{Tool, ToolCatalog, ToolContext, ToolOutput};
use telebot_rust::tools::calculator::CalculatorTool;
use telebot_rust::tools::filesystem::FilesystemTool;
use telebot_rust::tools::shell::ShellTool;
use telebot_rust::tools::{schema_for_tool, ToolRegistry};

#[derive(Deserialize, JsonSchema)]
struct SampleArgs {
    #[allow(dead_code)]
    query: String,
}

struct VerboseTool;

#[async_trait]
impl Tool for VerboseTool {
    fn name(&self) -> &str {
        "verbose"
    }

    fn description(&self) -> &str {
        "Emits long UTF-8 output."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for_tool::<SampleArgs>()
    }

    async fn execute(
        &self,
        _ctx: &ToolContext,
        _args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput::ok("😀".repeat(20)))
    }
}

#[test]
fn schema_for_tool_strips_root_schema_key() {
    let schema = schema_for_tool::<SampleArgs>();
    assert!(schema.get("$schema").is_none());
    assert!(schema.get("properties").is_some());
}

#[tokio::test]
async fn shell_tool_requires_admin() {
    let mut registry = ToolRegistry::new(16_384);
    registry.register(ShellTool::new(PathBuf::from("."), 16_384));

    let non_admin = ToolContext {
        chat_id: 1,
        thread_id: None,
        user_id: 42,
        is_admin: false,
        workspace_root: PathBuf::from("."),
    };

    let err = registry
        .execute(&non_admin, "shell", serde_json::json!({ "command": "echo hi" }))
        .await
        .expect_err("non-admin must be denied");

    assert!(matches!(err, ToolError::PermissionDenied(_)));
}

#[tokio::test]
async fn filesystem_tool_blocks_parent_traversal() {
    let temp_root = std::env::temp_dir().join("telebot_rust_fs_test");
    std::fs::create_dir_all(&temp_root).expect("create temp dir");
    let canonical_root = temp_root.canonicalize().expect("canonicalize temp");

    let mut registry = ToolRegistry::new(16_384);
    registry.register(FilesystemTool::new(canonical_root.clone()));

    let ctx = ToolContext {
        chat_id: 1,
        thread_id: None,
        user_id: 42,
        is_admin: false,
        workspace_root: canonical_root,
    };

    let err = registry
        .execute(
            &ctx,
            "filesystem",
            serde_json::json!({ "action": "read_file", "path": "../secret.txt" }),
        )
        .await
        .expect_err("traversal must be blocked");

    assert!(matches!(err, ToolError::PermissionDenied(_)));
}

#[tokio::test]
async fn registry_truncates_utf8_output_safely() {
    let mut registry = ToolRegistry::new(10);
    registry.register(VerboseTool);

    let ctx = ToolContext {
        chat_id: 1,
        thread_id: None,
        user_id: 42,
        is_admin: false,
        workspace_root: PathBuf::from("."),
    };

    let out = registry
        .execute(&ctx, "verbose", serde_json::json!({ "query": "x" }))
        .await
        .expect("verbose tool succeeds");

    assert!(out.content.ends_with("\n...[truncated]"));
    // "😀" is 4 bytes, so 10 bytes rounds down to 8 bytes (2 emojis) + suffix
    assert!(out.content.starts_with("😀😀"));
}

#[tokio::test]
async fn calculator_evaluates_precedence_and_parentheses() {
    let mut registry = ToolRegistry::new(16_384);
    registry.register(CalculatorTool);

    let ctx = ToolContext {
        chat_id: 1,
        thread_id: None,
        user_id: 42,
        is_admin: false,
        workspace_root: PathBuf::from("."),
    };

    let out = registry
        .execute(
            &ctx,
            "calculator",
            serde_json::json!({ "expr": "(2 + 3) * 4 - 2^3" }),
        )
        .await
        .expect("calculator succeeds");

    assert_eq!(out.content, "12");
}

