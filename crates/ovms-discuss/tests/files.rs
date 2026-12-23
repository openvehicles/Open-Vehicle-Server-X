// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Upload classification (SPEC section 26.8). Every fixture is built in
//! the test, so nothing binary is committed and each stays far under
//! 50 KiB.

use std::io::Cursor;
use std::path::Path;

use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use ovms_discuss::files::{self, Kind, Refused, UploadLimits};

/// The default 10 MiB cap, named once for the tests.
fn limits() -> UploadLimits
  {
  UploadLimits::default()
  }

/// `files::classify` with the default limits.
fn classify(name: &str, bytes: &[u8]) -> Result<files::Prepared, Refused>
  {
  files::classify(name, bytes, &limits())
  }

/// Encode an image to bytes with the given format.
fn encode(image: &DynamicImage, format: ImageFormat) -> Vec<u8>
  {
  let mut out = Vec::new();
  image.write_to(&mut Cursor::new(&mut out), format)
    .expect("the fixture encodes");
  out
  }

/// A solid-colour image, the smallest fixture every format accepts.
fn solid(width: u32, height: u32, format: ImageFormat) -> Vec<u8>
  {
  let image = DynamicImage::ImageRgb8(
    RgbImage::from_pixel(width, height, Rgb([20, 40, 60])));
  encode(&image, format)
  }

/// A JPEG whose APP1 segment carries an EXIF block with GPS tags, written
/// by hand so the test does not depend on an EXIF encoder. The image data
/// is a real JPEG; only the marker segment is assembled here.
fn jpeg_with_gps_exif() -> Vec<u8>
  {
  let jpeg = solid(8, 4, ImageFormat::Jpeg);
  assert!(jpeg.starts_with(&[0xff, 0xd8]), "a jpeg starts with SOI");
  let app1 = exif_app1();
  let mut out = Vec::with_capacity(jpeg.len() + app1.len());
  out.extend_from_slice(&jpeg[..2]);
  out.extend_from_slice(&app1);
  out.extend_from_slice(&jpeg[2..]);
  // The normal path: the input really does carry GPS before classify runs.
  assert!(out.windows(6).any(|w| w == b"Exif\0\0"), "the fixture has exif");
  assert!(has_gps(&out), "the fixture has a gps tag");
  out
  }

/// APP1: `FFE1 <len> Exif\0\0` then a little-endian TIFF with an IFD0 that
/// points at a GPS IFD holding a latitude.
fn exif_app1() -> Vec<u8>
  {
  let tiff = exif_tiff();
  let mut segment = Vec::new();
  segment.extend_from_slice(&[0xff, 0xe1]);
  let len = 2 + 6 + tiff.len();
  segment.extend_from_slice(&(len as u16).to_be_bytes());
  segment.extend_from_slice(b"Exif\0\0");
  segment.extend_from_slice(&tiff);
  segment
  }

/// The TIFF body of the GPS EXIF fixture: an IFD0 pointing at a GPS IFD
/// with a latitude, hand-assembled, little-endian.
fn exif_tiff() -> Vec<u8>
  {
  // Header (8) + IFD0 entry count and one entry (14) + next-IFD (4), then
  // the GPS IFD: count, one entry, next, and the latitude rational.
  let mut tiff = vec![0u8; 8];
  tiff[0] = b'I';
  tiff[1] = b'I';
  tiff[2] = 42;
  // IFD0 starts at offset 8.
  put_u32(&mut tiff, 4, 8);

  tiff.extend_from_slice(&1u16.to_le_bytes());
  // GPSInfo (tag 34853), type LONG, count 1. The value is the GPS IFD
  // offset, which is 8 + 2 + 12 + 4 = 26.
  tiff.extend_from_slice(&34853u16.to_le_bytes());
  tiff.extend_from_slice(&4u16.to_le_bytes());
  tiff.extend_from_slice(&1u32.to_le_bytes());
  tiff.extend_from_slice(&26u32.to_le_bytes());
  tiff.extend_from_slice(&0u32.to_le_bytes());

  // GPS IFD at offset 26: one entry, GPSLatitude (tag 2), type RATIONAL.
  tiff.extend_from_slice(&1u16.to_le_bytes());
  tiff.extend_from_slice(&2u16.to_le_bytes());
  tiff.extend_from_slice(&5u16.to_le_bytes());
  tiff.extend_from_slice(&1u32.to_le_bytes());
  // The rational sits just after this IFD: 26 + 2 + 12 + 4 = 44.
  tiff.extend_from_slice(&44u32.to_le_bytes());
  tiff.extend_from_slice(&0u32.to_le_bytes());
  // 22 degrees, 17 minutes.
  tiff.extend_from_slice(&22u32.to_le_bytes());
  tiff.extend_from_slice(&1u32.to_le_bytes());
  tiff
  }

