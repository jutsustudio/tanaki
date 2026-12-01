//! Generates a synthetic library in the tanaki library format.
//!
//! Usage: `cargo run --release --example genlib -- <out_dir> <series> <books> <pages>`

use std::env;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Instant;

use image::codecs::jpeg::JpegEncoder;
use image::{ImageBuffer, Luma};
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

const PAGE_WIDTH: u32 = 800;
const PAGE_HEIGHT: u32 = 1200;
const PAGE_QUALITY: u8 = 60;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let (out_dir, series, books, pages) = match parse_args(&args) {
        Some(parsed) => parsed,
        None => {
            eprintln!("usage: genlib <out_dir> <series> <books> <pages>");
            return ExitCode::from(2);
        }
    };

    match run(&out_dir, series, books, pages) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("genlib: {err}");
            ExitCode::FAILURE
        }
    }
}

fn parse_args(args: &[String]) -> Option<(PathBuf, usize, usize, usize)> {
    if args.len() != 4 {
        return None;
    }
    let series = args[1].parse().ok()?;
    let books = args[2].parse().ok()?;
    let pages = args[3].parse().ok()?;
    Some((PathBuf::from(&args[0]), series, books, pages))
}

fn run(out_dir: &Path, series: usize, books: usize, pages: usize) -> io::Result<()> {
    let started = Instant::now();
    fs::create_dir_all(out_dir)?;

    let jpeg = page_jpeg();

    let workers = thread::available_parallelism().map_or(1, |n| n.get()).min(series.max(1));
    let next = AtomicUsize::new(0);
    let mut written = 0u64;

    thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let jpeg = &jpeg;
            let next = &next;
            handles.push(scope.spawn(move || -> io::Result<u64> {
                let mut bytes = 0;
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= series {
                        return Ok(bytes);
                    }
                    bytes += write_series(out_dir, index + 1, books, pages, jpeg)?;
                }
            }));
        }
        for handle in handles {
            written += handle.join().expect("worker thread panicked")?;
        }
        Ok::<(), io::Error>(())
    })?;

    let elapsed = started.elapsed();
    println!(
        "wrote {series} series, {books} books, {} pages, {:.1} MiB in {:.2} s",
        series * books * pages,
        written as f64 / (1024.0 * 1024.0),
        elapsed.as_secs_f64()
    );
    Ok(())
}

fn write_series(out_dir: &Path, index: usize, books: usize, pages: usize, jpeg: &[u8]) -> io::Result<u64> {
    let title = format!("Series {index:04}");
    let dir = out_dir.join(&title);
    fs::create_dir_all(&dir)?;

    let series_json = format!(
        concat!(
            "{{\n",
            "  \"title\": \"{title}\",\n",
            "  \"altTitles\": [\"Alt {index:04}\"],\n",
            "  \"summary\": \"Synthetic series\",\n",
            "  \"status\": \"ongoing\",\n",
            "  \"type\": \"manga\",\n",
            "  \"readingDirection\": \"RIGHT_TO_LEFT\",\n",
            "  \"year\": 2020,\n",
            "  \"authors\": [{{\"name\": \"Author 1\", \"role\": \"writer\"}}],\n",
            "  \"genres\": [\"Action\"]\n",
            "}}\n"
        ),
        title = title,
        index = index
    );
    fs::write(dir.join("series.json"), series_json)?;

    let mut bytes = 0;
    for book in 1..=books {
        let name = if book % 10 == 5 { format!("{book:04}.5.cbz") } else { format!("{book:04}.cbz") };
        bytes += write_book(&dir.join(name), &title, book, pages, jpeg)?;
    }
    Ok(bytes)
}

fn write_book(path: &Path, series_title: &str, book: usize, pages: usize, jpeg: &[u8]) -> io::Result<u64> {
    let number = if book % 10 == 5 { format!("{book}.5") } else { book.to_string() };
    let xml = comic_info_xml(series_title, &number, book, pages);

    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let mut zip = zip::ZipWriter::new(File::create(path)?);
    let mut bytes = 0u64;

    zip.start_file("ComicInfo.xml", options).map_err(zip_error)?;
    zip.write_all(xml.as_bytes())?;
    bytes += xml.len() as u64;

    for page in 1..=pages {
        zip.start_file(format!("{page:03}.jpg"), options).map_err(zip_error)?;
        zip.write_all(jpeg)?;
        bytes += jpeg.len() as u64;
    }

    zip.finish().map_err(zip_error)?;
    Ok(bytes)
}

fn comic_info_xml(series_title: &str, number: &str, chapter: usize, pages: usize) -> String {
    let mut xml = String::with_capacity(512 + pages * 60);
    xml.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<ComicInfo>\n");
    xml.push_str(&format!("  <Series>{series_title}</Series>\n"));
    xml.push_str(&format!("  <Number>{number}</Number>\n"));
    xml.push_str(&format!("  <Title>Chapter {chapter}</Title>\n"));
    xml.push_str("  <Writer>Author 1</Writer>\n");
    xml.push_str("  <Year>2020</Year>\n");
    xml.push_str(&format!("  <PageCount>{pages}</PageCount>\n"));
    xml.push_str("  <Pages>\n");
    for page in 0..pages {
        xml.push_str(&format!(
            "    <Page Image=\"{page}\" ImageWidth=\"{PAGE_WIDTH}\" ImageHeight=\"{PAGE_HEIGHT}\"/>\n"
        ));
    }
    xml.push_str("  </Pages>\n</ComicInfo>\n");
    xml
}

fn page_jpeg() -> Vec<u8> {
    let mut image = ImageBuffer::<Luma<u8>, Vec<u8>>::new(PAGE_WIDTH, PAGE_HEIGHT);
    for y in 0..PAGE_HEIGHT {
        for x in 0..PAGE_WIDTH {
            let gradient = (x * 255 / PAGE_WIDTH + y * 255 / PAGE_HEIGHT) as f32 / 2.0;
            let wave = (x as f32 * 0.02).sin() * 3.0 + (y as f32 * 0.015).cos() * 3.0;
            image.put_pixel(x, y, Luma([(gradient + wave).clamp(0.0, 255.0) as u8]));
        }
    }

    let mut buf = Vec::new();
    JpegEncoder::new_with_quality(&mut buf, PAGE_QUALITY)
        .encode_image(&image)
        .expect("encoding a grayscale JPEG cannot fail");
    buf
}

fn zip_error(err: zip::result::ZipError) -> io::Error {
    io::Error::other(err)
}
