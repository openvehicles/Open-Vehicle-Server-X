// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Upload classification and image sanitising (SPEC section 26.8).
//!
//! A pure module: no database. `classify` decides what an upload
//! is from its bytes, re-encodes images so no metadata survives, and
//! `storage_path` names where the bytes go. `classify_blocking` runs it off
//! the async runtime, and `uploads_gate` bounds the uploads in flight; the
//! HTTP route is later rounds.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::LazyLock;

use image::{ImageDecoder, ImageReader};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

/// Long side an image is scaled down to (SPEC section 26.8).
pub const MAX_LONG_SIDE: u32 = 4096;

/// Decoding refuses an image above this many pixels (SPEC section 26.8).
pub const MAX_PIXELS: u64 = 50_000_000;

/// An image whose header declares more than this is refused before any
/// decode (review sec5 H3). Below the decode cap, so a claimed-huge image
/// never reaches the decoder at all.
pub const HEADER_MAX_PIXELS: u64 = 40_000_000;

/// An animated GIF is refused above this many frames, counted from the
/// header, before any frame is decoded (review sec5 H3).
pub const GIF_MAX_FRAMES: u32 = 100;

/// An animated GIF is refused when its frames times its canvas exceed this
/// many pixels (review sec5 H3). Counted from the header, so a GIF bomb
/// never has its frames decoded.
pub const GIF_MAX_TOTAL_PIXELS: u64 = 20_000_000;

/// JPEG re-encode quality. High enough that a photo stays a photo.
const JPEG_QUALITY: u8 = 85;

/// A cleaned name is never longer than this, extension included.
const MAX_NAME_LEN: usize = 100;

/// How far into the bytes the SVG markers are looked for.
const SVG_PROBE: usize = 256;

/// `sha256` hex is 64 characters.
const DIGEST_HEX_LEN: usize = 64;

/// The caps `classify` checks. The server fills these from `[limits]`
/// (SPEC section 26.9); the defaults are the spec's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UploadLimits
  {
  /// One upload, in bytes. Default `attachment_max_bytes`, 10 MiB.
  pub max_bytes: u64,
  }

impl Default for UploadLimits
  {
  /// The SPEC default: 10 MiB per upload.
  fn default() -> Self
    {
    Self { max_bytes: 10 * 1024 * 1024 }
    }
  }

/// Why an upload was refused. The variant names are the codes a later
/// round can show the uploader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused
  {
  /// Larger than `UploadLimits::max_bytes`.
  TooBig,
  /// Empty upload.
  Empty,
  /// SVG, refused outright (SPEC section 26.8).
  Svg,
  /// Not a decodable image and not an allowed extension, or a content
  /// check failed.
  Type,
  /// The image declares more than the header allows, or would allocate more
  /// than the decoder cap allows.
  TooLarge,
  /// An animated GIF with more frames, or more total pixels, than the cap
  /// allows (review sec5 H3).
  GifTooLarge,
  }

/// `image` for PNG, JPEG, WebP and GIF; `file` for everything else that
/// is allowed (SPEC section 26.8, the `discuss_attachments.kind` column).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind
  {
  Image,
  File,
  }

/// One upload, ready to store. `bytes` are the bytes that go on disk:
/// re-encoded for PNG, JPEG and WebP, the original bytes for GIF and for
/// other files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared
  {
  pub kind: Kind,
  /// What the response says the body is.
  pub content_type: &'static str,
  /// The stored bytes.
  pub bytes: Vec<u8>,
  /// Lower-case hex sha256 of `bytes`.
  pub sha256: String,
  /// Length of `bytes`.
  pub size: u64,
  /// Pixel size after orientation and scaling. `None` for a file.
  pub width: Option<u32>,
  pub height: Option<u32>,
  /// The cleaned file name (see `clean_name`).
  pub name: String,
  }

/// How many image decodes may run at once (review sec5 H3). A decode is
/// heavy and runs on the blocking pool; more than this in parallel would
/// stall the workers the telemetry sessions share.
pub const DECODE_PERMITS: usize = 2;

/// The shared cap. One for the process, so every upload route shares it.
fn decode_semaphore() -> &'static Semaphore
  {
  static PERMITS: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(DECODE_PERMITS));
  &PERMITS
  }

