//! Upload clips to Catbox for sharing.

use anyhow::{Context, Result, bail};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use ureq::unversioned::multipart::{Form, Part};

const CATBOX_API: &str = "https://catbox.moe/user/api.php";
const LITTERBOX_API: &str = "https://litterbox.catbox.moe/resources/internals/api.php";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retention {
    OneHour,
    TwelveHours,
    OneDay,
    ThreeDays,
}

impl Retention {
    pub const ALL: [Self; 4] = [Self::OneHour, Self::TwelveHours, Self::OneDay, Self::ThreeDays];

    fn api_value(self) -> &'static str {
        match self {
            Self::OneHour => "1h",
            Self::TwelveHours => "12h",
            Self::OneDay => "24h",
            Self::ThreeDays => "72h",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::OneHour => "1 hour",
            Self::TwelveHours => "12 hours",
            Self::OneDay => "1 day",
            Self::ThreeDays => "3 days",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destination {
    Catbox,
    Litterbox(Retention),
}

impl Destination {
    pub fn label(self) -> &'static str {
        match self {
            Self::Catbox => "Catbox",
            Self::Litterbox(Retention::OneHour) => "Litterbox (1 hour)",
            Self::Litterbox(Retention::TwelveHours) => "Litterbox (12 hours)",
            Self::Litterbox(Retention::OneDay) => "Litterbox (1 day)",
            Self::Litterbox(Retention::ThreeDays) => "Litterbox (3 days)",
        }
    }
}

/// Upload one local file anonymously and return its public share URL.
#[allow(deprecated)] // Like update checks, the "no post-quantum" note is irrelevant here.
pub fn upload(path: &Path, destination: Destination) -> Result<String> {
    let (api, url_prefix, retention) = match destination {
        Destination::Catbox => (CATBOX_API, "https://files.catbox.moe/", None),
        Destination::Litterbox(retention) => {
            (LITTERBOX_API, "https://litter.catbox.moe/", Some(retention.api_value()))
        }
    };
    let filename = path.file_name().context("clip has no filename")?.to_string_lossy().into_owned();
    let mut form = Form::new().text("reqtype", "fileupload");
    if let Some(retention) = retention {
        form = form.text("time", retention);
    }
    let form = form
        .part("fileToUpload", Part::file(path).context("could not open clip for upload")?.file_name(&filename));
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30 * 60)))
        .http_status_as_error(false)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .build(),
        )
        .user_agent(format!("NimbleClips/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .into();

    let mut response = agent.post(api).send(form).context("could not connect to upload service")?;
    let status = response.status();
    let body = response
        .body_mut()
        .read_to_string()
        .context("could not read upload service's reply")?
        .trim()
        .to_string();
    if !status.is_success() {
        bail!("{} rejected the upload (HTTP {status}): {body}", destination.label());
    }
    if !body.starts_with(url_prefix) {
        bail!("{} returned an unexpected reply: {body}", destination.label());
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn litterbox_retention_uses_the_documented_api_values() {
        assert_eq!(Retention::ALL.map(Retention::api_value), ["1h", "12h", "24h", "72h"]);
    }
}
