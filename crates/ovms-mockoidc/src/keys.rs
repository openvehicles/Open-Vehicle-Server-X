// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The fixed RSA test key for the mock OIDC issuer.
//!
//! This is a throwaway test fixture generated for this repository, not a
//! secret: the issuer is local and the key never leaves the test process.
//! The private key is PKCS#8 DER (base64, standard alphabet); the JWKS
//! public components are base64url without padding, exactly as a real
//! issuer's JWKS carries them. The EC key is generated at runtime instead
//! (ring builds its own PKCS#8 template, so the public point lands straight
//! in the JWKS).

use base64::Engine;

pub const RSA_PKCS8_B64: &str = concat!(
  "MIIEvAIBADANBgkqhkiG9w0BAQEFAASCBKYwggSiAgEAAoIBAQCimLK+OLYSbLC2BpDp0TNbFNT6icIMc+SNiRBvQuTUHV99Z0REBuT7F21fRyhBtKdm",
  "0GrVa05OjQ0usLVLkVzgn8dj22svGOoxcXUVyqoJbyd+izvzX4ZDGM4xKK8Q1aye5y2ZPo4k4E5EhPVkmMts8ZJ8Sz0pKxJ2VJJqY7u+kRkyF/di+Xmb",
  "BTirejudH7Yqs6MMt8gMf4dgDI4ZjU74VpGEZokVrqYhytZR040y0xzw8X0Ruq+kbUj9PV22lxOHDq5tD9wVUpY58p1yXFx/iXmYDWvyfZqFpqKM/gFd",
  "oJZ8T4wGFZ7sg/a4kmiWYsmuER8shnokXGIHqjYycKgzAgMBAAECggEAbdsLkTgR0/r5ndJr4H5G23gEuc2PfQhkWDhOEU45+xJpbPnzhp694OQgMmqK",
  "SXJ8VBvmwpFAlBP63xvnMcph3SY2+kHKdkS4HnXQrMuD/OHL5lS+SZ21wemljlM1jQNBIQ+CoHJCaanfV64ZekE92DqTRUU0anc+fxJ+5kDCHWspweW5",
  "L1xgdnWLW3WsaNNt8vwoYa7MQuf+ufFTZT+kPdLB4czSXuS9ewQ7s2KgubZ1jTJDshg+uvvxKKweowaq+txTBrcy8G8Dd3ISsBEeneVTEQJpMZ5D/WOI",
  "ZRqosX6mtNBD3Mub1kgwOXaJTKX5sQyB3E7XP67vU/VX0ogyyQKBgQDQQNv7/NGG7O+yFbUnQ82oIunXeXnhg4kFq9ks6ony78FJp3WXyVD/GBJ5YuWx",
  "fxAuOneqlyy3AJ9/sR/Kc5ccIWbLaDI4I7KFtr6ZUCBo6CN7FcN9I9B/NmJKgUBTREUSLKE6qKzYnYimdykdwGqQPZShsE/Vfhe2pWYm7PkwVQKBgQDH",
  "4BJsiYM4zJxIUWor7cj/1ZqiGvBY9vACpkjGa6k7+96cBX0b2hlkyHuuiqz3PNQl+AKu2Fq1HzZbGo98nVoK3zpW1BR66h2GK2tSSCCcz4gTkysHiOP8",
  "tcU0KAGpDoJle0Mf3+ylwloQXa202btXzcaZJp6nwcUWrBMdU7NeZwKBgGKfFI6U/7Th5/FyDkP1/CKvxgXg5TNC01T4OPTobUO6/tIel7W2BMGJaNZL",
  "W3NfNQ5vadRDm01e4inae6+oZdtQhhm10nJ7lUN1c3WvWGnV5VeYyucsWsSjwJB//TJxljQxJnlc/93lXJ1YuQP5530/bG/VyzjTae95DJNKjgexAoGA",
  "JVeDmauHTJFNkWVEhLiEGOf7X9XQmY5pANW4OvnaQE6qJFQSL6XroJykHtPhxL8kk4NmXOwm5jfSm+q2a/2p2OYjrB0rRlt+8JYkEtdO4H0VWzLfkyTM",
  "E2aSVVA0HzWKvxLsU4QuXjmVQgF+do9HJPxY4jwI4Caff8DeQVhl5nkCgYAjE42UqFUEYBpr02QfWXsn+sg+eVMxkpPsTuLs96OkzFe4Mxfer8vEM7Cu",
  "lWIF+wKZ5PKhP4jzynrmVFhllS2UVoBTkguydMKM301/uG1ojq1e0OPmw45Ezerv+2nsVoduGjQnd1ppdxAfmbC7HddF3m6nOAD1CgAcWBfI3F2Hwg==",
  );

