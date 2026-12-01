//! `series.json` and `ComicInfo.xml` parsing. Both are lenient: bad fields are dropped.

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Person {
    pub name: String,
    #[serde(default)]
    pub role: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct SourceRef {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

/// The library contract's `series.json`; every field optional, unknown fields ignored.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SeriesJson {
    pub title: Option<String>,
    pub alt_titles: Vec<String>,
    pub summary: Option<String>,
    pub status: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub reading_mode: Option<String>,
    pub reading_direction: Option<String>,
    pub age_rating: Option<i32>,
    pub year: Option<i32>,
    pub publisher: Option<String>,
    pub language: Option<String>,
    pub authors: Vec<Person>,
    pub genres: Vec<String>,
    pub tags: Vec<String>,
    pub source: Option<SourceRef>,
}

pub fn parse_series_json(bytes: &[u8]) -> Result<SeriesJson, String> {
    let mut s: SeriesJson = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    for field in [&mut s.title, &mut s.summary, &mut s.status, &mut s.kind, &mut s.reading_mode].into_iter().chain([
        &mut s.reading_direction,
        &mut s.publisher,
        &mut s.language,
    ]) {
        *field = clean(field.take());
    }
    for list in [&mut s.alt_titles, &mut s.genres, &mut s.tags] {
        list.retain_mut(|t| {
            *t = t.trim().to_string();
            !t.is_empty()
        });
    }
    s.authors.retain_mut(|p| {
        p.name = p.name.trim().to_string();
        p.role = clean(p.role.take());
        !p.name.is_empty()
    });
    Ok(s)
}

fn clean(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// One `<Page>` of ComicInfo; `image` is the 0-based page index.
#[derive(Debug, Clone, PartialEq)]
pub struct ComicPage {
    pub image: u32,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ComicInfo {
    pub series: Option<String>,
    pub number: Option<String>,
    pub volume: Option<i32>,
    pub title: Option<String>,
    pub summary: Option<String>,
    pub year: Option<i32>,
    pub month: Option<u32>,
    pub day: Option<u32>,
    pub language_iso: Option<String>,
    pub web: Option<String>,
    pub page_count: Option<u32>,
    /// `Manga` element: `Yes`, `YesAndRightToLeft`, `No`.
    pub manga: Option<String>,
    /// Authors from Writer, Penciller, Inker, Colorist, Letterer, CoverArtist, Editor, Translator.
    pub authors: Vec<Person>,
    pub pages: Vec<ComicPage>,
}

/// None when the XML is not a ComicInfo document at all.
pub fn parse_comic_info(xml: &str) -> Option<ComicInfo> {
    let xml = xml.trim_start_matches('\u{feff}');
    if !is_comic_info(xml) {
        return None;
    }
    let raw: Raw = quick_xml::de::from_str(xml).ok()?;
    let num = |v: &Option<String>| v.as_deref().and_then(|s| s.trim().parse::<u32>().ok());
    let int = |v: &Option<String>| v.as_deref().and_then(|s| s.trim().parse::<i32>().ok());
    let mut authors = Vec::new();
    for (text, role) in [
        (&raw.writer, "writer"),
        (&raw.penciller, "penciller"),
        (&raw.inker, "inker"),
        (&raw.colorist, "colorist"),
        (&raw.letterer, "letterer"),
        (&raw.cover_artist, "cover"),
        (&raw.editor, "editor"),
        (&raw.translator, "translator"),
    ] {
        for name in text.iter().flat_map(|t| t.split(',')).map(str::trim).filter(|n| !n.is_empty()) {
            authors.push(Person { name: name.to_string(), role: Some(role.to_string()) });
        }
    }
    let pages = raw
        .pages
        .map(|p| p.page)
        .unwrap_or_default()
        .iter()
        .filter_map(|p| {
            Some(ComicPage {
                image: num(&p.image)?,
                width: num(&p.width).filter(|w| *w > 0),
                height: num(&p.height).filter(|h| *h > 0),
            })
        })
        .collect();
    Some(ComicInfo {
        series: clean(raw.series),
        number: clean(raw.number),
        volume: int(&raw.volume),
        title: clean(raw.title),
        summary: clean(raw.summary),
        year: int(&raw.year),
        month: num(&raw.month),
        day: num(&raw.day),
        language_iso: clean(raw.language_iso),
        web: clean(raw.web),
        page_count: num(&raw.page_count),
        manga: clean(raw.manga),
        authors,
        pages,
    })
}

/// Whether the root element is `ComicInfo` (serde does not check it).
fn is_comic_info(xml: &str) -> bool {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) => return e.name().as_ref() == "ComicInfo",
            Ok(Event::Eof) | Err(_) => return false,
            _ => {}
        }
    }
}

