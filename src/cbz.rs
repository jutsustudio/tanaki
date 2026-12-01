//! CBZ (zip) indexing and page reads without full-archive decompression.

use crate::util;
use flate2::read::DeflateDecoder;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::os::unix::fs::FileExt;
use std::path::Path;
use zip::CompressionMethod;

/// One image entry of a CBZ, in reading order.
#[derive(Debug, Clone, PartialEq)]
pub struct PageEntry {
    /// Full entry name inside the archive.
    pub name: String,
    pub mime: &'static str,
    /// Absolute file offset of the entry's (possibly compressed) data.
    pub offset: u64,
    /// Compressed length (equals `size` when stored).
    pub csize: u64,
    /// Uncompressed length.
    pub size: u64,
    pub deflate: bool,
}

#[derive(Debug, Default)]
pub struct Cbz {
    pub pages: Vec<PageEntry>,
    /// Text of `ComicInfo.xml` (any case, root of the archive) when present.
    pub comic_info: Option<String>,
}

const MAX_ENTRY: u64 = 256 << 20;
const PROBE: u64 = 64 << 10;

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

fn skipped(name: &str) -> bool {
    name.split('/').any(|c| c.starts_with('.') || c == "__MACOSX")
}

/// Lists image entries in natural order and reads ComicInfo.xml.
pub fn read_cbz(path: &Path) -> io::Result<Cbz> {
    let mut zip = zip::ZipArchive::new(BufReader::new(File::open(path)?)).map_err(io::Error::other)?;
    let mut cbz = Cbz::default();
    let mut comic_info = None;
    for i in 0..zip.len() {
        let entry = zip.by_index_raw(i).map_err(io::Error::other)?;
        let name = entry.name().map_err(io::Error::other)?;
        if entry.is_dir() || skipped(&name) {
            continue;
        }
        if name.eq_ignore_ascii_case("ComicInfo.xml") {
            comic_info = Some(i);
            continue;
        }
        let Some(mime) = util::mime_from_ext(&name) else { continue };
        let deflate = match entry.compression() {
            CompressionMethod::Stored => false,
            CompressionMethod::Deflated => true,
            m => return Err(invalid(format!("{name}: unsupported compression {m}"))),
        };
        if entry.encrypted() {
            return Err(invalid(format!("{name}: encrypted")));
        }
        let offset = entry.data_start().ok_or_else(|| invalid(format!("{name}: no data offset")))?;
        let (csize, size) = (entry.compressed_size(), entry.size());
        cbz.pages.push(PageEntry { name: name.into_owned(), mime, offset, csize, size, deflate });
    }
    if let Some(i) = comic_info {
        let mut bytes = Vec::new();
        // Metadata is optional: a damaged ComicInfo.xml must not fail the whole book.
        if zip.by_index(i).map_err(io::Error::other).and_then(|e| e.take(1 << 20).read_to_end(&mut bytes)).is_ok() {
            let text = String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
            cbz.comic_info = Some(text);
        }
    }
    cbz.pages.sort_by(|a, b| util::natural_cmp(&a.name, &b.name));
    Ok(cbz)
}

/// Reads one entry's bytes with one positioned read, inflating deflate data.
pub fn read_entry(file: &File, page: &PageEntry) -> io::Result<Vec<u8>> {
    if page.size > MAX_ENTRY || page.csize > MAX_ENTRY {
        return Err(invalid("entry too large"));
    }
    let mut raw = vec![0; page.csize as usize];
    file.read_exact_at(&mut raw, page.offset)?;
    if !page.deflate {
        return Ok(raw);
    }
    let mut out = Vec::with_capacity(page.size as usize);
    DeflateDecoder::new(&raw[..]).take(page.size + 1).read_to_end(&mut out)?;
    if out.len() as u64 != page.size {
        return Err(invalid("inflated size mismatch"));
    }
    Ok(out)
}

/// Image width and height from the entry's header bytes, without decoding.
pub fn probe_dims(file: &File, page: &PageEntry) -> Option<(u32, u32)> {
    let want = if page.deflate { page.csize.min(PROBE * 2) } else { page.csize.min(PROBE) };
    let mut raw = vec![0; want as usize];
    file.read_exact_at(&mut raw, page.offset).ok()?;
    let head = if page.deflate {
        let mut out = Vec::with_capacity(PROBE as usize);
        // A truncated stream errors at the end; the bytes before it are still good.
        let _ = DeflateDecoder::new(&raw[..]).take(PROBE).read_to_end(&mut out);
        out
    } else {
        raw
    };
    let size = imagesize::blob_size(&head).ok()?;
    Some((u32::try_from(size.width).ok()?, u32::try_from(size.height).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageFormat, RgbImage};
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut buf = Vec::new();
        DynamicImage::ImageRgb8(RgbImage::new(w, h)).write_to(&mut Cursor::new(&mut buf), ImageFormat::Png).unwrap();
        buf
    }

    /// Writes a zip of (name, bytes, deflate); a name ending in `/` is a directory.
    fn archive(test: &str, entries: &[(&str, &[u8], bool)]) -> std::path::PathBuf {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes, deflate) in entries {
            let method = if *deflate { CompressionMethod::Deflated } else { CompressionMethod::Stored };
            let opts = SimpleFileOptions::default().compression_method(method);
            if name.ends_with('/') {
                w.add_directory(*name, opts).unwrap();
            } else {
                w.start_file(*name, opts).unwrap();
                w.write_all(bytes).unwrap();
            }
        }
        let path = std::env::temp_dir().join(format!("tanaki-cbz-{}-{test}.cbz", std::process::id()));
        std::fs::write(&path, w.finish().unwrap().into_inner()).unwrap();
        path
    }

    #[test]
    fn lists_images_in_natural_order() {
        let img = png(1, 1);
        let path = archive(
            "order",
            &[
                ("ComicInfo.xml", b"<ComicInfo/>", true),
                ("10.png", &img, false),
                ("2.png", &img, false),
                ("1.png", &img, false),
                (".hidden.png", &img, false),
                ("__MACOSX/1.png", &img, false),
                ("notes.txt", b"x", false),
                ("sub/", b"", false),
                ("sub/3.png", &img, false),
            ],
        );
        let cbz = read_cbz(&path).unwrap();
        let names: Vec<&str> = cbz.pages.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["1.png", "2.png", "10.png", "sub/3.png"]);
        assert_eq!(cbz.comic_info.as_deref(), Some("<ComicInfo/>"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn reads_stored_and_deflated_entries_and_dims() {
        let img = png(7, 13);
        let path = archive("read", &[("a.png", &img, false), ("b.png", &img, true)]);
        let cbz = read_cbz(&path).unwrap();
        let file = File::open(&path).unwrap();
        for page in &cbz.pages {
            assert_eq!(read_entry(&file, page).unwrap(), img);
            assert_eq!(probe_dims(&file, page), Some((7, 13)));
        }
        assert!(cbz.pages[1].deflate && !cbz.pages[0].deflate);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_non_zip_and_accepts_imageless() {
        let path = std::env::temp_dir().join(format!("tanaki-cbz-{}-notzip.cbz", std::process::id()));
        std::fs::write(&path, b"not a zip").unwrap();
        assert!(read_cbz(&path).is_err());
        std::fs::remove_file(path).unwrap();
        let path = archive("empty", &[("readme.txt", b"x", false)]);
        assert!(read_cbz(&path).unwrap().pages.is_empty());
        std::fs::remove_file(path).unwrap();
    }
}
