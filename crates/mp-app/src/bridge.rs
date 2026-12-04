//! The UI side of the audio engine: owns the device stream and the handle,
//! keeps one synth per track in step with the song's instruments, and does the
//! per-frame housekeeping.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use mp_audio::stream::{open_default_output, AudioOutput};
use mp_audio::{
    has_drum_kit, load_soundfont, loop_seconds, read_preset_headers, render_song_from, AudioError, EngineHandle,
    PresetHeader, SoundFontSynth, DRUM_CHANNEL, MAX_TRACKS,
};
use mp_core::{Instrument, Song, Track};
use rustysynth::SoundFont;

pub struct Audio {
    _output: AudioOutput,
    pub handle: EngineHandle,
    pub sample_rate: u32,
    /// Used for tracks whose instrument has no path yet.
    pub default_sf2: PathBuf,
    /// Used instead for channel-10 tracks whose instrument has no path yet;
    /// `None` when the default SoundFont has drum kits of its own.
    pub drum_sf2: Option<PathBuf>,
    fonts: HashMap<PathBuf, Arc<SoundFont>>,
    /// Which SoundFont each track's synth was built from.
    installed: Vec<Option<PathBuf>>,
    /// The SoundFont the engine's preview synth was built from.
    preview_font: Option<PathBuf>,
    /// The folder whose `.sf2` files the picker offers besides the default.
    library_dir: PathBuf,
    /// Preset headers by file, with the modification time they were read at.
    headers: HashMap<PathBuf, (Option<SystemTime>, Vec<PresetHeader>)>,
}

/// One sound a SoundFont offers, by the name stored in the file.
#[derive(Clone, Debug, PartialEq)]
pub struct PresetInfo {
    pub bank: u16,
    pub program: u8,
    pub name: String,
}

/// The instruments and drum kits one SoundFont offers the picker.
#[derive(Clone, Debug, PartialEq)]
pub struct FontPresets {
    /// The file to preview with.
    pub font: PathBuf,
    /// The path a pick stores in the track; empty means the app's default (or,
    /// on channel 10, its drum kit).
    pub store: PathBuf,
    /// The file name without its extension.
    pub label: String,
    pub instruments: Vec<PresetInfo>,
    pub kits: Vec<PresetInfo>,
}

/// The bank-0 presets (`drums = false`) or the bank-128 kits among `headers`,
/// sorted by program with duplicates dropped.
fn presets_in(headers: &[PresetHeader], drums: bool) -> Vec<PresetInfo> {
    let mut presets: Vec<PresetInfo> = headers
        .iter()
        .filter(|p| if drums { p.bank >= 128 } else { p.bank == 0 })
        .filter_map(|p| Some(PresetInfo { bank: p.bank, program: u8::try_from(p.program).ok().filter(|n| *n <= 127)?, name: p.name.clone() }))
        .collect();
    presets.sort_by_key(|p| p.program);
    presets.dedup_by_key(|p| p.program);
    presets
}

/// Every `.sf2` file directly inside `dir`, sorted by file name. A missing folder has none.
pub fn library_fonts(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut fonts: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("sf2")))
        .collect();
    fonts.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    fonts
}

/// One SoundFont the picker lists: the file, what a pick stores, and whether its
/// instruments and its kits are offered.
#[derive(Clone, Debug, PartialEq)]
struct Source {
    font: PathBuf,
    store: PathBuf,
    instruments: bool,
    kits: bool,
}

/// The SoundFonts the picker offers a track whose own font is `own` (empty for
/// none), in order: the default, the app's drum kit, the track's own font, then
/// the library. A file reached by two routes is listed once, by its first.
fn sources(default: &Path, drums: Option<&Path>, own: &Path, library: &[PathBuf]) -> Vec<Source> {
    let mut list = vec![Source { font: default.to_path_buf(), store: PathBuf::new(), instruments: true, kits: drums.is_none() }];
    if let Some(kit) = drums {
        list.push(Source { font: kit.to_path_buf(), store: PathBuf::new(), instruments: false, kits: true });
    }
    let others = std::iter::once(own).filter(|p| !p.as_os_str().is_empty()).chain(library.iter().map(PathBuf::as_path));
    let mut seen: Vec<PathBuf> = list.iter().map(|s| same_file_key(&s.font)).collect();
    for font in others {
        let key = same_file_key(font);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        list.push(Source { font: font.to_path_buf(), store: font.to_path_buf(), instruments: true, kits: true });
    }
    list
}

