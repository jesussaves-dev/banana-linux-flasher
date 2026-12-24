//! Which image belongs to which handheld, and where its release is.

use serde::Deserialize;

use crate::image::{Hash, parse_hash};
use crate::{Error, Result};

#[derive(Debug, PartialEq, Eq)]
pub struct Model {
    pub name: &'static str,
    pub asset: &'static str,
    pub repo: &'static str,
}

const BANANALINUX: &str = "Bananalinux/BananaLinux";
const BANANA_POCKET: &str = "jesussaves-dev/Banana-Pocket";

pub const MODELS: [Model; 3] = [
    Model { name: "Anbernic RG DS Plus", asset: "banana-rgds-plus.img.gz", repo: BANANALINUX },
    Model { name: "Anbernic RG DS", asset: "banana-rgds.img.gz", repo: BANANALINUX },
    Model {
        name: "Retroid Pocket Classic",
        asset: "banana-retroid-pocket-classic.img.gz",
        repo: BANANA_POCKET,
    },
];

/// A published image that can be downloaded and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub url: String,
    pub size: u64,
    pub tag: String,
    /// SHA-256 of the compressed image, 64 lowercase hexadecimal digits.
    pub sha256: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<Published>,
}

#[derive(Deserialize)]
struct Published {
    name: String,
    size: u64,
    browser_download_url: String,
    digest: Option<String>,
}

/// Finds the newest release that contains the model's image. `get` returns the
/// text at a URL.
///
/// GitHub's `latest` ignores pre-releases, so the full list is searched when
/// `latest` does not have the image.
pub fn resolve(model: &Model, get: &dyn Fn(&str) -> Result<String>) -> Result<Asset> {
    let api = format!("https://api.github.com/repos/{}/releases", model.repo);
    let fetch = |url: String| get(&url);
    let mut tried: Vec<String> = Vec::new();

    let latest = fetch(format!("{api}/latest")).and_then(|text| parse::<Release>(&text));
    if let Ok(release) = &latest {
        if let Some(asset) = pick(model, release, get)? {
            return Ok(asset);
        }
        tried.push(release.tag_name.clone());
    }
    let listing =
        fetch(format!("{api}?per_page=30")).and_then(|text| parse::<Vec<Release>>(&text))?;
    for release in listing.iter().filter(|r| !r.draft) {
        if let Some(asset) = pick(model, release, get)? {
            return Ok(asset);
        }
        if !tried.contains(&release.tag_name) {
            tried.push(release.tag_name.clone());
        }
    }
    if tried.is_empty() {
        return Err(Error::msg(format!(
            "No published release was found for {}. See https://github.com/{}/releases",
            model.repo, model.repo
        )));
    }
    tried.truncate(6);
    Err(Error::msg(format!(
        "'{}' was not found in these recent releases: {}",
        model.asset,
        tried.join(", ")
    )))
}

fn parse<'a, T: Deserialize<'a>>(text: &'a str) -> Result<T> {
    serde_json::from_str(text)
        .map_err(|e| Error::msg(format!("Unexpected answer from GitHub: {e}")))
}

