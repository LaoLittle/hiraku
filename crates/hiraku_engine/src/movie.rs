use std::collections::BTreeMap;

use bevy::prelude::Resource;
use hiraku_script::hson;
use serde::Deserialize;
use thiserror::Error;

use crate::vfs::{HdpVfs, VfsError};

#[derive(Clone, Debug, Default, Resource)]
pub(crate) struct MovieCatalog {
    movies: BTreeMap<String, MovieDefinition>,
    /// base name → language → variant name (`variantOf` + `language`).
    variants: std::sync::Arc<BTreeMap<String, BTreeMap<String, String>>>,
    /// The active language's fallback chain, without the original language.
    languages: std::sync::Arc<[Box<str>]>,
}

#[derive(Clone, Debug)]
pub(crate) struct MovieDefinition {
    pub(crate) path: String,
    pub(crate) layout: hiraku_video::AlphaLayout,
}

impl MovieCatalog {
    pub(crate) fn is_empty(&self) -> bool {
        self.movies.is_empty()
    }

    pub(crate) fn resolve(&self, name: &str) -> Option<&MovieDefinition> {
        crate::localization::variant(&self.variants, &self.languages, name)
            .and_then(|variant| self.movies.get(variant))
            .or_else(|| self.movies.get(name))
    }

    pub(crate) fn entries(&self) -> Vec<(String, String)> {
        self.movies
            .iter()
            .map(|(id, def)| (id.clone(), def.path.clone()))
            .collect()
    }

    /// Follow the active language; true when it changed.
    pub(crate) fn set_languages(&mut self, chain: &[&str]) -> bool {
        if self.languages.iter().map(|id| &**id).eq(chain.iter().copied()) {
            return false;
        }
        self.languages = chain.iter().map(|id| Box::from(*id)).collect();
        true
    }
}

#[derive(Debug, Deserialize)]
struct MovieFile {
    name: String,
    video: String,
    #[serde(default)]
    layout: hiraku_video::AlphaLayout,
    /// This movie replaces `variant_of` while `language` is active.
    #[serde(default, rename = "variantOf")]
    variant_of: Option<String>,
    #[serde(default)]
    language: Option<String>,
}

#[derive(Debug, Error)]
pub(crate) enum MovieCatalogError {
    #[error("failed to read movie data: {0}")]
    Read(#[from] VfsError),
    #[error("failed to load movie data `{path}`: {message}")]
    Data { path: String, message: String },
}

pub(crate) fn load_movie_catalog(vfs: &HdpVfs) -> Result<MovieCatalog, MovieCatalogError> {
    let directory = vfs.load_movies_dir_path(None)?;
    let mut descriptor_paths = match vfs.list_files_recursive(&directory) {
        Ok(paths) => paths,
        Err(VfsError::NotFound(_)) => return Ok(MovieCatalog::default()),
        Err(error) => return Err(error.into()),
    };
    descriptor_paths.retain(|path| path.ends_with(".movie.hson"));
    descriptor_paths.sort();

    let mut movies = BTreeMap::new();
    let mut variants = BTreeMap::new();
    for descriptor_path in descriptor_paths {
        let source = vfs.read_text(&descriptor_path)?;
        let file: MovieFile = hson::from_str(&source).map_err(|error| MovieCatalogError::Data {
            path: descriptor_path.clone(),
            message: error.render_with_options(
                &descriptor_path,
                &source,
                hiraku_script::RenderOptions::terminal(),
            ),
        })?;
        if file.name.trim().is_empty() {
            return Err(MovieCatalogError::Data {
                path: descriptor_path,
                message: "movie name must not be empty".into(),
            });
        }
        let lower = file.video.to_ascii_lowercase();
        if ![".mkv", ".webm", ".mkva", ".webma", ".mp4", ".mov", ".m4v"]
            .iter()
            .any(|ext| lower.ends_with(ext))
        {
            return Err(MovieCatalogError::Data {
                path: descriptor_path,
                message: "movie video must be a `.mkv`, `.webm`, `.mkva`, `.webma`, `.mp4`, `.mov`, or `.m4v` asset with a supported video codec".into(),
            });
        }
        match (file.variant_of, file.language) {
            (Some(base), Some(language)) => crate::localization::declare_variant(&mut variants, base, language, file.name.clone())
                .map_err(|message| MovieCatalogError::Data { path: descriptor_path.clone(), message })?,
            (None, None) => {}
            _ => return Err(MovieCatalogError::Data {
                path: descriptor_path,
                message: "a language variant needs both `variantOf` and `language`".into(),
            }),
        }
        let definition = MovieDefinition {
            path: vfs.resolve_path(Some(&descriptor_path), &file.video),
            layout: file.layout,
        };
        if movies.insert(file.name.clone(), definition).is_some() {
            return Err(MovieCatalogError::Data {
                path: descriptor_path,
                message: format!("movie `{}` is defined more than once", file.name),
            });
        }
    }
    if let Some(base) = variants.keys().find(|base| !movies.contains_key(*base)) {
        return Err(MovieCatalogError::Data { path: directory, message: format!("language variants replace undefined movie `{base}`") });
    }
    Ok(MovieCatalog { movies, variants: std::sync::Arc::new(variants), languages: Default::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_movie_layout_is_typed_and_defaults_to_vertical() {
        let default: MovieFile =
            hson::from_str(".{ name: \"intro\", video: \"intro.webma\" }").expect("descriptor");
        assert_eq!(default.layout, hiraku_video::AlphaLayout::Vertical);
        let horizontal: MovieFile =
            hson::from_str(".{ name: \"intro\", video: \"intro.mkva\", layout: \"horizontal\" }")
                .expect("descriptor");
        assert_eq!(horizontal.layout, hiraku_video::AlphaLayout::Horizontal);
        assert!(
            hson::from_str::<MovieFile>(
                ".{ name: \"intro\", video: \"intro.webma\", layout: \"unknown\" }"
            )
            .is_err()
        );
    }

    #[test]
    fn loads_named_movie_descriptors() {
        let root =
            std::env::temp_dir().join(format!("hiraku-movie-catalog-test-{}", std::process::id()));
        std::fs::create_dir_all(root.join("movies")).expect("test directory must be created");
        std::fs::write(root.join("settings.hson"), ".{}").expect("test settings must be written");
        std::fs::write(
            root.join("movies/intro.movie.hson"),
            ".{ name: \"intro\", video: \"intro.mp4\" }",
        )
        .expect("test descriptor must be written");

        let vfs = HdpVfs::new_with_config(&root, "settings.hson", "startup.hks");
        let catalog = load_movie_catalog(&vfs).expect("movie catalog must load");
        assert_eq!(
            catalog
                .resolve("intro")
                .expect("named movie must resolve")
                .path,
            "movies/intro.mp4"
        );

        std::fs::remove_dir_all(root).expect("test directory must be removed");
    }
}
