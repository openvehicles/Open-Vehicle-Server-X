// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Markdown in, HTML out for discussions (SPEC section 26.4). `pulldown-cmark`
//! renders CommonMark with tables, strikethrough, task lists and footnotes;
//! `ammonia` sanitises the result as a second layer. Pure library code, no
//! I/O: the caller looks attachments up through a closure so the file store
//! stays behind the HTTP layer (SPEC section 26.8).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;

use ammonia::Builder;
use pulldown_cmark::{Alignment, Event, Options, Parser, Tag, TagEnd};
use std::sync::atomic::{AtomicU64, Ordering};

/// The maximum body length of a post, 32 KiB of Markdown (SPEC section 26.4).
pub const BODY_MAX_BYTES: usize = 32 * 1024;

/// The SPEC default of `[forum] max_nesting` (SPEC section 26.4, D29).
pub const DEFAULT_MAX_NESTING: u64 = 20;

/// D29 (SPEC §26.4, §30): the live `[forum] max_nesting`. The cap sits
/// inside the renderer itself, so posts, previews, feeds, server-rendered
/// pages, revisions and mail all get it (SPEC §31 N8). The server sets it
/// at startup and on reload; until then it is the SPEC default.
static MAX_NESTING: AtomicU64 = AtomicU64::new(DEFAULT_MAX_NESTING);

/// Sets the live `[forum] max_nesting` (SPEC §26.4, D29). The value is read
/// on every render, so a reload applies to the next one.
pub fn set_max_nesting(levels: u64)
  {
  MAX_NESTING.store(levels.max(1), Ordering::Relaxed);
  }

/// The live `[forum] max_nesting`.
fn max_nesting() -> u64
  {
  MAX_NESTING.load(Ordering::Relaxed)
  }

/// The title limits of a thread, in characters (SPEC section 26.4).
pub const TITLE_MIN_CHARS: usize = 5;
pub const TITLE_MAX_CHARS: usize = 150;

/// An attachment the caller knows about (SPEC section 26.8). The lookup
/// closure handed to [`render`] answers with one of these for an
/// `attachment:{id}` image it recognises.
pub struct AttachmentRef
  {
  /// The cleaned original file name, as served by `/files/{id}/{name}`.
  pub name: String,
  /// Intrinsic pixel width, when the upload was an image.
  pub width: Option<u32>,
  /// Intrinsic pixel height, when the upload was an image.
  pub height: Option<u32>,
  }

/// Why a title or a body was refused (SPEC section 26.4, limits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LengthError
  {
  /// The title is shorter than [`TITLE_MIN_CHARS`] characters.
  TitleTooShort,
  /// The title is longer than [`TITLE_MAX_CHARS`] characters.
  TitleTooLong,
  /// The body is empty.
  BodyEmpty,
  /// The body is longer than [`BODY_MAX_BYTES`] bytes.
  BodyTooLong,
  }

impl fmt::Display for LengthError
  {
  /// The limit message an API problem or a form error shows.
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
    match self
      {
      Self::TitleTooShort => write!(f, "the title must be at least {TITLE_MIN_CHARS} characters"),
      Self::TitleTooLong => write!(f, "the title must be at most {TITLE_MAX_CHARS} characters"),
      Self::BodyEmpty => write!(f, "the body must not be empty"),
      Self::BodyTooLong => write!(f, "the body must be at most {BODY_MAX_BYTES} bytes"),
      }
    }
  }

impl std::error::Error for LengthError {}

