//! User-created encoding presets.

use crate::config::EncodeOptions;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PresetStore {
    #[serde(default)]
    pub presets: BTreeMap<String, EncodeOptions>,
}

pub fn load(path: &Path) -> Result<PresetStore, String> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|error| format!("could not read presets from {}: {error}", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(PresetStore::default()),
        Err(error) => Err(format!(
            "could not read presets from {}: {error}",
            path.display()
        )),
    }
}

pub fn save(path: &Path, store: &PresetStore) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(store)
        .map_err(|error| format!("could not serialize presets: {error}"))?;
    fs::write(path, text)
        .map_err(|error| format!("could not write presets to {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capabilities::Capabilities;
    use tempfile::tempdir;

    #[test]
    fn preset_store_round_trips() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("presets.json");
        let capabilities = Capabilities::fixture();
        let mut options = EncodeOptions::initial(&capabilities);
        options.video.encoder = "h264_nvenc".to_string();
        options.video.codec = "h264".to_string();
        options.video.device = capabilities
            .devices_for_backend(crate::capabilities::Backend::Nvenc)
            .into_iter()
            .next()
            .cloned();
        options.output_dir = "archive".to_string();
        let mut store = PresetStore::default();
        store.presets.insert("Archive".to_string(), options.clone());

        save(&path, &store).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.presets.get("Archive"), Some(&options));
    }

    #[test]
    fn missing_file_is_empty_and_malformed_file_is_an_error() {
        let directory = tempdir().unwrap();
        let missing = directory.path().join("missing.json");
        assert!(load(&missing).unwrap().presets.is_empty());

        let malformed = directory.path().join("malformed.json");
        fs::write(&malformed, "{ not json").unwrap();
        assert!(load(&malformed).is_err());
    }
}
