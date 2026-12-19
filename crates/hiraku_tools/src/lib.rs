//! Build-time helper library behind `hiraku-cli` and Hiraku Editor. Never depend on this crate from a runtime.
mod analysis;
pub mod fmt;
pub mod hdp;
pub mod i18n;
pub mod pack;
pub use analysis::analyze;
use hiraku_hdp::dependencies::DEPENDENCY_MANIFEST;
use hiraku_hdp::{FileOptions, PackOptions, StreamPackageBuilder, WrittenPackage};
use hiraku_script::hson::{self, HsonValue};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fs,
    path::{Component, Path},
};

pub type ToolError = Box<dyn Error + Send + Sync>;

fn estimate_png_bytes(path: &Path) -> Option<u64> {
    use std::io::Read;
    let mut header = [0; 24];
    let mut file = fs::File::open(path).ok()?;
    if file.read_exact(&mut header).is_err()
        || &header[..8] != b"\x89PNG\r\n\x1a\n"
        || &header[12..16] != b"IHDR"
    {
        return None;
    }
    let width = u32::from_be_bytes(header[16..20].try_into().expect("PNG width")) as u64;
    let height = u32::from_be_bytes(header[20..24].try_into().expect("PNG height")) as u64;
    width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(4))
        .filter(|n| *n > 0)
}

fn estimate_composite_bytes(source: &Path, descriptor_rel: &str) -> Option<u64> {
    let text = fs::read_to_string(source.join(descriptor_rel)).ok()?;
    let value = hson::parse(&text).ok()?;
    let map = value.as_map()?;
    if let Some(HsonValue::Array(size)) = map.get("size")
        && size.len() == 2
        && let (Some(w), Some(h)) = (size[0].as_i64(), size[1].as_i64())
        && w > 0
        && h > 0
    {
        return (w as u64).checked_mul(h as u64)?.checked_mul(4);
    }
    let HsonValue::Array(layers) = map.get("layers")? else {
        return None;
    };
    let first = layers.first()?.as_map()?;
    let image = first.get("image")?.as_str()?;
    let parent = Path::new(descriptor_rel).parent().unwrap_or(Path::new(""));
    estimate_png_bytes(&source.join(parent).join(image))
}

fn estimate_images(
    source: &Path,
    manifest: &mut hiraku_hdp::dependencies::DependencyManifest,
) -> Result<(), ToolError> {
    let paths: std::collections::BTreeSet<_> = manifest
        .scripts
        .values()
        .flatten()
        .chain(manifest.resident.iter())
        .collect();
    for path in paths {
        let bytes = if path.to_ascii_lowercase().ends_with(".png") {
            estimate_png_bytes(&source.join(path))
        } else if path.ends_with(".texture.hson") {
            estimate_composite_bytes(source, path)
        } else {
            None
        };
        if let Some(bytes) = bytes {
            manifest.image_bytes.insert(path.clone(), bytes);
        }
    }
    Ok(())
}