/// Renders Markdown to a sanitised HTML fragment (SPEC section 26.4).
///
/// `attachments` is asked for every `attachment:{id}` image; when it knows
/// the id the image renders as `<img src="/files/{id}/{name}" ...>`, else as
/// plain text. Any other image renders as a plain link, so a post never
/// loads a third-party image. Raw HTML in the source is escaped, headings
/// shift two levels down (`#` becomes `<h3>`), and every link comes out with
/// `rel="nofollow ugc noopener"`.
pub fn render(markdown: &str, attachments: &dyn Fn(&str) -> Option<AttachmentRef>) -> String
  {
  let options = Options::ENABLE_TABLES
    | Options::ENABLE_STRIKETHROUGH
    | Options::ENABLE_TASKLISTS
    | Options::ENABLE_FOOTNOTES;
  let mut out = String::with_capacity(markdown.len() + 64);
  let mut aligns: Vec<Alignment> = Vec::new();
  let mut column = 0usize;
  let mut in_head = false;
  let mut in_body = false;
  let mut link_open = false;
  let mut in_code_block = false;
  let mut footnotes: HashMap<String, usize> = HashMap::new();
  let mut mode = Mode::Normal;
  // D29 (SPEC §30): the depth of the open containers (quotes, lists, their
  // items). Over the cap the whole input renders as escaped plain text.
  let cap = max_nesting();
  let mut depth: u64 = 0;
  for event in Parser::new_ext(markdown, options)
    {
    // Inside an image: the events up to its end tag are the alt text.
    if let Mode::Image { .. } = mode
      {
      match event
        {
        Event::Text(text) | Event::Code(text) =>
          {
          if let Mode::Image { alt, .. } = &mut mode
            {
            alt.push_str(&text);
            }
          }
        Event::End(TagEnd::Image) =>
          {
          if let Mode::Image { dest, alt } = std::mem::replace(&mut mode, Mode::Normal)
            {
            render_image(&mut out, &dest, &alt, attachments);
            }
          }
        _ => {}
        }
      continue;
      }
    // Inside a link with a hostile destination: drop the whole link, so an
    // autolink never echoes its URL back as text.
    if let Mode::SkipLink = mode
      {
      if matches!(event, Event::End(TagEnd::Link))
        {
        mode = Mode::Normal;
        }
      continue;
      }
    match event
      {
      Event::Text(text) => push_text(&mut out, &text, link_open || in_code_block),
      Event::Code(code) =>
        {
        out.push_str("<code>");
        push_escaped(&mut out, &code);
        out.push_str("</code>");
        }
      // Raw HTML is never passed through; it renders as escaped text.
      Event::Html(html) | Event::InlineHtml(html) => push_escaped(&mut out, &html),
      Event::SoftBreak => out.push('\n'),
      Event::HardBreak => out.push_str("<br />"),
      Event::Rule => out.push_str("<hr />"),
      Event::TaskListMarker(checked) =>
        {
        out.push_str("<input type=\"checkbox\" disabled");
        if checked
          {
          out.push_str(" checked");
          }
        out.push_str(" />");
        }
      Event::FootnoteReference(name) =>
        {
        let number = footnote_number(&mut footnotes, &name);
        out.push_str("<sup class=\"footnote-reference\"><a href=\"#");
        push_escaped(&mut out, &name);
        out.push_str("\">");
        out.push_str(&number.to_string());
        out.push_str("</a></sup>");
        }
      Event::Start(tag) => match tag
        {
        Tag::Paragraph => out.push_str("<p>"),
        Tag::Heading { level, .. } =>
          {
          out.push_str("<h");
          out.push_str(&shifted_level(level).to_string());
          out.push('>');
          }
        Tag::BlockQuote(_) | Tag::List(_) | Tag::Item =>
          {
          // D29: quotes, lists and items are the containers the cap
          // counts (SPEC §26.4). Deeper than the cap, the plain-text
          // fallback renders the source and no further events are read.
          depth += 1;
          if depth > cap
            {
            return render_plain(markdown);
            }
          match tag
            {
            Tag::BlockQuote(_) => out.push_str("<blockquote>"),
            Tag::List(None) => out.push_str("<ul>"),
            Tag::List(Some(1)) => out.push_str("<ol>"),
            Tag::List(Some(start)) => out.push_str(&format!("<ol start=\"{start}\">")),
            _ => out.push_str("<li>"),
            }
          }
        Tag::CodeBlock(_) =>
          {
          in_code_block = true;
          out.push_str("<pre><code>");
          }
        Tag::Emphasis => out.push_str("<em>"),
        Tag::Strong => out.push_str("<strong>"),
        Tag::Strikethrough => out.push_str("<del>"),
        Tag::Link { dest_url, .. } =>
          {
          if safe_url(&dest_url)
            {
            link_open = true;
            out.push_str("<a href=\"");
            push_escaped(&mut out, &dest_url);
            out.push_str("\">");
            }
          else
            {
            link_open = false;
            mode = Mode::SkipLink;
            }
          }
        Tag::Image { dest_url, .. } =>
          {
          mode = Mode::Image
            {
            dest: dest_url.to_string(),
            alt: String::new(),
            };
          }
        Tag::Table(table_aligns) =>
          {
          aligns = table_aligns;
          out.push_str("<table>");
          }
        Tag::TableHead =>
          {
          in_head = true;
          column = 0;
          out.push_str("<thead><tr>");
          }
        Tag::TableRow =>
          {
          // The first body row opens the tbody; there is no TableBody tag.
          if !in_head && !in_body
            {
            in_body = true;
            out.push_str("<tbody>");
            }
          column = 0;
          out.push_str("<tr>");
          }
        Tag::TableCell =>
          {
          let align = aligns.get(column).copied().unwrap_or(Alignment::None);
          column += 1;
          out.push('<');
          out.push_str(if in_head { "th" } else { "td" });
          match align
            {
            Alignment::None => {}
            Alignment::Left => out.push_str(" align=\"left\""),
            Alignment::Center => out.push_str(" align=\"center\""),
            Alignment::Right => out.push_str(" align=\"right\""),
            }
          out.push('>');
          }
        Tag::FootnoteDefinition(name) =>
          {
          let number = footnote_number(&mut footnotes, &name);
          out.push_str("<section class=\"footnote-definition\" id=\"");
          push_escaped(&mut out, &name);
          out.push_str("\"><sup class=\"footnote-definition-label\">");
          out.push_str(&number.to_string());
          out.push_str("</sup>");
          }
        // HtmlBlock wrappers, metadata blocks and definition lists are not
        // enabled; their text, if any, arrives as separate events.
        _ => {}
        },
      Event::End(tag_end) => match tag_end
        {
        TagEnd::Paragraph => out.push_str("</p>"),
        TagEnd::Heading(level) =>
          {
          out.push_str("</h");
          out.push_str(&shifted_level(level).to_string());
          out.push('>');
          }
        TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item =>
          {
          depth = depth.saturating_sub(1);
          match tag_end
            {
            TagEnd::BlockQuote(_) => out.push_str("</blockquote>"),
            TagEnd::List(ordered) => out.push_str(if ordered { "</ol>" } else { "</ul>" }),
            _ => out.push_str("</li>"),
            }
          }
        TagEnd::CodeBlock =>
          {
          in_code_block = false;
          out.push_str("</code></pre>");
          }
        TagEnd::Emphasis => out.push_str("</em>"),
        TagEnd::Strong => out.push_str("</strong>"),
        TagEnd::Strikethrough => out.push_str("</del>"),
        TagEnd::Link =>
          {
          if link_open
            {
            out.push_str("</a>");
            link_open = false;
            }
          }
        TagEnd::Table =>
          {
          if in_body
            {
            in_body = false;
            out.push_str("</tbody>");
            }
          out.push_str("</table>");
          }
        TagEnd::TableHead =>
          {
          in_head = false;
          out.push_str("</tr></thead>");
          }
        TagEnd::TableRow => out.push_str("</tr>"),
        TagEnd::TableCell => out.push_str(if in_head { "</th>" } else { "</td>" }),
        TagEnd::FootnoteDefinition => out.push_str("</section>"),
        _ => {}
        },
      // Math is not enabled; it cannot appear.
      _ => {}
      }
    }
  sanitise(&out)
  }

