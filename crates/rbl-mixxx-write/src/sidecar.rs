//! The per-library sidecar: identity and merge base.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::patch::{CueValue, GridValue};
use crate::{refused, Result};

/// The sidecar format version this crate writes.
///
/// Version 2 added ratings, cues, grid and gain. Older files load with those
/// fields absent (`None`) and get a baseline on the first sync that enables
/// the field.
pub const STATE_VERSION: u32 = 2;

/// The last value both sides agreed on, per field this crate syncs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Base {
    pub play_count: i64,
    pub last_played_at: Option<String>,
    pub rating: Option<i64>,
    pub cues: Option<Vec<CueValue>>,
    pub grid: Option<GridValue>,
    pub grid_known: bool,
    pub gain: Option<f64>,
    pub gain_known: bool,
}

/// One track's identity and merge base.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackState {
    /// Mixxx's `library.id`.
    pub mixxx_id: i64,
    /// rbxport's `djmdContent.ID`.
    pub content_id: String,
    /// The audio path both rows name.
    pub path: String,
    /// Mixxx's `track_locations.filesize`, for verification.
    pub filesize: u64,
    /// Mixxx's `library.samplerate`, for verification.
    pub samplerate: Option<i64>,
    pub base: Base,
}

/// One Mixxx library's sidecar file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct State {
    pub version: u32,
    /// The canonical Mixxx database path, for a readable file header.
    pub library: String,
    pub schema: i64,
    pub tracks: Vec<TrackState>,
}

impl State {
    pub(crate) fn load(dir: &Path) -> Result<Self> {
        let path = dir.join("state.json");
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error.into()),
        };
        let state: Self = serde_json::from_slice(&bytes)?;
        if state.version > STATE_VERSION {
            return Err(refused("This Mixxx sync state was written by a newer rbxport."));
        }
        Ok(state)
    }

    pub(crate) fn save(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("state.json");
        let mut state = self.clone();
        if state.version == 0 {
            state.version = STATE_VERSION;
        }
        let text = serde_json::to_string_pretty(&state)?;
        let temp = dir.join("state.json.tmp");
        std::fs::write(&temp, text)?;
        std::fs::rename(temp, path)?;
        Ok(())
    }

    pub(crate) fn find(&self, mixxx_id: i64) -> Option<&TrackState> {
        self.tracks.iter().find(|track| track.mixxx_id == mixxx_id)
    }

    pub(crate) fn find_mut(&mut self, mixxx_id: i64) -> Option<&mut TrackState> {
        self.tracks.iter_mut().find(|track| track.mixxx_id == mixxx_id)
    }
}
