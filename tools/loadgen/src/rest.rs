// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! The public HTTP v2 REST API, the owner's path (`docs/api/http-v2.openapi.yaml`).
//! The load generator is an ordinary client: it holds no server-side handles.

use serde_json::
  {
  json,
  Value,
  };
use std::time::Duration;

#[derive(Clone)]
pub struct Rest
  {
  base: String,
  http: reqwest::Client,
  }

impl Rest
  {
  pub fn new(http_address: &str) -> Result<Self, String>
    {
    let http = reqwest::Client::builder().timeout(Duration::from_secs(60)).build().map_err(|err| format!("http client: {err}"))?;
    Ok(Rest
      {
      base: format!("http://{http_address}"),
      http,
      })
    }

  async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>, token: Option<&str>) -> Result<Value, String>
    {
    let mut request = self.http.request(method, format!("{}{path}", self.base)).header("accept", "application/json");
    if let Some(body) = body
      {
      let text = serde_json::to_string(&body).map_err(|err| format!("{path}: {err}"))?;
      request = request.header("content-type", "application/json").body(text);
      }
    if let Some(token) = token
      {
      request = request.bearer_auth(token);
      }
    let response = request.send().await.map_err(|err| format!("{path}: {err}"))?;
    let status = response.status();
    let text = response.text().await.map_err(|err| format!("{path}: {err}"))?;
    if !status.is_success()
      {
      return Err(format!("{path}: HTTP {status} {}", snippet(&text)));
      }
    if text.is_empty()
      {
      return Ok(Value::Null);
      }
    serde_json::from_str(&text).map_err(|err| format!("{path}: {err}"))
    }

  /// `auth.login`. Returns the access token.
  pub async fn login(&self, username: &str, password: &str) -> Result<String, String>
    {
    let body = self.call(reqwest::Method::POST, "/api/v2/auth/login", Some(json!({"username": username, "password": password})), None).await?;
    body.get("access_token").and_then(Value::as_str).map(str::to_string).ok_or_else(|| format!("auth.login returned no access_token: {body}"))
    }

  /// `me.get`.
  pub async fn me(&self, token: &str) -> Result<Value, String>
    {
    self.call(reqwest::Method::GET, "/api/v2/me", None, Some(token)).await
    }

  /// `me.password.set`.
  pub async fn set_own_password(&self, token: &str, current: &str, new: &str) -> Result<(), String>
    {
    self.call(reqwest::Method::PUT, "/api/v2/me/password", Some(json!({"current_password": current, "new_password": new})), Some(token)).await.map(|_| ())
    }

  /// `me.keys.create`. Returns the key secret, shown once.
  pub async fn create_key(&self, token: &str, name: &str) -> Result<String, String>
    {
    let body = self.call(reqwest::Method::POST, "/api/v2/me/keys", Some(json!({"name": name, "permissions": ["read"]})), Some(token)).await?;
    body.get("key").and_then(Value::as_str).map(str::to_string).ok_or_else(|| format!("me.keys.create returned no key: {body}"))
    }

  /// `users.list`, every page.
  pub async fn list_users(&self, token: &str) -> Result<Vec<String>, String>
    {
    let mut names = Vec::new();
    let mut cursor: Option<String> = None;
    loop
      {
      let mut path = "/api/v2/users?limit=200".to_string();
      if let Some(cursor) = &cursor
        {
        path.push_str(&format!("&cursor={cursor}"));
        }
      let body = self.call(reqwest::Method::GET, &path, None, Some(token)).await?;
      if let Some(items) = body.get("items").and_then(Value::as_array)
        {
        for item in items
          {
          if let Some(username) = item.get("username").and_then(Value::as_str)
            {
            names.push(username.to_string());
            }
          }
        }
      cursor = body.get("next_cursor").and_then(Value::as_str).map(str::to_string);
      if cursor.is_none()
        {
        return Ok(names);
        }
      }
    }

  /// `users.create`.
  pub async fn create_user(&self, token: &str, username: &str, password: &str) -> Result<(), String>
    {
    self.call(reqwest::Method::POST, "/api/v2/users", Some(json!({"username": username, "password": password, "must_change_password": false})), Some(token)).await.map(|_| ())
    }

  /// `user.update`, used to give an existing account a known password.
  pub async fn set_user_password(&self, token: &str, username: &str, password: &str) -> Result<(), String>
    {
    let path = format!("/api/v2/users/{username}");
    self.call(reqwest::Method::PATCH, &path, Some(json!({"password": password})), Some(token)).await.map(|_| ())
    }

  /// `admin.vehicles.list`, every page, as `(id, owner)`.
  pub async fn list_vehicles(&self, token: &str) -> Result<Vec<(String, String)>, String>
    {
    let mut rows = Vec::new();
    let mut cursor: Option<String> = None;
    loop
      {
      let mut path = "/api/v2/admin/vehicles?limit=200".to_string();
      if let Some(cursor) = &cursor
        {
        path.push_str(&format!("&cursor={cursor}"));
        }
      let body = self.call(reqwest::Method::GET, &path, None, Some(token)).await?;
      if let Some(items) = body.get("items").and_then(Value::as_array)
        {
        for item in items
          {
          let id = item.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
          let owner = item.get("username").and_then(Value::as_str).unwrap_or_default().to_string();
          rows.push((id, owner));
          }
        }
      cursor = body.get("next_cursor").and_then(Value::as_str).map(str::to_string);
      if cursor.is_none()
        {
        return Ok(rows);
        }
      }
    }

  /// `vehicles.create`, by an administrator on behalf of the owner.
  pub async fn create_vehicle(&self, token: &str, id: &str, username: &str) -> Result<(), String>
    {
    self.call(reqwest::Method::POST, "/api/v2/vehicles", Some(json!({"id": id, "username": username})), Some(token)).await.map(|_| ())
    }

  /// `vehicle.password.reveal`.
  pub async fn reveal_vehicle_password(&self, token: &str, id: &str) -> Result<String, String>
    {
    let path = format!("/api/v2/vehicles/{id}/password/reveal");
    let body = self.call(reqwest::Method::POST, &path, Some(json!({})), Some(token)).await?;
    body.get("vehicle_password").and_then(Value::as_str).map(str::to_string).ok_or_else(|| format!("vehicle.password.reveal returned no vehicle_password: {body}"))
    }

  /// An authenticated GET, for probes.
  pub async fn get(&self, token: &str, path: &str) -> Result<Value, String>
    {
    self.call(reqwest::Method::GET, path, None, Some(token)).await
    }
  }

fn snippet(text: &str) -> String
  {
  let mut cut = text.len().min(200);
  while !text.is_char_boundary(cut)
    {
    cut -= 1;
    }
  text[..cut].to_string()
  }
