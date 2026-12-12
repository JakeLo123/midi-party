//! Lists the presets in an `.sf2` file by reading only its preset headers, so a
//! picker can show a large SoundFont without loading its sample data.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use crate::error::AudioError;

/// One preset header (`phdr` record) of a SoundFont.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetHeader {
    pub name: String,
    /// 128 and above are drum kits.
    pub bank: u16,
    pub program: u16,
}

const PHDR_RECORD_LEN: u32 = 38;

fn bad(msg: &str) -> AudioError {
    AudioError::SoundFont(msg.to_string())
}

fn read_id<R: Read>(r: &mut R) -> std::io::Result<[u8; 4]> {
    let mut id = [0u8; 4];
    r.read_exact(&mut id)?;
    Ok(id)
}

fn read_u32<R: Read>(r: &mut R) -> std::io::Result<u32> {
    Ok(u32::from_le_bytes(read_id(r)?))
}

/// Every preset header in the file, in file order, without the terminal `EOP` record.
pub fn read_preset_headers(path: impl AsRef<Path>) -> Result<Vec<PresetHeader>, AudioError> {
    let mut r = BufReader::new(File::open(path)?);
    if &read_id(&mut r)? != b"RIFF" {
        return Err(bad("not a RIFF file"));
    }
    let _riff_len = read_u32(&mut r)?;
    if &read_id(&mut r)? != b"sfbk" {
        return Err(bad("not a SoundFont (sfbk) file"));
    }
    loop {
        let id = read_id(&mut r).map_err(|_| bad("no pdta chunk"))?;
        let len = read_u32(&mut r)?;
        if &id == b"LIST" && &read_id(&mut r)? == b"pdta" {
            return read_phdr(&mut r, len - 4);
        }
        let skip = if &id == b"LIST" { len - 4 } else { len };
        r.seek(SeekFrom::Current(i64::from(skip + (len & 1))))?;
    }
}

fn read_phdr<R: Read + Seek>(r: &mut R, list_len: u32) -> Result<Vec<PresetHeader>, AudioError> {
    let mut remaining = list_len;
    while remaining >= 8 {
        let id = read_id(r)?;
        let len = read_u32(r)?;
        remaining = remaining.saturating_sub(8 + len + (len & 1));
        if &id != b"phdr" {
            r.seek(SeekFrom::Current(i64::from(len + (len & 1))))?;
            continue;
        }
        if len % PHDR_RECORD_LEN != 0 {
            return Err(bad("phdr chunk has a partial record"));
        }
        let mut data = vec![0u8; len as usize];
        r.read_exact(&mut data)?;
        let records: Vec<&[u8]> = data.chunks_exact(PHDR_RECORD_LEN as usize).collect();
        let presets = records[..records.len().saturating_sub(1)]
            .iter()
            .map(|rec| {
                let name = &rec[..20];
                let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
                PresetHeader {
                    name: String::from_utf8_lossy(&name[..end]).trim().to_string(),
                    program: u16::from_le_bytes([rec[20], rec[21]]),
                    bank: u16::from_le_bytes([rec[22], rec[23]]),
                }
            })
            .collect();
        return Ok(presets);
    }
    Err(bad("no phdr chunk"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load_soundfont;

    fn asset(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/soundfonts").join(name)
    }

    #[test]
    fn matches_what_rustysynth_reads() {
        for name in ["florestan-subset.sf2", "fluidr3-standard-kit.sf2"] {
            let headers = read_preset_headers(asset(name)).unwrap();
            let font = load_soundfont(asset(name)).unwrap();
            let expected: Vec<PresetHeader> = font
                .get_presets()
                .iter()
                .map(|p| PresetHeader {
                    name: p.get_name().trim().to_string(),
                    bank: p.get_bank_number() as u16,
                    program: p.get_patch_number() as u16,
                })
                .collect();
            assert_eq!(headers, expected, "{name}");
        }
        assert_eq!(read_preset_headers(asset("florestan-subset.sf2")).unwrap().len(), 17);
    }

    #[test]
    fn rejects_a_file_that_is_not_a_soundfont() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        assert!(read_preset_headers(path).is_err());
    }
}
