use axum::http::HeaderMap;
use ipnet::IpNet;
use jsonwebtoken::{decode, decode_header, jwk::JwkSet, Algorithm, DecodingKey, Validation};
use serde::{Deserialize, Serialize};
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::RwLock;

const JWKS_CACHE_TTL: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RequestSurface {
    Admin,
    Fellow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum IdentitySource {
    CloudflareAccess,
    LanFallback,
    Development,
}

#[derive(Debug, Clone)]
pub struct RequestIdentity {
    pub surface: RequestSurface,
    pub source: IdentitySource,
    pub email: Option<String>,
    pub subject: Option<String>,
    pub client_ip: IpAddr,
    pub host: String,
}

#[derive(Debug, Clone)]
pub struct AccessConfig {
    pub required: bool,
    pub team_domain: String,
    pub admin_audience: String,
    pub fellow_audience: String,
    pub admin_host: String,
    pub fellow_host: String,
    pub local_admin_host: String,
    pub trusted_proxies: Vec<IpNet>,
    pub lan_networks: Vec<IpNet>,
}

#[derive(Clone)]
pub struct AccessVerifier {
    config: AccessConfig,
    client: reqwest::Client,
    cache: Arc<RwLock<Option<CachedJwks>>>,
}

#[derive(Debug)]
struct CachedJwks {
    set: JwkSet,
    loaded_at: Instant,
}

#[derive(Debug, Deserialize)]
struct AccessClaims {
    email: String,
    sub: String,
    exp: usize,
}

impl AccessVerifier {
    pub fn new(mut config: AccessConfig) -> Result<Self, String> {
        config.team_domain = config.team_domain.trim_end_matches('/').to_string();
        config.admin_host = normalize_host(&config.admin_host);
        config.fellow_host = normalize_host(&config.fellow_host);
        config.local_admin_host = normalize_host(&config.local_admin_host);
        if config.required {
            if !config.team_domain.starts_with("https://") {
                return Err("WINDOCKER_CF_TEAM_DOMAIN must be an https:// URL".into());
            }
            if config.admin_audience.trim().is_empty() || config.fellow_audience.trim().is_empty() {
                return Err("both Cloudflare Access audience tags are required".into());
            }
        }
        let client = reqwest::Client::builder()
            .https_only(true)
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|error| format!("could not create Cloudflare verification client: {error}"))?;
        Ok(Self {
            config,
            client,
            cache: Arc::new(RwLock::new(None)),
        })
    }

    pub fn config(&self) -> &AccessConfig {
        &self.config
    }

    pub async fn verify(
        &self,
        headers: &HeaderMap,
        peer: SocketAddr,
    ) -> Result<RequestIdentity, String> {
        let host = headers
            .get("host")
            .and_then(|value| value.to_str().ok())
            .map(normalize_host)
            .ok_or_else(|| "request host is missing".to_string())?;
        let surface = if host == self.config.admin_host {
            RequestSurface::Admin
        } else if host == self.config.fellow_host {
            RequestSurface::Fellow
        } else if host == self.config.local_admin_host {
            RequestSurface::Admin
        } else {
            return Err("request host is not configured for this service".into());
        };
        let client_ip = self.client_ip(headers, peer.ip(), host != self.config.local_admin_host);

        if host == self.config.local_admin_host {
            if !self
                .config
                .lan_networks
                .iter()
                .any(|network| network.contains(&client_ip))
            {
                return Err(
                    "the local administrator fallback is restricted to the configured LAN".into(),
                );
            }
            return Ok(RequestIdentity {
                surface,
                source: IdentitySource::LanFallback,
                email: None,
                subject: None,
                client_ip,
                host,
            });
        }

        if !self.config.required {
            return Ok(RequestIdentity {
                surface,
                source: IdentitySource::Development,
                email: headers
                    .get("x-windocker-dev-email")
                    .and_then(|value| value.to_str().ok())
                    .and_then(normalize_email),
                subject: None,
                client_ip,
                host,
            });
        }

        let token = headers
            .get("cf-access-jwt-assertion")
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| "Cloudflare Access identity token is missing".to_string())?;
        let audience = match surface {
            RequestSurface::Admin => &self.config.admin_audience,
            RequestSurface::Fellow => &self.config.fellow_audience,
        };
        let claims = self.decode_token(token, audience).await?;
        let email = normalize_email(&claims.email)
            .ok_or_else(|| "Cloudflare Access token does not contain a valid email".to_string())?;
        Ok(RequestIdentity {
            surface,
            source: IdentitySource::CloudflareAccess,
            email: Some(email),
            subject: Some(claims.sub),
            client_ip,
            host,
        })
    }

    fn client_ip(&self, headers: &HeaderMap, peer: IpAddr, cloudflare_surface: bool) -> IpAddr {
        if !self
            .config
            .trusted_proxies
            .iter()
            .any(|network| network.contains(&peer))
        {
            return peer;
        }
        let forwarded = || {
            headers
                .get("x-forwarded-for")
                .and_then(|value| value.to_str().ok())
                // The proxy appends the directly connected client. Taking the final
                // hop prevents a LAN client from prepending a forged allowed address.
                .and_then(|value| value.split(',').next_back())
                .and_then(|value| value.trim().parse().ok())
        };
        (cloudflare_surface.then(|| {
            headers
                .get("cf-connecting-ip")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.trim().parse().ok())
        }))
        .flatten()
        .or_else(forwarded)
        .unwrap_or(peer)
    }

    async fn decode_token(&self, token: &str, audience: &str) -> Result<AccessClaims, String> {
        let header = decode_header(token)
            .map_err(|_| "Cloudflare Access token header is invalid".to_string())?;
        if header.alg != Algorithm::RS256 {
            return Err("Cloudflare Access token uses an unexpected algorithm".into());
        }
        let kid = header
            .kid
            .ok_or_else(|| "Cloudflare Access token is missing its key identifier".to_string())?;
        let mut jwk = self.cached_key(&kid).await;
        if jwk.is_none() {
            self.refresh_keys().await?;
            jwk = self.cached_key(&kid).await;
        }
        let jwk = jwk.ok_or_else(|| "Cloudflare Access signing key is unknown".to_string())?;
        let key = DecodingKey::from_jwk(&jwk)
            .map_err(|_| "Cloudflare Access signing key is invalid".to_string())?;
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_audience(&[audience]);
        validation.set_issuer(&[self.config.team_domain.as_str()]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        let decoded = decode::<AccessClaims>(token, &key, &validation)
            .map_err(|_| "Cloudflare Access identity token is invalid or expired".to_string())?;
        let _ = decoded.claims.exp;
        Ok(decoded.claims)
    }

    async fn cached_key(&self, kid: &str) -> Option<jsonwebtoken::jwk::Jwk> {
        let cache = self.cache.read().await;
        let cached = cache.as_ref()?;
        if cached.loaded_at.elapsed() > JWKS_CACHE_TTL {
            return None;
        }
        cached.set.find(kid).cloned()
    }

    async fn refresh_keys(&self) -> Result<(), String> {
        let url = format!("{}/cdn-cgi/access/certs", self.config.team_domain);
        let set = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|error| format!("could not retrieve Cloudflare Access signing keys: {error}"))?
            .error_for_status()
            .map_err(|error| format!("Cloudflare Access signing-key request failed: {error}"))?
            .json::<JwkSet>()
            .await
            .map_err(|error| format!("Cloudflare Access signing keys are invalid: {error}"))?;
        *self.cache.write().await = Some(CachedJwks {
            set,
            loaded_at: Instant::now(),
        });
        Ok(())
    }
}

