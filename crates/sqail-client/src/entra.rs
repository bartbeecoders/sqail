//! Microsoft Entra ID sign-in in the user's browser, MFA included, for
//! Azure SQL.
//!
//! The browser is on the user's computer, which need not be the service's,
//! so the client signs in: OAuth's authorization code flow with PKCE and a
//! redirect to a loopback port (RFC 8252). The resulting refresh token goes
//! to the service as the profile's secret.

use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use futures::StreamExt;
use futures::stream::FuturesUnordered;
use reqwest::Url;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqail_proto::{ENTRA_AUTHORITY, ENTRA_SQL_APP, ENTRA_SQL_SCOPE, valid_entra_tenant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use uuid::Uuid;

/// How long the user has to finish in the browser.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// A browser may open connections it never uses.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_LIMIT: usize = 32 * 1024;

/// A sign-in waiting for the browser: open [`SignIn::url`], then await
/// [`SignIn::finish`]. Dropping it stops listening.
pub struct SignIn {
    listener: std::net::TcpListener,
    authority: String,
    tenant: String,
    client_id: String,
    redirect: String,
    state: String,
    verifier: String,
    url: String,
}

/// A finished sign-in.
#[derive(Clone)]
pub struct SignedIn {
    /// `ann@contoso.com`, when Entra says who signed in.
    pub account: Option<String>,
    /// The secret for an `entra_interactive` profile.
    pub refresh_token: String,
}

impl std::fmt::Debug for SignedIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the token.
        f.debug_struct("SignedIn")
            .field("account", &self.account)
            .finish_non_exhaustive()
    }
}

fn nonempty(s: Option<&str>) -> Option<&str> {
    s.map(str::trim).filter(|s| !s.is_empty())
}

/// 244 random bits, in characters that need no escaping.
fn random() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

impl SignIn {
    /// `account` preselects an account; without one the browser asks.
    pub fn start(
        tenant: Option<&str>,
        client_id: Option<&str>,
        account: Option<&str>,
    ) -> Result<Self, String> {
        Self::with_authority(ENTRA_AUTHORITY, tenant, client_id, account)
    }

    fn with_authority(
        authority: &str,
        tenant: Option<&str>,
        client_id: Option<&str>,
        account: Option<&str>,
    ) -> Result<Self, String> {
        let tenant = nonempty(tenant).unwrap_or("organizations");
        if !valid_entra_tenant(tenant) {
            return Err(
                "tenant must be a tenant ID or a domain such as contoso.onmicrosoft.com".into(),
            );
        }
        let client_id = nonempty(client_id).unwrap_or(ENTRA_SQL_APP);
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0))
            .and_then(|l| l.set_nonblocking(true).map(|()| l))
            .map_err(|e| format!("can't listen for the browser: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        // The app is registered with `http://localhost`; Entra ignores the port.
        let redirect = format!("http://localhost:{port}");
        let state = random();
        let verifier = random();
        let challenge = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier));
        let scope = scope();
        let mut query = vec![
            ("client_id", client_id),
            ("response_type", "code"),
            ("response_mode", "query"),
            ("redirect_uri", &redirect),
            ("scope", &scope),
            ("state", &state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ];
        match nonempty(account) {
            Some(a) => query.push(("login_hint", a)),
            None => query.push(("prompt", "select_account")),
        }
        let url = Url::parse_with_params(
            &format!("{authority}/{tenant}/oauth2/v2.0/authorize"),
            &query,
        )
        .map_err(|e| e.to_string())?
        .to_string();
        Ok(Self {
            listener,
            authority: authority.into(),
            tenant: tenant.into(),
            client_id: client_id.into(),
            redirect,
            state,
            verifier,
            url,
        })
    }

    /// The page to open in the user's browser.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Wait for the browser to come back, then get the refresh token.
    pub async fn finish(self) -> Result<SignedIn, String> {
        let Self {
            listener,
            authority,
            tenant,
            client_id,
            redirect,
            state,
            verifier,
            ..
        } = self;
        let listener = TcpListener::from_std(listener).map_err(|e| e.to_string())?;
        let code = tokio::time::timeout(SIGN_IN_TIMEOUT, wait_for_code(&listener, &state))
            .await
            .map_err(|_| "the sign-in was not finished in time".to_string())??;
        drop(listener);

        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        let res = http
            .post(format!("{authority}/{tenant}/oauth2/v2.0/token"))
            .form(&[
                ("grant_type", "authorization_code"),
                ("client_id", &client_id),
                ("code", &code),
                ("redirect_uri", &redirect),
                ("code_verifier", &verifier),
                ("scope", &scope()),
            ])
            .send()
            .await
            .map_err(|e| format!("can't reach Microsoft Entra: {}", crate::chain(&e)))?;
        let status = res.status();
        let body: Value = res
            .json()
            .await
            .map_err(|_| format!("unexpected response from Microsoft Entra (HTTP {status})"))?;
        if !status.is_success() {
            return Err(match body["error_description"].as_str() {
                Some(d) => first_line(d),
                None => format!("Microsoft Entra answered HTTP {status}"),
            });
        }
        let refresh_token = body["refresh_token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or("Microsoft Entra did not return a refresh token")?
            .to_string();
        Ok(SignedIn {
            account: body["id_token"].as_str().and_then(account_of),
            refresh_token,
        })
    }
}

