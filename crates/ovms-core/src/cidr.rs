// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Address and CIDR matching for trusted proxies and exempt addresses.

use std::net::
  {
  IpAddr,
  Ipv4Addr,
  Ipv6Addr,
  };
use std::str::FromStr;

/// One address or network. A bare address is a host prefix (`/32` or `/128`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cidr
  {
  addr: IpAddr,
  prefix: u8,
  }

impl Cidr
  {
  /// Whether `ip` falls inside the network: same address family, same masked prefix.
  pub fn contains(&self, ip: IpAddr) -> bool
    {
    match (self.addr, ip)
      {
      (IpAddr::V4(net), IpAddr::V4(ip)) =>
        {
        mask_v4(net, ip, self.prefix)
        }
      (IpAddr::V6(net), IpAddr::V6(ip)) =>
        {
        mask_v6(net, ip, self.prefix)
        }
      _ => false,
      }
    }

  /// Whether the CIDR covers every address of its family (`/0` or `::/0`).
  pub fn is_catch_all(&self) -> bool
    {
    self.prefix == 0
    }

  /// The CIDR as `address/prefix`, for logs and WARN lines.
  pub fn to_text(&self) -> String
    {
    format!("{}/{}", self.addr, self.prefix)
    }
  }

impl FromStr for Cidr
  {
  type Err = String;

  /// Parse `address/prefix`; a bare address is a host prefix of its family.
  fn from_str(text: &str) -> Result<Self, Self::Err>
    {
    let text = text.trim();
    if text.is_empty()
      {
      return Err("empty address".to_string());
      }
    if let Some((addr, prefix)) = text.rsplit_once('/')
      {
      let addr: IpAddr = addr.parse().map_err(|err| format!("{text}: {err}"))?;
      let prefix: u8 = prefix.parse().map_err(|err| format!("{text}: {err}"))?;
      let max = match addr
        {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
        };
      if prefix > max
        {
        return Err(format!("{text}: prefix {prefix} exceeds {max}"));
        }
      return Ok(Cidr { addr, prefix });
      }
    let addr: IpAddr = text.parse().map_err(|err| format!("{text}: {err}"))?;
    let prefix = match addr
      {
      IpAddr::V4(_) => 32,
      IpAddr::V6(_) => 128,
      };
    Ok(Cidr { addr, prefix })
    }
  }

/// Masked-prefix compare for IPv4; `/0` matches everything.
fn mask_v4(net: Ipv4Addr, ip: Ipv4Addr, prefix: u8) -> bool
  {
  if prefix == 0
    {
    return true;
    }
  let shift = 32 - u32::from(prefix);
  let mask = u32::MAX << shift;
  (u32::from(net) & mask) == (u32::from(ip) & mask)
  }

/// Masked-prefix compare for IPv6; `::/0` matches everything.
fn mask_v6(net: Ipv6Addr, ip: Ipv6Addr, prefix: u8) -> bool
  {
  if prefix == 0
    {
    return true;
    }
  let net = u128::from(net);
  let ip = u128::from(ip);
  let shift = 128 - u32::from(prefix);
  let mask = u128::MAX << shift;
  (net & mask) == (ip & mask)
  }

#[cfg(test)]
mod tests
  {
  use super::Cidr;

  #[test]
  fn host_and_network()
    {
    let host: Cidr = "203.0.113.9".parse().unwrap();
    assert!(host.contains("203.0.113.9".parse().unwrap()));
    assert!(!host.contains("203.0.113.10".parse().unwrap()));
    let net: Cidr = "203.0.113.0/24".parse().unwrap();
    assert!(net.contains("203.0.113.50".parse().unwrap()));
    assert!(!net.contains("203.0.114.1".parse().unwrap()));
    assert!(!net.contains("2001:db8::1".parse().unwrap()));
    let v6: Cidr = "2001:db8::/32".parse().unwrap();
    assert!(v6.contains("2001:db8::1".parse().unwrap()));
    assert!(!v6.contains("2001:db9::1".parse().unwrap()));
    }
  }
