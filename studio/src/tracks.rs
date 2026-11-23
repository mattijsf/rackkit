// SPDX-License-Identifier: MPL-2.0

//! Persistent library of referenced audio tracks and named track groups for repeatable DSP auditioning.
//!
//! Stores file paths, group assignments, and cached metadata (duration, sample rate) in the
//! user's standard application config directory so previously added tracks and groups remain
//! one click away across sessions, with missing-file detection and one-click cleanup.

use std::path::{Path, PathBuf};

use crate::loader::canonicalize_best_effort;

#[cfg(not(target_arch = "wasm32"))]
const FILE_HEADER: &str = "# rackkit-studio tracks v2";

/// One saved audio track reference in [`TrackLibrary`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SavedTrack {
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) group: Option<String>,
    pub(crate) duration_secs: Option<f32>,
    pub(crate) sample_rate: Option<u32>,
    pub(crate) exists: bool,
}

impl SavedTrack {
    fn from_path(
        path: PathBuf,
        group: Option<String>,
        duration_secs: Option<f32>,
        sample_rate: Option<u32>,
    ) -> Self {
        let name = display_name(&path);
        let exists = track_path_exists(&path);
        Self {
            path,
            name,
            group,
            duration_secs,
            sample_rate,
            exists,
        }
    }

    pub(crate) fn metadata_label(&self) -> String {
        match (self.duration_secs, self.sample_rate) {
            (Some(dur), Some(sr)) => {
                format!("{} · {:.1}k", format_duration(dur), sr as f32 / 1000.0)
            }
            (Some(dur), None) => format_duration(dur),
            (None, Some(sr)) => format!("{:.1}k", sr as f32 / 1000.0),
            (None, None) => String::new(),
        }
    }
}

/// Persistent collection of referenced audio files and named track groups.
#[derive(Debug, Clone)]
pub(crate) struct TrackLibrary {
    #[cfg(not(target_arch = "wasm32"))]
    storage_path: Option<PathBuf>,
    groups: Vec<String>,
    tracks: Vec<SavedTrack>,
    active_path: Option<PathBuf>,
}

impl TrackLibrary {
    /// Loads the saved track library from the OS-standard config path.
    pub(crate) fn load_default() -> Self {
        Self::load_from(default_storage_path())
    }

    /// Loads the saved track library from a specific storage file (or in-memory if `None`).
    #[cfg_attr(target_arch = "wasm32", allow(clippy::needless_pass_by_value))]
    pub(crate) fn load_from(storage_path: Option<PathBuf>) -> Self {
        #[cfg(target_arch = "wasm32")]
        let _ = storage_path;
        #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
        let mut lib = Self {
            #[cfg(not(target_arch = "wasm32"))]
            storage_path,
            groups: Vec::new(),
            tracks: Vec::new(),
            active_path: None,
        };
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = lib.storage_path.clone() {
            if let Ok(content) = std::fs::read_to_string(&path) {
                lib.parse_contents(&content);
            }
        }
        lib
    }

    pub(crate) fn tracks(&self) -> &[SavedTrack] {
        &self.tracks
    }

    pub(crate) fn groups(&self) -> &[String] {
        &self.groups
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tracks.is_empty() && self.groups.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn active_path(&self) -> Option<&Path> {
        self.active_path.as_deref()
    }

    pub(crate) fn missing_count(&self) -> usize {
        self.tracks.iter().filter(|t| !t.exists).count()
    }

    /// Re-checks disk existence for every saved track and returns the number of missing tracks.
    pub(crate) fn refresh_existence(&mut self) -> usize {
        #[cfg(not(target_arch = "wasm32"))]
        for track in &mut self.tracks {
            track.exists = track_path_exists(&track.path);
        }
        self.missing_count()
    }

    /// Returns the preferred existing track path (last active if still on disk, else first existing).
    pub(crate) fn preferred_existing_path(&mut self) -> Option<PathBuf> {
        self.refresh_existence();
        if let Some(active) = &self.active_path {
            if let Some(track) = self.tracks.iter().find(|t| &t.path == active && t.exists) {
                return Some(track.path.clone());
            }
        }
        self.tracks
            .iter()
            .find(|t| t.exists)
            .map(|t| t.path.clone())
    }

    /// Creates a named group (case-insensitive dedup) and persists to disk.
    /// Returns the canonical stored group name if non-empty.
    pub(crate) fn create_group(&mut self, name: &str) -> Option<String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(existing) = self
            .groups
            .iter()
            .find(|g| g.eq_ignore_ascii_case(trimmed))
            .cloned()
        {
            return Some(existing);
        }
        let owned = trimmed.to_string();
        self.groups.push(owned.clone());
        let _ = self.save();
        Some(owned)
    }