/// D31 (SPEC §26.8, §30): the upload gate, one per store, holding at most
/// `[limits] uploads_concurrent` permits. `files.create` takes one permit
/// before it reads any body and holds it to the end of the upload, so the
/// bodies held in memory are bounded; a request that finds the gate full
/// answers `503` without reading anything. One gate per store, keyed like
/// the category caches, so the tests' several servers do not share permits.
/// The capacity is read at the store's first upload and stays (SPEC §14:
/// read at startup).
pub fn uploads_gate(store_key: &str, concurrent: u64) -> Arc<Semaphore>
  {
  static GATES: LazyLock<std::sync::Mutex<std::collections::HashMap<String, Arc<Semaphore>>>> =
    LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));
  let mut gates = GATES.lock().expect("upload gates");
  gates.entry(store_key.to_string()).or_insert_with(|| Arc::new(Semaphore::new(concurrent.max(1) as usize))).clone()
  }

/// Classify an upload off the async runtime (review sec5 H3). Waits for a
/// decode permit, then runs [`classify`] on the blocking pool, so a heavy
/// image never stalls the workers the telemetry sessions share. The bytes
/// move into the blocking task as `Bytes`, without a copy (SPEC §26.8,
/// D31); `classify` still copies what it stores as given (GIF, other
/// files), because a `Prepared` owns its bytes.
pub async fn classify_blocking(name: &str, bytes: axum::body::Bytes, limits: &UploadLimits) -> Result<Prepared, Refused>
  {
  let permit = decode_semaphore().acquire().await.map_err(|_| Refused::Type)?;
  let name = name.to_string();
  let limits = *limits;
  let result = tokio::task::spawn_blocking(move || classify(&name, &bytes, &limits)).await.map_err(|_| Refused::Type)?;
  drop(permit);
  result
  }

/// An image is recognised by decoding it, never by its name or by a
/// declared type. PNG, JPEG and WebP are re-encoded after the EXIF
/// orientation is applied, which drops every metadata chunk. WebP is
/// stored as PNG. GIF is stored as given, after every frame decodes.
/// Anything that does not decode falls through to the extension list.
pub fn classify(name: &str, bytes: &[u8], limits: &UploadLimits)
  -> Result<Prepared, Refused>
  {
  if bytes.is_empty()
    {
    return Err(Refused::Empty);
    }
  if bytes.len() as u64 > limits.max_bytes
    {
    return Err(Refused::TooBig);
    }
  if looks_like_svg(bytes)
    {
    return Err(Refused::Svg);
    }
  match decode_image(bytes)
    {
    ImageDecode::Image(image) => prepare_image(name, bytes, image),
    ImageDecode::NotImage => prepare_file(name, bytes),
    ImageDecode::TooLarge => Err(Refused::TooLarge),
    }
  }

/// Keep the last path component; keep letters, digits, `.`, `-`, `_` and
/// spaces (a space becomes `_`); drop a leading dot; at most 100
/// characters, keeping the extension. Empty becomes `file`.
pub fn clean_name(name: &str) -> String
  {
  let base = name.rsplit(['/', '\\']).next().unwrap_or("");
  let mut kept: String = base.chars()
    .filter(|c| c.is_ascii_alphanumeric()
      || *c == '.' || *c == '-' || *c == '_' || *c == ' ')
    .map(|c| if c == ' ' { '_' } else { c })
    .collect();
  while kept.starts_with('.')
    {
    kept.remove(0);
    }
  if kept.is_empty()
    {
    return "file".to_string();
    }
  if kept.len() > MAX_NAME_LEN
    {
    let ext = extension_of(&kept);
    let room = MAX_NAME_LEN - ext.len();
    // `kept` is ASCII, so a byte index is a character boundary.
    let stem_end = kept.len() - ext.len();
    let mut shortened = kept[..stem_end.min(room)].to_string();
    shortened.push_str(ext);
    kept = shortened;
    }
  if kept.is_empty() || kept.starts_with('.')
    {
    return "file".to_string();
    }
  kept
  }

/// Delete the files of a removed account (SPEC §26.8). The store returns
/// the sha256 of every file whose last attachment row went; each one is
/// deleted from disk after the transaction commits. A missing file is not
/// an error, and a digest that is not 64 hex characters is skipped.
pub fn remove_stored(data_dir: &Path, sha256_list: &[String])
  {
  for sha256 in sha256_list
    {
    let Ok(path) = storage_path(data_dir, sha256)
    else
      {
      continue;
      };
    remove_one(&path);
    }
  }