/// D29 (SPEC §26.4, §30): the over-cap fallback. The whole source renders
/// as one paragraph of HTML-escaped plain text, line breaks kept, so no
/// container and no link survives and the quadratic sanitise cost is gone.
fn render_plain(markdown: &str) -> String
  {
  let mut out = String::with_capacity(markdown.len() + 8);
  out.push_str("<p>");
  push_escaped(&mut out, markdown);
  out.push_str("</p>");
  sanitise(&out)
  }

/// Checks a thread title: 5 to 150 characters after trimming the ends
/// (SPEC section 26.4).
pub fn check_title(title: &str) -> Result<(), LengthError>
  {
  let count = title.trim().chars().count();
  if count < TITLE_MIN_CHARS
    {
    Err(LengthError::TitleTooShort)
    }
  else if count > TITLE_MAX_CHARS
    {
    Err(LengthError::TitleTooLong)
    }
  else
    {
    Ok(())
    }
  }

/// Checks a post body: 1 byte to 32 KiB of Markdown (SPEC section 26.4).
pub fn check_body(body: &str) -> Result<(), LengthError>
  {
  let count = body.len();
  if count < 1
    {
    Err(LengthError::BodyEmpty)
    }
  else if count > BODY_MAX_BYTES
    {
    Err(LengthError::BodyTooLong)
    }
  else
    {
    Ok(())
    }
  }

