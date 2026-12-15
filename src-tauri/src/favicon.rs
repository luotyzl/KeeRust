use base64::prelude::*;
use image::imageops::FilterType;
use std::io::Cursor;
use std::time::Duration;
use tauri_plugin_dialog::DialogExt;

/// Largest response we'll download (homepage HTML or icon), so a hostile or
/// broken site can't make us buffer an unbounded body.
const MAX_DOWNLOAD: usize = 1024 * 1024; // 1 MiB

/// Read a response body, giving up (None) once it passes `MAX_DOWNLOAD`.
async fn read_limited(mut resp: reqwest::Response) -> Option<Vec<u8>> {
    if resp.content_length().is_some_and(|n| n > MAX_DOWNLOAD as u64) {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.ok()? {
        if body.len() + chunk.len() > MAX_DOWNLOAD {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(body)
}

/// Fetch the favicon for the website at `url`, normalise it to a 32×32 PNG, and
/// return it base64-encoded. Mirrors KeeWeb's "download favicon" feature.
#[tauri::command]
pub async fn fetch_favicon(url: String) -> Result<String, String> {
    let raw = download_favicon_bytes(&url).await?;

    // Decode whatever the site served (ICO / PNG / JPEG / GIF / WebP),
    // resize to a consistent 32×32, and re-encode as PNG for storage.
    let img = image::load_from_memory(&raw)
        .map_err(|e| format!("Downloaded data is not a valid image: {e}"))?;
    let resized = img.resize(32, 32, FilterType::Lanczos3);

    let mut png: Vec<u8> = Vec::new();
    resized
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| format!("Failed to encode PNG: {e}"))?;

    Ok(BASE64_STANDARD.encode(&png))
}

/// Let the user pick a local image file and normalise it to a 32×32 PNG (base64),
/// for use as a custom entry icon. Returns `None` if the dialog is cancelled.
#[tauri::command]
pub async fn pick_icon_file(app: tauri::AppHandle) -> Result<Option<String>, String> {
    let picked = app
        .dialog()
        .file()
        .add_filter("Images", &["png", "jpg", "jpeg", "gif", "webp", "ico"])
        .blocking_pick_file();
    let Some(file) = picked else {
        return Ok(None); // user cancelled
    };
    let path = file
        .into_path()
        .map_err(|e| format!("Invalid file path: {e}"))?;
    let raw = std::fs::read(&path).map_err(|e| format!("Failed to read image: {e}"))?;

    // Decode (PNG / JPEG / GIF / WebP / ICO), resize to 32×32, re-encode as PNG.
    let img = image::load_from_memory(&raw)
        .map_err(|e| format!("Not a supported image: {e}"))?;
    let resized = img.resize(32, 32, FilterType::Lanczos3);
    let mut png: Vec<u8> = Vec::new();
    resized
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| format!("Failed to encode PNG: {e}"))?;

    Ok(Some(BASE64_STANDARD.encode(&png)))
}

/// Reduce a user-entered URL to its scheme + host (+ port), e.g.
/// "https://example.com/login?x=1" → "https://example.com".
fn normalize_base(url: &str) -> Result<String, String> {
    let u = url.trim();
    if u.is_empty() {
        return Err("This entry has no URL to fetch a favicon from".to_string());
    }
    let with_scheme = if u.starts_with("http://") || u.starts_with("https://") {
        u.to_string()
    } else {
        format!("https://{u}")
    };
    let parsed = reqwest::Url::parse(&with_scheme).map_err(|e| format!("Invalid URL: {e}"))?;
    let scheme = parsed.scheme();
    let host = parsed.host_str().ok_or("URL has no host")?;
    let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    Ok(format!("{scheme}://{host}{port}"))
}

async fn download_favicon_bytes(url: &str) -> Result<Vec<u8>, String> {
    let base = normalize_base(url)?;
    let client = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (KeeRust favicon fetcher)")
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;

    // 1. Parse the homepage for a <link rel="icon"> declaration
    if let Ok(resp) = client.get(&base).send().await {
        if resp.status().is_success() {
            if let Some(body) = read_limited(resp).await {
                let html = String::from_utf8_lossy(&body);
                if let Some(icon_url) = find_icon_link(&html, &base) {
                    if let Some(bytes) = try_fetch_image(&client, &icon_url).await {
                        return Ok(bytes);
                    }
                }
            }
        }
    }

    // 2. Fall back to the conventional /favicon.ico location
    let fallback = format!("{base}/favicon.ico");
    if let Some(bytes) = try_fetch_image(&client, &fallback).await {
        return Ok(bytes);
    }

    Err("Could not find a favicon for this site".to_string())
}

async fn try_fetch_image(client: &reqwest::Client, url: &str) -> Option<Vec<u8>> {
    let resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = read_limited(resp).await?;
    if bytes.is_empty() {
        return None;
    }
    Some(bytes)
}

/// Scan HTML for the first `<link rel="...icon...">` and return its resolved href.
fn find_icon_link(html: &str, base: &str) -> Option<String> {
    let lower = html.to_lowercase();
    let mut from = 0;
    while let Some(rel) = lower[from..].find("<link") {
        let start = from + rel;
        let end = lower[start..].find('>').map(|e| start + e).unwrap_or(lower.len());
        let tag = &html[start..end]; // original case (for href value)
        let tag_lower = &lower[start..end];
        from = end + 1;

        if tag_lower.contains("rel=") && tag_lower.contains("icon") {
            if let Some(href) = extract_attr(tag, "href") {
                if !href.is_empty() {
                    return Some(resolve_url(&href, base));
                }
            }
        }
    }
    None
}

/// Extract a quoted attribute value (e.g. href="...") from a single tag string.
fn extract_attr(tag: &str, attr: &str) -> Option<String> {
    let lower = tag.to_lowercase();
    let key = format!("{attr}=");
    let pos = lower.find(&key)? + key.len();
    let rest = &tag[pos..];
    let bytes = rest.as_bytes();
    let (quote, start) = match bytes.first() {
        Some(b'"') => ('"', 1),
        Some(b'\'') => ('\'', 1),
        _ => return None, // unquoted attribute values are not handled
    };
    let end = rest[start..].find(quote)? + start;
    Some(rest[start..end].to_string())
}

/// Resolve an href against the site base, handling absolute / protocol-relative /
/// root-relative / relative forms.
fn resolve_url(href: &str, base: &str) -> String {
    let h = href.trim();
    if h.starts_with("http://") || h.starts_with("https://") {
        h.to_string()
    } else if let Some(rest) = h.strip_prefix("//") {
        format!("https://{rest}")
    } else if h.starts_with('/') {
        format!("{base}{h}")
    } else {
        format!("{base}/{h}")
    }
}
