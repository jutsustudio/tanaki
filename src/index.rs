//! Compact per-book page index stored as one BLOB: for each page, LEB128 varints
//! `name_len, offset, csize, size, deflate, width+1, height+1` then the name bytes
//! (0 means an unknown dimension). About 20 bytes per page instead of a row each.

use crate::cbz::PageEntry;
use crate::dto::PageDto;
use crate::util;

#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub entry: PageEntry,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

fn put(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn take(buf: &mut &[u8]) -> Option<u64> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let (&b, rest) = buf.split_first()?;
        *buf = rest;
        let bits = u64::from(b & 0x7f);
        // Only the top bit of the last varint byte fits in 64 bits.
        if shift == 63 && bits > 1 {
            return None;
        }
        v |= bits << shift;
        if b < 0x80 {
            return Some(v);
        }
    }
    None
}

pub fn encode(pages: &[Page]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pages.len() * 24);
    for p in pages {
        let e = &p.entry;
        for v in [e.name.len() as u64, e.offset, e.csize, e.size, e.deflate as u64] {
            put(&mut out, v);
        }
        put(&mut out, p.width.map_or(0, |w| w as u64 + 1));
        put(&mut out, p.height.map_or(0, |h| h as u64 + 1));
        out.extend_from_slice(e.name.as_bytes());
    }
    out
}

/// None when the blob is corrupt.
pub fn decode(mut buf: &[u8]) -> Option<Vec<Page>> {
    let mut pages = Vec::new();
    while !buf.is_empty() {
        let name_len = take(&mut buf)? as usize;
        let (offset, csize, size, deflate) = (take(&mut buf)?, take(&mut buf)?, take(&mut buf)?, take(&mut buf)?);
        let dim = |v: u64| v.checked_sub(1).and_then(|d| u32::try_from(d).ok());
        let (width, height) = (dim(take(&mut buf)?), dim(take(&mut buf)?));
        let (raw, rest) = buf.split_at_checked(name_len)?;
        let name = std::str::from_utf8(raw).ok()?;
        let mime = util::mime_from_ext(name)?;
        buf = rest;
        pages.push(Page {
            entry: PageEntry { name: name.to_string(), mime, offset, csize, size, deflate: deflate != 0 },
            width,
            height,
        });
    }
    Some(pages)
}

/// Komga `GET /books/{id}/pages` body.
pub fn pages_json(pages: &[Page]) -> String {
    let dtos: Vec<PageDto> = pages
        .iter()
        .enumerate()
        .map(|(i, p)| PageDto {
            number: i as u32 + 1,
            file_name: p.entry.name.clone(),
            media_type: p.entry.mime,
            width: p.width,
            height: p.height,
            size_bytes: Some(p.entry.size),
            size: util::byte_size(p.entry.size),
        })
        .collect();
    serde_json::to_string(&dtos).unwrap_or_else(|_| "[]".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let pages = vec![
            Page {
                entry: PageEntry {
                    name: "ё/001.jpg".into(),
                    mime: "image/jpeg",
                    offset: 1 << 40,
                    csize: 300_000,
                    size: 300_000,
                    deflate: false,
                },
                width: Some(0),
                height: Some(1200),
            },
            Page {
                entry: PageEntry {
                    name: "b.png".into(),
                    mime: "image/png",
                    offset: 7,
                    csize: 5,
                    size: 9,
                    deflate: true,
                },
                width: None,
                height: None,
            },
        ];
        let blob = encode(&pages);
        assert!(blob.len() < 40);
        assert_eq!(decode(&blob), Some(pages));
        assert_eq!(decode(&blob[..blob.len() - 1]), None);
    }

    #[test]
    fn rejected_varint_overflow() {
        // Ten-byte varint whose last byte does not fit in 64 bits.
        let blob = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x02];
        assert_eq!(take(&mut &blob[..]), None);
    }
}
