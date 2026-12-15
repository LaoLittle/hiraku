use super::{HdpVfs, VfsError};

/// The translation catalog beside `settings.hson`. Ids, not source text, key
/// every row; see `hiraku_text::catalog`.
const CATALOG: &str = "localization.csv";

impl HdpVfs {
    fn catalog_path(&self) -> String {
        self.resolve_path(Some(self.settings_path()), CATALOG)
    }

    /// Split web archives fetch the catalog's volume(s) once before the first
    /// translation; later language switches then read it synchronously.
    pub(crate) async fn await_catalog_volumes(&self) -> Result<(), String> {
        let path = self.catalog_path();
        if let Some((_, entry)) = super::split_hdp_asset_path(&path) {
            let Some(archive) = self.archive_store.archive() else { return Ok(()) };
            let Some(file) = archive.index().files.get(&entry) else { return Ok(()) };
            for chunk in archive.index().file_chunks(file) {
                if !archive.is_volume_available(chunk.volume) {
                    self.archive_store.wait_for_volume(chunk.volume).await.map_err(|e| e.to_string())?;
                }
            }
        }
        Ok(())
    }

    /// `None` when the project ships no catalog: every language then shows
    /// the scripts' original text.
    pub(crate) fn read_catalog(&self) -> Result<Option<hiraku_text::catalog::Catalog>, String> {
        let path = self.catalog_path();
        match self.read_text(&path) {
            Ok(text) => hiraku_text::catalog::Catalog::parse(&text).map(Some).map_err(|error| format!("{path}: {error}")),
            Err(VfsError::NotFound(_)) => Ok(None),
            Err(error) => Err(format!("{path}: {error}")),
        }
    }
}
