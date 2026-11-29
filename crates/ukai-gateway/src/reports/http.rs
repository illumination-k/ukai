//! `/agents/<id>/reports` over HTTP: a workspace's reports read from the
//! relay in its pod, or from the copy the gateway keeps once the pod is gone.

use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

use super::{annotate, forget};
use crate::archive::Archive;
use crate::job::Plan;
use crate::{BoxError, Gateway, access, archive, gone, workspace_plan};

/// `GET /agents/<id>/reports[/files/<path>]`: what the agent wrote in the
/// workspace this client asks for, read from the `ukai-relay` in its pod.
///
/// The workspace is resolved exactly as for `/acp`, and the same token is
/// required, but a report request never starts a pod: it is a read of work
/// that is already there. A workspace whose pod has idled out is answered
/// from the copy the gateway kept of it, when there is a bucket for one, and
/// is 410 otherwise, so a pane can say so instead of waiting out an image
/// pull. The listing says which sessions published each report.
pub(crate) async fn reports(
    State(gateway): State<Arc<Gateway>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    // The path is read from the URI rather than through `Path`, which cannot
    // serve both routes at once, and so the file part stays percent-encoded
    // for the relay to decode exactly once.
    let Some((id, suffix)) = reports_target(uri.path()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let plan = match workspace_plan(&gateway, &id, &headers) {
        Ok(plan) => plan,
        Err(refused) => return refused.into_response(),
    };
    let response = read_reports(&gateway, &plan, &id, suffix).await;
    if !suffix.is_empty() || response.status() != StatusCode::OK {
        return response;
    }
    with_publications(&gateway, plan.workspace_id(), response).await
}

/// A report request as the pod's relay answers it, or the copy once the
/// pod is gone.
async fn read_reports(gateway: &Gateway, plan: &Plan, id: &str, suffix: &str) -> Response {
    let endpoint = match access::running_relay(gateway, plan).await {
        Ok(Some(endpoint)) => endpoint,
        Ok(None) => {
            return match &gateway.archive {
                Some(archive) => from_archive(archive, id, plan.workspace_id(), suffix).await,
                None => gone(),
            };
        }
        Err(denial) => return denial.into_response(),
    };
    match fetch(
        &gateway.http,
        &endpoint.reports_url(suffix),
        &endpoint.token,
    )
    .await
    {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(agent = %id, %error, "cannot read the workspace's reports");
            StatusCode::BAD_GATEWAY.into_response()
        }
    }
}