/// Inspect metadata without encoding images or producing a package.
pub fn analyze_directory(
    source: &Path,
) -> Result<hiraku_hdp::dependencies::DependencyManifest, ToolError> {
    let mut paths = Vec::new();
    collect(source, source, &mut paths)?;
    let mut documents = BTreeMap::new();
    for path in paths {
        if path.ends_with(".hks") || path.ends_with(".hson") {
            documents.insert(path.clone(), fs::read_to_string(source.join(path))?);
        }
    }
    let mut manifest = analyze(&documents)?;
    estimate_images(source, &mut manifest)?;
    Ok(manifest)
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

/// Generates one root manifest without modifying source assets. Asset bytes
/// still stream through HDP's bounded-memory compression spool.
/// Referenced textures with identical file contents are deduplicated by BLAKE3 hash.
pub fn pack_directory(
    source: &Path,
    output: &Path,
    options: PackOptions,
) -> Result<WrittenPackage, ToolError> {
    pack_directory_with_bytecode(source, output, options, None)
}

/// Like [`pack_directory`], optionally embedding a precompiled bytecode bundle
/// `(archive_path, bytes)` and omitting `.hks` source files from the archive.
pub fn pack_directory_with_bytecode(
    source: &Path,
    output: &Path,
    options: PackOptions,
    bytecode_bundle: Option<(&str, &[u8])>,
) -> Result<WrittenPackage, ToolError> {
    let source = source.canonicalize()?;
    let mut paths = Vec::new();
    collect(&source, &source, &mut paths)?;
    paths.sort();
    if paths.iter().any(|p| p == DEPENDENCY_MANIFEST) {
        return Err(format!("{DEPENDENCY_MANIFEST} is generated; remove the source copy").into());
    }
    let mut documents = BTreeMap::new();
    for path in &paths {
        if path.ends_with(".hks") || path.ends_with(".hson") {
            documents.insert(path.clone(), fs::read_to_string(source.join(path))?);
        }
    }
    let mut manifest = analyze(&documents)?;
    estimate_images(&source, &mut manifest)?;
    let dedup = deduplicate_textures(&source, &paths, &documents)?;
    if !dedup.remapping.is_empty() {
        remap_dependencies(&mut manifest, &dedup.remapping);
    }
    let encoded = hiraku_script::bhson::to_vec_with_limits(&manifest, hiraku_script::bhson::Limits {
        max_bytes: hiraku_hdp::dependencies::DEPENDENCY_MAX_BYTES,
        max_values: hiraku_hdp::dependencies::DEPENDENCY_MAX_VALUES,
        max_depth: hiraku_hdp::dependencies::DEPENDENCY_MAX_DEPTH,
    })?;
    let mut builder = StreamPackageBuilder::new(options)?;
    builder.add_reader(
        DEPENDENCY_MANIFEST,
        encoded.as_slice(),
        FileOptions {
            bootstrap: true,
            ..Default::default()
        },
    )?;
    if let Some((bundle_path, bundle_bytes)) = bytecode_bundle {
        builder.add_reader(
            bundle_path,
            bundle_bytes,
            FileOptions {
                bootstrap: true,
                ..Default::default()
            },
        )?;
    }
    let omit_hks = bytecode_bundle.is_some();
    let settings_icon = settings_icon_path(&source);
    for path in paths {
        if omit_hks && path.ends_with(".hks") {
            continue;
        }
        let is_icon = settings_icon.as_deref() == Some(path.as_str());
        if !is_icon && dedup.omitted_files.contains(&path) {
            continue;
        }
        let file_options = FileOptions {
            bootstrap: path.ends_with(".hks") || path.ends_with(".hson") || is_icon,
            ..Default::default()
        };
        if let Some(bytes) = dedup.rewritten_manifests.get(&path) {
            builder.add_reader(&path, bytes.as_slice(), file_options)?;
        } else {
            builder.add_reader(
                &path,
                fs::File::open(source.join(&path))
                    .map_err(|error| format!("opening package input `{path}`: {error}"))?,
                file_options,
            )?;
        }
    }
    Ok(builder.write_to(output)?)
}

struct TextureDedup {
    rewritten_manifests: BTreeMap<String, Vec<u8>>,
    remapping: BTreeMap<String, String>,
    omitted_files: BTreeSet<String>,
}

fn hash_file(path: &Path) -> Result<String, ToolError> {
    let mut hasher = blake3::Hasher::new();
    let mut file = fs::File::open(path)?;
    std::io::copy(&mut file, &mut hasher)?;
    Ok(hasher.finalize().to_hex().to_string())
}

fn deduplicate_textures(
    root: &Path,
    paths: &[String],
    documents: &BTreeMap<String, String>,
) -> Result<TextureDedup, ToolError> {
    let mut hash_by_rel = BTreeMap::<String, String>::new();
    let mut canonical_by_hash = BTreeMap::<String, String>::new();
    let mut rewritten_manifests = BTreeMap::new();
    let mut remapping = BTreeMap::new();

    for path in paths {
        if !path.ends_with(".texture.hson") {
            continue;
        }
        let Ok(mut value) = hson::from_slice::<HsonValue>(&fs::read(root.join(path))?) else {
            continue;
        };
        let HsonValue::Map(fields) = &mut value else {
            continue;
        };
        let manifest_path = Path::new(path);
        let mut modified = false;
        let mut dedup_image_field = |image: &mut String| -> Result<bool, ToolError> {
            if image.contains("://") || Path::new(image.as_str()).is_absolute() {
                return Ok(false);
            }
            let Ok(resolved) = root
                .join(manifest_path.parent().unwrap_or(Path::new("")))
                .join(&*image)
                .canonicalize()
            else {
                return Ok(false);
            };
            let Ok(relative) = resolved.strip_prefix(root) else {
                return Ok(false);
            };
            if !resolved.is_file() {
                return Ok(false);
            }
            let rel = relative.to_string_lossy().replace('\\', "/");
            let content_hash = if let Some(hash) = hash_by_rel.get(&rel) {
                hash.clone()
            } else {
                let hash = hash_file(&resolved)?;
                hash_by_rel.insert(rel.clone(), hash.clone());
                hash
            };
            let canonical = canonical_by_hash
                .entry(content_hash)
                .or_insert_with(|| rel.clone())
                .clone();
            if rel != canonical {
                let depth = manifest_path
                    .parent()
                    .unwrap_or(Path::new(""))
                    .components()
                    .filter(|c| matches!(c, Component::Normal(_)))
                    .count();
                *image = format!("{}{canonical}", "../".repeat(depth));
                remapping.insert(rel, canonical);
                return Ok(true);
            }
            Ok(false)
        };

        if let Some(HsonValue::String(image)) = fields.get_mut("image") {
            modified |= dedup_image_field(image)?;
        } else if let Some(HsonValue::Array(layers)) = fields.get_mut("layers") {
            for layer in layers {
                if let HsonValue::Map(layer_fields) = layer
                    && let Some(HsonValue::String(image)) = layer_fields.get_mut("image")
                {
                    modified |= dedup_image_field(image)?;
                }
            }
        }
        if modified {
            rewritten_manifests.insert(path.clone(), hson::to_vec(&value)?);
        }
    }

    let mut omitted_files = BTreeSet::new();
    for duplicate in remapping.keys() {
        let referenced_directly = documents.iter().any(|(doc_path, content)| {
            !doc_path.ends_with(".texture.hson") && content.contains(duplicate.as_str())
        });
        if !referenced_directly {
            omitted_files.insert(duplicate.clone());
        }
    }

    Ok(TextureDedup {
        rewritten_manifests,
        remapping,
        omitted_files,
    })
}

fn remap_dependencies(
    manifest: &mut hiraku_hdp::dependencies::DependencyManifest,
    remapping: &BTreeMap<String, String>,
) {
    let map = |path: &String| remapping.get(path).cloned().unwrap_or_else(|| path.clone());
    for node in manifest
        .windows
        .values_mut()
        .flat_map(|graph| &mut graph.nodes)
    {
        node.images = node.images.iter().map(map).collect();
    }
    for images in manifest
        .scripts
        .values_mut()
        .chain(std::iter::once(&mut manifest.resident))
    {
        *images = images.iter().map(map).collect();
    }
    manifest.image_bytes = manifest
        .image_bytes
        .iter()
        .map(|(path, bytes)| (map(path), *bytes))
        .collect();
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), ToolError> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name() == ".hiraku-editor.hson" || entry.file_name() == ".hiraku-editor-recovery" {
            continue;
        }
        let ty = entry.file_type()?;
        if ty.is_symlink() {
            return Err(
                format!("symlink is not a package input: {}", entry.path().display()).into(),
            );
        }
        if ty.is_dir() {
            collect(root, &entry.path(), out)?;
        } else if ty.is_file() {
            out.push(
                entry
                    .path()
                    .strip_prefix(root)?
                    .to_str()
                    .ok_or("asset path must be UTF-8")?
                    .replace('\\', "/"),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editor_drafts_are_not_package_inputs() {
        let dir = tempfile::tempdir().expect("fixture");
        fs::write(dir.path().join("alice.hks"), "\"Alice\"").unwrap();
        fs::write(dir.path().join(".hiraku-editor.hson"), "private draft").unwrap();
        fs::create_dir(dir.path().join(".hiraku-editor-recovery")).expect("Recovery folder");
        fs::write(dir.path().join(".hiraku-editor-recovery/backup.hson"), "private recovery").expect("Recovery fixture");
        let mut paths = Vec::new();
        collect(dir.path(), dir.path(), &mut paths).unwrap();
        assert_eq!(paths, ["alice.hks"]);
    }
    #[test]
    fn image_estimates_read_only_the_png_header_and_unknown_formats_stay_lazy() {
        let dir = tempfile::tempdir().expect("fixture");
        let mut header = [0u8; 24];
        header[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        header[12..16].copy_from_slice(b"IHDR");
        header[16..20].copy_from_slice(&8192u32.to_be_bytes());
        header[20..24].copy_from_slice(&8192u32.to_be_bytes());
        fs::write(dir.path().join("alice.png"), header).expect("header fixture");
        let mut manifest = analyze(&BTreeMap::from([
            (
                "alice.texture.hson".into(),
                ".{ name: \"alice\", image: \"alice.png\" }".into(),
            ),
            ("scene.hks".into(), "bg(\"alice\")".into()),
        ]))
        .expect("analyze fixture");
        estimate_images(dir.path(), &mut manifest).expect("estimate");
        assert_eq!(manifest.image_bytes["alice.png"], 256 * 1024 * 1024);
        fs::write(dir.path().join("alice.png"), b"invalid").expect("invalid header");
        manifest.image_bytes.clear();
        estimate_images(dir.path(), &mut manifest).expect("unknown size is lazy");
        assert!(manifest.image_bytes.is_empty());
    }
    #[test]
    fn generated_manifest_is_unique_and_available_in_bootstrap_volume() {
        let dir = tempfile::tempdir().expect("temporary package fixture");
        let source = dir.path().join("source");
        fs::create_dir(&source).expect("source directory");
        fs::write(source.join("startup.hks"), "bg(\"room\")").expect("script");
        fs::write(
            source.join("room.texture.hson"),
            ".{ name: \"room\", image: \"room.png\" }",
        )
        .expect("descriptor");
        fs::write(source.join("room.png"), b"synthetic image bytes").expect("image payload");
        let output = dir.path().join("test.hdp");
        pack_directory(&source, &output, PackOptions::default()).expect("stream package");
        let archive =
            hiraku_hdp::Archive::from_first_volume(fs::read(output).expect("volume zero"))
                .expect("open volume zero");
        assert_eq!(
            archive
                .files()
                .filter(|p| p.ends_with(".manifest.bhson"))
                .count(),
            1
        );
        let manifest: hiraku_hdp::dependencies::DependencyManifest =
            hiraku_script::bhson::from_slice(
                &archive
                    .read_file(DEPENDENCY_MANIFEST)
                    .expect("bootstrap manifest"),
            )
            .expect("manifest schema");
        assert!(manifest.scripts["startup.hks"].contains("room.png"));
        assert!(!source.join(DEPENDENCY_MANIFEST).exists());
        assert_eq!(
            archive.read_file("room.png").expect("original image"),
            b"synthetic image bytes"
        );
    }

    #[test]
    fn non_uastc_pack_deduplicates_identical_textures_and_rewrites_manifests() {
        let dir = tempfile::tempdir().expect("fixture");
        let source = dir.path().join("source");
        fs::create_dir_all(source.join("textures/a")).expect("dir a");
        fs::create_dir_all(source.join("textures/b")).expect("dir b");
        let payload = b"identical-png-bytes-123456";
        fs::write(source.join("textures/a/one.png"), payload).expect("one");
        fs::write(source.join("textures/b/two.png"), payload).expect("two");
        fs::write(
            source.join("textures/a/one.texture.hson"),
            ".{ name: \"one\", image: \"one.png\" }",
        )
        .expect("one manifest");
        fs::write(
            source.join("textures/b/two.texture.hson"),
            ".{ name: \"two\", image: \"two.png\" }",
        )
        .expect("two manifest");
        fs::write(source.join("startup.hks"), "bg(\"one\")\nbg(\"two\")").expect("script");

        let output = dir.path().join("dedup.hdp");
        pack_directory(&source, &output, PackOptions::default()).expect("pack");
        let archive = hiraku_hdp::Archive::open(&output).expect("open archive");
        let pngs: Vec<_> = archive.files().filter(|p| p.ends_with(".png")).collect();
        assert_eq!(pngs, ["textures/a/one.png"]);

        let two_manifest: HsonValue = hson::from_slice(
            &archive
                .read_file("textures/b/two.texture.hson")
                .expect("two manifest"),
        )
        .expect("hson");
        let HsonValue::String(image_ref) = &two_manifest.as_map().expect("map")["image"] else {
            panic!("image field");
        };
        assert_eq!(image_ref, "../../textures/a/one.png");

        let deps: hiraku_hdp::dependencies::DependencyManifest = hiraku_script::bhson::from_slice(
            &archive
                .read_file(DEPENDENCY_MANIFEST)
                .expect("dependency manifest"),
        )
        .expect("deps");
        assert_eq!(
            deps.scripts["startup.hks"],
            BTreeSet::from(["textures/a/one.png".to_owned()])
        );
        // Source files on disk remain completely untouched.
        assert!(source.join("textures/b/two.png").is_file());
    }
}
