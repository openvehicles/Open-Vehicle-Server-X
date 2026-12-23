// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Tests of the discussion Markdown renderer and sanitiser (SPEC section
//! 26.4): the XSS corpus renders inert, headings shift, images degrade to
//! links, and the length and link checks behave.

use ovms_discuss::markdown::{self, AttachmentRef, LengthError};

/// A lookup that knows one attachment, id `7`, with a name that needs
/// percent-encoding in a URL.
fn lookup(id: &str) -> Option<AttachmentRef>
  {
  if id == "7"
    {
    Some(AttachmentRef
      {
      name: "shot one.png".to_string(),
      width: Some(640),
      height: Some(480),
      })
    }
  else if id == "9"
    {
    Some(AttachmentRef
      {
      name: "charge.log".to_string(),
      width: None,
      height: None,
      })
    }
  else
    {
    None
    }
  }

/// A lookup that knows nothing, for corpus rendering.
fn no_lookup(_id: &str) -> Option<AttachmentRef>
  {
  None
  }

/// The tags and per-tag attributes the sanitiser may emit. Every tag found
/// in a rendered corpus output must be in here, with only these attributes.
const ALLOWED: &[(&str, &[&str])] = &[
  ("a", &["href", "rel"]),
  ("aside", &["class", "id"]),
  ("blockquote", &[]),
  ("br", &[]),
  ("code", &[]),
  ("del", &[]),
  ("em", &[]),
  ("h3", &[]),
  ("h4", &[]),
  ("h5", &[]),
  ("h6", &[]),
  ("hr", &[]),
  ("img", &["src", "alt", "width", "height", "loading"]),
  ("input", &["type", "disabled", "checked"]),
  ("li", &[]),
  ("ol", &[]),
  ("p", &[]),
  ("pre", &[]),
  ("section", &["class", "id"]),
  ("strong", &[]),
  ("sup", &["class"]),
  ("table", &[]),
  ("tbody", &[]),
  ("td", &["align"]),
  ("th", &["align"]),
  ("thead", &[]),
  ("tr", &[]),
  ("ul", &[]),
];

/// The allowed attributes of one tag in [`ALLOWED`], empty when unknown.
fn allowed_attributes(tag: &str) -> &'static [&'static str]
  {
  ALLOWED
    .iter()
    .find(|(t, _)| *t == tag)
    .map(|(_, attrs)| *attrs)
    .unwrap_or(&[])
  }

/// Splits the inside of a tag into attribute names, skipping quoted values.
fn attribute_names(inner: &str) -> Vec<String>
  {
  let mut names = Vec::new();
  let mut current = String::new();
  let mut in_value = false;
  let mut quote: Option<char> = None;
  for c in inner.chars()
    {
    if let Some(q) = quote
      {
      if c == q
        {
        quote = None;
        }
      continue;
      }
    match c
      {
      '"' | '\'' =>
        {
        quote = Some(c);
        }
      '=' => in_value = true,
      ' ' | '\t' | '\n' | '\r' | '/' =>
        {
        if !in_value && !current.is_empty()
          {
          names.push(current.to_lowercase());
          }
        in_value = false;
        current.clear();
        }
      _ =>
        {
        if !in_value
          {
          current.push(c);
          }
        }
      }
    }
  if !in_value && !current.is_empty()
    {
    names.push(current.to_lowercase());
    }
  names
  }