/// E11 (SPEC §30, review INJ-4): a link target is external when it has an
/// `http`, `https` or `mailto` scheme, or when it is protocol-relative —
/// `//host` or `/\host`, which the browser resolves against another site's
/// scheme and host, never against this one. A same-site path (`/forum`),
/// a fragment and a bare relative path are not external. The SPA's post
/// click handler (`web/src/site/forum/common.tsx`) classifies with the
/// same rule, so both sides agree.
pub fn is_external_link(url: &str) -> bool
  {
  if url.starts_with("//") || url.starts_with("/\\")
    {
    return true;
    }
  match url.split_once(':')
    {
    Some((scheme, _)) => matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https" | "mailto"),
    None => false,
    }
  }

/// True when the Markdown contains anything that renders as a link: inline,
/// reference and autolinks, images (they render as links), and bare
/// `http://` or `https://` URLs in text. URLs inside code spans and code
/// blocks do not count: they render as literal text, never as links.
pub fn has_links(markdown: &str) -> bool
  {
  let options = Options::ENABLE_TABLES
    | Options::ENABLE_STRIKETHROUGH
    | Options::ENABLE_TASKLISTS
    | Options::ENABLE_FOOTNOTES;
  let mut in_code_block = false;
  for event in Parser::new_ext(markdown, options)
    {
    match event
      {
      Event::Start(Tag::CodeBlock(_)) => in_code_block = true,
      Event::End(TagEnd::CodeBlock) => in_code_block = false,
      Event::Start(Tag::Link { .. }) | Event::Start(Tag::Image { .. }) if !in_code_block =>
        {
        return true;
        }
      Event::Text(text)
        if !in_code_block && (text.contains("http://") || text.contains("https://")) =>
        {
        return true;
        }
      _ => {}
      }
    }
  false
  }

/// Headings render two levels down, capped at `<h6>` (SPEC section 26.4).
fn shifted_level(level: pulldown_cmark::HeadingLevel) -> u8
  {
  (level as u8 + 2).min(6)
  }

/// A URL is safe when its scheme, if it has one, is `http`, `https` or
/// `mailto` (SPEC section 26.4). Anything without a scheme is site-relative
/// and stays; a colon inside a relative path (`a/b:c`) is not a scheme.
fn safe_url(url: &str) -> bool
  {
  let Some((scheme, _)) = url.split_once(':')
    else
    {
    return !url.is_empty();
    };
  let looks_like_scheme = !scheme.is_empty()
    && scheme.bytes().next().is_some_and(|b| b.is_ascii_alphabetic())
    && scheme
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
  if !looks_like_scheme
    {
    return true;
    }
  matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https" | "mailto")
  }

