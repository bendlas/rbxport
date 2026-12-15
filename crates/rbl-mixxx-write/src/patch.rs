//! What one writeback did, kept so it can be inspected and reverted.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{refused, Result};

/// A field this crate can write back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FieldKind {
    PlayCount,
    LastPlayed,
    Rating,
    Cues,
    Grid,
    Gain,
}

/// One mapped cue, canonicalised into Mixxx's timeline and glossary.
///
/// Positions and lengths are milliseconds on Mixxx's timeline (the value
/// Mixxx stores divided by its stereo engine-sample factor), rounded to the
/// millisecond rbxport keeps. `kind` is Mixxx's `cues.type`: 1 hot cue, 2
/// main cue, 4 loop. `colour` is 0 for none or one of rbxport's eight cue
/// colours, which is what both sides can hold after import quantises RGB.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CueValue {
    pub kind: i64,
    pub position_ms: i64,
    pub length_ms: i64,
    pub hotcue: i64,
    pub label: String,
    pub colour: u8,
}

/// A beat grid on Mixxx's timeline.
///
/// `beats_ms` empty means a constant grid (`anchor_ms` + `bpm_x100`). A
/// non-empty list is a variable-tempo grid, with every beat's time in
/// milliseconds, and `bpm_x100` the average tempo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GridValue {
    pub anchor_ms: u32,
    pub bpm_x100: u32,
    pub beats_ms: Vec<u32>,
}

/// A field's value, tagged with which field it belongs to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum FieldValue {
    PlayCount(i64),
    LastPlayed(Option<String>),
    Rating(i64),
    Cues(Vec<CueValue>),
    Grid(Option<GridValue>),
    Gain(Option<f64>),
}

impl FieldValue {
    #[must_use]
    pub fn kind(&self) -> FieldKind {
        match self {
            Self::PlayCount(_) => FieldKind::PlayCount,
            Self::LastPlayed(_) => FieldKind::LastPlayed,
            Self::Rating(_) => FieldKind::Rating,
            Self::Cues(_) => FieldKind::Cues,
            Self::Grid(_) => FieldKind::Grid,
            Self::Gain(_) => FieldKind::Gain,
        }
    }
}

/// One field a sync would write, or did write.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub mixxx_id: i64,
    pub content_id: String,
    pub label: String,
    pub from: FieldValue,
    pub to: FieldValue,
}

impl Change {
    #[must_use]
    pub fn field(&self) -> FieldKind {
        self.to.kind()
    }
}

/// One field both sides changed differently: reported, never auto-resolved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Conflict {
    pub mixxx_id: i64,
    pub content_id: String,
    pub label: String,
    pub base: FieldValue,
    pub mine: FieldValue,
    pub target: FieldValue,
}

/// One applied writeback: every field it changed, with the old and new values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Patch {
    pub id: String,
    pub created_at: String,
    pub library: String,
    pub schema: i64,
    pub changes: Vec<Change>,
    #[serde(default)]
    pub reverted: bool,
}

fn patch_path(dir: &Path, id: &str) -> Result<std::path::PathBuf> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(refused("That is not a patch id."));
    }
    Ok(dir.join("patches").join(format!("{id}.json")))
}

pub(crate) fn write(dir: &Path, patch: &Patch) -> Result<()> {
    let target = patch_path(dir, &patch.id)?;
    let parent = target.parent().unwrap_or(dir);
    std::fs::create_dir_all(parent)?;
    let temp = parent.join(format!("{}.json.tmp", patch.id));
    std::fs::write(&temp, serde_json::to_string_pretty(patch)?)?;
    std::fs::rename(temp, target)?;
    Ok(())
}

pub(crate) fn read(dir: &Path, id: &str) -> Result<Patch> {
    let target = patch_path(dir, id)?;
    let bytes = std::fs::read(&target)
        .map_err(|error| refused(format!("No patch {id} was found: {error}")))?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub(crate) fn list(dir: &Path) -> Result<Vec<Patch>> {
    let folder = dir.join("patches");
    let entries = match std::fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut patches = Vec::new();
    for entry in entries {
        let entry = entry?;
        let file = entry.path();
        if file.extension().and_then(|extension| extension.to_str()) != Some("json") {
            continue;
        }
        let bytes = std::fs::read(&file)?;
        let patch: Patch = serde_json::from_slice(&bytes)?;
        patches.push(patch);
    }
    patches.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.id.cmp(&b.id)));
    Ok(patches)
}