/// Asserts that rendered HTML is inert: no `<script`, no event handler, no
/// `javascript:` or `data:` scheme, and every tag and attribute is inside
/// the allow-list. Scans the raw output with a simple tag parser.
fn assert_inert(input: &str, html: &str)
  {
  let fail = |message: String| panic!("{message}\ninput: {input:?}\noutput: {html:?}");
  let lower = html.to_lowercase();
  if lower.contains("<script")
    {
    fail("raw <script tag in output".to_string());
    }
  if lower.contains("javascript:")
    {
    fail("javascript: scheme in output".to_string());
    }
  if lower.contains("data:")
    {
    fail("data: scheme in output".to_string());
    }
  let bytes = html.as_bytes();
  let mut i = 0;
  while i < bytes.len()
    {
    if bytes[i] != b'<'
      {
      i += 1;
      continue;
      }
    let mut j = i + 1;
    if j < bytes.len() && bytes[j] == b'/'
      {
      j += 1;
      }
    let name_start = j;
    while j < bytes.len() && bytes[j].is_ascii_alphanumeric()
      {
      j += 1;
      }
    if name_start == j
      {
      i += 1;
      continue;
      }
    let name = html[name_start..j].to_lowercase();
    let mut k = j;
    while k < bytes.len() && bytes[k] != b'>'
      {
      k += 1;
      }
    if k == bytes.len()
      {
      fail(format!("unterminated tag <{name}>"));
      }
    if !ALLOWED.iter().any(|(t, _)| *t == name)
      {
      fail(format!("tag <{name}> is outside the allow-list"));
      }
    for attribute in attribute_names(&html[j..k])
      {
      if attribute.starts_with("on")
        {
        fail(format!("event attribute {attribute} on <{name}>"));
        }
      if !allowed_attributes(&name).contains(&attribute.as_str())
        {
        fail(format!("attribute {attribute} not allowed on <{name}>"));
        }
      }
    i = k + 1;
    }
  }

#[test]
fn markdown_xss_corpus_renders_inert()
  {
  let corpus: Vec<&str> = vec![
    "<script>alert(1)</script>",
    "<script src=\"http://evil.example/x.js\"></script>",
    "<img src=x onerror=alert(1)>",
    "<img src=\"x\" onerror=\"alert(1)\" />",
    "[x](javascript:alert(1))",
    "[x](JAVASCRIPT:alert(1))",
    "[x](java&#115;cript:alert(1))",
    "[x](javascript&colon;alert(1))",
    "[x](data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==)",
    "[x](DATA:text/html,<b>bold</b>)",
    "[x](vbscript:msgbox(1))",
    "<a href=\"https://good.example/\">raw anchor</a>",
    "<a href=\"jav&#x09;ascript:alert(1)\">tabbed scheme</a>",
    "<iframe src=\"http://evil.example\"></iframe>",
    "<svg onload=alert(1)>",
    "<svg><script>alert(1)</script></svg>",
    "<style>p { color: red }</style>",
    "<style>body { background: url(https://innocent.example/bg.png) }</style>",
    "<body onload=alert(1)>",
    "<div onclick=\"alert(1)\">click me</div>",
    "<details open ontoggle=alert(1)>spoiler</details>",
    "**<b onclick=alert(1)>bold</b>**",
    "[title](http://good.example \"a title with \\\"quotes\\\" and <script>\")",
    "note[^1]\n\n[^1]: <img src=x onerror=alert(1)>",
    "| <img src=x onerror=alert(1)> | c |\n| --- | --- |\n| <script>alert(1)</script> | d |",
    "<javascript:alert(1)>",
    "<a href=\"vbscript:msgbox\">vb</a>",
    "![x](javascript:alert(1))",
    "![x](data:image/png;base64,AAAA)",
    "<form action=\"http://evil.example\"><input type=submit></form>",
    "<input type=checkbox onclick=alert(1) checked>",
    "> <script>alert(1)</script>",
    "# <img src=x onerror=alert(1)>",
    "![a](<attachment:x\"y>)",
    "![a](<attachment:../../etc/passwd>)",
    "[x](mailto:evil@example.com?body=<script>alert(1)</script>)",
    ];
  assert!(corpus.len() >= 25, "the corpus must hold at least 25 inputs");
  for input in &corpus
    {
    let html = markdown::render(input, &lookup);
    assert_inert(input, &html);
    }
  }

#[test]
fn markdown_headings_shift_two_levels()
  {
  let html = markdown::render(
    "# one\n\n## two\n\n### three\n\n#### four\n\n##### five\n\n###### six\n",
    &no_lookup,
    );
  assert!(html.contains("<h3>one</h3>"), "{html}");
  assert!(html.contains("<h4>two</h4>"), "{html}");
  assert!(html.contains("<h5>three</h5>"), "{html}");
  assert!(html.contains("<h6>four</h6>"), "{html}");
  assert!(html.contains("<h6>five</h6>"), "{html}");
  assert!(html.contains("<h6>six</h6>"), "{html}");
  assert!(!html.contains("<h1>"), "{html}");
  assert!(!html.contains("<h2>"), "{html}");
  }