    /// Renames an existing group and updates all tracks assigned to it.
    pub(crate) fn rename_group(&mut self, old: &str, new_name: &str) -> bool {
        let trimmed = new_name.trim();
        if trimmed.is_empty() || trimmed == old {
            return false;
        }
        if self
            .groups
            .iter()
            .any(|g| g != old && g.eq_ignore_ascii_case(trimmed))
        {
            return false;
        }
        let Some(pos) = self.groups.iter().position(|g| g == old) else {
            return false;
        };
        self.groups[pos] = trimmed.to_string();
        for track in &mut self.tracks {
            if track.group.as_deref() == Some(old) {
                track.group = Some(trimmed.to_string());
            }
        }
        let _ = self.save();
        true
    }

    /// Moves all tracks in `group` back to ungrouped and deletes the group.
    pub(crate) fn ungroup(&mut self, group: &str) -> usize {
        let mut moved = 0;
        for track in &mut self.tracks {
            if track.group.as_deref() == Some(group) {
                track.group = None;
                moved += 1;
            }
        }
        self.groups.retain(|g| g != group);
        let _ = self.save();
        moved
    }

    /// Deletes a group and all saved tracks assigned to it, returning the removed tracks.
    pub(crate) fn remove_group_and_tracks(&mut self, group: &str) -> Vec<SavedTrack> {
        let mut removed = Vec::new();
        let mut kept = Vec::with_capacity(self.tracks.len());
        for track in self.tracks.drain(..) {
            if track.group.as_deref() == Some(group) {
                if self.active_path.as_deref() == Some(track.path.as_path()) {
                    self.active_path = None;
                }
                removed.push(track);
            } else {
                kept.push(track);
            }
        }
        self.tracks = kept;
        self.groups.retain(|g| g != group);
        let _ = self.save();
        removed
    }

    /// Assigns the track at `idx` to `group` (`None` = ungrouped) and persists.
    pub(crate) fn set_track_group(&mut self, idx: usize, group: Option<&str>) {
        if idx >= self.tracks.len() {
            return;
        }
        let resolved = group.and_then(|g| self.create_group(g));
        self.tracks[idx].group = resolved;
        let _ = self.save();
    }

    /// Adds a track (or updates its cached metadata if already present) without changing its
    /// existing group when `group` is `None`. If `group` is `Some(g)`, assigns it to `g`.
    pub(crate) fn upsert(
        &mut self,
        path: &Path,
        group: Option<&str>,
        duration_secs: Option<f32>,
        sample_rate: Option<u32>,
        make_active: bool,
    ) -> usize {
        let canonical = canonicalize_best_effort(path);
        let resolved_group = group.and_then(|g| self.create_group(g));
        let idx = if let Some(pos) = self.tracks.iter().position(|t| t.path == canonical) {
            let track = &mut self.tracks[pos];
            if resolved_group.is_some() {
                track.group = resolved_group;
            }
            if duration_secs.is_some() {
                track.duration_secs = duration_secs;
            }
            if sample_rate.is_some() {
                track.sample_rate = sample_rate;
            }
            track.exists = track_path_exists(&track.path);
            pos
        } else {
            self.tracks.insert(
                0,
                SavedTrack::from_path(
                    canonical.clone(),
                    resolved_group,
                    duration_secs,
                    sample_rate,
                ),
            );
            0
        };
        if make_active {
            self.active_path = Some(canonical);
        }
        let _ = self.save();
        idx
    }

