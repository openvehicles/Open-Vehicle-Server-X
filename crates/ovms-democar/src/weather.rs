// Copyright (C) 2026 Open Vehicles Limited.
// SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
//
// Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

//! Hong Kong Observatory current-weather RSS. The prototype reads
//! `https://rss.weather.gov.hk/rss/CurrentWeather.xml` and the first integer
//! on the `Air temperature` line.

use std::sync::atomic::
  {
  AtomicU64,
  Ordering,
  };
use std::time::
  {
  Duration,
  SystemTime,
  UNIX_EPOCH,
  };

const WEATHER_URL: &str = "https://rss.weather.gov.hk/rss/CurrentWeather.xml";

/// Fetch the current Hong Kong ambient air temperature in °C from the
/// Observatory RSS, as the prototype demo car does each tick.
pub async fn fetch_ambient() -> Result<i32, String>
  {
  let client = reqwest::Client::builder()
    .timeout(Duration::from_secs(10))
    .build()
    .map_err(|err| err.to_string())?;
  let response = client.get(WEATHER_URL).send().await.map_err(|err| err.to_string())?;
  if !response.status().is_success()
    {
    return Err(format!("unexpected HTTP status: {}", response.status()));
    }
  let page = response.text().await.map_err(|err| err.to_string())?;
  ambient_celsius(&page).ok_or_else(|| "Air temperature not found in RSS".to_string())
  }

/// Match the Perl democar: `/Air temperature.+\s(\d+)\s/` where `.` does not
/// cross newlines, so humidity and other station readings are ignored.
pub fn ambient_celsius(page: &str) -> Option<i32>
  {
  let rest = page.split("Air temperature").nth(1)?;
  let line = rest.lines().next().unwrap_or(rest);
  let bytes = line.as_bytes();
  let mut index = 0;
  while index < bytes.len()
    {
    if bytes[index].is_ascii_whitespace()
      {
      let start = index + 1;
      let mut end = start;
      while end < bytes.len() && bytes[end].is_ascii_digit()
        {
        end += 1;
        }
      if end > start && end < bytes.len() && bytes[end].is_ascii_whitespace()
        {
        return line[start..end].parse().ok();
        }
      }
    index += 1;
    }
  None
  }

/// Log a weather-fetch failure at warn level, rate-limited to one line per
/// minute so a dead feed cannot flood the log every tick.
pub fn warn_weather(err: &str)
  {
  static LAST: AtomicU64 = AtomicU64::new(0);
  let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|elapsed| elapsed.as_secs()).unwrap_or(0);
  let last = LAST.load(Ordering::Relaxed);
  if last != 0 && now.saturating_sub(last) < 60
    {
    return;
    }
  LAST.store(now, Ordering::Relaxed);
  tracing::warn!(target: "democar", "weather is unavailable: {err}");
  }

#[cfg(test)]
mod tests
  {
  use super::ambient_celsius;

  #[test]
  fn ambient_uses_the_first_temperature_on_the_air_temperature_line()
    {
    let page = "Air temperature : 28 degrees Celsius ";
    assert_eq!(ambient_celsius(page), Some(28));
    let live = "Air temperature : 27 degrees Celsius<br/>\n        Relative Humidity : 72 per cent<br/>";
    assert_eq!(ambient_celsius(live), Some(27));
    assert_eq!(ambient_celsius("no weather"), None);
    }
  }
