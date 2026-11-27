//! Upload of saved clips to the user's self-hosted Media Host (ADR-028).
//!
//! `POST {host}/api/v1/upload` with `X-API-Key`, the `.mp4` streamed from disk.
//! The shareable link is `{link base}{url}` where the link base comes from
//! `GET /api/v1/me` (`https://<subdomain>.<domain>` or the host itself). The
//! result is stored in `<stem>.upload.json` next to the clip.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tauri::AppHandle;
use tokio::sync::Mutex as AsyncMutex;

use crate::{overlay, prefs};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const ME_TIMEOUT: Duration = Duration::from_secs(15);
/// Whole upload (body included); clips are 100+ MB on slow uplinks.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(60 * 60);
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) OtomachiClips";

/// One upload at a time: the next ones wait here.
static QUEUE: AsyncMutex<()> = AsyncMutex::const_new(());
/// `(host, api key, link base)` fetched from `/me`; refreshed when host or key change.
static LINK_BASE: Mutex<Option<(String, String, String)>> = Mutex::new(None);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadInfo {
    pub url: String,
    pub id: String,
    pub delete_token: String,
    pub host: String,
    /// Unix seconds.
    pub uploaded_at: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Me {
    username: String,
    subdomain: Option<String>,
    subdomain_domain: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UploadResponse {
    id: String,
    url: Option<String>,
    delete_url: Option<String>,
}

fn normalize_host(host: &str) -> Result<String, String> {
    let host = host.trim().trim_end_matches('/');
    if host.starts_with("https://") || host.starts_with("http://") {
        Ok(host.to_string())
    } else {
        Err("El host debe empezar por https://".to_string())
    }
}

/// Same rule as the panel's `linkBaseFor`: the user's subdomain, else the host.
fn link_base(host: &str, me: &Me) -> String {
    match (&me.subdomain, &me.subdomain_domain) {
        (Some(sub), Some(domain)) if !sub.is_empty() => format!("https://{sub}.{domain}"),
        _ => host.to_string(),
    }
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(CONNECT_TIMEOUT)
        .build()
        .map_err(|err| err.to_string())
}

/// The API's own error text when there is one (`{"error": ".."}`), else a status hint.
async fn api_error(resp: reqwest::Response) -> String {
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    let text = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| {
            v["error"]
                .as_str()
                .or(v["message"].as_str())
                .map(String::from)
        });
    match (text, status.as_u16()) {
        (Some(text), _) => text,
        (None, 413) => "El archivo supera el tamaño máximo del servidor".to_string(),
        (None, 429) => "Demasiadas subidas, espera un momento".to_string(),
        (None, code) => format!("Respuesta inesperada del servidor (HTTP {code})"),
    }
}

async fn fetch_me(host: &str, key: &str) -> Result<Me, String> {
    let resp = client()?
        .get(format!("{host}/api/v1/me"))
        .header("X-API-Key", key)
        .timeout(ME_TIMEOUT)
        .send()
        .await
        .map_err(|err| format!("No se pudo conectar: {err}"))?;
    if !resp.status().is_success() {
        return Err(api_error(resp).await);
    }
    resp.json()
        .await
        .map_err(|err| format!("Respuesta de /me no válida: {err}"))
}

/// "Probar conexión": `usuario · base de enlaces`.
pub async fn test_connection(host: &str, key: &str) -> Result<String, String> {
    let host = normalize_host(host)?;
    let me = fetch_me(&host, key).await?;
    let base = link_base(&host, &me);
    *LINK_BASE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some((host, key.to_string(), base.clone()));
    Ok(format!("{} · {base}", me.username))
}

async fn cached_link_base(host: &str, key: &str) -> Result<String, String> {
    {
        let cache = LINK_BASE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((h, k, base)) = cache.as_ref()
            && h == host
            && k == key
        {
            return Ok(base.clone());
        }
    }
    let me = fetch_me(host, key).await?;
    let base = link_base(host, &me);
    *LINK_BASE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some((host.to_string(), key.to_string(), base.clone()));
    Ok(base)
}

/// Uploads `clip` (queued behind other uploads) and writes its sidecar.
/// `progress` receives whole percentages as bytes leave.
pub async fn upload(
    host: &str,
    key: &str,
    clip: &Path,
    progress: impl Fn(u8) + Send + Sync + 'static,
) -> Result<UploadInfo, String> {
    let host = normalize_host(host)?;
    let _turn = QUEUE.lock().await;
    let base = cached_link_base(&host, key).await?;

    let file = tokio::fs::File::open(clip)
        .await
        .map_err(|err| format!("No se pudo abrir el clip: {err}"))?;
    let len = file.metadata().await.map_err(|err| err.to_string())?.len();
    let name = clip
        .file_name()
        .map_or_else(|| "clip.mp4".into(), |n| n.to_string_lossy().into_owned());

    let sent = Arc::new(Mutex::new((0_u64, 0_u8)));
    let stream = tokio_util::io::ReaderStream::with_capacity(file, 256 * 1024).map(move |chunk| {
        if let Ok(bytes) = &chunk {
            let mut state = sent
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.0 += bytes.len() as u64;
            let pct = (state.0 * 100).checked_div(len).map_or(0, |p| p.min(100)) as u8;
            if pct != state.1 {
                state.1 = pct;
                progress(pct);
            }
        }
        chunk
    });
    let part =
        reqwest::multipart::Part::stream_with_length(reqwest::Body::wrap_stream(stream), len)
            .file_name(name)
            .mime_str("video/mp4")
            .map_err(|err| err.to_string())?;
    let resp = client()?
        .post(format!("{host}/api/v1/upload"))
        .header("X-API-Key", key)
        .multipart(reqwest::multipart::Form::new().part("file", part))
        .timeout(UPLOAD_TIMEOUT)
        .send()
        .await
        .map_err(|err| format!("Fallo de red al subir: {err}"))?;
    if !resp.status().is_success() {
        return Err(api_error(resp).await);
    }
    let body: UploadResponse = resp
        .json()
        .await
        .map_err(|err| format!("Respuesta de subida no válida: {err}"))?;

    let path = body.url.unwrap_or_else(|| format!("/{}", body.id));
    let info = UploadInfo {
        url: format!("{base}{path}"),
        id: body.id,
        delete_token: body
            .delete_url
            .and_then(|u| u.rsplit('/').next().map(String::from))
            .unwrap_or_default(),
        host,
        uploaded_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
    };
    // The file is already online: a failed sidecar write must not turn into "upload failed".
    if let Err(err) = write_sidecar(clip, &info) {
        tracing::warn!(%err, "upload sidecar not written");
    }
    Ok(info)
}

/// `<stem>.upload.json` next to the clip.
pub fn sidecar_path(clip: &Path) -> PathBuf {
    clip.with_extension("upload.json")
}

pub fn write_sidecar(clip: &Path, info: &UploadInfo) -> Result<(), String> {
    let text = serde_json::to_string_pretty(info).map_err(|err| err.to_string())?;
    std::fs::write(sidecar_path(clip), text).map_err(|err| err.to_string())
}

pub fn read_sidecar(clip: &Path) -> Option<UploadInfo> {
    serde_json::from_slice(&std::fs::read(sidecar_path(clip)).ok()?).ok()
}

pub fn remove_sidecar(clip: &Path) {
    let _ = std::fs::remove_file(sidecar_path(clip));
}

/// Windows clipboard through `clip.exe`: no extra crate or `unsafe`. URLs are ASCII.
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut child = Command::new("clip")
        .stdin(Stdio::piped())
        // A GUI process has no valid std handles to inherit.
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn()
        .map_err(|err| err.to_string())?;
    child
        .stdin
        .take()
        .ok_or("sin stdin")?
        .write_all(text.as_bytes())
        .map_err(|err| err.to_string())?;
    child.wait().map_err(|err| err.to_string())?;
    Ok(())
}