/// The JWKS public components (base64url, no padding).
pub const RSA_N: &str = "opiyvji2EmywtgaQ6dEzWxTU-onCDHPkjYkQb0Lk1B1ffWdERAbk-xdtX0coQbSnZtBq1WtOTo0NLrC1S5Fc4J_HY9trLxjqMXF1FcqqCW8nfos781-GQxjOMSivENWsnuctmT6OJOBORIT1ZJjLbPGSfEs9KSsSdlSSamO7vpEZMhf3Yvl5mwU4q3o7nR-2KrOjDLfIDH-HYAyOGY1O-FaRhGaJFa6mIcrWUdONMtMc8PF9EbqvpG1I_T1dtpcThw6ubQ_cFVKWOfKdclxcf4l5mA1r8n2ahaaijP4BXaCWfE-MBhWe7IP2uJJolmLJrhEfLIZ6JFxiB6o2MnCoMw";
pub const RSA_E: &str = "AQAB";

/// Decode the RSA private key (PKCS#8 DER).
pub fn rsa_pkcs8() -> Vec<u8>
  {
  base64::engine::general_purpose::STANDARD.decode(RSA_PKCS8_B64).expect("the fixed RSA test key is valid base64")
  }

/// The fixed P-256 test key for the mock issuer's Apple mode (stage 8).
/// This is a throwaway test fixture generated for this repository, not a
/// secret: it stands in for the `.p8` file of a `Sign in with Apple` key.
/// The private key is PKCS#8 (standard base64); the mock verifies the
/// server's Apple client-secret JWT against the public point it carries.
pub const APPLE_PKCS8_B64: &str = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgqhhn/CthqBeLdlZABTE/QV9i11Amqx5jRs7DMi79YQGhRANCAASHUrhLAZcdSUyqv8tinDY74NH7JE+/4Yd/JTc6yaa4isrTLwhZB+Eoy8xp8uLkthOHtijo71mxUs0Lwdx79cAk";

/// The `kid` the mock's Apple mode expects in the client-secret JWT.
pub const APPLE_KEY_ID: &str = "mock-apple-key-1";

/// Decode the Apple test key (PKCS#8 DER).
pub fn apple_pkcs8() -> Vec<u8>
  {
  base64::engine::general_purpose::STANDARD.decode(APPLE_PKCS8_B64).expect("the fixed Apple test key is valid base64")
  }

/// The same key as the `.p8` PEM text a `[[auth.oidc]]` `key_file` file
/// carries: `-----BEGIN PRIVATE KEY-----` around the standard base64 of
/// the DER, wrapped at 64 characters.
pub fn apple_p8_pem() -> String
  {
  let b64 = base64::engine::general_purpose::STANDARD.encode(apple_pkcs8());
  let mut pem = String::from("-----BEGIN PRIVATE KEY-----\n");
  for chunk in b64.as_bytes().chunks(64)
    {
    pem.push_str(std::str::from_utf8(chunk).expect("base64 is text"));
    pem.push('\n');
    }
  pem.push_str("-----END PRIVATE KEY-----\n");
  pem
  }
