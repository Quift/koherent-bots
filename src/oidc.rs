use anyhow::{Context, Result, bail};
use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub struct OidcConfig {
    pub issuer_url: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub redirect_uri: String,
    pub authorize_endpoint: Option<String>,
    pub token_endpoint: Option<String>,
    pub userinfo_endpoint: Option<String>,
}

impl OidcConfig {
    pub fn from_env() -> Option<Self> {
        let issuer_url = std::env::var("KOHERENT_OIDC_ISSUER").ok()?;
        if issuer_url.trim().is_empty() {
            return None;
        }
        let client_id = std::env::var("KOHERENT_OIDC_CLIENT_ID")
            .unwrap_or_else(|_| "koherent-web".to_string());
        let client_secret = std::env::var("KOHERENT_OIDC_CLIENT_SECRET")
            .ok()
            .filter(|s| !s.is_empty());
        let redirect_uri = std::env::var("KOHERENT_OIDC_REDIRECT_URI")
            .unwrap_or_else(|_| "https://work.koherent.se/auth/callback".to_string());
        Some(Self {
            issuer_url: issuer_url.trim_end_matches('/').to_string(),
            client_id,
            client_secret,
            redirect_uri,
            authorize_endpoint: std::env::var("KOHERENT_OIDC_AUTH_URL").ok(),
            token_endpoint: std::env::var("KOHERENT_OIDC_TOKEN_URL").ok(),
            userinfo_endpoint: std::env::var("KOHERENT_OIDC_USERINFO_URL").ok(),
        })
    }

    pub fn authorize_url(&self) -> String {
        self.authorize_endpoint
            .clone()
            .unwrap_or_else(|| format!("{}/oauth/v2/authorize", self.issuer_url))
    }

    pub fn token_url(&self) -> String {
        self.token_endpoint
            .clone()
            .unwrap_or_else(|| format!("{}/oauth/v2/token", self.issuer_url))
    }

    pub fn userinfo_url(&self) -> String {
        self.userinfo_endpoint
            .clone()
            .unwrap_or_else(|| format!("{}/oidc/v1/userinfo", self.issuer_url))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OidcUserInfo {
    pub sub: String,
    pub email: Option<String>,
    pub preferred_username: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
}

pub fn random_url_safe_token(byte_len: usize) -> String {
    let mut buf = vec![0u8; byte_len];
    OsRng.fill_bytes(&mut buf);
    base64url_encode(&buf)
}

/// RFC 7636 PKCE S256 challenge: `BASE64URL-ENCODE(SHA256(ASCII(code_verifier)))`.
pub fn pkce_s256_challenge(code_verifier: &str) -> String {
    let digest = sha256(code_verifier.as_bytes());
    base64url_encode(&digest)
}

/// RFC 4648 §5 Base64url encoding without padding.
pub fn base64url_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        out.push(TABLE[(n & 0x3F) as usize] as char);
        i += 3;
    }
    let rem = input.len() - i;
    if rem == 1 {
        let n = (input[i] as u32) << 16;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
    } else if rem == 2 {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
    }
    out
}

/// Pure safe Rust FIPS 180-4 SHA-256 implementation for RFC 7636 PKCE S256 challenges.
#[allow(clippy::chunks_exact_to_as_chunks)]
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64) * 8;
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0x00);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let mut a = h[0];
        let mut b = h[1];
        let mut c = h[2];
        let mut d = h[3];
        let mut e = h[4];
        let mut f = h[5];
        let mut g = h[6];
        let mut hh = h[7];

        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn build_authorize_redirect_url(
    cfg: &OidcConfig,
    state: &str,
    code_verifier: &str,
) -> Result<String> {
    let challenge = pkce_s256_challenge(code_verifier);
    let query = serde_urlencoded::to_string([
        ("response_type", "code"),
        ("client_id", cfg.client_id.as_str()),
        ("redirect_uri", cfg.redirect_uri.as_str()),
        ("scope", "openid profile email"),
        ("state", state),
        ("code_challenge", challenge.as_str()),
        ("code_challenge_method", "S256"),
    ])?;
    Ok(format!("{}?{query}", cfg.authorize_url()))
}