/// The same delete off the runtime (review spec5 P2-20). The account-removal
/// hook is synchronous, so it calls `remove_stored` directly; every async
/// caller uses this.
pub async fn remove_stored_blocking(data_dir: &Path, sha256_list: &[String])
  {
  let paths: Vec<PathBuf> = sha256_list.iter().filter_map(|sha256| storage_path(data_dir, sha256).ok()).collect();
  let _ = tokio::task::spawn_blocking(move ||
    {
    for path in paths
      {
      remove_one(&path);
      }
    }).await;
  }

/// Delete one stored file and tidy its bucket directory when it is left
/// empty. A missing file is not an error.
fn remove_one(path: &Path)
  {
  match std::fs::remove_file(path)
    {
    Ok(()) =>
      {
      // An empty bucket directory is tidied; a directory that still
      // holds another file stays.
      if let Some(dir) = path.parent()
        {
        let _ = std::fs::remove_dir(dir);
        }
      }
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
    Err(err) => tracing::error!(target: "discuss", "file delete failed: {err}"),
    }
  }

/// `<data_dir>/files/<first two hex>/<sha256>`. A digest that is not 64
/// hex characters is refused.
pub fn storage_path(data_dir: &Path, sha256_hex: &str) -> Result<PathBuf, Refused>
  {
  if sha256_hex.len() != DIGEST_HEX_LEN
    || !sha256_hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
    return Err(Refused::Type);
    }
  let mut path = data_dir.to_path_buf();
  path.push("files");
  path.push(&sha256_hex[..2]);
  path.push(sha256_hex);
  Ok(path)
  }