/// A listing with the sessions that published each report added; one that
/// cannot be read goes out as it came.
async fn with_publications(gateway: &Gateway, workspace: &str, response: Response) -> Response {
    /// A listing is at most `MAX_LISTED` short entries.
    const LISTING_BYTES: usize = 4 * 1024 * 1024;
    let (parts, body) = response.into_parts();
    let bytes = match axum::body::to_bytes(body, LISTING_BYTES).await {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::warn!(%error, "cannot read the workspace's report listing");
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    let Ok(listing) = serde_json::from_slice::<ukai_domain::report::Listing>(&bytes) else {
        return Response::from_parts(parts, bytes.into());
    };
    let listing = annotate(gateway, workspace, listing).await;
    let mut response = axum::Json(listing).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

/// `DELETE /agents/<id>/reports/files/<path>`: delete one report of the
/// workspace this client asks for, wherever it is — in the checkout of its
/// running pod, through the relay, and in the copy the gateway keeps.
///
/// As for a read, the workspace is resolved as for `/acp` with the same
/// token, and no pod is started: a workspace that is not running has only
/// its copy to delete from. 204 once the report is gone, 404 when there was
/// none, and the relay's refusal (403) for anything that is not a report.
pub(crate) async fn remove_report(
    State(gateway): State<Arc<Gateway>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let target = reports_target(uri.path())
        .and_then(|(id, suffix)| Some((id, suffix.strip_prefix(ukai_domain::report::FILES_PATH)?)));
    let Some((id, path)) = target else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let plan = match workspace_plan(&gateway, &id, &headers) {
        Ok(plan) => plan,
        Err(refused) => return refused.into_response(),
    };
    let workspace = plan.workspace_id();
    let running = match access::running_relay(&gateway, &plan).await {
        Ok(running) => running,
        Err(denial) => return denial.into_response(),
    };
    if running.is_none() && gateway.archive.is_none() {
        return gone();
    }
    let mut status = StatusCode::NOT_FOUND;
    if let Some(endpoint) = running {
        let sent = gateway
            .http
            .delete(endpoint.reports_url(&format!("{}{path}", ukai_domain::report::FILES_PATH)))
            .bearer_auth(&endpoint.token)
            .timeout(REPORT_TIMEOUT)
            .send()
            .await;
        status = match sent.map(|response| StatusCode::from_u16(response.status().as_u16())) {
            Ok(Ok(status)) => status,
            Ok(Err(_)) => StatusCode::BAD_GATEWAY,
            Err(error) => {
                tracing::warn!(agent = %id, %error, "cannot delete the workspace's report");
                StatusCode::BAD_GATEWAY
            }
        };
        // What the relay refuses or cannot do stays in the copy as well.
        if !status.is_success() && status != StatusCode::NOT_FOUND {
            return status.into_response();
        }
    }
    if let Some(archive) = &gateway.archive {
        match archive.remove(workspace, path).await {
            Ok(true) => status = StatusCode::NO_CONTENT,
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(agent = %id, %error, "cannot delete the copy of the workspace's report");
                // Deleted in the pod, so the next round of copying drops
                // it; with no pod the copy is all there was.
                if !status.is_success() {
                    status = StatusCode::BAD_GATEWAY;
                }
            }
        }
    }
    if status.is_success() {
        tracing::info!(agent = %id, %workspace, "deleted a report");
        if let Some(path) = archive::requested_path(path) {
            forget(&gateway, workspace, &path).await;
        }
    }
    status.into_response()
}

/// A report request answered from the copy of a workspace that is not
/// running: the listing, saying when the copy was taken, or one file. 410
/// as before when there is no copy to read.
async fn from_archive(archive: &Archive, id: &str, workspace: &str, suffix: &str) -> Response {
    let answer = match suffix.strip_prefix(ukai_domain::report::FILES_PATH) {
        None => archive
            .listing(workspace)
            .await
            .map(|listing| listing.map(|listing| axum::Json(listing).into_response())),
        Some(path) => archive.file(workspace, path).await.map(|file| {
            file.map(|file| {
                let mut builder = Response::builder()
                    .header(header::CACHE_CONTROL, "no-store")
                    .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
                if let Some(content_type) = file.content_type {
                    builder = builder.header(header::CONTENT_TYPE, content_type);
                }
                if let Some(etag) = file.etag {
                    builder = builder.header(header::ETAG, etag);
                }
                builder
                    .body(file.body.into())
                    .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
            })
        }),
    };
    match answer {
        Ok(Some(response)) => response,
        Ok(None) if suffix.is_empty() => gone(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::warn!(agent = %id, %error, "cannot read the copy of the workspace's reports");
            StatusCode::BAD_GATEWAY.into_response()
        }
    }
}

/// The agent a report request names and the part of it the relay serves
/// under its own `/reports`: nothing for the listing, `/files/<path>` for one
/// file. `None` for anything else, so only these two are ever proxied.
///
/// The agent id is decoded, as axum decodes it for `/acp`; the file path is
/// left as it arrived, for the relay to decode once.
fn reports_target(path: &str) -> Option<(String, &str)> {
    let (id, rest) = path.strip_prefix("/agents/")?.split_once('/')?;
    let suffix = rest.strip_prefix("reports")?;
    let proxied = suffix.is_empty()
        || suffix
            .strip_prefix("/files/")
            .is_some_and(|path| !path.is_empty());
    if !proxied || id.is_empty() {
        return None;
    }
    let id = percent_encoding::percent_decode_str(id)
        .decode_utf8()
        .ok()?;
    Some((id.into_owned(), suffix))
}

/// Read one response from the pod's relay at `url` and pass it on, with the
/// headers a web view needs to render it and nothing else.
async fn fetch(client: &reqwest::Client, url: &str, token: &str) -> Result<Response, BoxError> {
    let response = client
        .get(url)
        .bearer_auth(token)
        .timeout(REPORT_TIMEOUT)
        .send()
        .await?;
    let status = StatusCode::from_u16(response.status().as_u16())?;
    let passed = |name: &header::HeaderName| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    let content_type = passed(&header::CONTENT_TYPE);
    let etag = passed(&header::ETAG);
    let body = response.bytes().await?;
    let mut builder = Response::builder()
        .status(status)
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if let Some(content_type) = content_type {
        builder = builder.header(header::CONTENT_TYPE, content_type);
    }
    if let Some(etag) = etag {
        builder = builder.header(header::ETAG, etag);
    }
    Ok(builder.body(body.into())?)
}

/// How long the gateway waits on the pod for one report or listing.
const REPORT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::listing("/agents/claude/reports", Some(("claude", "")))]
    #[case::file(
        "/agents/claude/reports/files/reports/run%201.html",
        Some(("claude", "/files/reports/run%201.html"))
    )]
    #[case::encoded_agent_id("/agents/team%2Fclaude/reports", Some(("team/claude", "")))]
    #[case::acp("/agents/claude/acp", None)]
    #[case::no_file("/agents/claude/reports/files/", None)]
    #[case::other_suffix("/agents/claude/reports/../acp", None)]
    #[case::no_agent("/agents//reports", None)]
    #[case::elsewhere("/health", None)]
    fn reads_what_a_report_request_asks_for(
        #[case] path: &str,
        #[case] expected: Option<(&str, &str)>,
    ) {
        assert_eq!(
            reports_target(path)
                .as_ref()
                .map(|(id, suffix)| (id.as_str(), *suffix)),
            expected,
            "{path}"
        );
    }
}
