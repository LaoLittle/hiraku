//! Discover HKS formatting inputs in stable order.
use crate::ToolError;
use std::{
    fs,
    path::{Path, PathBuf},
};

pub fn scripts(paths: &[PathBuf]) -> Result<Vec<PathBuf>, ToolError> {
    let mut files = Vec::new();
    for path in paths {
        if path.is_dir() {
            collect(path, &mut files)?;
        } else if path.extension().is_some_and(|ext| ext == "hks") {
            files.push(path.clone());
        } else {
            return Err(format!("expected an .hks file or directory: {}", path.display()).into());
        }
    }
    files.sort();
    files.dedup();
    Ok(files)
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let path = entry.path();
        if ty.is_dir() {
            let name = entry.file_name();
            if name != "target" && !name.to_string_lossy().starts_with('.') {
                collect(&path, files)?;
            }
        } else if ty.is_file() && path.extension().is_some_and(|ext| ext == "hks") {
            files.push(path);
        }
    }
    Ok(())
}
