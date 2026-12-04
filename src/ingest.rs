use std::io::Read;
use std::net::IpAddr;
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use uuid::Uuid;

use crate::embed;
use crate::AppState;

const MAX_CHUNK_CHARS: usize = 1200;
const OVERLAP_CHARS: usize = 150;
const MAX_CHUNKS_PER_SOURCE: usize = 5000;
const MAX_URL_BYTES: usize = 10 * 1024 * 1024;

pub enum Input {
    File { name: String, bytes: Vec<u8> },
    Url(String),
    Text(String),
}

/// Extracts, chunks, embeds and stores a source in the background, then marks
/// the source `ready` or `failed`.
pub fn spawn(state: AppState, tenant_id: Uuid, notebook_id: Uuid, source_id: Uuid, input: Input) {
    tokio::spawn(async move {
        let result = run(&state, tenant_id, notebook_id, source_id, input).await;
        if let Err(e) = result {
            tracing::warn!(%source_id, error = %e, "ingest failed");
            let _ = sqlx::query("UPDATE sources SET status = 'failed', error = $2 WHERE id = $1")
                .bind(source_id)
                .bind(format!("{e:#}"))
                .execute(&state.db)
                .await;
        }
    });
}

async fn run(
    state: &AppState,
    tenant_id: Uuid,
    notebook_id: Uuid,
    source_id: Uuid,
    input: Input,
) -> anyhow::Result<()> {
    let text = match input {
        Input::Text(text) => text,
        Input::File { name, bytes } => {
            tokio::task::spawn_blocking(move || extract_text(&name, &bytes))
                .await
                .map_err(|_| anyhow!("could not read this file (the parser crashed)"))??
        }
        Input::Url(url) => {
            let (title, text) = fetch_url(&url).await?;
            if let Some(title) = title {
                sqlx::query("UPDATE sources SET title = $2 WHERE id = $1")
                    .bind(source_id)
                    .bind(title)
                    .execute(&state.db)
                    .await?;
            }
            text
        }
    };

    let chunks = chunk_text(&text);
    if chunks.is_empty() {
        bail!("no text could be extracted from this source");
    }
    if chunks.len() > MAX_CHUNKS_PER_SOURCE {
        bail!("source is too large ({} chunks, limit {MAX_CHUNKS_PER_SOURCE})", chunks.len());
    }
    let vectors = embed::embed(state, &chunks, false).await?;

    let mut tx = state.db.begin().await?;
    // Re-ingesting an edited source replaces its passages in one step, so
    // customers never get answers from a half-updated source.
    sqlx::query("DELETE FROM chunks WHERE source_id = $1")
        .bind(source_id)
        .execute(&mut *tx)
        .await?;
    // Keep the extracted text so the owner can read and edit what the AI learned.
    sqlx::query("UPDATE sources SET content = $2 WHERE id = $1")
        .bind(source_id)
        .bind(&text)
        .execute(&mut *tx)
        .await?;
    for (ordinal, (content, vector)) in chunks.iter().zip(&vectors).enumerate() {
        sqlx::query(
            "INSERT INTO chunks (tenant_id, notebook_id, source_id, ordinal, content, embedding)
             VALUES ($1, $2, $3, $4, $5, $6::vector)",
        )
        .bind(tenant_id)
        .bind(notebook_id)
        .bind(source_id)
        .bind(ordinal as i32)
        .bind(content)
        .bind(embed::to_pgvector(vector))
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("UPDATE sources SET status = 'ready', chunk_count = $2 WHERE id = $1")
        .bind(source_id)
        .bind(chunks.len() as i32)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub fn extract_text(name: &str, bytes: &[u8]) -> anyhow::Result<String> {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "pdf" => pdf_extract::extract_text_from_mem(bytes).map_err(|e| anyhow!("invalid PDF: {e}")),
        "docx" => docx_text(bytes),
        "html" | "htm" => html_text(bytes),
        _ => {
            if bytes.contains(&0) {
                bail!("unsupported file type (supported: pdf, docx, html, txt, md, csv)");
            }
            Ok(String::from_utf8_lossy(bytes).into_owned())
        }
    }
}

fn html_text(bytes: &[u8]) -> anyhow::Result<String> {
    html2text::from_read(bytes, 120).map_err(|e| anyhow!("could not parse HTML: {e}"))
}

fn docx_text(bytes: &[u8]) -> anyhow::Result<String> {
    use quick_xml::events::Event;

    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).context("invalid DOCX")?;
    let mut xml = String::new();
    archive
        .by_name("word/document.xml")
        .context("invalid DOCX: no document body")?
        .read_to_string(&mut xml)?;

    let mut reader = quick_xml::Reader::from_str(&xml);
    let mut out = String::new();
    let mut in_text = false;
    loop {
        match reader.read_event()? {
            Event::Start(e) if e.name().as_ref() == b"w:t" => in_text = true,
            Event::End(e) => match e.name().as_ref() {
                b"w:t" => in_text = false,
                b"w:p" => out.push_str("\n\n"),
                _ => {}
            },
            Event::Text(t) if in_text => out.push_str(&t.unescape()?),
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(out)
}

/// Addresses a tenant-supplied URL may reach: public internet only, so the
/// fetcher cannot be pointed at this server's own network.
fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_unspecified()
                || v4.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xC0) == 64))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80)
        }
    }
}

