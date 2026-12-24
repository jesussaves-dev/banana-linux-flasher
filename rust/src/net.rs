//! HTTPS access to GitHub: small texts and the image download.

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sha2::{Digest, Sha256};
use ureq::tls::{RootCerts, TlsConfig};

use crate::image::Hash;
use crate::{Error, Result, VERSION, human_size};

const TIMEOUT: Option<Duration> = Some(Duration::from_secs(30));
const MAX_TEXT: u64 = 8 << 20;

pub struct Client(ureq::Agent);

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

impl Client {
    pub fn new() -> Self {
        // Deprecated for lacking post-quantum key exchange. That protects
        // secrecy, which public downloads do not need, and the alternative
        // brings a large C and assembly build.
        #[expect(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::PlatformVerifier)
            .unversioned_rustls_crypto_provider(Arc::new(provider))
            .build();
        let agent =
            format!("BananaLinux Flasher/{VERSION} (+https://github.com/Bananalinux/BananaLinux)");
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .tls_config(tls)
            .user_agent(agent)
            .timeout_resolve(TIMEOUT)
            .timeout_connect(TIMEOUT)
            .timeout_recv_response(TIMEOUT)
            .timeout_per_read(TIMEOUT)
            .build();
        Self(config.into())
    }

    pub fn text(&self, url: &str) -> Result<String> {
        let mut response = self
            .0
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .call()
            .map_err(explain)?;
        response.body_mut().with_config().limit(MAX_TEXT).read_to_string().map_err(explain)
    }

    /// Downloads exactly `size` bytes and returns their SHA-256.
    pub fn download(
        &self,
        url: &str,
        size: u64,
        output: &mut dyn Write,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<Hash> {
        let response = self.0.get(url).call().map_err(explain)?;
        copy(response.into_body().into_reader(), size, output, cancel, progress)
    }
}

fn explain(err: ureq::Error) -> Error {
    Error::msg(match err {
        ureq::Error::StatusCode(403 | 429) => {
            "GitHub refused the request, probably because of too many requests. Try again later."
                .into()
        }
        ureq::Error::StatusCode(code) => format!("GitHub returned HTTP {code}."),
        other => format!("Could not reach GitHub ({other}). Check your connection."),
    })
}

fn copy(
    mut input: impl Read,
    size: u64,
    output: &mut dyn Write,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<Hash> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0; 256 << 10];
    let mut done = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let n = match input.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(Error::io("The download was interrupted", e)),
        };
        done += n as u64;
        if done > size {
            return Err(Error::msg("The download is larger than the published image."));
        }
        hasher.update(&buf[..n]);
        output
            .write_all(&buf[..n])
            .map_err(|e| Error::io("Cannot save the downloaded image", e))?;
        progress(done);
    }
    if done != size {
        return Err(Error::msg(format!(
            "The download was truncated ({} of {}).",
            human_size(done),
            human_size(size)
        )));
    }
    Ok(hasher.finalize().into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::hash;

    fn run(data: &[u8], size: u64, cancel: bool) -> Result<(Hash, Vec<u8>)> {
        let mut out = Vec::new();
        let hash = copy(data, size, &mut out, &AtomicBool::new(cancel), &mut |_| {})?;
        Ok((hash, out))
    }

    #[test]
    fn complete_download_is_hashed_and_saved() {
        let data = vec![5; 600 << 10];
        assert_eq!(run(&data, data.len() as u64, false).unwrap(), (hash(&data), data));
    }

    #[test]
    fn wrong_length_and_cancel_are_errors() {
        assert!(run(b"abc", 4, false).unwrap_err().to_string().contains("truncated"));
        assert!(run(b"abc", 2, false).unwrap_err().to_string().contains("larger"));
        assert_eq!(run(b"abc", 3, true), Err(Error::Cancelled));
    }

    #[test]
    fn plain_http_is_refused() {
        let err = Client::new().text("http://127.0.0.1:9/").unwrap_err().to_string();
        assert!(err.to_lowercase().contains("https"), "{err}");
    }

    /// Needs the network; checks TLS, redirects and the published checksums.
    #[test]
    #[ignore = "uses the network"]
    fn published_releases_resolve() {
        let client = Client::new();
        for model in &crate::release::MODELS {
            let asset = crate::release::resolve(model, &|url| client.text(url)).unwrap();
            println!("{}: {} {} {}", model.name, asset.tag, asset.size, asset.sha256);
        }
    }
}