/// Renders one image event. An `attachment:{id}` that the lookup knows
/// becomes an `<img>` under `/files/`; an unknown or hostile id falls back
/// to plain text; any other image becomes a link, never an `<img>` (SPEC
/// section 26.4); a hostile URL renders nothing at all.
fn render_image(
  out: &mut String,
  dest: &str,
  alt: &str,
  attachments: &dyn Fn(&str) -> Option<AttachmentRef>,
  )
  {
  if let Some(id) = dest.strip_prefix("attachment:")
    {
    if let Some(att) = attachment_image(id, attachments)
      {
      out.push_str("<img src=\"/files/");
      out.push_str(id);
      out.push('/');
      push_escaped(out, &percent_encode_path(&att.name));
      out.push_str("\" alt=\"");
      push_escaped(out, alt);
      if let Some(width) = att.width
        {
        out.push_str("\" width=\"");
        out.push_str(&width.to_string());
        }
      if let Some(height) = att.height
        {
        out.push_str("\" height=\"");
        out.push_str(&height.to_string());
        }
      out.push_str("\" loading=\"lazy\">");
      return;
      }
    // A file attachment (not an image): a link to the file route.
    if id.bytes().all(|b| b.is_ascii_digit()) && !id.is_empty()
      && let Some(att) = attachments(id)
      {
      out.push_str("<a href=\"/files/");
      out.push_str(id);
      out.push('/');
      push_escaped(out, &percent_encode_path(&att.name));
      out.push_str("\">");
      push_escaped(out, if alt.is_empty() { &att.name } else { alt });
      out.push_str("</a>");
      return;
      }
    // Unknown or malformed id: plain text, no link and no image.
    if alt.is_empty()
      {
      push_escaped(out, dest);
      }
    else
      {
      push_escaped(out, alt);
      }
    return;
    }
  if safe_url(dest)
    {
    out.push_str("<a href=\"");
    push_escaped(out, dest);
    out.push_str("\">");
    if alt.is_empty()
      {
      push_escaped(out, dest);
      }
    else
      {
      push_escaped(out, alt);
      }
    out.push_str("</a>");
    }
  }

/// An attachment id is server-generated; anything with path or markup
/// characters in it is not one, whatever the lookup says (SPEC 26.8).
fn attachment_image(
  id: &str,
  attachments: &dyn Fn(&str) -> Option<AttachmentRef>,
  ) -> Option<AttachmentRef>
  {
  let plausible = !id.is_empty()
    && id.len() <= 64
    && id
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
  if !plausible
    {
    return None;
    }
  // Only an image upload (it has its pixel size) renders as `<img>`; a
  // `.log` or `.txt` written as `![](attachment:{id})` becomes a file link,
  // never a broken image.
  attachments(id).filter(|att| att.width.is_some() && att.height.is_some())
  }

/// Percent-encodes a file name for its place in a URL path. Nothing outside
/// the unreserved set survives, so a name cannot break out of the attribute
/// or add path segments.
fn percent_encode_path(name: &str) -> String
  {
  const HEX: &[u8; 16] = b"0123456789ABCDEF";
  let mut out = String::with_capacity(name.len());
  for byte in name.bytes()
    {
    match byte
      {
      b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' =>
        {
        out.push(byte as char);
        }
      _ =>
        {
        out.push('%');
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
        }
      }
    }
  out
  }

/// Numbers footnotes in first-encounter order; a reference and its
/// definition share the number.
fn footnote_number(numbers: &mut HashMap<String, usize>, name: &str) -> usize
  {
  let next = numbers.len() + 1;
  *numbers.entry(name.to_string()).or_insert(next)
  }

/// What the render loop is collecting between the ordinary events.
enum Mode
  {
  /// Ordinary rendering.
  Normal,
  /// Inside an image: its destination, and the alt text collected so far.
  Image { dest: String, alt: String },
  /// Inside a link with a hostile destination: drop everything up to its
  /// end tag.
  SkipLink,
  }

