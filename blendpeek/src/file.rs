//! Loading a .blend file: decompression, the file header (legacy and the
//! Blender 5.0+ "large BHead" format), and the list of blocks.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::bytes::Bytes;
use crate::dna::Dna;
use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Compression {
    None,
    Zstd,
    Gzip,
}

#[derive(Debug, Clone)]
pub struct Header {
    pub ptr_size: usize,
    pub big_endian: bool,
    /// Version as written in the header: 405 = 4.5, 503 = 5.3.
    pub version: u32,
    /// 0 = legacy 12-byte header, 1 = 17-byte header with 64-bit block lengths.
    pub format_version: u32,
    pub len: usize,
}

impl Header {
    pub fn version_string(&self) -> String {
        format!("{}.{}", self.version / 100, self.version % 100)
    }

    fn bhead_size(&self) -> usize {
        match (self.format_version, self.ptr_size) {
            (0, 4) => 20,
            (0, _) => 24,
            _ => 32,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Block {
    pub code: [u8; 4],
    pub sdna: u32,
    pub old: u64,
    pub len: usize,
    pub nr: usize,
    /// Offset of the block's data in `BlendFile::data`.
    pub start: usize,
}

impl Block {
    pub fn code_str(&self) -> String {
        self.code.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect()
    }
    /// ID blocks use a two-letter code such as `OB` or `ME`.
    pub fn is_id(&self) -> bool {
        self.code[2] == 0
            && self.code[3] == 0
            && self.code[0].is_ascii_uppercase()
            && (self.code[1].is_ascii_uppercase() || self.code[1].is_ascii_digit())
    }
}

pub struct BlendFile {
    pub path: PathBuf,
    pub file_size: u64,
    pub compression: Compression,
    pub header: Header,
    pub data: Vec<u8>,
    pub blocks: Vec<Block>,
    /// First block at each address (fallback lookup).
    pub by_addr: HashMap<u64, usize>,
    /// ID blocks by address. ID pointers resolve here, like Blender's libmap.
    pub id_map: HashMap<u64, usize>,
    /// For each block, the index of the block that starts its segment: an ID
    /// block followed by its run of DATA blocks.
    pub segment: Vec<usize>,
    /// Data blocks by (segment, address). Data addresses are only unique
    /// within one ID's segment (Blender 5 reuses them across IDs).
    pub seg_map: HashMap<(usize, u64), usize>,
    pub dna: Dna,
    pub warnings: Vec<String>,
}

impl BlendFile {
    pub fn open(path: &Path) -> Result<BlendFile> {
        let raw = std::fs::read(path).map_err(|e| Error::new(format!("{}: {}", path.display(), e)))?;
        let file_size = raw.len() as u64;
        Self::from_bytes(raw, path.to_path_buf(), file_size)
            .map_err(|e| Error::new(format!("{}: {}", path.display(), e)))
    }

    pub fn from_bytes(raw: Vec<u8>, path: PathBuf, file_size: u64) -> Result<BlendFile> {
        let (data, compression) = decompress(raw)?;
        let header = parse_header(&data)?;
        let b = Bytes::new(&data, header.big_endian);
        let mut warnings = Vec::new();
        let mut blocks = Vec::new();
        let bh = header.bhead_size();
        let ps = header.ptr_size;
        let mut pos = header.len;
        let mut saw_end = false;
        loop {
            if data.get(pos..pos + 4) == Some(b"ENDB") {
                saw_end = true;
                break;
            }
            if pos + bh > data.len() {
                break;
            }
            let mut code = [0u8; 4];
            code.copy_from_slice(&data[pos..pos + 4]);
            let (sdna, old, len, nr) = if header.format_version >= 1 {
                // LargeBHead8: code, SDNAnr(i32), old(u64), len(i64), nr(i64)
                (
                    b.i32(pos + 4).unwrap_or(-1) as i64,
                    b.u64(pos + 8).unwrap_or(0),
                    b.i64(pos + 16).unwrap_or(-1),
                    b.i64(pos + 24).unwrap_or(-1),
                )
            } else {
                // BHead4 / SmallBHead8: code, len(i32), old(ptr), SDNAnr(i32), nr(i32)
                (
                    b.i32(pos + 4 + 4 + ps).unwrap_or(-1) as i64,
                    b.ptr(pos + 8, ps).unwrap_or(0),
                    b.i32(pos + 4).unwrap_or(-1) as i64,
                    b.i32(pos + 4 + 4 + ps + 4).unwrap_or(-1) as i64,
                )
            };
            let start = pos + bh;
            if sdna < 0 || len < 0 || nr < 0 || (len as u64) > (data.len() - start) as u64 {
                warnings.push(format!("file looks truncated or corrupt at offset {pos}; read {} blocks", blocks.len()));
                break;
            }
            blocks.push(Block { code, sdna: sdna as u32, old, len: len as usize, nr: nr as usize, start });
            pos = start + len as usize;
        }
        if !saw_end && warnings.is_empty() {
            warnings.push("file has no end marker (ENDB); it may be truncated".into());
        }

        let dna_block = blocks
            .iter()
            .find(|bl| &bl.code == b"DNA1")
            .ok_or_else(|| Error::new("no SDNA (DNA1) block found; file is truncated or not a .blend"))?;
        let dna =
            Dna::parse(&data[dna_block.start..dna_block.start + dna_block.len], header.big_endian, header.ptr_size)?;
        if dna.size_mismatches > 0 {
            warnings.push(format!("SDNA: {} struct sizes disagree with their fields", dna.size_mismatches));
        }

        let mut by_addr = HashMap::with_capacity(blocks.len());
        let mut id_map = HashMap::new();
        let mut segment = Vec::with_capacity(blocks.len());
        let mut seg_map = HashMap::with_capacity(blocks.len());
        let mut seg = 0usize;
        for (i, bl) in blocks.iter().enumerate() {
            if &bl.code != b"DATA" {
                seg = i;
            }
            segment.push(seg);
            if bl.old == 0 {
                continue;
            }
            by_addr.entry(bl.old).or_insert(i);
            if bl.is_id() {
                id_map.entry(bl.old).or_insert(i);
            }
            seg_map.entry((seg, bl.old)).or_insert(i);
        }

        Ok(BlendFile {
            path,
            file_size,
            compression,
            header,
            data,
            blocks,
            by_addr,
            id_map,
            segment,
            seg_map,
            dna,
            warnings,
        })
    }

    /// Finds the block a pointer stored in block `from` points at, using the
    /// same scoping as Blender: ID pointers through the global ID map, data
    /// pointers among the DATA blocks of the same ID.
    pub fn lookup(&self, from: usize, addr: u64, want_id: bool) -> Option<usize> {
        if addr == 0 {
            return None;
        }
        let local = || self.segment.get(from).and_then(|&s| self.seg_map.get(&(s, addr)).copied());
        let id = || self.id_map.get(&addr).copied();
        // No global fallback: like Blender, a data pointer that is not among
        // its own ID's blocks resolves to nothing rather than to a stranger.
        if want_id {
            id().or_else(local)
        } else {
            local().or_else(id)
        }
    }

    pub fn bytes(&self) -> Bytes<'_> {
        Bytes::new(&self.data, self.header.big_endian)
    }

    pub fn block_data(&self, bi: usize) -> &[u8] {
        let bl = &self.blocks[bi];
        &self.data[bl.start..bl.start + bl.len]
    }

    /// Directory used to resolve `//` relative paths.
    pub fn base_dir(&self) -> PathBuf {
        self.path.parent().map(Path::to_path_buf).unwrap_or_default()
    }
}

fn decompress(raw: Vec<u8>) -> Result<(Vec<u8>, Compression)> {
    // A zstd frame, or a skippable frame (magic 0x184D2A50..=0x184D2A5F).
    let zstd = raw.starts_with(&[0x28, 0xB5, 0x2F, 0xFD])
        || (raw.len() >= 4 && raw[0] & 0xF0 == 0x50 && raw[1..4] == [0x2A, 0x4D, 0x18]);
    if zstd {
        return Ok((zstd_decompress(&raw)?, Compression::Zstd));
    }
    if raw.starts_with(&[0x1F, 0x8B]) {
        let mut out = Vec::new();
        flate2::read::MultiGzDecoder::new(&raw[..])
            .read_to_end(&mut out)
            .map_err(|e| Error::new(format!("gzip: {e}")))?;
        return Ok((out, Compression::Gzip));
    }
    Ok((raw, Compression::None))
}

/// Blender writes zstd files as many independent frames followed by a
/// skippable seek-table frame, so decode frame by frame.
fn zstd_decompress(mut input: &[u8]) -> Result<Vec<u8>> {
    use ruzstd::decoding::errors::{FrameDecoderError, ReadFrameHeaderError};
    use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};

    let mut out = Vec::with_capacity(input.len() * 4);
    let mut dec = FrameDecoder::new();
    let mut buf = vec![0u8; 1 << 16];
    while !input.is_empty() {
        match dec.init(&mut input) {
            Ok(()) => {}
            Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame { length, .. })) => {
                input = input.get(length as usize..).unwrap_or(&[]);
                continue;
            }
            Err(e) => {
                if out.is_empty() {
                    return Err(Error::new(format!("zstd: {e}")));
                }
                break; // trailing garbage after valid frames
            }
        }
        loop {
            let done = dec
                .decode_blocks(&mut input, BlockDecodingStrategy::UptoBytes(1 << 20))
                .map_err(|e| Error::new(format!("zstd: {e}")))?;
            loop {
                let n = dec.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..n]);
            }
            if done || dec.is_finished() {
                break;
            }
        }
        loop {
            let n = dec.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
    }
    Ok(out)
}