    /// Marks a specific track path as missing on disk.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn mark_missing(&mut self, path: &Path) {
        let canonical = canonicalize_best_effort(path);
        for track in &mut self.tracks {
            if track.path == canonical || track.path == path {
                track.exists = false;
            }
        }
    }

    /// Removes one saved track by index and persists.
    pub(crate) fn remove_at(&mut self, idx: usize) -> Option<SavedTrack> {
        if idx >= self.tracks.len() {
            return None;
        }
        let removed = self.tracks.remove(idx);
        if self.active_path.as_deref() == Some(removed.path.as_path()) {
            self.active_path = None;
        }
        let _ = self.save();
        Some(removed)
    }

    /// Re-checks disk existence and removes all tracks whose files no longer exist.
    pub(crate) fn cleanup_missing(&mut self) -> usize {
        self.refresh_existence();
        let before = self.tracks.len();
        self.tracks.retain(|t| t.exists);
        let removed = before - self.tracks.len();
        if let Some(active) = &self.active_path {
            if !self.tracks.iter().any(|t| &t.path == active) {
                self.active_path = None;
            }
        }
        if removed > 0 {
            let _ = self.save();
        }
        removed
    }

    /// Removes every saved track reference and group, and persists.
    pub(crate) fn clear_all(&mut self) -> usize {
        let removed = self.tracks.len();
        let had_groups = !self.groups.is_empty();
        self.tracks.clear();
        self.groups.clear();
        self.active_path = None;
        if removed > 0 || had_groups {
            let _ = self.save();
        }
        removed
    }

    #[cfg_attr(
        target_arch = "wasm32",
        allow(clippy::unused_self, clippy::unnecessary_wraps)
    )]
    pub(crate) fn save(&self) -> Result<(), String> {
        #[cfg(target_arch = "wasm32")]
        {
            Ok(())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(storage_path) = &self.storage_path else {
                return Ok(());
            };
            if let Some(parent) = storage_path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("could not create config directory: {e}"))?;
            }
            let serialized = self.serialize();
            let tmp_path = storage_path.with_extension("txt.tmp");
            if std::fs::write(&tmp_path, &serialized).is_ok()
                && std::fs::rename(&tmp_path, storage_path).is_ok()
            {
                return Ok(());
            }
            let _ = std::fs::remove_file(&tmp_path);
            std::fs::write(storage_path, serialized)
                .map_err(|e| format!("could not write saved tracks: {e}"))
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn serialize(&self) -> String {
        let mut out = String::from(FILE_HEADER);
        out.push('\n');
        if let Some(active) = &self.active_path {
            if let Some(text) = active.to_str() {
                out.push_str("active\t");
                out.push_str(&escape_field(text));
                out.push('\n');
            }
        }
        for group in &self.groups {
            out.push_str("group\t");
            out.push_str(&escape_field(group));
            out.push('\n');
        }
        for track in &self.tracks {
            let Some(path_str) = track.path.to_str() else {
                continue;
            };
            let dur = track
                .duration_secs
                .map_or_else(|| "-".to_string(), |d| format!("{d:.3}"));
            let sr = track
                .sample_rate
                .map_or_else(|| "-".to_string(), |r| r.to_string());
            let grp = track
                .group
                .as_deref()
                .map_or_else(|| "-".to_string(), escape_field);
            out.push_str("track\t");
            out.push_str(&dur);
            out.push('\t');
            out.push_str(&sr);
            out.push('\t');
            out.push_str(&grp);
            out.push('\t');
            out.push_str(&escape_field(path_str));
            out.push('\n');
        }
        out
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn parse_contents(&mut self, contents: &str) {
        for raw_line in contents.lines() {
            let line = raw_line.trim_end_matches('\r');
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            match parts.as_slice() {
                ["active", encoded] => {
                    let decoded = unescape_field(encoded);
                    if !decoded.is_empty() {
                        self.active_path = Some(PathBuf::from(decoded));
                    }
                }
                ["group", encoded] => {
                    let decoded = unescape_field(encoded);
                    if !decoded.is_empty()
                        && !self.groups.iter().any(|g| g.eq_ignore_ascii_case(&decoded))
                    {
                        self.groups.push(decoded);
                    }
                }
                // v1 format (4 fields: no group)
                ["track", dur_str, sr_str, encoded] => {
                    self.push_parsed_track(dur_str, sr_str, None, encoded);
                }
                // v2 format (5 fields: with group)
                ["track", dur_str, sr_str, grp_str, encoded] => {
                    let group = if *grp_str == "-" {
                        None
                    } else {
                        let g = unescape_field(grp_str);
                        if g.is_empty() {
                            None
                        } else {
                            if !self.groups.iter().any(|x| x.eq_ignore_ascii_case(&g)) {
                                self.groups.push(g.clone());
                            }
                            Some(g)
                        }
                    };
                    self.push_parsed_track(dur_str, sr_str, group, encoded);
                }
                _ => {}
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn push_parsed_track(
        &mut self,
        dur_str: &str,
        sr_str: &str,
        group: Option<String>,
        encoded_path: &str,
    ) {
        let decoded = unescape_field(encoded_path);
        if decoded.is_empty() {
            return;
        }
        let path = PathBuf::from(decoded);
        if self.tracks.iter().any(|t| t.path == path) {
            return;
        }
        let duration_secs = if dur_str == "-" {
            None
        } else {
            dur_str
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
        };
        let sample_rate = if sr_str == "-" {
            None
        } else {
            sr_str.parse::<u32>().ok().filter(|&v| v > 0)
        };
        self.tracks.push(SavedTrack::from_path(
            path,
            group,
            duration_secs,
            sample_rate,
        ));
    }
}

pub(crate) fn format_duration(secs: f32) -> String {
    let clamped = secs.max(0.0);
    let total = clamped.round() as u64;
    let mins = total / 60;
    let rem = total % 60;
    if mins == 0 && clamped < 10.0 {
        format!("{clamped:.1}s")
    } else {
        format!("{mins}:{rem:02}")
    }
}

fn track_path_exists(path: &Path) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        true
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        path.is_file()
    }
}

fn display_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn default_storage_path() -> Option<PathBuf> {
    #[cfg(target_arch = "wasm32")]
    {
        None
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("rackkit-studio")
                .join("tracks.txt")
        })
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA").map(|appdata| {
            PathBuf::from(appdata)
                .join("rackkit-studio")
                .join("tracks.txt")
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_arch = "wasm32")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(xdg).join("rackkit-studio").join("tracks.txt"));
        }
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join(".config")
                .join("rackkit-studio")
                .join("tracks.txt")
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn escape_field(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '\t' => out.push_str("%09"),
            '\n' => out.push_str("%0A"),
            '\r' => out.push_str("%0D"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(not(target_arch = "wasm32"))]
fn unescape_field(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = &input[i + 1..i + 3];
            if let Ok(val) = u8::from_str_radix(hex, 16) {
                out.push(val);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "rackkit-studio-tracks-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn round_trips_grouped_tracks_rename_cleanup_and_clear_all() {
        let dir = unique_temp_dir("groups");
        let store = dir.join("tracks.txt");
        let track_a = dir.join("01 My Track % 100.wav");
        let track_b = dir.join("02 Ephemeral.flac");
        let track_c = dir.join("03 Solo.mp3");
        std::fs::write(&track_a, b"stub-a").expect("write track a");
        std::fs::write(&track_b, b"stub-b").expect("write track b");
        std::fs::write(&track_c, b"stub-c").expect("write track c");

        let mut lib = TrackLibrary::load_from(Some(store.clone()));
        assert!(lib.is_empty());

        lib.upsert(
            &track_a,
            Some("Mastering Refs"),
            Some(125.4),
            Some(44_100),
            true,
        );
        lib.upsert(
            &track_b,
            Some("Mastering Refs"),
            Some(12.0),
            Some(48_000),
            false,
        );
        lib.upsert(&track_c, None, Some(45.0), Some(44_100), false);
        lib.create_group("Empty Group");
        assert_eq!(lib.tracks().len(), 3);
        assert_eq!(lib.groups(), &["Mastering Refs", "Empty Group"]);

        // Reload from disk and verify groups, metadata, and escaping persisted.
        let mut reloaded = TrackLibrary::load_from(Some(store.clone()));
        assert_eq!(reloaded.tracks().len(), 3);
        assert_eq!(reloaded.groups(), &["Mastering Refs", "Empty Group"]);
        assert_eq!(
            reloaded.tracks()[2].group.as_deref(),
            Some("Mastering Refs")
        );
        assert_eq!(reloaded.tracks()[0].group, None);
        assert_eq!(
            reloaded.active_path(),
            Some(canonicalize_best_effort(&track_a).as_path())
        );

        // Rename group and verify persistence.
        assert!(reloaded.rename_group("Mastering Refs", "Hi-Fi Refs"));
        let mut after_rename = TrackLibrary::load_from(Some(store.clone()));
        assert_eq!(after_rename.groups(), &["Hi-Fi Refs", "Empty Group"]);
        assert_eq!(
            after_rename.tracks()[2].group.as_deref(),
            Some("Hi-Fi Refs")
        );

        // Delete track_b on disk and run cleanup_missing.
        std::fs::remove_file(&track_b).expect("remove track b");
        assert_eq!(after_rename.refresh_existence(), 1);
        assert_eq!(after_rename.cleanup_missing(), 1);
        assert_eq!(after_rename.tracks().len(), 2);

        // Ungroup preserves tracks and removes the group.
        assert_eq!(after_rename.ungroup("Hi-Fi Refs"), 1);
        assert_eq!(after_rename.groups(), &["Empty Group"]);
        assert!(after_rename.tracks().iter().all(|t| t.group.is_none()));

        // Clear all removes tracks and groups and persists.
        assert_eq!(after_rename.clear_all(), 2);
        assert!(after_rename.is_empty());
        let after_clear = TrackLibrary::load_from(Some(store));
        assert!(after_clear.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
