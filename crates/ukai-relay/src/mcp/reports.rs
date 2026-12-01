//! The report and preview tools: what the user can open, publishing a
//! report for the session, and showing a server the agent runs.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use serde_json::Value;
use ukai_config::Reports;
use ukai_domain::report::ReportTree;
use ukai_gateway_client::reports::{PublishEndpoint, PublishError};

use super::{LIST_REPORTS, session_of};

/// Publishing a report for a session: the gateway in a pod, a fake in tests.
pub trait Publisher {
    fn publish<'a>(
        &'a self,
        session: &'a str,
        path: &'a str,
        title: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<(), PublishError>> + 'a>>;
}

impl Publisher for PublishEndpoint {
    fn publish<'a>(
        &'a self,
        session: &'a str,
        path: &'a str,
        title: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<(), PublishError>> + 'a>> {
        Box::pin(PublishEndpoint::publish(self, session, path, title))
    }
}

/// What `publish_report` needs: where to publish, and how to tell which
/// session this server serves.
pub struct Publishing {
    pub publisher: Box<dyn Publisher>,
    /// Where the relay records which session each key is.
    pub sessions: PathBuf,
    /// This server's key, from [`crate::hub::SESSION_KEY_ENV`].
    pub key: Option<String>,
}

pub(super) fn report_rules(reports: &Reports) -> String {
    let list = |items: Vec<String>| items.join(", ");
    let dirs = list(
        reports
            .dirs
            .iter()
            .map(|dir| format!("`{}/`", dir.display()))
            .collect(),
    );
    let globs = list(reports.globs.iter().map(|g| format!("`{g}`")).collect());
    let network = if reports.allow_network {
        "Reports may load from the network (CDN scripts, web fonts, remote images)."
    } else {
        "Reports cannot reach the network: inline scripts and styles, or keep them as files \
         in the report directory; CDN scripts, web fonts and remote images do not load. \
         `http(s)` links still open in the user's browser."
    };
    format!(
        "Report directories: {dirs}. Files there matching {globs} are listed.\n\
         - A report loads only files inside its report directory: refer to stylesheets, \
         scripts and images relatively (`./plot.png`, `../assets/style.css`) and keep them \
         in there.\n\
         - {network}\n\
         - A report's scripts must not declare a top-level `ipc` with `const` or `let`; the \
         viewer already defines it.\n"
    )
}

/// Record a preview for the relay to list, and say whether anything
/// listens on its port yet.
pub(super) fn open_preview(previews: &Path, arguments: &Value) -> Result<String, String> {
    let port = arguments
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port > 0)
        .ok_or_else(|| "`port` must be a TCP port, 1 to 65535.".to_owned())?;
    let path = arguments.get("path").and_then(Value::as_str).unwrap_or("/");
    let path = ukai_domain::ports::preview_path(path).ok_or_else(|| {
        format!("`path` must be a path on the server, starting with `/`, not `{path}`.")
    })?;
    let title = arguments
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(|title| title.chars().take(80).collect());
    crate::ports::record_preview(previews, port, path.clone(), title)
        .map_err(|error| format!("The preview could not be recorded: {error}"))?;
    let mut text = format!(
        "Asked ukai to show port {port} at `{path}` in a pane. If the user is not watching \
         now, they find it under Ports in the sidebar."
    );
    let listening =
        crate::ports::scan().map(|ports| ports.iter().any(|listening| listening.port == port));
    if listening == Some(false) {
        text.push_str(&format!(
            " Nothing listens on port {port} yet, so the pane shows an error until something \
             does and the user reloads it."
        ));
    }
    Ok(text)
}

/// Publish a report for this server's session, once it is a report the
/// user can open.
pub(super) async fn publish_report(
    root: &Path,
    publishing: &Publishing,
    arguments: &Value,
) -> Result<String, String> {
    let given = arguments
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .ok_or_else(|| "Give the report's `path`, like `reports/run.html`.".to_owned())?;
    // An agent may well name the file as it wrote it.
    let path = Path::new(given).strip_prefix(root).map_or_else(
        |_| given.trim_start_matches("./").to_owned(),
        |relative| relative.to_string_lossy().into_owned(),
    );
    let title = arguments.get("title").and_then(Value::as_str);
    let config = ukai_config::load_layered(None, root)
        .map_err(|error| format!("`ukai.toml` cannot be read: {error}"))?;
    let tree = ReportTree::open(root, &config.reports).map_err(|error| error.to_string())?;
    if !tree
        .list()
        .iter()
        .any(|listed| listed.path.to_string_lossy() == path)
    {
        return Err(format!(
            "`{path}` is not a report the user can open: `{LIST_REPORTS}` lists those. Write \
             it into a report directory first."
        ));
    }
    let key = publishing.key.as_deref().ok_or_else(|| {
        "This server was not started for a session, so it cannot publish.".to_owned()
    })?;
    let session = session_of(&publishing.sessions, key).ok_or_else(|| {
        "ukai cannot tell which session this is yet; try again in a moment.".to_owned()
    })?;
    let problems = ukai_domain::publication::problems(&session, &path, title);
    if !problems.is_empty() {
        return Err(problems
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; "));
    }
    publishing
        .publisher
        .publish(&session, &path, title)
        .await
        .map_err(|error| format!("Not published: {error}"))?;
    Ok(format!(
        "Published `{path}`: the user finds it under this session in ukai."
    ))
}

pub(super) fn list_reports(root: &Path) -> Result<String, String> {
    let config = ukai_config::load_layered(None, root)
        .map_err(|error| format!("`ukai.toml` cannot be read: {error}"))?;
    let tree = ReportTree::open(root, &config.reports).map_err(|error| error.to_string())?;
    let reports = tree.list();
    if reports.is_empty() {
        return Ok("No reports yet.".to_owned());
    }
    Ok(reports
        .iter()
        .map(|listed| listed.path.to_string_lossy())
        .collect::<Vec<_>>()
        .join("\n"))
}
