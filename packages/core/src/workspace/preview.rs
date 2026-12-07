use std::collections::HashMap;
use std::convert::Infallible;
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::header;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use percent_encoding::percent_decode_str;
use serde::Serialize;
use tauri::{State, Url, WebviewWindow, async_runtime};
use tokio::net::TcpListener;
use tokio::task::JoinSet;

use super::files;
use crate::{SharedState, tools::Workspace};

const ASSET_LIMIT: u64 = 10 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 16;
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(crate) struct PreviewSessions(Mutex<HashMap<String, Session>>);

struct Session {
    window: String,
    server: async_runtime::JoinHandle<()>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl PreviewSessions {
    pub(crate) fn close_window(&self, window: &str) {
        if let Ok(mut sessions) = self.0.lock() {
            sessions.retain(|_, session| session.window != window);
        }
    }
}

#[derive(Serialize)]
pub(crate) struct PreviewLink {
    id: String,
    url: Url,
}

#[tauri::command]
pub(crate) async fn files_preview_start(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    sessions: State<'_, PreviewSessions>,
    workspace: String,
    path: String,
    content: String,
) -> Result<PreviewLink, String> {
    if content.len() as u64 > files::MAX_BYTES {
        return Err("HTML previews support files up to 2 MB.".into());
    }
    let mut sessions = sessions.0.lock().map_err(|error| error.to_string())?;
    let root = files::workspace(&state, &window, &workspace)?;
    if !is_html(&path)
        || preview_file(&root, &path)
            .filter(|file| file.is_file())
            .is_none()
    {
        return Err("Choose an HTML file in the workspace.".into());
    }
    let (link, listener, preview) = bind(root, path, content)?;
    let server = async_runtime::spawn(serve(listener, Arc::new(preview)));
    sessions.insert(
        link.id.clone(),
        Session {
            window: window.label().into(),
            server,
        },
    );
    Ok(link)
}

fn bind(
    root: Workspace,
    path: String,
    content: String,
) -> Result<(PreviewLink, TcpListener, Preview), String> {
    let mut random = [0; 24];
    getrandom::fill(&mut random).map_err(|error| error.to_string())?;
    let id = URL_SAFE_NO_PAD.encode(random);
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .map_err(|error| format!("Could not start HTML preview: {error}"))?;
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    listener
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let listener = TcpListener::from_std(listener).map_err(|error| error.to_string())?;
    let origin = format!("http://{address}");
    let mut url = Url::parse(&origin).map_err(|error| error.to_string())?;
    url.path_segments_mut()
        .map_err(|_| "Invalid preview URL.")?
        .push(&id)
        .extend(path.split('/'));
    let preview = Preview {
        root,
        path,
        html: content.into(),
        authority: address.to_string(),
        prefix: format!("/{id}/"),
        policy: format!(
            "sandbox allow-scripts; default-src 'none'; base-uri 'none'; \
             script-src {origin} 'unsafe-inline'; style-src {origin} 'unsafe-inline'; \
             img-src {origin} data:; font-src {origin} data:; form-action 'none'"
        ),
    };
    Ok((PreviewLink { id, url }, listener, preview))
}

#[tauri::command]
pub(crate) fn files_preview_stop(
    window: WebviewWindow,
    sessions: State<'_, PreviewSessions>,
    id: String,
) {
    if let Ok(mut sessions) = sessions.0.lock()
        && sessions
            .get(&id)
            .is_some_and(|session| session.window == window.label())
    {
        sessions.remove(&id);
    }
}

struct Preview {
    root: Workspace,
    path: String,
    html: Bytes,
    authority: String,
    prefix: String,
    policy: String,
}

async fn serve(listener: TcpListener, preview: Arc<Preview>) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            result = listener.accept(), if connections.len() < MAX_CONNECTIONS => {
                let Ok((stream, _)) = result else { break };
                let preview = preview.clone();
                connections.spawn(async move {
                    let service = service_fn(move |request| {
                        let preview = preview.clone();
                        async move { Ok::<_, Infallible>(preview.respond(request).await) }
                    });
                    let connection = http1::Builder::new()
                        .keep_alive(false)
                        .serve_connection(TokioIo::new(stream), service);
                    let _ = tokio::time::timeout(CONNECTION_TIMEOUT, connection).await;
                });
            }
            _ = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

impl Preview {
    async fn respond(&self, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let host = request
            .headers()
            .get(header::HOST)
            .and_then(|host| host.to_str().ok());
        if host != Some(self.authority.as_str()) || request.uri().authority().is_some() {
            return error(StatusCode::NOT_FOUND);
        }
        if !matches!(*request.method(), Method::GET | Method::HEAD) {
            return error(StatusCode::METHOD_NOT_ALLOWED);
        }
        let Some(path) = request.uri().path().strip_prefix(&self.prefix) else {
            return error(StatusCode::NOT_FOUND);
        };
        let Ok(path) = percent_decode_str(path).decode_utf8() else {
            return error(StatusCode::NOT_FOUND);
        };
        let (mime, body, policy) = if path == self.path {
            (
                "text/html; charset=utf-8",
                self.html.clone(),
                self.policy.as_str(),
            )
        } else {
            let root = self.root.clone();
            let path = path.into_owned();
            let Ok(Some((mime, contents))) =
                tokio::task::spawn_blocking(move || read_asset(&root, &path)).await
            else {
                return error(StatusCode::NOT_FOUND);
            };
            (mime, Bytes::from(contents), "sandbox; default-src 'none'")
        };
        let mut response = Response::builder()
            .header(header::CONTENT_TYPE, mime)
            .header(header::CONTENT_LENGTH, body.len())
            .header(header::CONTENT_SECURITY_POLICY, policy)
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::REFERRER_POLICY, "no-referrer")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .header(header::VARY, "Origin");
        if request
            .headers()
            .get(header::ORIGIN)
            .is_some_and(|origin| origin == "null")
        {
            response = response.header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "null");
        }
        response
            .body(Full::new(if request.method() == Method::HEAD {
                Bytes::new()
            } else {
                body
            }))
            .unwrap()
    }
}

