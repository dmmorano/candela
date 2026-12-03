//! The session's scans on disk, as scanned, so earlier frames can be
//! adjusted again without holding them all in memory.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use opticfilm::{Image, InfraredImage};

const MAGIC: &[u8; 4] = b"CND1";

/// The session's cache folder, emptied: earlier sessions' frames are gone
/// with them.
pub fn session_dir() -> PathBuf {
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
    let dir = home.join("Library").join("Caches").join("Candela");
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Empties the cache folder.
pub fn clear(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

/// Writes a scan and its infrared pass, little-endian 16-bit.
pub fn store(path: &Path, image: &Image, infrared: Option<&InfraredImage>) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut out = BufWriter::new(File::create(path)?);
    out.write_all(MAGIC)?;
    write_plane(&mut out, image.width, image.height, image.dpi, &image.data)?;
    match infrared {
        Some(ir) => {
            out.write_all(&[1])?;
            write_plane(&mut out, ir.width, ir.height, ir.dpi, &ir.data)?;
        }
        None => out.write_all(&[0])?,
    }
    out.flush()
}

/// Reads what `store` wrote.
pub fn load(path: &Path) -> io::Result<(Image, Option<InfraredImage>)> {
    let mut input = BufReader::new(File::open(path)?);
    let mut magic = [0u8; 4];
    input.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err(io::Error::other("not a Candela cache file"));
    }
    let (width, height, dpi, data) = read_plane(&mut input, 3)?;
    let image = Image { width, height, dpi, data };
    let mut flag = [0u8; 1];
    input.read_exact(&mut flag)?;
    let infrared = if flag[0] == 1 {
        let (width, height, dpi, data) = read_plane(&mut input, 1)?;
        Some(InfraredImage { width, height, dpi, data })
    } else {
        None
    };
    Ok((image, infrared))
}

fn write_plane(out: &mut impl Write, width: usize, height: usize, dpi: u32, data: &[u16]) -> io::Result<()> {
    for v in [width as u32, height as u32, dpi] {
        out.write_all(&v.to_le_bytes())?;
    }
    let mut bytes = Vec::with_capacity(64 * 1024);
    for chunk in data.chunks(32 * 1024) {
        bytes.clear();
        bytes.extend(chunk.iter().flat_map(|v| v.to_le_bytes()));
        out.write_all(&bytes)?;
    }
    Ok(())
}

fn read_plane(input: &mut impl Read, channels: usize) -> io::Result<(usize, usize, u32, Vec<u16>)> {
    let mut word = [0u8; 4];
    let mut next = || -> io::Result<u32> {
        input.read_exact(&mut word)?;
        Ok(u32::from_le_bytes(word))
    };
    let (width, height, dpi) = (next()? as usize, next()? as usize, next()?);
    let mut bytes = vec![0u8; width * height * channels * 2];
    input.read_exact(&mut bytes)?;
    let data = bytes.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
    Ok((width, height, dpi, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let image = Image { width: 3, height: 2, dpi: 3600, data: (0..18).map(|v| v * 1000).collect() };
        let ir = InfraredImage { width: 2, height: 1, dpi: 600, data: vec![7, 65535] };
        let path = std::env::temp_dir().join(format!("candela-cache-test-{}", std::process::id()));
        store(&path, &image, Some(&ir)).unwrap();
        let (back, back_ir) = load(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!((back.width, back.height, back.dpi, back.data), (3, 2, 3600, image.data));
        let back_ir = back_ir.unwrap();
        assert_eq!((back_ir.width, back_ir.dpi, back_ir.data), (2, 600, ir.data));
    }
}