/// Fetches a public web page and returns (title, text). Redirects are followed
/// by hand so every hop is checked, and each connection is pinned to the
/// address that was checked.
async fn fetch_url(start: &str) -> anyhow::Result<(Option<String>, String)> {
    let mut url = url::Url::parse(start).context("invalid URL")?;
    for _ in 0..5 {
        if !matches!(url.scheme(), "http" | "https") {
            bail!("only http and https URLs are supported");
        }
        let host = url.host_str().ok_or_else(|| anyhow!("URL has no host"))?.to_string();
        let port = url.port_or_known_default().unwrap_or(443);
        let addrs: Vec<_> = tokio::net::lookup_host((host.as_str(), port))
            .await
            .with_context(|| format!("could not resolve {host}"))?
            .collect();
        let addr = *addrs.first().ok_or_else(|| anyhow!("could not resolve {host}"))?;
        if !addrs.iter().all(|a| is_public(a.ip())) {
            bail!("this URL points to a private network address");
        }

        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .resolve(&host, addr)
            .timeout(Duration::from_secs(30))
            .user_agent("Mozilla/5.0 (compatible; knowledge-bot/0.1)")
            .build()?;
        let mut resp = client.get(url.clone()).send().await.context("could not fetch URL")?;

        if resp.status().is_redirection() {
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| anyhow!("redirect without a location"))?;
            url = url.join(location).context("invalid redirect")?;
            continue;
        }
        if !resp.status().is_success() {
            bail!("the site returned {}", resp.status());
        }

        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let mut bytes = Vec::new();
        while let Some(part) = resp.chunk().await? {
            bytes.extend_from_slice(&part);
            if bytes.len() > MAX_URL_BYTES {
                bail!("page is larger than {} MB", MAX_URL_BYTES / 1024 / 1024);
            }
        }

        if content_type.contains("application/pdf") {
            let text = tokio::task::spawn_blocking(move || extract_text("page.pdf", &bytes))
                .await
                .map_err(|_| anyhow!("could not read this PDF (the parser crashed)"))??;
            return Ok((None, text));
        }
        if content_type.contains("html") || content_type.is_empty() {
            return Ok((html_title(&bytes), html_text(&bytes)?));
        }
        if content_type.starts_with("text/") || content_type.contains("json") {
            return Ok((None, String::from_utf8_lossy(&bytes).into_owned()));
        }
        bail!("unsupported content type: {content_type}");
    }
    bail!("too many redirects")
}

fn html_title(bytes: &[u8]) -> Option<String> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(64 * 1024)]).into_owned();
    // ASCII lowercasing keeps byte offsets identical to `head`.
    let lower = head.to_ascii_lowercase();
    let open = lower.find("<title")?;
    let start = open + lower[open..].find('>')? + 1;
    let end = start + lower[start..].find("</title")?;
    let title = head[start..end].split_whitespace().collect::<Vec<_>>().join(" ");
    (!title.is_empty()).then_some(title)
}

/// Splits text into chunks of roughly MAX_CHUNK_CHARS characters, on paragraph
/// boundaries where possible, each starting with the tail of the previous one.
pub fn chunk_text(text: &str) -> Vec<String> {
    let mut pieces: Vec<String> = Vec::new();
    for para in text.replace("\r\n", "\n").split("\n\n") {
        let chars: Vec<char> = para.trim().chars().collect();
        let mut start = 0;
        while start < chars.len() {
            let mut end = (start + MAX_CHUNK_CHARS).min(chars.len());
            if end < chars.len() {
                // Prefer to break on whitespace in the second half of the window.
                let floor = start + MAX_CHUNK_CHARS / 2;
                if let Some(pos) = (floor..end).rev().find(|&i| chars[i].is_whitespace()) {
                    end = pos + 1;
                }
            }
            let piece: String = chars[start..end].iter().collect();
            if !piece.trim().is_empty() {
                pieces.push(piece.trim().to_string());
            }
            start = end;
        }
    }

    let mut out = Vec::new();
    let mut current = String::new();
    let mut current_len = 0;
    for piece in pieces {
        let piece_len = piece.chars().count();
        if current_len > 0 && current_len + piece_len + 2 > MAX_CHUNK_CHARS {
            let skip = current_len.saturating_sub(OVERLAP_CHARS);
            let tail: String = current.chars().skip(skip).collect();
            out.push(std::mem::replace(&mut current, tail));
            current_len = current.chars().count();
        }
        if current_len > 0 {
            current.push_str("\n\n");
            current_len += 2;
        }
        current.push_str(&piece);
        current_len += piece_len;
    }
    if !current.trim().is_empty() {
        out.push(current);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_cover_long_vietnamese_text() {
        let para = "Bánh pancake vị dâu giá 45.000đ, giao hàng trong ngày. ".repeat(60);
        let text = format!("{para}\n\n{para}");
        let chunks = chunk_text(&text);
        assert!(chunks.len() > 2);
        assert!(chunks
            .iter()
            .all(|c| c.chars().count() <= MAX_CHUNK_CHARS + OVERLAP_CHARS + 2));
    }

    #[test]
    fn short_text_is_one_chunk_and_empty_is_none() {
        assert_eq!(chunk_text("xin chào"), vec!["xin chào".to_string()]);
        assert!(chunk_text("  \n\n ").is_empty());
    }

    #[test]
    fn private_addresses_are_rejected() {
        for ip in ["127.0.0.1", "10.0.0.5", "192.168.1.1", "169.254.169.254", "::1", "fd00::1"] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        assert!(is_public("8.8.8.8".parse().unwrap()));
    }
}