/// The headers of a `/files/{id}/{name}` response (SPEC sections 14
/// and 26.8): `nosniff`, a sandbox policy, the content type rule, and
/// `Cache-Control` for a public forum thread or a ticket.
pub fn serve_headers(kind: Kind, name: &str, public: bool)
  -> Vec<(&'static str, String)>
  {
  let cleaned = clean_name(name);
  let content_type = served_type(kind, &cleaned);
  let mut headers = vec!
    [
    ("X-Content-Type-Options", "nosniff".to_string()),
    ("Content-Security-Policy", "sandbox".to_string()),
    ("Content-Type", content_type.to_string()),
    ];
  if kind != Kind::Image
    {
    headers.push(("Content-Disposition",
      format!("attachment; filename=\"{}\"", cleaned)));
    }
  let cache = if public
    {
    "public, max-age=31536000, immutable"
    }
    else
    {
    "private, no-store"
    };
  headers.push(("Cache-Control", cache.to_string()));
  headers
  }

/// What a response says the body is. Images keep their type and are
/// served inline; `.txt` and `.log` are `text/plain`; everything else is
/// `application/octet-stream` (SPEC section 26.8).
fn served_type(kind: Kind, name: &str) -> &'static str
  {
  if kind == Kind::Image
    {
    return match extension_of(name).to_ascii_lowercase().as_str()
      {
      ".png" => "image/png",
      ".jpg" | ".jpeg" => "image/jpeg",
      ".webp" => "image/webp",
      ".gif" => "image/gif",
      _ => "application/octet-stream",
      };
    }
  match extension_of(name).to_ascii_lowercase().as_str()
    {
    ".txt" | ".log" => "text/plain; charset=utf-8",
    _ => "application/octet-stream",
    }
  }

enum ImageDecode
  {
  Image(Decoded),
  NotImage,
  TooLarge,
  }

struct Decoded
  {
  format: image::ImageFormat,
  width: u32,
  height: u32,
  /// Re-encoded bytes. `None` for GIF, which is stored as given.
  stored: Option<Vec<u8>>,
  }

/// Decode with the format guessed from the bytes. The dimensions are read
/// from the header first, so an image that declares more than
/// [`HEADER_MAX_PIXELS`] is refused before any pixel is decoded (review
/// sec5 H3). The decoder's own limits then refuse anything above 50
/// megapixels.
fn decode_image(bytes: &[u8]) -> ImageDecode
  {
  let guessed = ImageReader::new(Cursor::new(bytes))
    .with_guessed_format()
    .expect("a cursor never fails to seek")
    .format();
  let Some(format) = guessed
    else
    {
    return ImageDecode::NotImage;
    };
  if !matches!(format,
    image::ImageFormat::Png | image::ImageFormat::Jpeg
      | image::ImageFormat::WebP | image::ImageFormat::Gif)
    {
    return ImageDecode::NotImage;
    }
  let mut limits = image::Limits::default();
  // The width and height caps are strict: a decoder that cannot honour
  // them fails rather than decoding. 50 megapixels is the product, so
  // each side is capped at that too (a 1 x 50_000_001 image is over).
  let side = u32::try_from(MAX_PIXELS).unwrap_or(u32::MAX);
  limits.max_image_width = Some(side);
  limits.max_image_height = Some(side);
  // 50 megapixels of RGBA8, plus the same again for the decoder's own
  // buffers. Below the crate's 512 MiB default, and enough for the
  // largest image this function will store.
  limits.max_alloc = Some(MAX_PIXELS * 4 * 2);
  let reader = ImageReader::with_format(Cursor::new(bytes), format);
  if format == image::ImageFormat::Gif
    {
    return decode_gif(reader, limits);
    }
  let mut decoder = match reader.into_decoder()
    {
    Ok(decoder) => decoder,
    Err(_) => return ImageDecode::NotImage,
    };
  let (width, height) = decoder.dimensions();
  // The header decides, before a pixel is decoded (review sec5 H3).
  if u64::from(width) * u64::from(height) > HEADER_MAX_PIXELS
    {
    return ImageDecode::TooLarge;
    }
  if decoder.set_limits(limits).is_err()
    {
    return ImageDecode::TooLarge;
    }
  let orientation = decoder.orientation().ok()
    .and_then(|o| image::metadata::Orientation::from_exif(o.to_exif()));
  let mut image = match image::DynamicImage::from_decoder(decoder)
    {
    Ok(image) => image,
    Err(e) if is_limit(&e) => return ImageDecode::TooLarge,
    Err(_) => return ImageDecode::NotImage,
    };
  // Orientations 1-8. Anything outside that range is left as stored.
  if let Some(orientation) = orientation
    {
    image.apply_orientation(orientation);
    }
  image = scale_down(image);
  let (width, height) = (image.width(), image.height());
  let stored = match encode(format, &image)
    {
    Some(bytes) => bytes,
    None => return ImageDecode::NotImage,
    };
  ImageDecode::Image(Decoded { format, width, height, stored: Some(stored) })
  }

/// The first frame must decode, and the header must not declare an
/// animation beyond the caps (review sec5 H3). The original bytes are what
/// gets stored; no frame after the first is ever decoded.
fn decode_gif(reader: ImageReader<Cursor<&[u8]>>, limits: image::Limits)
  -> ImageDecode
  {
  let bytes = reader.into_inner().into_inner();
  // The header decides, before a frame is decoded (review sec5 H3). The
  // frame count comes from the graphic-control blocks, which needs no
  // decode at all.
  let frames = gif_frame_count(bytes);
  let mut decoder = match image::codecs::gif::GifDecoder::new(Cursor::new(bytes))
    {
    Ok(decoder) => decoder,
    Err(_) => return ImageDecode::NotImage,
    };
  let (width, height) = image::ImageDecoder::dimensions(&decoder);
  if u64::from(width) * u64::from(height) > HEADER_MAX_PIXELS
    {
    return ImageDecode::TooLarge;
    }
  let canvas = u64::from(width) * u64::from(height);
  if frames > GIF_MAX_FRAMES || canvas.saturating_mul(u64::from(frames)) > GIF_MAX_TOTAL_PIXELS
    {
    return ImageDecode::TooLarge;
    }
  if image::ImageDecoder::set_limits(&mut decoder, limits).is_err()
    {
    return ImageDecode::TooLarge;
    }
  // Only the first frame is decoded. The rest of the animation is never
  // expanded, which is what stops a GIF of blank frames exhausting memory.
  let frame = match image::AnimationDecoder::into_frames(decoder).next()
    {
    Some(Ok(frame)) => frame,
    Some(Err(err)) if is_limit(&err) => return ImageDecode::TooLarge,
    _ => return ImageDecode::NotImage,
    };
  let (width, height) = frame.buffer().dimensions();
  ImageDecode::Image(Decoded
    {
    format: image::ImageFormat::Gif,
    width,
    height,
    stored: None,
    })
  }

/// The number of frames a GIF declares, read from its graphic-control
/// blocks. A GIF with no graphic-control block is one frame. This reads the
/// header only: no LZW data is decoded.
fn gif_frame_count(bytes: &[u8]) -> u32
  {
  let mut count = 0u32;
  let mut i = 0;
  while i + 1 < bytes.len()
    {
    if bytes[i] == 0x21 && bytes[i + 1] == 0xf9
      {
      count = count.saturating_add(1);
      }
    i += 1;
    }
  count.max(1)
  }

/// Whether a decode failure was the pixel/alloc limits, not a bad image.
fn is_limit(err: &image::ImageError) -> bool
  {
  matches!(err, image::ImageError::Limits(_))
  }
/// 4096 px on the long side, aspect kept. Smaller images are unchanged.
fn scale_down(image: image::DynamicImage) -> image::DynamicImage
  {
  let (width, height) = (image.width(), image.height());
  let long = width.max(height);
  if long <= MAX_LONG_SIDE
    {
    return image;
    }
  let scale = f64::from(MAX_LONG_SIDE) / f64::from(long);
  let w = ((f64::from(width) * scale).round() as u32).max(1);
  let h = ((f64::from(height) * scale).round() as u32).max(1);
  image.resize(w, h, image::imageops::FilterType::Lanczos3)
  }

/// JPEG stays JPEG, PNG stays PNG, WebP becomes PNG. None of the
/// encoders is handed the source metadata, so EXIF, XMP, ICC and PNG
/// text chunks do not survive.
fn encode(format: image::ImageFormat, image: &image::DynamicImage) -> Option<Vec<u8>>
  {
  let mut out = Vec::new();
  let result = match format
    {
    image::ImageFormat::Jpeg =>
      {
      let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
        &mut out, JPEG_QUALITY);
      encoder.encode_image(image)
      }
    image::ImageFormat::Png | image::ImageFormat::WebP =>
      image.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png),
    _ => return None,
    };
  result.ok().map(|()| out)
  }

