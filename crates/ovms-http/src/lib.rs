// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! HTTP service. HTTP v2 REST is dispatched from the operation table.
//! `invoke` is the WebSocket entry point: it does not read HTTP types.

mod appdata;
mod board;
mod call;
mod feed;
mod gate;
mod handle;
mod headers;
mod mcp;
mod mqtt_ws;
mod named;
mod ops;
mod problem;
mod router;
mod serve;
pub mod site;
mod state;
mod time;
mod ui;
pub use ui::
  {
  html_response,
  index_html,
  serve as serve_ui,
  };
pub mod v1;
pub mod ws;

pub use handle::
  {
  create_ticket_grant,
  invoke,
  Ctx,
  GrantRefusal,
  TicketGrant,
  revoke_ticket_grant,
  set_grant_event_hook,
  };
pub use ops::
  {
  operation,
  Authn,
  Op,
  OPERATIONS,
  };
/// The operations an API key is refused on outright (SPEC §8.4
/// "Interactive-only operations"). `every_op_has_key_permission` treats
/// membership here as the explicit "no key" marker.
pub use ovms_auth::INTERACTIVE_ONLY;
pub use problem::
  {
  Answer,
  FieldError,
  Problem,
  SessionCookie,
  captcha_invalid,
  conflict,
  feature_disabled,
  forbidden,
  insufficient_scope,
  link_token_invalid,
  method_not_allowed,
  not_found,
  not_implemented,
  passkey_invalid,
  payload_too_large,
  request_timeout,
  too_many,
  unauthorized,
  unavailable,
  unsupported_media_type,
  validation,
  };
pub use router::
  {
  App,
  RawBody,
  RequestSecure,
  request_scheme,
  ClientSlot,
  ClientIp,
  ConnParts,
  McpSettings,
  Rebind,
  HelloLimits,
  HttpSettings,
  HttpSnapshot,
  ListenPorts,
  router,
  };
pub use state::
  {
  HttpServices,
  ReloadHook,
  };
pub use board::WsBoard;
pub use gate::{HourGate, MinuteGate};
pub use ws::set_access_recheck_seconds;
pub use mqtt_ws::
  {
  MqttAdmit,
  MqttHand,
  MqttReady,
  SharedIo,
  };
pub use serve::serve_connection;
pub use site::
  {
  set_sitemap_source,
  FeedCache,
  SitemapUrl,
  cache,
  };
pub use v1::
  {
  operation_ids as v1_operation_ids,
  V1Gate,
  V1Sessions,
  V1State,
  };

/// `Content-Security-Policy` from SPEC §14, §25 decision 20, §33.14. The
/// catalogue's origin joins `img-src` and, because the page reads the list
/// itself, `connect-src`; an empty `http.catalogue_url` adds neither. The location
/// map's tile origin joins `img-src`; when the map is off
/// (`http.map_tile_url` empty) the policy keeps `img-src 'self' data:`.
/// No image host other than the tile origin is allowed: author avatars
/// come from the server itself (SPEC §26.12, §30 D15), so there is no
/// gravatar.com host here.
/// A reload that changes the tile URL changes the header for new responses.
/// SEC0-11: the origin joins the policy only when it parses as a
/// host-source ([`url_host_origin`]); otherwise the map is off.
pub fn content_security_policy(map_tile_url: &str, catalogue_url: &str) -> String
  {
  let mut policy = String::from("default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:");
  let tiles = url_host_origin(map_tile_url);
  let catalogue = url_host_origin(catalogue_url);
  for origin in tiles.iter().chain(catalogue.iter().filter(|origin| Some(*origin) != tiles.as_ref()))
    {
    policy.push(' ');
    policy.push_str(origin);
    }
  if let Some(origin) = catalogue
    {
    policy.push_str("; connect-src 'self' ");
    policy.push_str(&origin);
    }
  // SPEC §30 F2, §31 item 36: `base-uri 'self'`, not `'none'`, because the
  // server writes a `<base href>` into the SPA page (section 15).
  policy.push_str("; frame-ancestors 'none'; base-uri 'self'; form-action 'self'");
  policy
  }

