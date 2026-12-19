//! Host-only asset pipeline. Depend on this crate from `[build-dependencies]`.
use hiraku_hdp::{FileOptions, PackOptions, StreamPackageBuilder, WrittenPackage};
use hiraku_script::hson::{self, HsonValue};
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
};
mod cache;
mod encoder;
mod parallel;
pub mod progress;
#[cfg(test)]
mod tests;
pub use cache::{default_build_dir, default_uastc_cache_dir};
pub use encoder::{
    UASTC_LEVEL, UastcEncodeOptions, encode_rgba, encode_rgba_with_options,
    encode_rgba_with_threads, encoder_threads,
};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn hash_file(path: &Path) -> Result<String> {
    let mut hasher = blake3::Hasher::new();
    let mut file = fs::File::open(path)?;
    std::io::copy(&mut file, &mut hasher)?;
    Ok(hasher.finalize().to_hex().to_string())
}

fn collect(root: &Path, at: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(at)? {
        let entry = entry?;
        if entry.file_type()?.is_symlink() {
            return Err(format!(
                "asset symlinks are not supported: {}",
                entry.path().display()
            )
            .into());
        }
        if entry.file_type()?.is_dir() {
            collect(root, &entry.path(), out)?;
        } else {
            out.push(entry.path().strip_prefix(root)?.to_path_buf());
        }
    }
    Ok(())
}

fn normalize_package_relative(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for component in Path::new(&trimmed.replace('\\', "/")).components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
            Component::ParentDir => {
                parts.pop()?;
            }
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn settings_icon_path(root: &Path) -> Option<String> {
    let bytes = fs::read(root.join("settings.hson")).ok()?;
    let HsonValue::Map(fields) = hson::from_slice(&bytes).ok()? else {
        return None;
    };
    let HsonValue::String(raw) = fields.get("icon")? else {
        return None;
    };
    normalize_package_relative(raw)
}

fn image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp" | "bmp" | "tga" | "ktx2" | "dds" | "basis"
            )
        })
}

/// Rewrites packaged descriptors only. Source files are never modified.
/// Every canonical source texture is encoded once, even across descriptors.
pub fn pack_directory(
    root: impl AsRef<Path>,
    output: impl AsRef<Path>,
    options: PackOptions,
    dependencies: hiraku_hdp::dependencies::DependencyManifest,
) -> Result<WrittenPackage> {
    pack_directory_with_progress(root, output, options, dependencies, |_| {})
}

/// Report phase/file progress without choosing a terminal or logging framework.
pub fn pack_directory_with_progress(
    root: impl AsRef<Path>,
    output: impl AsRef<Path>,
    options: PackOptions,
    dependencies: hiraku_hdp::dependencies::DependencyManifest,
    report: impl FnMut(progress::PackProgress),
) -> Result<WrittenPackage> {
    pack_directory_cached_with_progress(root, output, options, dependencies, None, report)
}

/// Pack a directory with optional content-addressed on-disk UASTC caching.
pub fn pack_directory_cached_with_progress(
    root: impl AsRef<Path>,
    output: impl AsRef<Path>,
    options: PackOptions,
    dependencies: hiraku_hdp::dependencies::DependencyManifest,
    cache_dir: Option<&Path>,
    report: impl FnMut(progress::PackProgress),
) -> Result<WrittenPackage> {
    pack_directory_cached_with_bytecode_and_progress(
        root,
        output,
        options,
        dependencies,
        cache_dir,
        None,
        report,
    )
}

/// Pack a directory with optional content-addressed UASTC caching and an optional
/// precompiled bytecode bundle `(archive_path, bytes)` that replaces `.hks` source files.
pub fn pack_directory_cached_with_bytecode_and_progress(
    root: impl AsRef<Path>,
    output: impl AsRef<Path>,
    options: PackOptions,
    dependencies: hiraku_hdp::dependencies::DependencyManifest,
    cache_dir: Option<&Path>,
    bytecode_bundle: Option<(&str, &[u8])>,
    report: impl FnMut(progress::PackProgress),
) -> Result<WrittenPackage> {
    pack_directory_with_uastc_options(
        root,
        output,
        options,
        UastcEncodeOptions::default(),
        dependencies,
        cache_dir,
        bytecode_bundle,
        report,
    )
}