/// Write a little-endian `u32` into a buffer.
fn put_u32(buf: &mut [u8], at: usize, value: u32)
  {
  buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
  }

/// A GPS IFD tag: type RATIONAL (5) and one of the latitude or longitude
/// tags (1, 2, 3, 4). Present in the hand-built fixture, absent once the
/// image has been re-encoded.
fn has_gps(bytes: &[u8]) -> bool
  {
  bytes.windows(8).any(|w|
    {
    let tag = u16::from_le_bytes([w[0], w[1]]);
    let kind = u16::from_le_bytes([w[2], w[3]]);
    matches!(tag, 1..=4) && kind == 5
    })
  }

/// A JPEG with EXIF orientation 6 (rotate 90 clockwise) on a 2x1 image, so
/// applying it yields 1x2.
fn jpeg_orientation_6() -> Vec<u8>
  {
  let jpeg = solid(2, 1, ImageFormat::Jpeg);
  let app1 = orientation_app1(6);
  let mut out = Vec::with_capacity(jpeg.len() + app1.len());
  out.extend_from_slice(&jpeg[..2]);
  out.extend_from_slice(&app1);
  out.extend_from_slice(&jpeg[2..]);
  out
  }

/// An APP1 EXIF segment with only an Orientation tag, little-endian TIFF.
fn orientation_app1(orientation: u16) -> Vec<u8>
  {
  // Little-endian TIFF, one IFD entry: Orientation (274), type SHORT.
  let mut tiff = vec![0u8; 8];
  tiff[0] = b'I';
  tiff[1] = b'I';
  tiff[2] = 42;
  put_u32(&mut tiff, 4, 8);
  tiff.extend_from_slice(&1u16.to_le_bytes());
  tiff.extend_from_slice(&274u16.to_le_bytes());
  tiff.extend_from_slice(&3u16.to_le_bytes());
  tiff.extend_from_slice(&1u32.to_le_bytes());
  tiff.extend_from_slice(&orientation.to_le_bytes());
  tiff.extend_from_slice(&[0, 0]);
  tiff.extend_from_slice(&0u32.to_le_bytes());

  let mut segment = Vec::new();
  segment.extend_from_slice(&[0xff, 0xe1]);
  segment.extend_from_slice(&((2 + 6 + tiff.len()) as u16).to_be_bytes());
  segment.extend_from_slice(b"Exif\0\0");
  segment.extend_from_slice(&tiff);
  segment
  }

/// A PNG with a `tEXt` chunk, which re-encoding must drop.
fn png_with_text() -> Vec<u8>
  {
  let png = solid(2, 2, ImageFormat::Png);
  let iend = png.windows(4).position(|w| w == b"IEND")
    .expect("a png ends with IEND");
  // The chunk starts 4 bytes before its type, at the length field.
  let insert_at = iend - 4;
  let chunk = png_text_chunk("Comment", b"secret location");
  let mut out = Vec::with_capacity(png.len() + chunk.len());
  out.extend_from_slice(&png[..insert_at]);
  out.extend_from_slice(&chunk);
  out.extend_from_slice(&png[insert_at..]);
  assert!(out.windows(4).any(|w| w == b"tEXt"), "the fixture has tEXt");
  out
  }

