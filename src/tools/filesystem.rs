use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::domain::error::ToolError;
use crate::domain::tool::{Tool, ToolContext, ToolOutput};
use crate::tools::schema_for_tool;

pub struct FilesystemTool {
    workspace_root: PathBuf,
}

impl FilesystemTool {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self { workspace_root }
    }

    fn resolve_existing(&self, ctx: &ToolContext, rel_path: &str) -> Result<PathBuf, ToolError> {
        let root = self.effective_root(ctx)?;
        let candidate = join_relative(&root, rel_path)?;
        let canonical = std::fs::canonicalize(&candidate)
            .map_err(|e| ToolError::ExecutionFailed(format!("path tidak ditemukan: {e}")))?;
        if !canonical.starts_with(&root) {
            return Err(ToolError::PermissionDenied(
                "akses di luar workspace_root ditolak".into(),
            ));
        }
        Ok(canonical)
    }

    fn resolve_for_write(&self, ctx: &ToolContext, rel_path: &str) -> Result<PathBuf, ToolError> {
        let root = self.effective_root(ctx)?;
        let candidate = join_relative(&root, rel_path)?;

        // Temukan ancestor terdalam yang sudah ada untuk di-canonicalize dan dicek batasnya.
        let mut existing = candidate.as_path();
        let mut suffix: Vec<&std::ffi::OsStr> = Vec::new();
        while !existing.exists() {
            let name = existing
                .file_name()
                .ok_or_else(|| ToolError::InvalidArguments("path tidak valid".into()))?;
            suffix.push(name);
            existing = existing
                .parent()
                .ok_or_else(|| ToolError::InvalidArguments("path tidak valid".into()))?;
        }

        let mut resolved = std::fs::canonicalize(existing)
            .map_err(|e| ToolError::ExecutionFailed(format!("gagal canonicalize parent: {e}")))?;
        if !resolved.starts_with(&root) {
            return Err(ToolError::PermissionDenied(
                "akses di luar workspace_root ditolak".into(),
            ));
        }
        for part in suffix.into_iter().rev() {
            resolved.push(part);
        }
        Ok(resolved)
    }

    fn effective_root(&self, ctx: &ToolContext) -> Result<PathBuf, ToolError> {
        let raw = if ctx.workspace_root.as_os_str().is_empty() {
            &self.workspace_root
        } else {
            &ctx.workspace_root
        };
        std::fs::canonicalize(raw)
            .map_err(|e| ToolError::ExecutionFailed(format!("workspace_root tidak valid: {e}")))
    }
}

fn join_relative(root: &Path, rel: &str) -> Result<PathBuf, ToolError> {
    let p = Path::new(rel);
    if p.is_absolute() {
        return Err(ToolError::PermissionDenied(
            "path absolut tidak diizinkan; gunakan path relatif terhadap workspace".into(),
        ));
    }
    let mut joined = root.to_path_buf();
    for comp in p.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => joined.push(seg),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ToolError::PermissionDenied(
                    "path traversal ('..') tidak diizinkan".into(),
                ));
            }
        }
    }
    Ok(joined)
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FsAction {
    ReadFile,
    WriteFile,
    ListDir,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FilesystemArgs {
    /// Operation to perform: read_file, write_file, or list_dir.
    pub action: FsAction,
    /// Path relative to workspace root (use "." for root directory in list_dir).
    pub path: String,
    /// File content required when action is write_file.
    pub content: Option<String>,
}

#[async_trait]
impl Tool for FilesystemTool {
    fn name(&self) -> &str {
        "filesystem"
    }

    fn description(&self) -> &str {
        "Reads, writes, or lists files strictly inside the sandboxed workspace_root."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for_tool::<FilesystemArgs>()
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        let parsed: FilesystemArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArguments(e.to_string()))?;

        match parsed.action {
            FsAction::ReadFile => {
                let target = self.resolve_existing(ctx, &parsed.path)?;
                let text = tokio::fs::read_to_string(&target)
                    .await
                    .map_err(|e| ToolError::ExecutionFailed(format!("gagal membaca file: {e}")))?;
                Ok(ToolOutput::ok(text))
            }
            FsAction::WriteFile => {
                let content = parsed.content.ok_or_else(|| {
                    ToolError::InvalidArguments("field 'content' wajib untuk write_file".into())
                })?;
                let target = self.resolve_for_write(ctx, &parsed.path)?;
                if let Some(parent) = target.parent() {
                    tokio::fs::create_dir_all(parent).await.map_err(|e| {
                        ToolError::ExecutionFailed(format!("gagal membuat direktori: {e}"))
                    })?;
                }
                tokio::fs::write(&target, content.as_bytes())
                    .await
                    .map_err(|e| ToolError::ExecutionFailed(format!("gagal menulis file: {e}")))?;
                Ok(ToolOutput::ok(format!(
                    "Berhasil menulis {} byte ke {}",
                    content.len(),
                    parsed.path
                )))
            }
            FsAction::ListDir => {
                let target = self.resolve_existing(ctx, &parsed.path)?;
                let mut entries = tokio::fs::read_dir(&target).await.map_err(|e| {
                    ToolError::ExecutionFailed(format!("gagal membaca direktori: {e}"))
                })?;
                let mut lines = Vec::new();
                while let Some(entry) = entries
                    .next_entry()
                    .await
                    .map_err(|e| ToolError::ExecutionFailed(e.to_string()))?
                {
                    let name = entry.file_name().to_string_lossy().to_string();
                    let kind = match entry.file_type().await {
                        Ok(ft) if ft.is_dir() => "dir",
                        Ok(ft) if ft.is_symlink() => "symlink",
                        _ => "file",
                    };
                    lines.push(format!("[{kind}] {name}"));
                }
                lines.sort();
                if lines.is_empty() {
                    Ok(ToolOutput::ok("(direktori kosong)"))
                } else {
                    Ok(ToolOutput::ok(lines.join("\n")))
                }
            }
        }
    }
}