/// Pack a directory with explicit UASTC quality/RDO settings, optional content-addressed cache,
/// and optional precompiled bytecode bundle.
#[allow(clippy::too_many_arguments)]
pub fn pack_directory_with_uastc_options(
    root: impl AsRef<Path>,
    output: impl AsRef<Path>,
    options: PackOptions,
    uastc_options: UastcEncodeOptions,
    mut dependencies: hiraku_hdp::dependencies::DependencyManifest,
    cache_dir: Option<&Path>,
    bytecode_bundle: Option<(&str, &[u8])>,
    mut report: impl FnMut(progress::PackProgress),
) -> Result<WrittenPackage> {
    enum PreparedTexture {
        Passthrough,
        Cached(PathBuf),
        Encoded(Vec<u8>),
    }
    use progress::PackProgress;
    report(PackProgress::new("scan", 0, 0, "Discovering assets"));
    let root = root.as_ref().canonicalize()?;
    let cache = cache_dir
        .map(|dir| cache::UastcCache::open(dir, &root))
        .transpose()?;
    let mut paths = Vec::new();
    collect(&root, &root, &mut paths)?;
    paths.sort();
    let dependency_name = hiraku_hdp::dependencies::DEPENDENCY_MANIFEST;
    if paths.iter().any(|path| path == Path::new(dependency_name)) {
        return Err(format!("{dependency_name} is generated; remove the source copy").into());
    }
    let mut source_targets = BTreeMap::<PathBuf, (String, String)>::new();
    let mut unique_targets = std::collections::BTreeSet::<String>::new();
    let mut manifests = BTreeMap::new();
    for (index, path) in paths.iter().enumerate() {
        if !path.to_string_lossy().ends_with(".texture.hson") {
            continue;
        }
        report(PackProgress::new(
            "manifest",
            index,
            paths.len(),
            path.display().to_string(),
        ));
        let mut value: HsonValue = hson::from_slice(&fs::read(root.join(path))?)?;
        let HsonValue::Map(fields) = &mut value else {
            return Err(format!("{}: expected texture map", path.display()).into());
        };
        let depth = path
            .parent()
            .unwrap_or(Path::new(""))
            .components()
            .filter(|c| matches!(c, Component::Normal(_)))
            .count();
        let mut rewrite_image_field = |image: &mut String| -> Result<()> {
            if image.contains("://") || Path::new(image.as_str()).is_absolute() {
                return Err(format!(
                    "{}: texture must use a package-relative path",
                    path.display()
                )
                .into());
            }
            let source = root
                .join(path.parent().unwrap_or(Path::new("")))
                .join(&*image)
                .canonicalize()?;
            let _relative = source
                .strip_prefix(&root)
                .map_err(|_| "texture escapes package root")?;
            if !source.is_file() {
                return Err("texture is not a file".into());
            }
            let target = if let Some((_, target)) = source_targets.get(&source) {
                target.clone()
            } else {
                let content_hash = hash_file(&source)?;
                let target = format!("textures/encoded/{content_hash}.uastc.ktx2");
                source_targets.insert(source, (content_hash, target.clone()));
                target
            };
            *image = format!("{}{target}", "../".repeat(depth));
            Ok(())
        };

        if let Some(HsonValue::String(image)) = fields.get_mut("image") {
            rewrite_image_field(image)?;
        } else if let Some(HsonValue::Array(layers)) = fields.get_mut("layers") {
            if layers.is_empty() {
                return Err(format!("{}: composite texture layers must not be empty", path.display()).into());
            }
            for (layer_idx, layer) in layers.iter_mut().enumerate() {
                let HsonValue::Map(layer_fields) = layer else {
                    return Err(format!("{}: layer {layer_idx} must be an object", path.display()).into());
                };
                let Some(HsonValue::String(image)) = layer_fields.get_mut("image") else {
                    return Err(format!("{}: layer {layer_idx} missing image path", path.display()).into());
                };
                rewrite_image_field(image)?;
            }
        } else {
            return Err(format!("{}: expected image path or layers array", path.display()).into());
        }
        manifests.insert(path.clone(), hson::to_vec(&value)?);
    }
    let mut textures = Vec::new();
    for (source, (content_hash, target)) in &source_targets {
        if unique_targets.insert(target.clone()) {
            textures.push((source.clone(), content_hash.clone(), target.clone()));
        }
    }
    let deduplicated = source_targets.len().saturating_sub(textures.len());
    report(PackProgress::new(
        "plan",
        0,
        textures.len(),
        format!(
            "{} files, {} texture manifests, {} referenced images ({} unique by content, {} deduplicated)",
            paths.len(),
            manifests.len(),
            source_targets.len(),
            textures.len(),
            deduplicated
        ),
    ));
    let remapping: BTreeMap<_, _> = source_targets
        .iter()
        .map(|(source, (_, target))| {
            Ok((
                source
                    .strip_prefix(&root)?
                    .to_string_lossy()
                    .replace('\\', "/"),
                target.clone(),
            ))
        })
        .collect::<Result<_>>()?;
    remap_dependencies(&mut dependencies, &remapping);
    let mut writer = StreamPackageBuilder::new(options)?;
    writer.add_reader(
        dependency_name,
        hiraku_script::bhson::to_vec_with_limits(&dependencies, hiraku_script::bhson::Limits {
            max_bytes: hiraku_hdp::dependencies::DEPENDENCY_MAX_BYTES,
            max_values: hiraku_hdp::dependencies::DEPENDENCY_MAX_VALUES,
            max_depth: hiraku_hdp::dependencies::DEPENDENCY_MAX_DEPTH,
        })?.as_slice(),
        FileOptions {
            bootstrap: true,
            ..Default::default()
        },
    )?;
    if let Some((bundle_path, bundle_bytes)) = bytecode_bundle {
        writer.add_reader(
            bundle_path,
            bundle_bytes,
            FileOptions {
                bootstrap: true,
                ..Default::default()
            },
        )?;
    }
    let omit_hks = bytecode_bundle.is_some();
    let settings_icon = settings_icon_path(&root);
    for (index, path) in paths.iter().enumerate() {
        let name = path.to_string_lossy().replace('\\', "/");
        if omit_hks && name.ends_with(".hks") {
            continue;
        }
        let is_icon = settings_icon.as_deref() == Some(name.as_str());
        let options = FileOptions {
            bootstrap: name.ends_with(".hks") || name.ends_with(".hson") || is_icon,
            ..Default::default()
        };
        if let Some(bytes) = manifests.get(path) {
            report(PackProgress::new("assets", index, paths.len(), &name));
            writer.add_reader(&name, bytes.as_slice(), options)?;
        } else if is_icon || !image_path(path) {
            report(PackProgress::new("assets", index, paths.len(), &name));
            writer.add_reader(&name, fs::File::open(root.join(path))?, options)?;
        }
    }
    let texture_count = textures.len();
    let budget = encoder::cpu_budget();
    let threads = parallel::worker_threads(budget, texture_count);
    report(PackProgress::new(
        "workers",
        0,
        texture_count,
        format!(
            "CPU budget {budget}; {} encoding workers, threads per worker {threads:?}; ordered HDP writer",
            threads.len()
        ),
    ));
    let mut cached_count = 0usize;
    let mut encoded_count = 0usize;
    parallel::ordered(
        texture_count,
        &threads,
        |index, threads, progress| {
            let (source, content_hash, _) = &textures[index];
            let name = source.strip_prefix(&root)?.display().to_string();
            progress(PackProgress::new("image", 0, 0, &name));
            if source.to_string_lossy().ends_with(".uastc.ktx2") {
                // Keep pre-encoded input streaming; do not copy it into the queue.
                return Ok(PreparedTexture::Passthrough);
            }
            let cache_key = if let Some(cache) = &cache {
                let key = cache.key_for_content_hash_with_options(content_hash, uastc_options);
                if let Some(cached) = cache.lookup(&key) {
                    progress(PackProgress::new("cache-hit", 0, 0, &name));
                    return Ok(PreparedTexture::Cached(cached));
                }
                Some(key)
            } else {
                None
            };
            let image = image::open(source)
                .map_err(|error| format!("{}: {error}", source.display()))?
                .to_rgba8();
            progress(PackProgress::new(
                "encode",
                0,
                0,
                format!(
                    "{name} ({}x{}, {:.1} MiB RGBA; level {}{}, {threads} threads)",
                    image.width(),
                    image.height(),
                    image.as_raw().len() as f64 / 1048576.0,
                    uastc_options.level,
                    if uastc_options.rdo { " + RDO" } else { "" },
                ),
            ));
            let encoded = encode_rgba_with_options(
                image.as_raw(),
                image.width(),
                image.height(),
                threads,
                uastc_options,
            )
            .map_err(|error| format!("{name}: {error}"))?;
            if let (Some(cache), Some(key)) = (&cache, cache_key.as_deref()) {
                cache.store(key, &encoded)?;
            }
            progress(PackProgress::new(
                "encoded",
                0,
                0,
                format!(
                    "{name} ({:.1} MiB KTX2; queued for ordered write)",
                    encoded.len() as f64 / 1048576.0
                ),
            ));
            Ok(PreparedTexture::Encoded(encoded))
        },
        |event| {
            match event {
                parallel::Event::Progress(event) => report(event),
                parallel::Event::Ready(index, prepared) => {
                    let (source, _, target) = &textures[index];
                    let name = source.strip_prefix(&root)?.display().to_string();
                    report(PackProgress::new("compress", index, texture_count, &name));
                    match prepared {
                        PreparedTexture::Encoded(bytes) => {
                            encoded_count += 1;
                            writer.add_reader(target, bytes.as_slice(), FileOptions::default())?
                        }
                        PreparedTexture::Cached(path) => {
                            cached_count += 1;
                            writer.add_reader(
                                target,
                                fs::File::open(path)?,
                                FileOptions::default(),
                            )?
                        }
                        PreparedTexture::Passthrough => writer.add_reader(
                            target,
                            fs::File::open(source)?,
                            FileOptions::default(),
                        )?,
                    }
                    report(PackProgress::new(
                        "texture-done",
                        index + 1,
                        texture_count,
                        name,
                    ));
                }
            }
            Ok(())
        },
    )?;
    report(PackProgress::new(
        "publish",
        0,
        0,
        output.as_ref().display().to_string(),
    ));
    let package = writer.write_to(output)?;
    let summary = if cache.is_some() {
        format!(
            "{} volumes, {:.1} MiB HDP ({cached_count} cached, {encoded_count} encoded)",
            package.volume_count(),
            package.stored_size() as f64 / 1048576.0
        )
    } else {
        format!(
            "{} volumes, {:.1} MiB HDP",
            package.volume_count(),
            package.stored_size() as f64 / 1048576.0
        )
    };
    report(PackProgress::new("done", texture_count, texture_count, summary));
    Ok(package)
}

/// Keep estimates conservative (RGBA fallback), but make every dependency
/// point at its actual packaged image. Unpackaged raw images stay on-demand.
fn remap_dependencies(
    manifest: &mut hiraku_hdp::dependencies::DependencyManifest,
    paths: &BTreeMap<String, String>,
) {
    for node in manifest
        .windows
        .values_mut()
        .flat_map(|graph| &mut graph.nodes)
    {
        node.images = node
            .images
            .iter()
            .filter_map(|path| paths.get(path).cloned())
            .collect();
    }
    for images in manifest
        .scripts
        .values_mut()
        .chain(std::iter::once(&mut manifest.resident))
    {
        *images = images
            .iter()
            .filter_map(|path| paths.get(path).cloned())
            .collect();
    }
    manifest.image_bytes = manifest
        .image_bytes
        .iter()
        .filter_map(|(path, bytes)| paths.get(path).map(|target| (target.clone(), *bytes)))
        .collect();
}