fn scope() -> String {
    format!("{ENTRA_SQL_SCOPE} offline_access openid profile")
}

/// Entra's error without the trace and correlation IDs.
fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or(s).trim().to_string()
}

/// Who an ID token is for. It came straight from Entra over TLS and is only
/// shown, so the signature is not checked.
fn account_of(id_token: &str) -> Option<String> {
    let payload = BASE64_URL_SAFE_NO_PAD
        .decode(id_token.split('.').nth(1)?)
        .ok()?;
    let claims: Value = serde_json::from_slice(&payload).ok()?;
    nonempty(claims["preferred_username"].as_str()).map(Into::into)
}

/// Serve the loopback port until the browser brings this sign-in's code.
async fn wait_for_code(listener: &TcpListener, state: &str) -> Result<String, String> {
    let mut open = FuturesUnordered::new();
    loop {
        tokio::select! {
            conn = listener.accept() => {
                let (tcp, _) = conn.map_err(|e| e.to_string())?;
                open.push(async move {
                    tokio::time::timeout(REQUEST_TIMEOUT, answer(tcp, state)).await.ok().flatten()
                });
            }
            Some(Some(outcome)) = open.next() => return outcome,
        }
    }
}

/// Answer one request. `None` when it isn't this sign-in's redirect.
async fn answer(mut tcp: TcpStream, state: &str) -> Option<Result<String, String>> {
    let mut head = Vec::new();
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        if head.len() > REQUEST_LIMIT || tcp.read_buf(&mut head).await.ok()? == 0 {
            return None;
        }
    }
    let outcome = redirect_of(&head, state);
    let (status, text) = match &outcome {
        Some(Ok(_)) => ("200 OK", "You can close this page and return to sqail."),
        Some(Err(_)) => (
            "200 OK",
            "The sign-in did not finish. Return to sqail for the details.",
        ),
        None => ("404 Not Found", "Nothing here."),
    };
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>sqail</title>\
         <body style=\"font:16px system-ui;margin:4em auto;max-width:32em\"><p>{text}</p>"
    );
    let res = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    // The page is a courtesy: the sign-in counts even if it doesn't arrive.
    let _ = tcp.write_all(res.as_bytes()).await;
    let _ = tcp.shutdown().await;
    outcome
}