/// A text event. Outside a link, a code span and a code block, a bare
/// `http://`, `https://` or `www.` URL becomes a link (SPEC §26.12 "Bare
/// URLs"); `www.` links to `https://www...`. Trailing `.,;:!?)` stays out of
/// the URL unless the parentheses are balanced. Inside a link the text is
/// left alone, so a written link is never doubled.
fn push_text(out: &mut String, text: &str, in_link: bool)
  {
  if in_link
    {
    push_escaped(out, text);
    return;
    }
  // `www.` has no scheme, so the finder needs the hint (SPEC §26.12).
  let mut finder = linkify::LinkFinder::new();
  finder.url_must_have_scheme(false);
  let mut at = 0usize;
  for link in finder.links(text)
    {
    let start = link.start();
    let mut end = link.end();
    if start < at
      {
      continue;
      }
    end = trim_trailing(text, start, end);
    if end <= start
      {
      continue;
      }
    let url = &text[start..end];
    let href = match link.kind()
      {
      linkify::LinkKind::Email => continue,
      // `www.` has no scheme of its own; it links to https (SPEC §26.12).
      _ if url.starts_with("www.") => format!("https://{url}"),
      linkify::LinkKind::Url => url.to_string(),
      _ => continue,
      };
    if !safe_url(&href)
      {
      continue;
      }
    push_escaped(out, &text[at..start]);
    out.push_str("<a href=\"");
    push_escaped(out, &href);
    out.push_str("\">");
    push_escaped(out, url);
    out.push_str("</a>");
    at = end;
    }
  push_escaped(out, &text[at..]);
  }

/// Drops trailing punctuation from a found URL: `.,;:!?)`, and a closing
/// parenthesis only when it has no matching open one inside the URL (SPEC
/// §26.12).
fn trim_trailing(text: &str, start: usize, mut end: usize) -> usize
  {
  let bytes = text.as_bytes();
  while end > start && matches!(bytes[end - 1], b'.' | b',' | b';' | b':' | b'!' | b'?')
    {
    end -= 1;
    }
  if end > start && bytes[end - 1] == b')'
    {
    let url = &text[start..end];
    if url.matches('(').count() < url.matches(')').count()
      {
      end -= 1;
      }
    }
  end
  }

/// Escapes text for HTML output: raw HTML in the source never passes
/// through (SPEC section 26.4).
fn push_escaped(out: &mut String, text: &str)
  {
  for c in text.chars()
    {
    match c
      {
      '&' => out.push_str("&amp;"),
      '<' => out.push_str("&lt;"),
      '>' => out.push_str("&gt;"),
      '"' => out.push_str("&quot;"),
      '\'' => out.push_str("&#39;"),
      _ => out.push(c),
      }
    }
  }

/// The fixed ammonia allow-list of SPEC section 26.4, as a second layer
/// behind the renderer. Links keep only `http`, `https` and `mailto`, every
/// link gets `rel="nofollow ugc noopener"`, and an `<img src>` survives only
/// under `/files/`.
fn sanitise(html: &str) -> String
  {
  let mut builder = Builder::default();
  builder.tags(HashSet::from([
    "a", "aside", "blockquote", "br", "code", "del", "em", "h3", "h4", "h5", "h6", "hr", "img",
    "input", "li", "ol", "p", "pre", "section", "strong", "sup", "table", "tbody", "td", "th",
    "thead", "tr", "ul",
  ]));
  builder.tag_attributes(HashMap::from([
    ("a", HashSet::from(["href"])),
    ("aside", HashSet::from(["class", "id"])),
    ("img", HashSet::from(["src", "alt", "width", "height", "loading"])),
    ("input", HashSet::from(["type", "disabled", "checked"])),
    ("ol", HashSet::from(["start"])),
    ("section", HashSet::from(["class", "id"])),
    ("sup", HashSet::from(["class"])),
    ("td", HashSet::from(["align"])),
    ("th", HashSet::from(["align"])),
  ]));
  builder.generic_attributes(HashSet::new());
  builder.url_schemes(HashSet::from(["http", "https", "mailto"]));
  builder.link_rel(Some("nofollow ugc noopener"));
  builder.id_prefix(Some("user-content-"));
  // Task list checkboxes are the only inputs; their type is forced.
  builder.set_tag_attribute_value("input", "type", "checkbox");
  builder.attribute_filter(|element: &str, attribute: &str, value: &str|
    {
    if element == "img" && attribute == "src" && !value.starts_with("/files/")
      {
      None
      }
    else if element == "a" && attribute == "href" && value.starts_with('#')
      {
      // Ids carry the user-content- prefix (no DOM clobbering of page ids),
      // so in-post anchors (footnotes) follow it.
      Some(Cow::from(format!("#user-content-{}", &value[1..])))
      }
    else
      {
      Some(Cow::from(value))
      }
    });
  builder.clean(html).to_string()
  }