/// SEC0-11: the origin of a map tile or catalogue URL, when it parses as a
/// host-source: `http(s)://host[:port]`, the host made of letters, digits,
/// `-` and `.`. The value lands in the CSP `img-src` unchanged, so a
/// config value that carries a directive separator (`;`), whitespace,
/// userinfo or any other authority text is refused: `None` means the
/// feature is off and the policy keeps `img-src 'self' data:`.
pub fn url_host_origin(url: &str) -> Option<String>
  {
  let (scheme, rest) = url.trim().split_once("://")?;
  if scheme != "http" && scheme != "https"
    {
    return None;
    }
  // The authority ends at the first path, query or fragment separator; a
  // `;`, a space or anything else inside it is not a host-source.
  let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
  let (host, port) = match authority.rsplit_once(':')
    {
    Some((host, port)) => (host, Some(port)),
    None => (authority, None),
    };
  if host.is_empty() || !host.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'.')
    {
    return None;
    }
  if let Some(port) = port
    && (port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()))
    {
    return None;
    }
  let port = port.map(|value| format!(":{value}")).unwrap_or_default();
  Some(format!("{scheme}://{host}{port}"))
  }

/// `Strict-Transport-Security` on HTTPS responses. The max-age is not set by SPEC.
pub const STRICT_TRANSPORT_SECURITY: &str = "max-age=31536000";

#[cfg(test)]
mod tests
  {
  use super::
    {
    content_security_policy,
    url_host_origin,
    };

  /// SEC0-11: the map tile origin joins the CSP `img-src` only when it
  /// parses as a host-source. The policy of a refused URL keeps
  /// `img-src 'self' data:` and never carries the injected text.
  #[test]
  fn map_tile_origin_must_be_host_source()
    {
    // The default tile URL: its origin joins the policy.
    let policy = content_security_policy("https://tile.openstreetmap.org/{z}/{x}/{y}.png", "");
    assert!(policy.contains("img-src 'self' data: https://tile.openstreetmap.org"), "{policy}");
    assert!(!policy.contains("gravatar.com"), "{policy}");
    // A port is part of the host-source; the path is not.
    assert_eq!(url_host_origin("https://tiles.example.net:8443/{z}/{x}.png").as_deref(), Some("https://tiles.example.net:8443"));
    assert_eq!(url_host_origin("http://tiles.local/x.png").as_deref(), Some("http://tiles.local"));
    // An injection attempt never reaches the policy.
    let policy = content_security_policy("https://a.example;script-src *", "");
    assert!(!policy.contains("script-src"), "{policy}");
    assert!(!policy.contains("a.example"), "{policy}");
    assert!(policy.ends_with("img-src 'self' data:; frame-ancestors 'none'; base-uri 'self'; form-action 'self'"), "{policy}");
    // Not host-sources: no scheme, a wrong scheme, userinfo, IPv6 brackets,
    // a space or other character in the authority, a bad port.
    for url in [
      "tile.openstreetmap.org/{z}/{x}/{y}.png",
      "ftp://tiles.example.net/x.png",
      "https://bob@tiles.example.net/x.png",
      "https://[2001:db8::1]:8443/x.png",
      "https://tiles example.net/x.png",
      "https://tiles_example.net/x.png",
      "https://tiles.example.net:/x.png",
      "https://tiles.example.net:x/x.png",
      "https://",
      "https://:8443/x.png",
      "",
      "   ",
      ]
      {
      assert_eq!(url_host_origin(url), None, "{url}");
      }
    // The policy of an empty (map off) URL is the base policy.
    assert_eq!(content_security_policy("", ""), "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'self'; form-action 'self'");
    }

  /// SPEC §33.14: the catalogue's origin is allowed for pictures and for
  /// the list, and a URL that is not a host-source adds nothing.
  #[test]
  fn catalogue_origin_joins_pictures_and_requests()
    {
    let policy = content_security_policy("https://tiles.example/{z}.png", "https://catalogue.example/catalogue.json");
    assert!(policy.contains("img-src 'self' data: https://tiles.example https://catalogue.example; connect-src 'self' https://catalogue.example; "), "{policy}");
    let shared = content_security_policy("https://one.example/{z}.png", "https://one.example/catalogue.json");
    assert!(shared.contains("img-src 'self' data: https://one.example; connect-src"), "{shared}");
    for refused in ["", "https://a.example;script-src *", "catalogue.json"]
      {
      assert_eq!(content_security_policy("", refused), content_security_policy("", ""), "{refused}");
      }
    }

  /// SPEC §30 F2, §31 item 36: the policy names `frame-ancestors 'none'`,
  /// `base-uri 'self'` and `form-action 'self'`. `base-uri` is `'self'`, not
  /// `'none'`, because the server writes a `<base href>` into the SPA page.
  #[test]
  fn csp_has_frame_ancestors_base_uri_form_action()
    {
    let policy = content_security_policy("", "");
    assert!(policy.contains("frame-ancestors 'none'"), "{policy}");
    assert!(policy.contains("base-uri 'self'"), "{policy}");
    assert!(!policy.contains("base-uri 'none'"), "{policy}");
    assert!(policy.contains("form-action 'self'"), "{policy}");
    }
  }
