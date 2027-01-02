use super::*;
use base64::Engine;
use chat_core::v2::{GifMatch, LinkMetadata};
use reqwest::{Client, Response, header, redirect};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
};
use tokio::sync::Semaphore;
use url::Url;

const MAX_BYTES: usize = 96 * 1024;
const CACHE_LIMIT: usize = 64;
type Cache = HashMap<String, (Instant, Option<LinkMetadata>)>;

#[derive(Clone)]
pub struct PreviewService {
    enabled: bool,
    giphy_key: Option<String>,
    cache: Arc<std::sync::Mutex<Cache>>,
    slots: Arc<Semaphore>,
}
impl PreviewService {
    pub fn new() -> Self {
        // The server uses ring for its TLS listeners. Reqwest's no-provider
        // feature also needs an installed process-wide provider for outbound TLS.
        #[allow(deprecated)] // Decision 028 uses ring.
        let _ = rustls::crypto::ring::default_provider().install_default();
        Self {
            enabled: std::env::var("RICH_LINK_PREVIEWS")
                .ok()
                .is_none_or(|value| value != "0" && !value.eq_ignore_ascii_case("false")),
            giphy_key: std::env::var("GIPHY_API_KEY")
                .ok()
                .filter(|value| !value.trim().is_empty()),
            cache: Default::default(),
            slots: Arc::new(Semaphore::new(4)),
        }
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn giphy_enabled(&self) -> bool {
        self.giphy_key.is_some()
    }
    async fn get(&self, url: Url) -> Option<LinkMetadata> {
        if !self.enabled {
            return None;
        }
        let key = url.as_str().to_owned();
        if let Some((expiry, metadata)) = self.cache.lock().unwrap().get(&key)
            && *expiry > Instant::now()
        {
            return metadata.clone();
        }
        let _permit = self.slots.try_acquire().ok()?;
        let metadata = tokio::time::timeout(Duration::from_secs(8), fetch_preview(url))
            .await
            .ok()
            .flatten();
        let mut cache = self.cache.lock().unwrap();
        if cache.len() >= CACHE_LIMIT
            && let Some(old) = cache
                .iter()
                .min_by_key(|(_, entry)| entry.0)
                .map(|(key, _)| key.clone())
        {
            cache.remove(&old);
        }
        cache.insert(
            key,
            (
                Instant::now() + Duration::from_secs(if metadata.is_some() { 900 } else { 60 }),
                metadata.clone(),
            ),
        );
        metadata
    }
    pub async fn gifs(&self, request_id: Uuid, query: String) -> ServerMessage {
        let enabled = self.giphy_key.is_some();
        let mut gifs = vec![];
        if let Some(key) = self
            .giphy_key
            .as_ref()
            .filter(|_| !query.trim().is_empty() && query.len() <= 128)
            && let Ok(_permit) = self.slots.try_acquire()
        {
            let mut url = Url::parse("https://api.giphy.com/v1/gifs/search").unwrap();
            url.query_pairs_mut()
                .append_pair("api_key", key)
                .append_pair("q", &query)
                .append_pair("limit", "12")
                .append_pair("rating", "pg-13");
            let data = tokio::time::timeout(Duration::from_secs(5), async {
                let response = public_get(&url).await?;
                if !response.status().is_success() {
                    return None;
                }
                let bytes = read_limited(response, MAX_BYTES * 2).await?;
                serde_json::from_slice::<Value>(&bytes).ok()
            })
            .await
            .ok()
            .flatten();
            if let Some(data) = data.as_ref().and_then(|data| data["data"].as_array()) {
                for item in data.iter().take(12) {
                    let Some(media) = item["images"]["fixed_height_small"]["url"]
                        .as_str()
                        .and_then(safe_url)
                    else {
                        continue;
                    };
                    if media.scheme() != "https"
                        || !media.host_str().is_some_and(|host| {
                            host == "media.giphy.com" || host.ends_with(".giphy.com")
                        })
                    {
                        continue;
                    }
                    gifs.push(GifMatch {
                        title: item["title"]
                            .as_str()
                            .unwrap_or("GIF")
                            .chars()
                            .take(100)
                            .collect(),
                        url: media.to_string(),
                    });
                }
            }
        }
        ServerMessage::GifResults {
            request_id,
            query,
            enabled,
            gifs,
        }
    }
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => public_v6(ip),
    }
}
fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0
        || a == 10
        || a == 127
        || a >= 224
        || a == 100 && (64..=127).contains(&b)
        || a == 169 && b == 254
        || a == 172 && (16..=31).contains(&b)
        || a == 192 && (b == 168 || b == 0 && (c == 0 || c == 2) || b == 88 && c == 99)
        || a == 198 && (b == 18 || b == 19 || b == 51 && c == 100)
        || a == 203 && b == 0 && c == 113)
}
fn public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    s[0] & 0xe000 == 0x2000
        && !(s[0] == 0x2001 && (s[1] < 0x0200 || s[1] == 0xdb8) || s[0] == 0x2002 || s[0] == 0x3fff)
}
fn safe_url(text: &str) -> Option<Url> {
    let mut url = Url::parse(text).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.as_str().len() > 2048
    {
        return None;
    }
    let host = url.host_str()?;
    if let Some(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>().ok() {
        if !public_ip(ip) {
            return None;
        }
    } else if !host.contains('.')
        || host.ends_with(".local")
        || host.ends_with(".localhost")
        || host.ends_with(".internal")
        || host.ends_with(".test")
    {
        return None;
    }
    url.set_fragment(None);
    Some(url)
}
fn first_link(body: &str) -> Option<Url> {
    body.split_whitespace()
        .filter_map(|token| {
            let index = token.find("https://").or_else(|| token.find("http://"))?;
            safe_url(token[index..].trim_end_matches([')', ']', '>', '.', ',', ';', '\"', '\'']))
        })
        .next()
}
async fn public_get(url: &Url) -> Option<Response> {
    let host = url.host_str()?;
    let port = url.port_or_known_default()?;
    let addresses: Vec<SocketAddr> = tokio::time::timeout(
        Duration::from_secs(2),
        tokio::net::lookup_host((host.trim_matches(['[', ']']), port)),
    )
    .await
    .ok()?
    .ok()?
    .collect();
    if addresses.is_empty() || addresses.iter().any(|address| !public_ip(address.ip())) {
        return None;
    }
    let client = Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        .resolve_to_addrs(host, &addresses)
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    client
        .get(url.clone())
        .header(header::USER_AGENT, "Squelch link preview")
        .header(header::ACCEPT, "text/html,image/gif,application/json")
        .send()
        .await
        .ok()
}
async fn read_limited(mut response: Response, limit: usize) -> Option<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|len| len > limit as u64)
    {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > limit {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    Some(bytes)
}
async fn read_prefix(mut response: Response, limit: usize) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        let remaining = limit - bytes.len();
        bytes.extend_from_slice(&chunk[..remaining.min(chunk.len())]);
        if bytes.len() == limit {
            break;
        }
    }
    Some(bytes)
}

