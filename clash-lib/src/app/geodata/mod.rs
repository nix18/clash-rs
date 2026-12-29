use super::http_client::{HttpClient, HttpError, download_to_temp, forces_download};
use crate::{Error, app::router::rules::geodata::DomainGroupMatcher};
use geodata_proto::domain::Type;
use prost::{
    Message,
    encoding::{DecodeContext, WireType, decode_key, decode_varint, skip_field},
};
use std::{collections::HashMap, ops::Range, path::Path, time::Duration};
use tempfile::NamedTempFile;
use tracing::{debug, warn};

pub const DEFAULT_GEOSITE_DOWNLOAD_URLS: &[&str] = &[
    "https://fastly.jsdelivr.net/gh/Loyalsoldier/v2ray-rules-dat@release/geosite.dat",
    "https://github.com/Loyalsoldier/v2ray-rules-dat/releases/latest/download/geosite.dat",
];

#[allow(dead_code)]
pub(crate) mod geodata_proto {
    include!(concat!(env!("OUT_DIR"), "/geodata.rs"));
}

pub(crate) fn compile_domain_regex(pattern: &str) -> crate::Result<regex::Regex> {
    regex::RegexBuilder::new(pattern)
        .case_insensitive(true)
        .build()
        .map_err(|e| Error::InvalidConfig(format!("invalid regex: {e}")))
}

/// Raw `geosite.dat` bytes paired with a lightweight wire-format index of
/// `GeoSite` entry ranges, avoiding eager decoding of unused categories.
pub struct GeoData {
    raw: Vec<u8>,
    entries: Vec<Range<usize>>,
    index: HashMap<String, usize>,
}