fn pick(
    model: &Model,
    release: &Release,
    get: &dyn Fn(&str) -> Result<String>,
) -> Result<Option<Asset>> {
    let Some(asset) = release.assets.iter().find(|a| a.name == model.asset) else {
        return Ok(None);
    };
    let in_release = |published: &Published| {
        let base = format!("https://github.com/{}/releases/download/", model.repo);
        if published.browser_download_url.starts_with(&base) {
            Ok(())
        } else {
            Err(Error::msg(format!(
                "GitHub returned an unexpected address for {}: {}",
                published.name, published.browser_download_url
            )))
        }
    };
    in_release(asset)?;
    if asset.size == 0 {
        return Err(Error::msg(format!("{} is empty.", asset.name)));
    }

    let digest = match &asset.digest {
        Some(text) => Some(text.strip_prefix("sha256:").and_then(parse_hash).ok_or_else(|| {
            Error::msg(format!("GitHub returned an unknown digest for {}.", asset.name))
        })?),
        None => None,
    };

    // The list for the same model comes first: banana-rgds-plus belongs to
    // SHA256SUMS-rgds-plus.txt, not to SHA256SUMS-rgds.txt.
    let mut lists: Vec<&Published> = release.assets.iter().filter(|a| is_sums(&a.name)).collect();
    lists.sort_by_key(|a| tokens(&a.name) != tokens(model.asset));
    let mut listed = None;
    for list in lists {
        in_release(list)?;
        listed = find_sum(&get(&list.browser_download_url)?, model.asset)?;
        if listed.is_some() {
            break;
        }
    }

    let hash = match (listed, digest) {
        (Some(a), Some(b)) if a != b => {
            return Err(Error::msg(format!(
                "The checksum list and GitHub disagree about {} in release {}. \
                 It cannot be verified and will not be used.",
                model.asset, release.tag_name
            )));
        }
        (Some(hash), _) | (None, Some(hash)) => hash,
        (None, None) => {
            return Err(Error::msg(format!(
                "Release {} publishes no SHA-256 checksum for {}. \
                 It cannot be verified and will not be used.",
                release.tag_name, model.asset
            )));
        }
    };
    Ok(Some(Asset {
        url: asset.browser_download_url.clone(),
        size: asset.size,
        tag: release.tag_name.clone(),
        sha256: hash.iter().map(|b| format!("{b:02x}")).collect(),
    }))
}

fn is_sums(name: &str) -> bool {
    name == "SHA256SUMS" || (name.starts_with("SHA256SUMS") && name.ends_with(".txt"))
}

/// The part of a file name that identifies the model, e.g. `rgds-plus`.
fn tokens(name: &str) -> &str {
    let stem = name.strip_suffix(".img.gz").or_else(|| name.strip_suffix(".txt")).unwrap_or(name);
    stem.strip_prefix("banana-").or_else(|| stem.strip_prefix("SHA256SUMS-")).unwrap_or(stem)
}