async fn fetch_preview(original: Url) -> Option<LinkMetadata> {
    let mut url = original.clone();
    for _ in 0..=3 {
        let response = public_get(&url).await?;
        if response.status().is_redirection() {
            let location = response.headers().get(header::LOCATION)?.to_str().ok()?;
            url = safe_url(url.join(location).ok()?.as_str())?;
            continue;
        }
        if !response.status().is_success() {
            return None;
        }
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)?
            .to_str()
            .ok()?
            .to_ascii_lowercase();
        if !content_type.starts_with("text/html") && !content_type.starts_with("image/gif") {
            return None;
        }
        let bytes = if content_type.starts_with("text/html") {
            read_prefix(response, MAX_BYTES).await?
        } else {
            read_limited(response, MAX_BYTES).await?
        };
        let mut metadata = LinkMetadata {
            url: original.to_string(),
            title: url.host_str()?.to_owned(),
            gif_base64: None,
        };
        if content_type.starts_with("image/gif")
            && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"))
        {
            if bytes.len() < 10
                || u16::from_le_bytes([bytes[6], bytes[7]]) > 1024
                || u16::from_le_bytes([bytes[8], bytes[9]]) > 1024
            {
                return None;
            }
            metadata.gif_base64 = Some(base64::engine::general_purpose::STANDARD.encode(bytes));
        } else if content_type.starts_with("text/html") {
            let html = String::from_utf8_lossy(&bytes);
            let lower = html.to_ascii_lowercase();
            if let Some(start) = lower.find("<title>")
                && let Some(end) = lower[start + 7..].find("</title>")
            {
                let title = html[start + 7..start + 7 + end]
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                if !title.is_empty() {
                    metadata.title = title.chars().take(160).collect();
                }
            }
        }
        return Some(metadata);
    }
    None
}
pub(super) async fn message_preview(
    chat: &Chat,
    account: Uuid,
    request_id: Uuid,
    conversation_id: Uuid,
    message_id: Uuid,
) -> Result<ServerMessage> {
    let Some(parent) = store::access_conversation(&chat.pool, conversation_id).await? else {
        return Ok(error(ErrorCode::Forbidden, Some(request_id)));
    };
    if !store::policy_access(&chat.pool, account)
        .await?
        .visible(parent)
    {
        return Ok(error(ErrorCode::Forbidden, Some(request_id)));
    }
    let row:Option<(String,i64)>=sqlx::query_as("SELECT body,version FROM messages WHERE conversation_id=$1 AND id=$2 AND deleted_at IS NULL").bind(conversation_id).bind(message_id).fetch_optional(&chat.pool).await?;
    let Some((body, version)) = row else {
        return Ok(error(ErrorCode::NotFound, Some(request_id)));
    };
    let preview = if let Some(url) = first_link(&body) {
        chat.previews.get(url).await
    } else {
        None
    };
    // A message may have been edited or deleted while the external request ran.
    let unchanged:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM messages WHERE id=$1 AND conversation_id=$2 AND deleted_at IS NULL AND body=$3)").bind(message_id).bind(conversation_id).bind(&body).fetch_one(&chat.pool).await?;
    Ok(ServerMessage::LinkPreview {
        request_id,
        conversation_id,
        message_id,
        version,
        preview: if unchanged { preview } else { None },
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_private_and_ambiguous_destinations() {
        for value in [
            "http://127.0.0.1",
            "http://2130706433",
            "http://169.254.169.254",
            "https://10.0.0.1",
            "https://100.64.0.1",
            "https://[::1]",
            "https://[::ffff:8.8.8.8]",
            "https://[fc00::1]",
            "https://example.net:444",
            "https://secret@example.net",
            "http://localhost",
            "http://foo.local",
            "http://192.0.2.3",
        ] {
            assert!(safe_url(value).is_none(), "{value}");
        }
        for value in [
            "https://example.com/foo",
            "http://8.8.8.8",
            "https://[2606:4700:4700::1111]",
        ] {
            assert!(safe_url(value).is_some(), "{value}");
        }
    }
}