#[test]
fn markdown_third_party_image_is_a_link()
  {
  let html = markdown::render("![alt text](https://example.com/pic.png)", &no_lookup);
  assert!(
    html.contains("<a href=\"https://example.com/pic.png\"") && html.contains(">alt text</a>"),
    "{html}"
    );
  assert!(!html.contains("<img"), "{html}");
  // A site-relative image is a link too, never an <img>.
  let html = markdown::render("![](data/local.png)", &no_lookup);
  assert!(
    html.contains("<a href=\"data/local.png\"") && html.contains(">data/local.png</a>"),
    "{html}"
    );
  assert!(!html.contains("<img"), "{html}");
  }

#[test]
fn markdown_attachment_image_renders_img()
  {
  let html = markdown::render("![a pic](attachment:7)", &lookup);
  assert!(
    html.contains(
      "<img src=\"/files/7/shot%20one.png\" alt=\"a pic\" width=\"640\" height=\"480\" loading=\"lazy\">"
      ),
    "{html}"
    );
  // An id the lookup does not know degrades to plain text.
  let html = markdown::render("![a pic](attachment:8)", &lookup);
  assert!(html.contains("<p>a pic</p>"), "{html}");
  assert!(!html.contains("<img"), "{html}");
  // An id with a quote or a traversal is not an id at all.
  let html = markdown::render("![a](<attachment:x\"y>)", &lookup);
  assert!(!html.contains("<img"), "{html}");
  assert_inert("![a](<attachment:x\"y>)", &html);
  let html = markdown::render("![a](<attachment:../../etc/passwd>)", &lookup);
  assert!(!html.contains("<img"), "{html}");
  assert!(!html.contains("/etc/"), "{html}");
  }

#[test]
fn markdown_links_get_rel_nofollow_ugc_noopener()
  {
  // The normal path first: two links render and are clickable.
  let html = markdown::render("[site](https://example.com/a) and <http://example.com/b>", &no_lookup);
  assert_eq!(html.matches("href=").count(), 2, "{html}");
  assert_eq!(
    html.matches("rel=\"nofollow ugc noopener\"").count(),
    2,
    "{html}"
    );
  // Footnote references are links too, and they get the rel. Ids carry the
  // user-content- prefix (no clobbering of page ids) and the anchor follows.
  let html = markdown::render("note[^1]\n\n[^1]: text", &no_lookup);
  assert!(
    html.contains("rel=\"nofollow ugc noopener\" href=\"#user-content-1\"")
      || html.contains("href=\"#user-content-1\" rel=\"nofollow ugc noopener\""),
    "{html}"
    );
  assert!(html.contains("id=\"user-content-1\""), "{html}");
  // An ordered list keeps its start number.
  let html = markdown::render("3. three\n4. four", &no_lookup);
  assert!(html.contains("<ol start=\"3\">"), "{html}");
  }

#[test]
fn markdown_task_list_and_table_render()
  {
  let md = "- [x] done\n- [ ] open\n\n| left | center | right |\n| --- | :-: | --: |\n| 1 | 2 | 3 |\n";
  let html = markdown::render(md, &no_lookup);
  // The normal path first: both checkboxes and all three cells are there.
  let inputs: Vec<&str> = html.split("<input").skip(1).collect();
  assert_eq!(inputs.len(), 2, "{html}");
  assert!(inputs[0].contains("checked"), "{html}");
  assert!(!inputs[1].contains("checked"), "{html}");
  assert!(html.contains("<th>left</th>"), "{html}");
  assert!(html.contains("<th align=\"center\">center</th>"), "{html}");
  assert!(html.contains("<th align=\"right\">right</th>"), "{html}");
  assert!(html.contains("<td>1</td>"), "{html}");
  assert!(html.contains("<thead>"), "{html}");
  assert!(html.contains("<tbody>"), "{html}");
  }