/// Everything as text so one malformed number does not reject the document.
#[derive(Deserialize)]
#[serde(rename = "ComicInfo", rename_all = "PascalCase")]
struct Raw {
    series: Option<String>,
    number: Option<String>,
    volume: Option<String>,
    title: Option<String>,
    summary: Option<String>,
    year: Option<String>,
    month: Option<String>,
    day: Option<String>,
    #[serde(rename = "LanguageISO")]
    language_iso: Option<String>,
    web: Option<String>,
    page_count: Option<String>,
    manga: Option<String>,
    writer: Option<String>,
    penciller: Option<String>,
    inker: Option<String>,
    colorist: Option<String>,
    letterer: Option<String>,
    cover_artist: Option<String>,
    editor: Option<String>,
    translator: Option<String>,
    pages: Option<RawPages>,
}

#[derive(Deserialize)]
struct RawPages {
    #[serde(rename = "Page", default)]
    page: Vec<RawPage>,
}

#[derive(Deserialize)]
struct RawPage {
    #[serde(rename = "@Image")]
    image: Option<String>,
    #[serde(rename = "@ImageWidth")]
    width: Option<String>,
    #[serde(rename = "@ImageHeight")]
    height: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<ComicInfo xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xsd="http://www.w3.org/2001/XMLSchema">
  <Series>Solo</Series><Number>10.5</Number><Volume>2</Volume><Title>Ch</Title><Summary>S</Summary>
  <Year>2020</Year><Month>3</Month><Day>4</Day><LanguageISO>ko</LanguageISO><Web>https://e.org/c</Web>
  <PageCount>2</PageCount><Manga>YesAndRightToLeft</Manga><Writer>A, B</Writer><Translator>T</Translator>
  <Pages><Page Image="0" ImageWidth="800" ImageHeight="1200"/><Page Image="1" ImageWidth="0"/><Page/></Pages>
</ComicInfo>"#;

    fn person(name: &str, role: &str) -> Person {
        Person { name: name.into(), role: Some(role.into()) }
    }

    #[test]
    fn full_comic_info() {
        let ci = parse_comic_info(&format!("\u{feff}{FULL}")).unwrap();
        assert_eq!(
            ci,
            ComicInfo {
                series: Some("Solo".into()),
                number: Some("10.5".into()),
                volume: Some(2),
                title: Some("Ch".into()),
                summary: Some("S".into()),
                year: Some(2020),
                month: Some(3),
                day: Some(4),
                language_iso: Some("ko".into()),
                web: Some("https://e.org/c".into()),
                page_count: Some(2),
                manga: Some("YesAndRightToLeft".into()),
                authors: vec![person("A", "writer"), person("B", "writer"), person("T", "translator")],
                pages: vec![
                    ComicPage { image: 0, width: Some(800), height: Some(1200) },
                    ComicPage { image: 1, width: None, height: None },
                ],
            }
        );
    }

    #[test]
    fn bad_number_drops_only_that_field() {
        let ci =
            parse_comic_info("<ComicInfo><Year>abc</Year><Title> T </Title><Number></Number></ComicInfo>").unwrap();
        assert_eq!((ci.year, ci.title.as_deref(), ci.number), (None, Some("T"), None));
    }

    #[test]
    fn not_comic_info() {
        assert_eq!(parse_comic_info("<Foo/>"), None);
        assert_eq!(parse_comic_info("not xml"), None);
    }

    #[test]
    fn series_json_full_and_cleaned() {
        let s = parse_series_json(
            br#"{"title":" T ","altTitles":["A",""],"status":"ongoing","type":"manhwa","readingDirection":"WEBTOON",
                "ageRating":16,"authors":[{"name":"X","role":"writer"},{"name":" "}],"source":{"id":"s","url":"https://e"},"unknown":1}"#,
        )
        .unwrap();
        assert_eq!(s.title.as_deref(), Some("T"));
        assert_eq!(s.alt_titles, ["A"]);
        assert_eq!(s.kind.as_deref(), Some("manhwa"));
        assert_eq!(s.reading_direction.as_deref(), Some("WEBTOON"));
        assert_eq!(s.age_rating, Some(16));
        assert_eq!(s.authors, [person("X", "writer")]);
        assert_eq!(s.source, Some(SourceRef { id: Some("s".into()), url: Some("https://e".into()) }));
    }

    #[test]
    fn series_json_empty_and_invalid() {
        assert_eq!(parse_series_json(b"{}").unwrap(), SeriesJson::default());
        assert!(parse_series_json(b"not json").is_err());
    }
}