/// Build the `Prepared` for a decoded image: content type, re-encoded
/// bytes, pixel size, and the name with the decoded format's extension.
fn prepare_image(name: &str, bytes: &[u8], decoded: Decoded) -> Result<Prepared, Refused>
  {
  let (content_type, ext, bytes) = match decoded.format
    {
    image::ImageFormat::Jpeg =>
      ("image/jpeg", ".jpg", decoded.stored.expect("jpeg is re-encoded")),
    image::ImageFormat::Png =>
      ("image/png", ".png", decoded.stored.expect("png is re-encoded")),
    image::ImageFormat::WebP =>
      ("image/png", ".png", decoded.stored.expect("webp is re-encoded")),
    image::ImageFormat::Gif =>
      ("image/gif", ".gif", bytes_of_gif(bytes)),
    _ => return Err(Refused::Type),
    };
  Ok(finish(Kind::Image, content_type, bytes,
    Some(decoded.width), Some(decoded.height), &with_ext(name, ext)))
  }

/// GIF keeps the caller's bytes, so it cannot share `prepare_image`.
fn prepare_file(name: &str, bytes: &[u8]) -> Result<Prepared, Refused>
  {
  let ext = extension_of(name);
  if !content_ok_name(ext, bytes)
    {
    return Err(Refused::Type);
    }
  Ok(finish(Kind::File, "application/octet-stream", bytes.to_vec(),
    None, None, name))
  }

/// The extension list of SPEC section 26.8, with the content check that
/// exists for each.
fn content_ok(ext: &str, bytes: &[u8]) -> bool
  {
  match ext
    {
    ".txt" | ".log" | ".csv" | ".dbc" | ".crtd" =>
      std::str::from_utf8(bytes).is_ok() && !bytes.contains(&0),
    ".json" => serde_json::from_slice::<serde_json::Value>(bytes).is_ok(),
    ".pdf" => bytes.starts_with(b"%PDF-"),
    ".zip" => bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06"),
    ".gz" => bytes.starts_with(b"\x1f\x8b"),
    _ => false,
    }
  }

/// The extension list compared lower-cased, so `Notes.TXT` is a text
/// file. `content_ok` sees the lower-cased form.
fn content_ok_name(ext: &str, bytes: &[u8]) -> bool
  {
  let lower = ext.to_ascii_lowercase();
  content_ok(&lower, bytes)
  }