/// A PNG `tEXt` chunk, CRC included.
fn png_text_chunk(key: &str, value: &[u8]) -> Vec<u8>
  {
  let mut data = key.as_bytes().to_vec();
  data.push(0);
  data.extend_from_slice(value);
  let mut chunk = Vec::new();
  chunk.extend_from_slice(&(data.len() as u32).to_be_bytes());
  chunk.extend_from_slice(b"tEXt");
  chunk.extend_from_slice(&data);
  let crc = crc32(&chunk[4..]);
  chunk.extend_from_slice(&crc.to_be_bytes());
  chunk
  }

/// The CRC-32 of a PNG chunk, computed by hand so the fixture is valid.
fn crc32(data: &[u8]) -> u32
  {
  let mut crc: u32 = 0xffff_ffff;
  for byte in data
    {
    crc ^= u32::from(*byte);
    for _ in 0..8
      {
      let mask = 0u32.wrapping_sub(crc & 1);
      crc = (crc >> 1) ^ (0xedb8_8320 & mask);
      }
    }
  !crc
  }

/// A PNG whose IHDR claims 20000x20000 but whose body is tiny. Decoding it
/// would be a decompression bomb.
fn png_declaring(width: u32, height: u32) -> Vec<u8>
  {
  let png = solid(1, 1, ImageFormat::Png);
  let ihdr = png.windows(4).position(|w| w == b"IHDR")
    .expect("a png has IHDR");
  let mut out = png;
  out[ihdr + 4..ihdr + 8].copy_from_slice(&width.to_be_bytes());
  out[ihdr + 8..ihdr + 12].copy_from_slice(&height.to_be_bytes());
  // The CRC covers the type and data, 17 bytes from the type byte.
  let crc = crc32(&out[ihdr..ihdr + 17]);
  out[ihdr + 17..ihdr + 21].copy_from_slice(&crc.to_be_bytes());
  out
  }

/// A one-frame GIF, built by the `image` encoder.
fn one_frame_gif() -> Vec<u8>
  {
  solid(3, 2, ImageFormat::Gif)
  }

#[test]
fn jpeg_gps_exif_is_removed()
  {
  let input = jpeg_with_gps_exif();
  let prepared = classify("car.jpg", &input).expect("a jpeg with exif decodes");
  assert_eq!(prepared.kind, Kind::Image);
  assert_eq!(prepared.content_type, "image/jpeg");
  assert!(!prepared.bytes.windows(6).any(|w| w == b"Exif\0\0"),
    "re-encoding drops the exif header");
  assert!(!has_gps(&prepared.bytes), "re-encoding drops the gps tag");
  let decoded = image::load_from_memory(&prepared.bytes).expect("stored jpeg");
  assert_eq!((decoded.width(), decoded.height()), (8, 4));
  assert_eq!((prepared.width, prepared.height), (Some(8), Some(4)));
  }

#[test]
fn jpeg_orientation_6_is_applied()
  {
  let input = jpeg_orientation_6();
  let before = image::load_from_memory(&input).expect("the fixture decodes");
  assert_eq!((before.width(), before.height()), (2, 1),
    "the normal path: the input really is 2x1");
  let prepared = classify("turned.jpg", &input).expect("orientation 6 decodes");
  assert_eq!((prepared.width, prepared.height), (Some(1), Some(2)));
  let decoded = image::load_from_memory(&prepared.bytes).expect("stored jpeg");
  assert_eq!((decoded.width(), decoded.height()), (1, 2));
  }

#[test]
fn png_text_chunks_removed()
  {
  let input = png_with_text();
  let prepared = classify("note.png", &input).expect("a png with text decodes");
  assert_eq!(prepared.content_type, "image/png");
  assert!(!prepared.bytes.windows(4).any(|w| w == b"tEXt"),
    "re-encoding drops tEXt");
  assert!(!prepared.bytes.windows(4).any(|w| w == b"iTXt"));
  assert!(!prepared.bytes.windows(4).any(|w| w == b"eXIf"));
  }