/// Exchanges an OIDC authorization `code` + PKCE `code_verifier` against Zitadel's token & userinfo endpoints.
/// Uses `curl` via explicit argv array (never shell-interpolated) so system TLS roots & local Zitadel CAs work out of the box.
pub async fn exchange_code_for_userinfo(
    cfg: &OidcConfig,
    code: &str,
    code_verifier: &str,
) -> Result<OidcUserInfo> {
    let mut form_pairs = vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", code.to_string()),
        ("redirect_uri", cfg.redirect_uri.clone()),
        ("client_id", cfg.client_id.clone()),
        ("code_verifier", code_verifier.to_string()),
    ];
    if let Some(ref secret) = cfg.client_secret {
        form_pairs.push(("client_secret", secret.clone()));
    }
    let body = serde_urlencoded::to_string(&form_pairs)?;

    let token_out = tokio::process::Command::new("curl")
        .args([
            "--fail-with-body",
            "--silent",
            "--show-error",
            "--max-time",
            "10",
            "-X",
            "POST",
            "-H",
            "Content-Type: application/x-www-form-urlencoded",
            "--data-raw",
            &body,
            &cfg.token_url(),
        ])
        .output()
        .await
        .context("failed to invoke curl for OIDC token exchange")?;

    if !token_out.status.success() {
        bail!(
            "OIDC token endpoint returned error: {}",
            String::from_utf8_lossy(&token_out.stderr)
        );
    }

    let tok: TokenResponse = serde_json::from_slice(&token_out.stdout)
        .context("invalid JSON from OIDC token endpoint")?;

    let auth_header = format!("Authorization: Bearer {}", tok.access_token);
    let user_out = tokio::process::Command::new("curl")
        .args([
            "--fail-with-body",
            "--silent",
            "--show-error",
            "--max-time",
            "10",
            "-H",
            &auth_header,
            &cfg.userinfo_url(),
        ])
        .output()
        .await
        .context("failed to invoke curl for OIDC userinfo")?;

    if !user_out.status.success() {
        bail!(
            "OIDC userinfo endpoint returned error: {}",
            String::from_utf8_lossy(&user_out.stderr)
        );
    }

    let info: OidcUserInfo = serde_json::from_slice(&user_out.stdout)
        .context("invalid JSON from OIDC userinfo endpoint")?;
    Ok(info)
}

/// Maps Zitadel OIDC claims (`email`, `preferred_username`, `sub`) to a local Life OS actor ID.
pub fn resolve_actor_from_claims(info: &OidcUserInfo) -> (String, String) {
    let email_lower = info
        .email
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let user_lower = info
        .preferred_username
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_lowercase();

    if email_lower.starts_with("solveig") || user_lower.starts_with("solveig") {
        (
            "solveig".to_string(),
            info.name
                .clone()
                .unwrap_or_else(|| "Solveig".to_string()),
        )
    } else if email_lower.starts_with("pierre")
        || user_lower.starts_with("pierre")
        || email_lower == "pierreemil@gmail.com"
    {
        (
            "pierre-emil".to_string(),
            info.name
                .clone()
                .unwrap_or_else(|| "Pierre-Emil".to_string()),
        )
    } else {
        let fallback = if !user_lower.is_empty() {
            crate::db::slugify(&user_lower)
        } else if !email_lower.is_empty() {
            crate::db::slugify(email_lower.split('@').next().unwrap_or("user"))
        } else {
            format!("oidc-{}", crate::db::slugify(&info.sub))
        };
        let display = info
            .name
            .clone()
            .or_else(|| info.email.clone())
            .unwrap_or_else(|| fallback.clone());
        (fallback, display)
    }
}
