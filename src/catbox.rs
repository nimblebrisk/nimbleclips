//! Upload clips to Catbox for sharing.

use anyhow::{Context, Result, bail};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use ureq::unversioned::multipart::{Form, Part};

const API: &str = "https://catbox.moe/user/api.php";

/// Upload one local file anonymously and return its public Catbox URL.
#[allow(deprecated)] // Like update checks, the "no post-quantum" note is irrelevant here.
pub fn upload(path: &Path) -> Result<String> {
    let filename = path.file_name().context("clip has no filename")?.to_string_lossy().into_owned();
    let form = Form::new()
        .text("reqtype", "fileupload")
        .part("fileToUpload", Part::file(path).context("could not open clip for upload")?.file_name(&filename));
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15 * 60)))
        .http_status_as_error(false)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .build(),
        )
        .user_agent(format!("NimbleClips/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .into();

    let mut response = agent.post(API).send(form).context("could not connect to Catbox")?;
    let status = response.status();
    let body = response.body_mut().read_to_string().context("could not read Catbox's reply")?.trim().to_string();
    if !status.is_success() {
        bail!("Catbox rejected the upload (HTTP {status}): {body}");
    }
    if !body.starts_with("https://files.catbox.moe/") {
        bail!("Catbox returned an unexpected reply: {body}");
    }
    Ok(body)
}
