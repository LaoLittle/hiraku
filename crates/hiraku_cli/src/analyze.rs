pub fn run(path: &std::path::Path) -> Result<(), hiraku_tools::ToolError> {
    let manifest = hiraku_tools::analyze_directory(path)?;
    println!(
        "{} scripts, {} resident images",
        manifest.scripts.len(),
        manifest.resident.len()
    );
    for (script, images) in &manifest.scripts {
        println!(
            "{script}: {} images{}",
            images.len(),
            if manifest.conservative.contains_key(script) {
                " (conservative)"
            } else {
                ""
            }
        );
    }
    for (script, queries) in &manifest.conservative {
        println!("{script}: unresolved references {queries:?}");
    }
    Ok(())
}