/// Finds the checksum of exactly `name` in the output format of `sha256sum`.
fn find_sum(text: &str, name: &str) -> Result<Option<Hash>> {
    let mut found = None;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(sum), Some(file), None) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        if file.strip_prefix('*').unwrap_or(file) != name {
            continue;
        }
        let sum = parse_hash(sum)
            .ok_or_else(|| Error::msg(format!("The published checksum of {name} is invalid.")))?;
        if found.is_some_and(|other| other != sum) {
            return Err(Error::msg(format!("Two different checksums are published for {name}.")));
        }
        found = Some(sum);
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const PLUS: &Model = &MODELS[0];
    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";

    struct Web(HashMap<String, String>);

    impl Web {
        fn new(pages: &[(&str, String)]) -> Self {
            let base = "https://api.github.com/repos/Bananalinux/BananaLinux/releases";
            Self(pages.iter().map(|(k, v)| (k.replace("API", base), v.clone())).collect())
        }
        fn resolve(&self, model: &Model) -> Result<Asset> {
            resolve(model, &|url| {
                self.0.get(url).cloned().ok_or_else(|| Error::msg(format!("404 for {url}")))
            })
        }
        fn error(&self) -> String {
            self.resolve(PLUS).unwrap_err().to_string()
        }
    }

    fn url(name: &str) -> String {
        format!("https://github.com/Bananalinux/BananaLinux/releases/download/v1/{name}")
    }

    fn asset(name: &str, digest: Option<&str>) -> String {
        let digest = digest.map_or("null".into(), |d| format!("\"sha256:{d}\""));
        format!(
            r#"{{"name":"{name}","size":9,"digest":{digest},"browser_download_url":"{}"}}"#,
            url(name)
        )
    }

    fn release(tag: &str, draft: bool, assets: &[String]) -> String {
        format!(r#"{{"tag_name":"{tag}","draft":{draft},"assets":[{}]}}"#, assets.join(","))
    }

    #[test]
    fn every_model_has_its_own_image_and_repository() {
        let find = |name: &str| MODELS.iter().find(|m| m.name == name).unwrap();
        assert_eq!(find("Anbernic RG DS Plus").asset, "banana-rgds-plus.img.gz");
        assert_eq!(find("Anbernic RG DS").asset, "banana-rgds.img.gz");
        let pocket = find("Retroid Pocket Classic");
        assert_eq!(pocket.asset, "banana-retroid-pocket-classic.img.gz");
        assert_eq!(pocket.repo, "jesussaves-dev/Banana-Pocket");
    }

    #[test]
    fn digest_of_the_latest_release_is_enough() {
        let latest = release("v1", false, &[asset(PLUS.asset, Some(A))]);
        let found = Web::new(&[("API/latest", latest)]).resolve(PLUS).unwrap();
        assert_eq!((found.sha256.as_str(), found.tag.as_str(), found.size), (A, "v1", 9));
        assert_eq!(found.url, url(PLUS.asset));
    }

    #[test]
    fn checksum_list_of_the_same_model_is_used() {
        let assets = [
            asset(PLUS.asset, None),
            asset("SHA256SUMS-rgds.txt", None),
            asset("SHA256SUMS-rgds-plus.txt", None),
        ];
        let web = Web::new(&[
            ("API/latest", release("v1", false, &assets)),
            (&url("SHA256SUMS-rgds.txt"), format!("{A}  {}\n", PLUS.asset)),
            (&url("SHA256SUMS-rgds-plus.txt"), format!("{A}  x\n{B} *{}\n", PLUS.asset)),
        ]);
        assert_eq!(web.resolve(PLUS).unwrap().sha256, B.to_lowercase());
    }

    #[test]
    fn similar_file_names_do_not_match() {
        let text = format!("{A}  banana-rgds.img.gz\n{A}  old/{}\n", PLUS.asset);
        assert_eq!(find_sum(&text, PLUS.asset).unwrap(), None);
    }

    #[test]
    fn unverifiable_releases_are_refused() {
        let page = |digest, sums: &str| {
            Web::new(&[
                (
                    "API/latest",
                    release("v1", false, &[asset(PLUS.asset, digest), asset("SHA256SUMS", None)]),
                ),
                (&url("SHA256SUMS"), sums.into()),
            ])
        };
        assert!(page(None, "").error().contains("publishes no SHA-256"));
        assert!(page(Some(A), &format!("{B}  {}", PLUS.asset)).error().contains("disagree"));
        assert!(page(Some("zz"), "").error().contains("unknown digest"));
        assert!(page(Some(A), &format!("123  {}", PLUS.asset)).error().contains("is invalid"));
        let twice = format!("{A}  {0}\n{B}  {0}\n", PLUS.asset);
        assert!(page(None, &twice).error().contains("Two different"));

        // A list that exists but cannot be read is not ignored.
        let mut web = page(Some(A), "");
        web.0.remove(&url("SHA256SUMS"));
        assert!(web.error().contains("404"));
    }

    #[test]
    fn foreign_download_addresses_are_refused() {
        let page = release("v1", false, &[asset(PLUS.asset, Some(A))])
            .replace("github.com/Bananalinux", "github.com/Someone");
        assert!(Web::new(&[("API/latest", page)]).error().contains("unexpected address"));
    }

    #[test]
    fn prereleases_are_found_and_drafts_skipped() {
        let list = [
            release("v3", true, &[asset(PLUS.asset, Some(B))]),
            release("v2", false, &[]),
            release("v1-beta", false, &[asset(PLUS.asset, Some(A))]),
        ];
        let web = Web::new(&[("API?per_page=30", format!("[{}]", list.join(",")))]);
        assert_eq!(web.resolve(PLUS).unwrap().tag, "v1-beta");
        let err = web.resolve(&Model { asset: "banana-other.img.gz", ..*PLUS }).unwrap_err();
        assert!(err.to_string().contains("recent releases: v2, v1-beta"), "{err}");
    }

    #[test]
    fn network_errors_are_reported() {
        assert!(Web::new(&[]).error().contains("404"));
        assert!(Web::new(&[("API?per_page=30", "[]".into())]).error().contains("No published"));
        assert!(Web::new(&[("API?per_page=30", "{".into())]).error().contains("Unexpected answer"));
    }
}