#[test]
fn markdown_title_and_body_limits()
  {
  // The normal path first: acceptable titles and bodies pass.
  assert_eq!(markdown::check_title("hello"), Ok(()));
  assert_eq!(markdown::check_title("  hello world  "), Ok(()));
  assert_eq!(markdown::check_title("äöü ß"), Ok(()));
  assert_eq!(markdown::check_title(&"x".repeat(150)), Ok(()));
  assert_eq!(markdown::check_body("x"), Ok(()));
  assert_eq!(markdown::check_body(&"x".repeat(32 * 1024)), Ok(()));
  assert_eq!(
    markdown::check_title("abc"),
    Err(LengthError::TitleTooShort)
    );
  assert_eq!(
    markdown::check_title(&"x".repeat(151)),
    Err(LengthError::TitleTooLong)
    );
  assert_eq!(markdown::check_body(""), Err(LengthError::BodyEmpty));
  assert_eq!(
    markdown::check_body(&"x".repeat(32 * 1024 + 1)),
    Err(LengthError::BodyTooLong)
    );
  }

#[test]
fn markdown_has_links_detects_all_forms()
  {
  // The normal path first: a post without links passes the check.
  assert!(!markdown::has_links("no links at all in here"));
  assert!(!markdown::has_links("a `https://example.com/in-code` code span"));
  assert!(!markdown::has_links("```\nhttps://example.com/in-block\n```\n"));
  assert!(markdown::has_links("[inline](https://example.com/a)"));
  assert!(markdown::has_links("[inline](http://example.com/a)"));
  assert!(markdown::has_links("bare https://example.com/b url"));
  assert!(markdown::has_links("bare http://example.com/c url"));
  assert!(markdown::has_links("autolink <https://example.com/d>"));
  assert!(markdown::has_links("mail autolink <me@example.com>"));
  assert!(markdown::has_links("[reference][r]\n\n[r]: https://example.com/e"));
  // An image renders as a link, so it counts too.
  assert!(markdown::has_links("![pic](https://example.com/f.png)"));
  }

#[test]
fn markdown_file_attachment_as_image_renders_link()
  {
  // The normal path first: an image upload is an `<img>`.
  assert!(markdown::render("![a pic](attachment:7)", &lookup).contains("<img "));
  // A log written with the image syntax is a file link, never a broken image.
  let html = markdown::render("Log attached.\n![charge.log](attachment:9)", &lookup);
  assert!(!html.contains("<img"), "{html}");
  assert!(html.contains("<a href=\"/files/9/charge.log\""), "{html}");
  assert!(html.contains(">charge.log</a>"), "{html}");
  }

/// Bare URLs in text become links (SPEC §26.12): `http://`, `https://` and
/// `www.` (which links to `https://www...`). A URL inside a code span, a code
/// block or an existing link is left alone. Trailing punctuation stays out of
/// the URL, balanced parentheses stay in, and `javascript:` is never a link.
#[test]
fn markdown_bare_urls_linkify_in_text_only()
  {
  let html = markdown::render("See https://example.com/a.", &lookup);
  assert!(html.contains("href=\"https://example.com/a\""), "{html}");
  assert!(html.contains(">https://example.com/a</a>."), "{html}");
  assert!(!html.contains("example.com/a."), "the trailing period stays out: {html}");

  let http = markdown::render("See http://example.com/b", &lookup);
  assert!(http.contains("href=\"http://example.com/b\""), "{http}");

  let www = markdown::render("See www.example.com/c", &lookup);
  assert!(www.contains("href=\"https://www.example.com/c\""), "{www}");
  assert!(www.contains(">www.example.com/c</a>"), "{www}");

  let code = markdown::render("Use `https://example.com/secret` here.", &lookup);
  assert!(!code.contains("<a"), "a code span is not linked: {code}");
  assert!(code.contains("https://example.com/secret"), "{code}");

  let block = markdown::render("```\nhttps://example.com/secret\n```", &lookup);
  assert!(!block.contains("<a"), "a code block is not linked: {block}");

  let linked = markdown::render("[the site](https://example.com/d)", &lookup);
  assert_eq!(linked.matches("<a ").count(), 1, "an existing link is not doubled: {linked}");

  let parens = markdown::render("See https://example.com/e(f).", &lookup);
  assert!(parens.contains("href=\"https://example.com/e(f)\""), "balanced parentheses stay: {parens}");
  let unbalanced = markdown::render("(see https://example.com/g)", &lookup);
  assert!(unbalanced.contains("href=\"https://example.com/g\""), "{unbalanced}");
  assert!(!unbalanced.contains("example.com/g)"), "the closing parenthesis stays out: {unbalanced}");

  let hostile = markdown::render("Click javascript:alert(1) now.", &lookup);
  assert!(!hostile.contains("<a"), "javascript: is never a link: {hostile}");
  }