fn error(status: StatusCode) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header(header::CACHE_CONTROL, "no-store")
        .body(Full::default())
        .unwrap()
}

fn is_html(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
}

fn preview_file(root: &Workspace, path: &str) -> Option<std::path::PathBuf> {
    if path.contains(['\\', ':', '\0'])
        || path
            .split('/')
            .any(|part| part.is_empty() || part.starts_with('.'))
    {
        return None;
    }
    let target = files::resolve(root, path).ok()?;
    root.relative(&target).components().all(|part| {
        matches!(part, Component::Normal(name) if !name.to_string_lossy().starts_with('.'))
    }).then_some(target)
}

fn read_asset(root: &Workspace, path: &str) -> Option<(&'static str, Vec<u8>)> {
    let mime = asset_mime(Path::new(path))?;
    let target = preview_file(root, path)?;
    if asset_mime(&target)? != mime || !target.is_file() {
        return None;
    }
    let file = File::open(target).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > ASSET_LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(ASSET_LIMIT + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= ASSET_LIMIT).then_some((mime, bytes))
}

fn asset_mime(path: &Path) -> Option<&'static str> {
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "css" => "text/css; charset=utf-8",
            "js" | "mjs" => "text/javascript; charset=utf-8",
            "svg" => "image/svg+xml",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "avif" => "image/avif",
            "ico" => "image/x-icon",
            "woff" => "font/woff",
            "woff2" => "font/woff2",
            _ => return None,
        },
    )
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::tools::test_support::temp_root;

    #[tokio::test]
    async fn serves_a_snapshot_and_workspace_assets_until_the_session_closes() {
        let dir = temp_root("html-preview");
        fs::create_dir(dir.join("page")).unwrap();
        fs::create_dir(dir.join(".private")).unwrap();
        fs::write(dir.join("page/页面 #1.htm"), "saved version").unwrap();
        fs::write(dir.join("module file.mjs"), "export const value = 42;").unwrap();
        fs::write(dir.join(".private/key.js"), "secret").unwrap();
        fs::write(dir.join("data.json"), "{}").unwrap();
        let workspace = Workspace::new(dir.to_str().unwrap()).unwrap();
        let (link, listener, preview) = bind(
            workspace,
            "page/页面 #1.htm".into(),
            "unsaved version".into(),
        )
        .unwrap();
        let server = tokio::spawn(serve(listener, Arc::new(preview)));
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(CONNECTION_TIMEOUT)
            .build()
            .unwrap();

        let page = client.get(link.url.clone()).send().await.unwrap();
        assert_eq!(page.status(), StatusCode::OK);
        assert!(
            page.headers()[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap()
                .contains("sandbox allow-scripts")
        );
        assert_eq!(page.text().await.unwrap(), "unsaved version");

        let module = link.url.join("../module%20file.mjs?v=1").unwrap();
        let script = client
            .get(module)
            .header(header::ORIGIN, "null")
            .send()
            .await
            .unwrap();
        assert_eq!(
            script.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "null"
        );
        assert_eq!(
            script.headers()[header::CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );
        assert_eq!(script.text().await.unwrap(), "export const value = 42;");

        for path in [
            "../../module%20file.mjs",
            "../.private/key.js",
            "../data.json",
            "../%2Fmodule%20file.mjs",
        ] {
            let denied = client
                .get(link.url.join(path).unwrap())
                .send()
                .await
                .unwrap();
            assert_eq!(denied.status(), StatusCode::NOT_FOUND, "{path}");
        }
        assert_eq!(
            client.post(link.url.clone()).send().await.unwrap().status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
        server.abort();
        assert!(server.await.unwrap_err().is_cancelled());
        assert!(client.get(link.url).send().await.is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn denies_symlinked_assets_outside_the_workspace_or_inside_hidden_directories() {
        let dir = temp_root("html-preview-links");
        let outside = temp_root("html-preview-outside");
        fs::create_dir(dir.join(".private")).unwrap();
        for target in [outside.join("external.js"), dir.join(".private/hidden.js")] {
            fs::write(&target, "secret").unwrap();
            std::os::unix::fs::symlink(&target, dir.join(target.file_name().unwrap())).unwrap();
        }
        let workspace = Workspace::new(dir.to_str().unwrap()).unwrap();
        assert!(read_asset(&workspace, "external.js").is_none());
        assert!(read_asset(&workspace, "hidden.js").is_none());
        fs::remove_dir_all(dir).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }
}