#[test]
fn webp_becomes_png()
  {
  let input = solid(5, 3, ImageFormat::WebP);
  assert!(input.windows(4).any(|w| w == b"WEBP"), "the fixture is webp");
  let prepared = classify("shot.webp", &input).expect("a webp decodes");
  assert_eq!(prepared.content_type, "image/png");
  assert_eq!(prepared.name, "shot.png");
  assert!(prepared.bytes.starts_with(b"\x89PNG"), "stored as png");
  assert!(!prepared.bytes.windows(4).any(|w| w == b"WEBP"));
  let decoded = image::load_from_memory(&prepared.bytes).expect("stored png");
  assert_eq!((decoded.width(), decoded.height()), (5, 3));
  }

#[test]
fn large_image_scaled_to_4096()
  {
  // 4100 x 2 is over the long side and still a handful of pixels.
  let input = solid(4100, 2, ImageFormat::Png);
  let prepared = classify("wide.png", &input).expect("a wide png decodes");
  assert_eq!(prepared.width, Some(4096));
  assert_eq!(prepared.height, Some(2));
  }

#[test]
fn decompression_bomb_refused()
  {
  // The normal path first: a small honest PNG is accepted.
  let ok = classify("small.png", &solid(2, 2, ImageFormat::Png))
    .expect("a small png decodes");
  assert_eq!(ok.kind, Kind::Image);
  let bomb = png_declaring(20000, 20000);
  assert!(bomb.len() < 1024, "the bomb declares its size, it is not that size");
  assert_eq!(classify("bomb.png", &bomb).unwrap_err(), Refused::TooLarge);
  }

#[test]
fn gif_kept_as_given_after_decode_check()
  {
  let input = one_frame_gif();
  let prepared = classify("loop.gif", &input).expect("a gif decodes");
  assert_eq!(prepared.kind, Kind::Image);
  assert_eq!(prepared.content_type, "image/gif");
  assert_eq!(prepared.bytes, input, "gif is stored as given");
  assert_eq!((prepared.width, prepared.height), (Some(3), Some(2)));
  }

#[test]
fn svg_refused()
  {
  let svg = b"<?xml version=\"1.0\"?><svg xmlns=\"http://www.w3.org/2000/svg\"/>";
  assert_eq!(classify("icon.svg", svg).unwrap_err(), Refused::Svg);
  assert_eq!(classify("icon.png", b"  <svg onload=\"x()\"></svg>").unwrap_err(),
    Refused::Svg);
  }

#[test]
fn polyglot_html_in_png_name_refused_or_sanitised()
  {
  let html = b"<!DOCTYPE html><html><script>alert(1)</script></html>";
  assert_eq!(classify("photo.png", html).unwrap_err(), Refused::Type,
    "html named .png does not decode, so it is refused");
  }

#[test]
fn unknown_extension_refused()
  {
  assert_eq!(classify("run.exe", b"MZ not a real program").unwrap_err(),
    Refused::Type);
  assert_eq!(classify("notes.docx", b"PK\x03\x04 not a zip we asked for").unwrap_err(),
    Refused::Type);
  }

#[test]
fn json_must_parse()
  {
  let ok = classify("data.json", b"{\"a\": 1}").expect("json parses");
  assert_eq!(ok.kind, Kind::File);
  assert_eq!(ok.bytes, b"{\"a\": 1}");
  assert_eq!(classify("data.json", b"{not json").unwrap_err(), Refused::Type);
  }

#[test]
fn pdf_magic_checked()
  {
  let ok = classify("doc.pdf", b"%PDF-1.4\n").expect("a pdf starts with %PDF-");
  assert_eq!(ok.kind, Kind::File);
  assert_eq!(classify("doc.pdf", b"this is not a pdf").unwrap_err(), Refused::Type);
  assert!(classify("a.zip", b"PK\x03\x04rest").is_ok(), "a zip magic passes");
  assert!(classify("empty.zip", b"PK\x05\x06rest").is_ok(),
    "an empty archive passes");
  assert_eq!(classify("a.zip", b"not a zip").unwrap_err(), Refused::Type);
  assert!(classify("a.gz", b"\x1f\x8brest").is_ok());
  assert_eq!(classify("a.gz", b"not gzip").unwrap_err(), Refused::Type);
  }