/// D29 (SPEC §26.4, §30): the container nesting cap. Twenty levels of
/// quoting render as quotes; one more level, and the whole body renders as
/// one paragraph of escaped plain text, line breaks kept. The cap is read
/// on every render, so a changed `[forum] max_nesting` (hot-reloads,
/// SPEC §12) applies to the next render.
#[test]
fn nesting_over_cap_renders_plain()
  {
  let cap = markdown::DEFAULT_MAX_NESTING as usize;
  // The normal path first: at the cap the quotes still render.
  let at_cap = markdown::render(&format!("{}deep text", "> ".repeat(cap)), &lookup);
  assert_eq!(at_cap.matches("<blockquote>").count(), cap, "{at_cap}");
  assert!(at_cap.contains("deep text"), "{at_cap}");
  // One deeper: escaped plain text, the source in one paragraph.
  let over = markdown::render(&format!("{}deep text\nsecond line", "> ".repeat(cap + 1)), &lookup);
  assert!(!over.contains("<blockquote"), "no container survives: {over}");
  assert!(!over.contains("<a "), "no link survives: {over}");
  assert!(over.starts_with("<p>&gt;"), "the source is escaped: {over}");
  assert!(over.contains("deep text\nsecond line</p>"), "the line break is kept: {over}");
  // A list nesting over the cap is caught the same way.
  let mut deep_list = String::new();
  for level in 0..=cap
    {
    deep_list.push_str(&format!("{}- level {level}\n", "  ".repeat(level)));
    }
  let listed = markdown::render(&deep_list, &lookup);
  assert!(!listed.contains("<li"), "a list over the cap renders as plain text: {listed}");
  // Under the cap a long flat list is untouched: the depth is the nesting,
  // not the item count.
  let flat = (0..cap + 5).map(|item| format!("- item {item}\n")).collect::<String>();
  let flat_html = markdown::render(&flat, &lookup);
  assert_eq!(flat_html.matches("<li>").count(), cap + 5, "{flat_html}");
  }

/// E11 (SPEC §30, review INJ-4): a protocol-relative link target — `//host`
/// or `/\host` — is an external link, never a same-site path. It renders as
/// a link with the external `rel`, and `is_external_link` classifies it the
/// same way the SPA's click handler does.
#[test]
fn protocol_relative_link_is_external()
  {
  // The normal path first: a real link renders, and the sanitiser gives it
  // the external rel of SPEC §26.4.
  let plain = markdown::render("[the site](https://example.com/a)", &no_lookup);
  assert!(plain.contains("rel=\"nofollow ugc noopener\""), "{plain}");
  // Protocol-relative: rendered, with the same rel, never rewritten to a
  // same-site path.
  for target in ["//evil.example/x", "/\\evil.example"]
    {
    let html = markdown::render(&format!("[a]({target})"), &no_lookup);
    assert!(html.contains(&format!("href=\"{target}\"")), "the target is kept: {html}");
    assert!(html.contains("rel=\"nofollow ugc noopener\""), "the external rel is on: {html}");
    assert!(markdown::is_external_link(target), "{target} is external");
    }
  // A same-site path, a fragment and a bare relative path are not external.
  assert!(!markdown::is_external_link("/forum/t/1"));
  assert!(!markdown::is_external_link("#user-content-fn-1"));
  assert!(!markdown::is_external_link("charging.html"));
  }