/// Auto-upload after a save: busy overlay, upload, copy link, result overlay.
pub async fn auto_upload(app: AppHandle, clip: PathBuf, prefs: prefs::UiPrefs) {
    // Let the "Clip guardado" notice be seen first.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    overlay::show_busy(&app, 0);
    let progress_app = app.clone();
    let result = upload(
        &prefs.upload_host,
        &prefs.upload_api_key,
        &clip,
        move |pct| {
            overlay::show_busy(&progress_app, pct);
        },
    )
    .await;
    match result {
        Ok(info) => {
            let _ = copy_to_clipboard(&info.url);
            overlay::show_result(
                &app,
                overlay::Show {
                    kind: "ok",
                    title: "Enlace copiado".to_string(),
                    detail: info.url.trim_start_matches("https://").to_string(),
                },
            );
        }
        Err(err) => overlay::show_result(
            &app,
            overlay::Show {
                kind: "error",
                title: "No se pudo subir".to_string(),
                detail: err,
            },
        ),
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    fn me(sub: Option<&str>) -> Me {
        Me {
            username: "u".into(),
            subdomain: sub.map(String::from),
            subdomain_domain: sub.map(|_| "example.org".to_string()),
        }
    }

    #[test]
    fn link_base_uses_subdomain_else_host() {
        assert_eq!(
            link_base("https://h.example", &me(Some("neo"))),
            "https://neo.example.org"
        );
        assert_eq!(
            link_base("https://h.example", &me(None)),
            "https://h.example"
        );
    }

    /// Minimal HTTP/1.1 server: answers `(status, json)` per request path, one connection each.
    async fn mock(routes: Vec<(&'static str, u16, &'static str)>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let routes = routes.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0_u8; 8192];
                    let (head_end, len) = loop {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                            let len = head
                                .lines()
                                .find_map(|l| l.strip_prefix("content-length:"))
                                .and_then(|v| v.trim().parse::<usize>().ok())
                                .unwrap_or(0);
                            break (pos + 4, len);
                        }
                    };
                    while buf.len() < head_end + len {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                    let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                    let key_ok = head.to_lowercase().contains("x-api-key: good");
                    let (status, body) = if !key_ok {
                        (401, r#"{"error":"invalid api key"}"#)
                    } else {
                        routes
                            .iter()
                            .find(|r| r.0 == path)
                            .map_or((404, "{}"), |r| (r.1, r.2))
                    };
                    let reply = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(reply.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    fn temp_clip(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("otomachi-upload-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("clip.mp4");
        std::fs::write(&clip, vec![7_u8; 600_000]).unwrap();
        clip
    }

    const ME_SUB: &str = r#"{"username":"neo","subdomain":"neo","subdomainDomain":"example.org"}"#;
    const UPLOADED: &str = r#"{"id":"abc1234","url":"/abc1234","raw_url":"/r/abc1234","delete_url":"/delete/tok123","size":1,"mime":"video/mp4"}"#;

    #[tokio::test]
    async fn upload_success_builds_link_and_sidecar_round_trips() {
        let host = mock(vec![
            ("/api/v1/me", 200, ME_SUB),
            ("/api/v1/upload", 201, UPLOADED),
        ])
        .await;
        let clip = temp_clip("ok");
        let last = Arc::new(Mutex::new(0_u8));
        let seen = last.clone();
        let info = upload(&format!("{host}/"), "good", &clip, move |p| {
            *seen.lock().unwrap() = p
        })
        .await
        .unwrap();
        assert_eq!(info.url, "https://neo.example.org/abc1234");
        assert_eq!(
            (info.id.as_str(), info.delete_token.as_str()),
            ("abc1234", "tok123")
        );
        assert_eq!(*last.lock().unwrap(), 100);
        assert_eq!(read_sidecar(&clip), Some(info));
        remove_sidecar(&clip);
        assert_eq!(read_sidecar(&clip), None);
        let _ = std::fs::remove_dir_all(clip.parent().unwrap());
    }

    #[tokio::test]
    async fn api_errors_surface_their_text() {
        let host = mock(vec![
            (
                "/api/v1/me",
                200,
                r#"{"username":"neo","subdomain":null,"subdomainDomain":"example.org"}"#,
            ),
            (
                "/api/v1/upload",
                413,
                r#"{"error":"file too large (max 5 bytes)"}"#,
            ),
        ])
        .await;
        let clip = temp_clip("413");
        let err = upload(&host, "good", &clip, |_| {}).await.unwrap_err();
        assert_eq!(err, "file too large (max 5 bytes)");
        assert_eq!(read_sidecar(&clip), None);
        let err = upload(&host, "bad", &clip, |_| {}).await.unwrap_err();
        assert_eq!(err, "invalid api key");
        let _ = std::fs::remove_dir_all(clip.parent().unwrap());
    }

    #[tokio::test]
    async fn test_connection_reports_user_and_base() {
        let host = mock(vec![("/api/v1/me", 200, ME_SUB)]).await;
        assert_eq!(
            test_connection(&host, "good").await.unwrap(),
            "neo · https://neo.example.org"
        );
        assert!(test_connection("ftp://x", "good").await.is_err());
    }
}