fn parse_header(data: &[u8]) -> Result<Header> {
    if data.len() < 12 || &data[0..7] != b"BLENDER" {
        return Err(Error::new("not a .blend file (missing BLENDER header)"));
    }
    let digits = |s: &[u8]| -> Option<u32> {
        if s.iter().all(u8::is_ascii_digit) {
            std::str::from_utf8(s).ok()?.parse().ok()
        } else {
            None
        }
    };
    let endian = |c: u8| -> Result<bool> {
        match c {
            b'v' => Ok(false),
            b'V' => Ok(true),
            _ => Err(Error::new(format!("unknown endianness marker '{}'", c as char))),
        }
    };
    match data[7] {
        b'_' | b'-' => {
            let version = digits(&data[9..12]).ok_or_else(|| Error::new("bad version in header"))?;
            Ok(Header {
                ptr_size: if data[7] == b'_' { 4 } else { 8 },
                big_endian: endian(data[8])?,
                version,
                format_version: 0,
                len: 12,
            })
        }
        c if c.is_ascii_digit() => {
            // BLENDER17-01v0500: header size, '-', format version, endianness, version.
            if data.len() < 17 {
                return Err(Error::new("truncated header"));
            }
            let hlen = digits(&data[7..9]).ok_or_else(|| Error::new("bad header size"))? as usize;
            if hlen != 17 || data[9] != b'-' {
                return Err(Error::new(format!(
                    "unsupported .blend header '{}' (newer than this blendpeek?)",
                    String::from_utf8_lossy(&data[..hlen.clamp(12, 17)])
                )));
            }
            let format_version = digits(&data[10..12]).ok_or_else(|| Error::new("bad format version"))?;
            if format_version != 1 {
                return Err(Error::new(format!(
                    "unsupported .blend file format version {format_version} (blendpeek knows 0 and 1)"
                )));
            }
            let version = digits(&data[13..17]).ok_or_else(|| Error::new("bad version in header"))?;
            Ok(Header { ptr_size: 8, big_endian: endian(data[12])?, version, format_version, len: 17 })
        }
        c => Err(Error::new(format!("unknown pointer-size marker '{}'", c as char))),
    }
}