#[test]
fn text_with_nul_refused()
  {
  let ok = classify("notes.txt", b"hello").expect("text passes");
  assert_eq!(ok.kind, Kind::File);
  assert_eq!(ok.content_type, "application/octet-stream");
  for name in ["a.txt", "a.log", "a.csv", "a.dbc", "a.crtd"]
    {
    assert_eq!(classify(name, b"has\0nul").unwrap_err(), Refused::Type,
      "{name} with a nul is refused");
    }
  assert_eq!(classify("a.txt", b"caf\xff").unwrap_err(), Refused::Type,
    "text must be utf-8");
  }

#[test]
fn clean_name_strips_paths_and_controls()
  {
  assert_eq!(files::clean_name("../../etc/passwd"), "passwd");
  assert_eq!(files::clean_name("..\\..\\windows\\system32"), "system32");
  assert_eq!(files::clean_name("my car.jpg"), "my_car.jpg");
  assert_eq!(files::clean_name(".hidden"), "hidden");
  assert_eq!(files::clean_name(".."), "file");
  assert_eq!(files::clean_name(""), "file");
  assert_eq!(files::clean_name("a\u{0001}b\u{0007}.txt"), "ab.txt");
  assert_eq!(files::clean_name("quote\".png"), "quote.png");
  let long = format!("{}.png", "n".repeat(200));
  let cleaned = files::clean_name(&long);
  assert!(cleaned.len() <= 100, "capped at 100: {cleaned}");
  assert!(cleaned.ends_with(".png"), "the extension survives: {cleaned}");
  }

#[test]
fn storage_path_refuses_bad_digest()
  {
  let digest = "ab".to_string() + &"cd".repeat(31);
  let path = files::storage_path(Path::new("/data"), &digest).expect("64 hex");
  assert_eq!(path, Path::new("/data/files/ab").join(&digest));
  assert!(files::storage_path(Path::new("/data"), "abcd").is_err(), "too short");
  assert!(files::storage_path(Path::new("/data"), &"zz".repeat(32)).is_err(),
    "not hex");
  let mut upper = digest.clone();
  upper.make_ascii_uppercase();
  assert!(files::storage_path(Path::new("/data"), &upper).is_ok(),
    "hex digits of either case");
  }

#[test]
fn serve_headers_rules()
  {
  let image = files::serve_headers(Kind::Image, "car.jpg", true);
  assert!(image.iter().any(|(k, v)| *k == "X-Content-Type-Options" && v == "nosniff"));
  assert!(image.iter().any(|(k, v)| *k == "Content-Security-Policy" && v == "sandbox"));
  assert!(image.iter().any(|(k, v)| *k == "Content-Type" && v == "image/jpeg"));
  assert!(!image.iter().any(|(k, _)| *k == "Content-Disposition"),
    "an image is inline");
  assert!(image.iter().any(|(k, v)|
    *k == "Cache-Control" && v == "public, max-age=31536000, immutable"));

  let text = files::serve_headers(Kind::File, "notes.txt", false);
  assert!(text.iter().any(|(k, v)|
    *k == "Content-Type" && v == "text/plain; charset=utf-8"));
  assert!(text.iter().any(|(k, v)|
    *k == "Content-Disposition" && v == "attachment; filename=\"notes.txt\""));
  assert!(text.iter().any(|(k, v)| *k == "Cache-Control" && v == "private, no-store"));

  let log = files::serve_headers(Kind::File, "module.LOG", false);
  assert!(log.iter().any(|(k, v)|
    *k == "Content-Type" && v == "text/plain; charset=utf-8"));

  let pdf = files::serve_headers(Kind::File, "doc.pdf", true);
  assert!(pdf.iter().any(|(k, v)|
    *k == "Content-Type" && v == "application/octet-stream"));
  assert!(pdf.iter().any(|(k, v)|
    *k == "Content-Disposition" && v == "attachment; filename=\"doc.pdf\""));

  let hostile = files::serve_headers(Kind::File, "../a b\".txt", false);
  assert!(hostile.iter().any(|(k, v)|
    *k == "Content-Disposition" && v == "attachment; filename=\"a_b.txt\""));
  }