pub fn parse_networks(value: &str, field: &str) -> Result<Vec<IpNet>, String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| {
            value
                .parse()
                .map_err(|_| format!("{field} contains an invalid CIDR: {value}"))
        })
        .collect()
}

pub fn normalize_email(value: &str) -> Option<String> {
    let value = value.trim().to_ascii_lowercase();
    let (local, domain) = value.split_once('@')?;
    if local.is_empty()
        || domain.is_empty()
        || domain.starts_with('.')
        || domain.ends_with('.')
        || !domain.contains('.')
        || value.len() > 254
        || value
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
    {
        return None;
    }
    Some(value)
}

fn normalize_host(value: &str) -> String {
    value
        .trim()
        .trim_end_matches('.')
        .split(':')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_email_and_rejects_unsafe_values() {
        assert_eq!(
            normalize_email(" Admin@Example.COM ").as_deref(),
            Some("admin@example.com")
        );
        assert!(normalize_email("missing-domain").is_none());
        assert!(normalize_email("bad @example.com").is_none());
    }

    #[test]
    fn parses_network_lists() {
        let networks = parse_networks("127.0.0.1/32, 172.30.10.0/24", "test").unwrap();
        assert!(networks
            .iter()
            .any(|network| network.contains(&"172.30.10.5".parse::<IpAddr>().unwrap())));
    }
}