fn same_file_key(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// The SoundFont a track should use: its own, or when it has none, the drum kit
/// on channel 10 and the default elsewhere.
pub fn track_sf2(track: &mp_core::Track, default: &Path, drums: Option<&Path>) -> PathBuf {
    match &track.instrument {
        Instrument::SoundFont { path, .. } if !path.as_os_str().is_empty() => path.clone(),
        Instrument::SoundFont { .. } => match drums {
            Some(kit) if track.channel == DRUM_CHANNEL => kit.to_path_buf(),
            _ => default.to_path_buf(),
        },
    }
}

impl Audio {
    /// Opens the default output device and loads the default SoundFont. The drum
    /// kit is only loaded once a channel-10 track needs it. `library_dir` holds
    /// extra SoundFonts for the picker.
    pub fn open(default_sf2: &Path, drum_sf2: &Path, library_dir: &Path) -> Result<Self, AudioError> {
        let (output, handle) = open_default_output()?;
        let sample_rate = output.sample_rate;
        let default_font = load_soundfont(default_sf2)?;
        let drum_sf2 = (!has_drum_kit(&default_font)).then(|| drum_sf2.to_path_buf());
        let mut fonts = HashMap::new();
        fonts.insert(default_sf2.to_path_buf(), default_font);
        Ok(Self {
            _output: output,
            handle,
            sample_rate,
            default_sf2: default_sf2.to_path_buf(),
            drum_sf2,
            fonts,
            installed: Vec::new(),
            preview_font: None,
            library_dir: library_dir.to_path_buf(),
            headers: HashMap::new(),
        })
    }

    fn font(&mut self, path: &Path) -> Result<Arc<SoundFont>, AudioError> {
        if let Some(f) = self.fonts.get(path) {
            return Ok(Arc::clone(f));
        }
        let f = load_soundfont(path)?;
        self.fonts.insert(path.to_path_buf(), Arc::clone(&f));
        Ok(f)
    }

    fn preset_headers(&mut self, path: &Path) -> Result<Vec<PresetHeader>, AudioError> {
        let modified = std::fs::metadata(path)?.modified().ok();
        if let Some((at, headers)) = self.headers.get(path) {
            if *at == modified {
                return Ok(headers.clone());
            }
        }
        let headers = read_preset_headers(path)?;
        self.headers.insert(path.to_path_buf(), (modified, headers.clone()));
        Ok(headers)
    }

    /// Every SoundFont the picker offers `track`, with the instruments and drum kits
    /// in each. Fonts that cannot be read are left out.
    pub fn presets_for(&mut self, track: &Track) -> Vec<FontPresets> {
        let Instrument::SoundFont { path: own, .. } = &track.instrument;
        let library = library_fonts(&self.library_dir);
        let sources = sources(&self.default_sf2, self.drum_sf2.as_deref(), own, &library);
        sources
            .into_iter()
            .filter_map(|s| {
                let headers = self.preset_headers(&s.font).ok()?;
                let label = s.font.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                Some(FontPresets {
                    instruments: if s.instruments { presets_in(&headers, false) } else { Vec::new() },
                    kits: if s.kits { presets_in(&headers, true) } else { Vec::new() },
                    font: s.font,
                    store: s.store,
                    label,
                })
            })
            .filter(|f| !f.instruments.is_empty() || !f.kits.is_empty())
            .collect()
    }

    /// The name the track's SoundFont gives its current sound, if the font has it.
    pub fn preset_name(&mut self, track: &Track) -> Option<String> {
        let Instrument::SoundFont { bank, preset, .. } = &track.instrument;
        let path = track_sf2(track, &self.default_sf2, self.drum_sf2.as_deref());
        let font = self.font(&path).ok()?;
        let wanted_bank = if track.is_drums() { 128 + i32::from(*bank) } else { i32::from(*bank) };
        font.get_presets()
            .iter()
            .find(|p| p.get_bank_number() == wanted_bank && p.get_patch_number() == i32::from(*preset))
            .map(|p| p.get_name().to_string())
    }

    /// Plays one short note of a sound on the engine's preview synth, which is
    /// separate from every track's synth so browsing changes nothing in the song.
    pub fn preview(&mut self, font: &Path, channel: u8, bank: u16, program: u8, key: u8, velocity: u8) -> Result<(), AudioError> {
        if self.preview_font.as_deref() != Some(font) {
            let loaded = self.font(font)?;
            let synth = SoundFontSynth::new(&loaded, self.sample_rate)?;
            self.handle.set_preview_synth(Box::new(synth))?;
            self.preview_font = Some(font.to_path_buf());
        }
        self.handle.preview_note(channel, bank, program, key, velocity, 0.3)
    }

    /// The loaded SoundFont for each track (falling back to the default), for
    /// offline rendering. Loads anything not cached yet.
    pub fn fonts_for(&mut self, song: &Song) -> Vec<Option<Arc<SoundFont>>> {
        let default = self.default_sf2.clone();
        let drums = self.drum_sf2.clone();
        song.tracks
            .iter()
            .map(|t| {
                let path = track_sf2(t, &default, drums.as_deref());
                self.font(&path).or_else(|_| self.font(&default)).ok()
            })
            .collect()
    }

    /// Publishes the song to the engine and (re)builds the synth of any track
    /// whose SoundFont changed. Returns human-readable warnings (a SoundFont
    /// that failed to load falls back to the default one).
    pub fn sync_song(&mut self, song: &Song) -> Vec<String> {
        let mut warnings = Vec::new();
        for (i, track) in song.tracks.iter().enumerate().take(MAX_TRACKS) {
            let wanted = track_sf2(track, &self.default_sf2, self.drum_sf2.as_deref());
            if self.installed.get(i).and_then(|p| p.as_deref()) == Some(wanted.as_path()) {
                continue;
            }
            let font = match self.font(&wanted) {
                Ok(f) => f,
                Err(e) => {
                    warnings.push(format!("{}: {e}; using default SoundFont", wanted.display()));
                    match self.font(&self.default_sf2.clone()) {
                        Ok(f) => f,
                        Err(e) => {
                            warnings.push(format!("default SoundFont: {e}"));
                            continue;
                        }
                    }
                }
            };
            let result = SoundFontSynth::new(&font, self.sample_rate)
                .and_then(|synth| self.handle.set_synth(i, Box::new(synth)));
            match result {
                Ok(()) => {
                    if self.installed.len() <= i {
                        self.installed.resize(i + 1, None);
                    }
                    self.installed[i] = Some(wanted);
                }
                Err(e) => warnings.push(format!("track {}: {e}", i + 1)),
            }
        }
        let mut rendered = render_song_from(song);
        rendered.loop_range = loop_seconds(song);
        self.handle.set_song(rendered);
        warnings
    }

    pub fn is_playing(&self) -> bool {
        self.handle.transport().is_playing()
    }

    pub fn playhead_seconds(&self) -> f64 {
        self.handle.transport().playhead_seconds()
    }

    pub fn play_from(&mut self, seconds: f64) -> Result<(), AudioError> {
        self.handle.seek_seconds(seconds)?;
        self.handle.play()
    }

    pub fn stop(&mut self) -> Result<(), AudioError> {
        self.handle.stop()
    }

    pub fn seek(&mut self, seconds: f64) -> Result<(), AudioError> {
        self.handle.seek_seconds(seconds)
    }

    pub fn set_metronome(&mut self, on: bool) -> Result<(), AudioError> {
        self.handle.set_metronome(on)
    }

    pub fn audition(&mut self, track: usize, key: u8, velocity: u8) -> Result<(), AudioError> {
        self.handle.audition(track, key, velocity, 0.3)
    }

    /// Once-per-frame housekeeping: free what the audio thread handed back.
    pub fn frame_tick(&mut self) {
        self.handle.collect_garbage();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(bank: u16, program: u16, name: &str) -> PresetHeader {
        PresetHeader { name: name.to_string(), bank, program }
    }

    #[test]
    fn presets_split_into_instruments_and_kits() {
        let headers = [header(0, 33, "Bass"), header(8, 33, "Bass var"), header(0, 0, "Piano"), header(128, 0, "Std"), header(0, 0, "Piano dup")];
        let names = |v: Vec<PresetInfo>| v.into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!(names(presets_in(&headers, false)), ["Piano", "Bass"]);
        assert_eq!(names(presets_in(&headers, true)), ["Std"]);
    }

    #[test]
    fn sources_list_each_font_once_in_order() {
        let default = Path::new("default.sf2");
        let kit = Path::new("kit.sf2");
        let library = vec![PathBuf::from("lib/a.sf2"), PathBuf::from("lib/b.sf2")];
        let list = sources(default, Some(kit), Path::new("lib/b.sf2"), &library);
        let fonts: Vec<&str> = list.iter().map(|s| s.font.to_str().unwrap()).collect();
        assert_eq!(fonts, ["default.sf2", "kit.sf2", "lib/b.sf2", "lib/a.sf2"]);
        assert_eq!(list[0], Source { font: default.into(), store: PathBuf::new(), instruments: true, kits: false });
        assert_eq!(list[1], Source { font: kit.into(), store: PathBuf::new(), instruments: false, kits: true });
        assert_eq!(list[2].store, PathBuf::from("lib/b.sf2"));

        let list = sources(default, None, Path::new("default.sf2"), &[]);
        assert_eq!(list, vec![Source { font: default.into(), store: PathBuf::new(), instruments: true, kits: true }]);
    }

    #[test]
    fn the_library_is_the_sf2_files_in_a_folder() {
        let dir = std::env::temp_dir().join(format!("mp-library-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("nested")).unwrap();
        for name in ["b.SF2", "a.sf2", "notes.txt", "nested/c.sf2"] {
            std::fs::write(dir.join(name), b"").unwrap();
        }
        let names: Vec<String> = library_fonts(&dir).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["a.sf2", "b.SF2"]);
        assert!(library_fonts(&dir.join("missing")).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
