//! Komga REST DTOs, field-for-field with gotson/komga `interfaces/api/rest/dto`.
//! Locks, read progress and other features this server lacks are fixed values.

use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthorDto {
    pub name: String,
    pub role: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AlternateTitleDto {
    pub label: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebLinkDto {
    pub label: String,
    pub url: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeriesDto {
    pub id: String,
    pub library_id: String,
    pub name: String,
    pub url: String,
    pub created: String,
    pub last_modified: String,
    pub file_last_modified: String,
    pub books_count: u32,
    pub books_read_count: u32,
    pub books_unread_count: u32,
    pub books_in_progress_count: u32,
    pub metadata: SeriesMetadataDto,
    pub books_metadata: BookMetadataAggregationDto,
    pub deleted: bool,
    pub oneshot: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeriesMetadataDto {
    pub status: &'static str,
    pub status_lock: bool,
    pub title: String,
    pub title_lock: bool,
    pub title_sort: String,
    pub title_sort_lock: bool,
    pub summary: String,
    pub summary_lock: bool,
    pub reading_direction: String,
    pub reading_direction_lock: bool,
    pub publisher: String,
    pub publisher_lock: bool,
    pub age_rating: Option<i32>,
    pub age_rating_lock: bool,
    pub language: String,
    pub language_lock: bool,
    pub genres: Vec<String>,
    pub genres_lock: bool,
    pub tags: Vec<String>,
    pub tags_lock: bool,
    pub total_book_count: Option<u32>,
    pub total_book_count_lock: bool,
    pub sharing_labels: [String; 0],
    pub sharing_labels_lock: bool,
    pub links: Vec<WebLinkDto>,
    pub links_lock: bool,
    pub alternate_titles: Vec<AlternateTitleDto>,
    pub alternate_titles_lock: bool,
    pub created: String,
    pub last_modified: String,
    /// Mangaki extension: manga / manhwa / manhua / comic. Real Komga has no such field.
    #[serde(rename = "type")]
    pub kind: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BookMetadataAggregationDto {
    pub authors: Vec<AuthorDto>,
    pub notable_entities: [String; 0],
    pub tags: [String; 0],
    pub release_date: Option<String>,
    pub summary: String,
    pub summary_number: String,
    pub created: String,
    pub last_modified: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BookDto {
    pub id: String,
    pub series_id: String,
    pub series_title: String,
    pub library_id: String,
    pub name: String,
    pub url: String,
    pub number: u32,
    pub created: String,
    pub last_modified: String,
    pub file_last_modified: String,
    pub size_bytes: u64,
    pub size: String,
    pub media: MediaDto,
    pub metadata: BookMetadataDto,
    pub read_progress: Option<()>,
    pub deleted: bool,
    pub file_hash: String,
    pub oneshot: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaDto {
    pub status: &'static str,
    pub media_type: &'static str,
    pub pages_count: u32,
    pub comment: String,
    pub epub_divina_compatible: bool,
    pub epub_is_kepub: bool,
    pub media_profile: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BookMetadataDto {
    pub title: String,
    pub title_lock: bool,
    pub summary: String,
    pub summary_lock: bool,
    pub number: String,
    pub number_lock: bool,
    pub number_sort: f32,
    pub number_sort_lock: bool,
    pub release_date: Option<String>,
    pub release_date_lock: bool,
    pub authors: Vec<AuthorDto>,
    pub authors_lock: bool,
    pub notable_entities: [String; 0],
    pub notable_entities_lock: bool,
    pub tags: [String; 0],
    pub tags_lock: bool,
    pub isbn: String,
    pub isbn_lock: bool,
    pub links: Vec<WebLinkDto>,
    pub links_lock: bool,
    pub created: String,
    pub last_modified: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageDto {
    pub number: u32,
    pub file_name: String,
    pub media_type: &'static str,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub size_bytes: Option<u64>,
    pub size: String,
}

/// Komga `LibraryDto` for the single configured library.
pub fn library_json(id: &str, name: &str) -> String {
    serde_json::json!({
        "id": id, "name": name, "root": "",
        "importComicInfoBook": true, "importComicInfoSeries": true,
        "importComicInfoCollection": false, "importComicInfoReadList": false,
        "importComicInfoSeriesAppendVolume": false, "importEpubBook": false,
        "importEpubSeries": false, "importMylarSeries": false, "importLocalArtwork": true,
        "importBarcodeIsbn": false, "scanForceModifiedTime": false, "scanInterval": "DISABLED",
        "scanOnStartup": true, "scanCbx": true, "scanPdf": false, "scanEpub": false,
        "scanDirectoryExclusions": [], "repairExtensions": false, "convertToCbz": false,
        "emptyTrashAfterScan": true, "seriesCover": "FIRST", "hashFiles": false,
        "hashPages": false, "hashKoreader": false, "analyzeDimensions": true,
        "oneshotsDirectory": null, "unavailable": false,
    })
    .to_string()
}

/// Spring Data `PageImpl` JSON around already-serialized items.
/// `sorted` says whether the request carried a sort.
pub fn page_json(items: &[String], page: u32, size: u32, total: u64, sorted: bool) -> String {
    let total_pages = if size == 0 { 1 } else { total.div_ceil(size as u64) };
    let sort = if sorted {
        r#"{"empty":false,"sorted":true,"unsorted":false}"#
    } else {
        r#"{"empty":true,"sorted":false,"unsorted":true}"#
    };
    let mut out = String::with_capacity(items.iter().map(|s| s.len() + 1).sum::<usize>() + 512);
    out.push_str(r#"{"content":["#);
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(item);
    }
    let _ = write!(
        out,
        r#"],"pageable":{{"pageNumber":{page},"pageSize":{size},"sort":{sort},"offset":{offset},"paged":true,"unpaged":false}},"last":{last},"totalPages":{total_pages},"totalElements":{total},"first":{first},"size":{size},"number":{page},"sort":{sort},"numberOfElements":{n},"empty":{empty}}}"#,
        offset = page as u64 * size as u64,
        last = page as u64 + 1 >= total_pages,
        first = page == 0,
        n = items.len(),
        empty = items.is_empty(),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_envelope_matches_spring() {
        let v: serde_json::Value = serde_json::from_str(&page_json(&["1".into(), "2".into()], 1, 2, 5, true)).unwrap();
        assert_eq!(v["content"], serde_json::json!([1, 2]));
        assert_eq!(v["totalElements"], 5);
        assert_eq!(v["totalPages"], 3);
        assert_eq!(v["number"], 1);
        assert_eq!(v["size"], 2);
        assert_eq!(v["first"], false);
        assert_eq!(v["last"], false);
        assert_eq!(v["empty"], false);
        assert_eq!(v["numberOfElements"], 2);
        assert_eq!(v["pageable"]["offset"], 2);
        assert_eq!(v["sort"]["sorted"], true);
    }

    #[test]
    fn empty_page() {
        let v: serde_json::Value = serde_json::from_str(&page_json(&[], 0, 20, 0, false)).unwrap();
        assert_eq!(v["totalPages"], 0);
        assert_eq!(v["last"], true);
        assert_eq!(v["first"], true);
        assert_eq!(v["empty"], true);
        assert_eq!(v["content"], serde_json::json!([]));
    }
}