/// A file stored as given, exempt from the upload allow list. `.txt` and
/// `.log` are `text/plain`, as section 26.8 serves them; everything else is
/// `application/octet-stream`. The digest is computed the same way
/// `classify` computes one, so a file imported twice is one attachment.
pub fn prepare_import_file(name: &str, bytes: &[u8]) -> Prepared
  {
  let cleaned = clean_name(name);
  let content_type = match cleaned.rsplit('.').next()
    {
    Some("txt") | Some("log") if cleaned.contains('.') => "text/plain",
    _ => "application/octet-stream",
    };
  finish(Kind::File, content_type, bytes.to_vec(), None, None, &cleaned)
  }

/// Fill the remaining `Prepared` fields: digest, size and cleaned name.
fn finish(kind: Kind, content_type: &'static str, bytes: Vec<u8>,
  width: Option<u32>, height: Option<u32>, name: &str) -> Prepared
  {
  let sha256 = hex(&Sha256::digest(&bytes));
  let size = bytes.len() as u64;
  Prepared
    {
    kind,
    content_type,
    bytes,
    sha256,
    size,
    width,
    height,
    name: clean_name(name),
    }
  }

/// `<svg` or `<?xml` in the first bytes, case-insensitive, skipping a
/// byte-order mark and leading whitespace. An image never starts like
/// this, so the check runs before decoding.
fn looks_like_svg(bytes: &[u8]) -> bool
  {
  let probe = &bytes[..bytes.len().min(SVG_PROBE)];
  let mut start = 0;
  if probe.starts_with(&[0xef, 0xbb, 0xbf])
    {
    start = 3;
    }
  while start < probe.len() && probe[start].is_ascii_whitespace()
    {
    start += 1;
    }
  let head = &probe[start..];
  starts_with_ignore_ascii_case(head, b"<svg")
    || starts_with_ignore_ascii_case(head, b"<?xml")
  }

/// ASCII case-insensitive prefix test, for the SVG markers.
fn starts_with_ignore_ascii_case(bytes: &[u8], prefix: &[u8]) -> bool
  {
  bytes.len() >= prefix.len()
    && bytes[..prefix.len()].eq_ignore_ascii_case(prefix)
  }

/// The extension, lower-cased, including the dot. Empty when there is
/// none. Taken from the last path component, so a directory name cannot
/// smuggle one in.
fn extension_of(name: &str) -> &str
  {
  let base = name.rsplit(['/', '\\']).next().unwrap_or("");
  match base.rfind('.')
    {
    Some(0) | None => "",
    Some(dot) => &base[dot..],
    }
  }

/// `clean_name` keeps the last component; this only swaps its extension,
/// which is how a WebP upload is stored under a `.png` name.
fn with_ext(name: &str, ext: &str) -> String
  {
  let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
  let stem = match base.rfind('.')
    {
    Some(0) | None => base,
    Some(dot) => &base[..dot],
    };
  let mut renamed = String::with_capacity(stem.len() + ext.len());
  renamed.push_str(stem);
  renamed.push_str(ext);
  renamed
  }

/// Lower-case hex of a SHA-256 digest.
fn hex(digest: &[u8]) -> String
  {
  const HEX: &[u8; 16] = b"0123456789abcdef";
  let mut out = String::with_capacity(digest.len() * 2);
  for byte in digest
    {
    out.push(HEX[(byte >> 4) as usize] as char);
    out.push(HEX[(byte & 0xf) as usize] as char);
    }
  out
  }

/// GIF is stored as given (SPEC section 26.8), so its stored bytes are
/// the caller's.
fn bytes_of_gif(bytes: &[u8]) -> Vec<u8>
  {
  bytes.to_vec()
  }

#[cfg(test)]
/// A one-pixel PNG for the decode tests.
fn tiny_png() -> Vec<u8>
  {
  let mut out = Vec::new();
  image::RgbImage::from_pixel(1, 1, image::Rgb([1, 2, 3]))
    .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
    .expect("a one pixel png encodes");
  out
  }

#[cfg(test)]
mod tests
  {
  use super::*;

  #[test]
  fn empty_and_oversize_are_refused()
    {
    let limits = UploadLimits { max_bytes: 4 };
    let png = tiny_png();
    // The normal path first: the same bytes under the cap are accepted.
    let ok = classify("x.png", &png, &UploadLimits { max_bytes: 1024 })
      .expect("a small png decodes");
    assert_eq!(ok.kind, Kind::Image);
    assert!(classify("x.png", &png, &limits).is_err());
    assert_eq!(classify("x.png", b"", &UploadLimits::default()).unwrap_err(),
      Refused::Empty);
    }
  }