/// The code, or Entra's error, in a `GET /?code=…&state=…` request. `None`
/// for other requests and for another sign-in's `state`.
fn redirect_of(head: &[u8], state: &str) -> Option<Result<String, String>> {
    let line = std::str::from_utf8(head.split(|b| *b == b'\r').next()?).ok()?;
    let path = line.strip_prefix("GET ")?.split(' ').next()?;
    let url = Url::parse("http://localhost").ok()?.join(path).ok()?;
    let get = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    if get("state")? != state {
        return None;
    }
    if let Some(code) = get("code").filter(|c| !c.is_empty()) {
        return Some(Ok(code));
    }
    let error = get("error")?;
    Some(Err(match get("error_description") {
        Some(d) => first_line(&d),
        None => error,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(url: &str, name: &str) -> Option<String> {
        Url::parse(url)
            .unwrap()
            .query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    }

    async fn request(addr: std::net::SocketAddr, path: &str) -> String {
        let mut tcp = TcpStream::connect(addr).await.unwrap();
        tcp.write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut res = String::new();
        tcp.read_to_string(&mut res).await.unwrap();
        res
    }

    /// A token endpoint for one request; returns the form it got.
    async fn token_endpoint(
        status: &'static str,
        body: String,
    ) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (mut tcp, _) = listener.accept().await.unwrap();
            let mut got = Vec::new();
            let form = loop {
                tcp.read_buf(&mut got).await.unwrap();
                let text = String::from_utf8_lossy(&got).into_owned();
                let Some((head, form)) = text.split_once("\r\n\r\n") else {
                    continue;
                };
                let len: usize = head
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .map(|n| n.parse().unwrap())
                    })
                    .unwrap();
                if form.len() >= len {
                    break form.to_string();
                }
            };
            let res = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            tcp.write_all(res.as_bytes()).await.unwrap();
            form
        });
        (base, task)
    }

    #[tokio::test]
    async fn signs_in_with_pkce_over_the_loopback_redirect() {
        let claims = BASE64_URL_SAFE_NO_PAD.encode(r#"{"preferred_username":"ann@contoso.com"}"#);
        let (base, endpoint) = token_endpoint(
            "200 OK",
            format!(r#"{{"access_token":"at","refresh_token":"rt","id_token":"h.{claims}.s"}}"#),
        )
        .await;
        let s = SignIn::with_authority(&base, None, None, None).unwrap();
        let url = s.url().to_string();
        assert!(
            url.contains("/organizations/oauth2/v2.0/authorize?"),
            "{url}"
        );
        assert_eq!(param(&url, "client_id").unwrap(), ENTRA_SQL_APP);
        assert_eq!(param(&url, "prompt").unwrap(), "select_account");
        assert_eq!(param(&url, "code_challenge_method").unwrap(), "S256");
        assert!(param(&url, "scope").unwrap().contains("offline_access"));
        let addr = s.listener.local_addr().unwrap();
        assert_eq!(
            param(&url, "redirect_uri").unwrap(),
            format!("http://localhost:{}", addr.port())
        );
        let state = param(&url, "state").unwrap();
        let done = tokio::spawn(s.finish());

        // An idle connection, a stray request and a forged redirect don't count.
        let _idle = TcpStream::connect(addr).await.unwrap();
        assert!(request(addr, "/favicon.ico").await.contains("404"));
        assert!(
            request(addr, "/?code=evil&state=guess")
                .await
                .contains("404")
        );
        let page = request(addr, &format!("/?code=the%2Bcode&state={state}")).await;
        assert!(page.contains("return to sqail"), "{page}");

        let got = done.await.unwrap().unwrap();
        assert_eq!(got.account.as_deref(), Some("ann@contoso.com"));
        assert_eq!(got.refresh_token, "rt");
        assert!(!format!("{got:?}").contains("rt\""));

        let form = format!("http://x/?{}", endpoint.await.unwrap());
        assert_eq!(param(&form, "code").unwrap(), "the+code");
        let verifier = param(&form, "code_verifier").unwrap();
        assert_eq!(
            BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier)),
            param(&url, "code_challenge").unwrap()
        );
    }

    #[tokio::test]
    async fn entra_errors_reach_the_user() {
        let s = SignIn::start(Some("contoso.com"), Some("app"), Some("ann@contoso.com")).unwrap();
        let url = s.url().to_string();
        assert_eq!(param(&url, "login_hint").unwrap(), "ann@contoso.com");
        assert_eq!(param(&url, "prompt"), None);
        let addr = s.listener.local_addr().unwrap();
        let state = param(&url, "state").unwrap();
        let done = tokio::spawn(s.finish());
        request(
            addr,
            &format!("/?error=access_denied&error_description=AADSTS65004%3A+declined.%0D%0ATrace+ID&state={state}"),
        )
        .await;
        assert_eq!(done.await.unwrap().unwrap_err(), "AADSTS65004: declined.");

        let (base, _endpoint) = token_endpoint(
            "400 Bad Request",
            r#"{"error":"invalid_grant","error_description":"AADSTS70008: expired.\r\nTrace"}"#
                .into(),
        )
        .await;
        let s = SignIn::with_authority(&base, None, None, None).unwrap();
        let addr = s.listener.local_addr().unwrap();
        let state = param(s.url(), "state").unwrap();
        let done = tokio::spawn(s.finish());
        request(addr, &format!("/?code=c&state={state}")).await;
        assert_eq!(done.await.unwrap().unwrap_err(), "AADSTS70008: expired.");
    }

    #[test]
    fn tenants_are_checked() {
        assert!(SignIn::start(Some("../evil"), None, None).is_err());
    }
}