/// Why no GeoSite database could be downloaded.
#[derive(Debug, thiserror::Error)]
pub enum GeoDataError {
    #[error(transparent)]
    Download(#[from] HttpError),
    #[error(transparent)]
    Invalid(Box<Error>),
    #[error(transparent)]
    Join(#[from] tokio::task::JoinError),
    #[error("no GeoSite download URLs configured")]
    NoUrls,
}

impl From<Error> for GeoDataError {
    fn from(err: Error) -> Self {
        Self::Invalid(Box::new(err))
    }
}

pub type GeoDataLookup = std::sync::Arc<dyn GeoDataLookupTrait + Send + Sync>;

#[cfg_attr(test, mockall::automock)]
pub trait GeoDataLookupTrait {
    fn matcher(&self, code: &str) -> crate::Result<Box<dyn DomainGroupMatcher>>;
}

impl GeoDataLookupTrait for GeoData {
    fn matcher(&self, code: &str) -> crate::Result<Box<dyn DomainGroupMatcher>> {
        Ok(Box::new(self.compile(code)?))
    }
}

/// Extract field 1 (`country_code`) from a raw serialized `GeoSite` message
/// without decoding its `domain` list.
fn scan_country_code(mut entry: &[u8]) -> Result<Option<String>, Error> {
    let ctx = DecodeContext::default();
    let mut code = None;
    while !entry.is_empty() {
        let (tag, wire_type) = decode_key(&mut entry).map_err(|x| {
            Error::InvalidConfig(format!("geosite decode failed: {x}"))
        })?;
        if tag == 1 {
            if wire_type != WireType::LengthDelimited {
                return Err(Error::InvalidConfig(
                    "geosite decode failed: invalid country code wire type".into(),
                ));
            }
            let len = decode_varint(&mut entry).map_err(|x| {
                Error::InvalidConfig(format!("geosite decode failed: {x}"))
            })?;
            let len = usize::try_from(len).map_err(|_| {
                Error::InvalidConfig("geosite decode failed: entry too large".into())
            })?;
            if len > entry.len() {
                return Err(Error::InvalidConfig(
                    "geosite decode failed: truncated country code".into(),
                ));
            }
            let s = std::str::from_utf8(&entry[..len]).map_err(|x| {
                Error::InvalidConfig(format!("geosite decode failed: {x}"))
            })?;
            code = Some(s.to_ascii_lowercase());
            entry = &entry[len..];
        } else {
            skip_field(wire_type, tag, &mut entry, ctx.clone()).map_err(|x| {
                Error::InvalidConfig(format!("geosite decode failed: {x}"))
            })?;
        }
    }
    Ok(code)
}

impl GeoData {
    pub(crate) fn get(
        &self,
        list: &str,
    ) -> Result<Option<geodata_proto::GeoSite>, Error> {
        let key = list.to_ascii_lowercase();
        let Some(&idx) = self.index.get(&key) else {
            return Ok(None);
        };
        let range = self.entries[idx].clone();
        let site =
            geodata_proto::GeoSite::decode(&self.raw[range]).map_err(|x| {
                Error::InvalidConfig(format!("geosite decode failed: {x}"))
            })?;
        Ok(Some(site))
    }

    pub async fn new(
        path: &Path,
        urls: &[impl AsRef<str>],
        client: &HttpClient,
    ) -> Result<Self, Error> {
        debug!("geosite path: {}", path.display());
        if path.exists() && !urls.iter().any(|url| forces_download(url.as_ref())) {
            return Self::from_file(path).await;
        }
        let parent = path.parent().unwrap_or(Path::new("."));
        let (file, sites) = Self::download(urls, parent, client)
            .await
            .map_err(Error::GeoSiteDownload)?;
        file.persist(path).map_err(|e| e.error)?;
        Ok(sites)
    }

    pub(crate) async fn download(
        urls: &[impl AsRef<str>],
        parent: &Path,
        client: &HttpClient,
    ) -> Result<(NamedTempFile, Self), GeoDataError> {
        let mut mirrors = urls.iter().peekable();
        while let Some(url) = mirrors.next() {
            let attempt = async {
                let file = download_to_temp(url.as_ref(), parent, client).await?;
                tokio::task::spawn_blocking(move || {
                    let sites = Self::open_verified(file.path())?;
                    Ok::<_, GeoDataError>((file, sites))
                })
                .await?
            };
            if mirrors.peek().is_none() {
                return attempt.await;
            }
            // Leave time for the fallback within the updater's overall
            // deadline.
            match tokio::time::timeout(Duration::from_secs(20), attempt).await {
                Ok(Ok(candidate)) => return Ok(candidate),
                Ok(Err(e)) => {
                    warn!("GeoSite mirror failed, trying the next URL: {e}")
                }
                Err(_) => warn!("GeoSite mirror timed out, trying the next URL"),
            }
        }
        Err(GeoDataError::NoUrls)
    }

    pub(crate) fn open_verified(path: &Path) -> Result<Self, Error> {
        let sites = Self::from_bytes(std::fs::read(path)?)?;
        sites.validate()?;
        Ok(sites)
    }

    pub async fn from_file<P: AsRef<Path>>(path: P) -> Result<Self, Error> {
        let bytes = tokio::fs::read(path).await?;
        Self::from_bytes(bytes)
    }

    #[cfg(test)]
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        Self::from_bytes(bytes.to_vec())
    }

    fn from_bytes(raw: Vec<u8>) -> Result<Self, Error> {
        let mut entries = Vec::new();
        let mut index = HashMap::new();
        let ctx = DecodeContext::default();
        let mut slice = raw.as_slice();
        while !slice.is_empty() {
            let (tag, wire_type) = decode_key(&mut slice).map_err(|x| {
                Error::InvalidConfig(format!("geosite decode failed: {x}"))
            })?;
            if tag == 1 {
                if wire_type != WireType::LengthDelimited {
                    return Err(Error::InvalidConfig(
                        "geosite decode failed: invalid entry wire type".into(),
                    ));
                }
                let len = decode_varint(&mut slice).map_err(|x| {
                    Error::InvalidConfig(format!("geosite decode failed: {x}"))
                })?;
                let len = usize::try_from(len).map_err(|_| {
                    Error::InvalidConfig(
                        "geosite decode failed: entry too large".into(),
                    )
                })?;
                if len > slice.len() {
                    return Err(Error::InvalidConfig(
                        "geosite decode failed: truncated entry".into(),
                    ));
                }
                let start = raw.len() - slice.len();
                let end = start + len;
                let entry_bytes = &slice[..len];
                slice = &slice[len..];

                let code = scan_country_code(entry_bytes)?.unwrap_or_default();
                let entry_idx = entries.len();
                entries.push(start..end);
                // Keep the first matching entry to match linear `.find()`.
                index.entry(code).or_insert(entry_idx);
            } else {
                skip_field(wire_type, tag, &mut slice, ctx.clone()).map_err(
                    |x| Error::InvalidConfig(format!("geosite decode failed: {x}")),
                )?;
            }
        }
        Ok(Self {
            raw,
            entries,
            index,
        })
    }

    pub fn validate(&self) -> Result<(), Error> {
        if self.entries.is_empty() {
            return Err(Error::InvalidConfig("empty geosite database".into()));
        }
        for range in &self.entries {
            let site = geodata_proto::GeoSite::decode(&self.raw[range.clone()])
                .map_err(|x| {
                    Error::InvalidConfig(format!("geosite decode failed: {x}"))
                })?;
            if site.country_code.trim().is_empty() {
                return Err(Error::InvalidConfig("invalid geosite entry".into()));
            }
            for domain in &site.domain {
                let kind = Type::try_from(domain.r#type).map_err(|_| {
                    Error::InvalidConfig("invalid geosite entry".into())
                })?;
                if domain.value.is_empty() {
                    return Err(Error::InvalidConfig(
                        "invalid geosite entry".into(),
                    ));
                }
                if kind == Type::Regex {
                    compile_domain_regex(&domain.value)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use geodata_proto::{Domain, GeoSite, GeoSiteList};

    #[test]
    fn streaming_decode_indexes_and_validates() -> anyhow::Result<()> {
        let bytes = GeoSiteList {
            entry: vec![
                GeoSite {
                    country_code: "CN".into(),
                    domain: vec![Domain {
                        r#type: Type::Domain.into(),
                        value: "example.cn".into(),
                        attribute: Vec::new(),
                    }],
                },
                GeoSite {
                    country_code: "cn".into(),
                    domain: vec![Domain {
                        r#type: Type::Domain.into(),
                        value: "duplicate.cn".into(),
                        attribute: Vec::new(),
                    }],
                },
            ],
        }
        .encode_to_vec();

        let sites = GeoData::decode(&bytes)?;
        sites.validate()?;
        let cn = sites
            .get("cn")?
            .ok_or_else(|| anyhow::anyhow!("missing cn"))?;
        assert_eq!(cn.domain.len(), 1);
        assert_eq!(cn.domain[0].value, "example.cn");
        assert!(sites.get("missing")?.is_none());

        // Truncated entry and field-1 wire-type mismatches must fail decode.
        assert!(GeoData::decode(&bytes[..bytes.len() - 2]).is_err());
        assert!(GeoData::decode(&[0x08, 0x01]).is_err());
        assert!(GeoData::decode(&[0x0a, 0x02, 0x08, 0x01]).is_err());

        // Invalid regex must be rejected by validate().
        let bad_regex = GeoSiteList {
            entry: vec![GeoSite {
                country_code: "BAD".into(),
                domain: vec![Domain {
                    r#type: Type::Regex.into(),
                    value: "[unclosed".into(),
                    attribute: Vec::new(),
                }],
            }],
        }
        .encode_to_vec();
        let bad = GeoData::decode(&bad_regex)?;
        assert!(bad.validate().is_err());
        Ok(())
    }
}
