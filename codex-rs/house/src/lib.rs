//! Client for the parts of our gateway that are not the model API: the account's
//! balance, where to top it up, and signing in.
//!
//! Signing in works like a device login. The gateway hands out a code and a link
//! that opens its Telegram bot with that code. Once the user confirms there, the
//! gateway gives the waiting client a new API key, which is stored exactly like a
//! pasted one (see `codex_login::login_with_api_key`).

use std::fmt;
use std::time::Duration;
use std::time::Instant;

use codex_http_client::HttpClient;
use codex_login::CodexAuth;
use codex_model_provider_info::ModelProviderInfo;
pub use codex_model_provider_info::HOUSE_PROVIDER_NAME;
pub use codex_model_provider_info::PRODUCT_NAME;
pub use codex_model_provider_info::upstream_defaults;
use codex_model_provider_info::house_url;
use http::HeaderMap;
use serde::Deserialize;
use serde::de::DeserializeOwned;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// A failure talking to the gateway, already worded for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HouseError(pub String);

impl fmt::Display for HouseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HouseError {}

/// The account behind an API key, in US dollars.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Credits {
    /// Paid balance, including what running requests are holding.
    pub balance: f64,
    /// What can be spent right now.
    pub available: f64,
    /// What is left of this key's own spending cap, when it has one.
    #[serde(default)]
    pub key_limit: Option<f64>,
    /// What this key has spent so far.
    #[serde(default)]
    pub key_spent: f64,
    /// Where to add balance. Absent when the gateway cannot build the link.
    #[serde(default)]
    pub topup_url: Option<String>,
}

/// A sign-in the gateway is holding open for us.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LoginStart {
    /// Our secret for collecting the key. Never shown.
    pub device_code: String,
    /// What the user compares with the code the bot shows.
    pub user_code: String,
    /// Opens the bot with the code filled in.
    pub verification_url: String,
    /// Seconds until the gateway forgets this sign-in.
    pub expires_in: u64,
    /// Seconds to wait between polls.
    pub interval: u64,
}

#[derive(Deserialize)]
struct PollResponse {
    status: String,
    #[serde(default)]
    api_key: Option<String>,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Deserialize)]
struct ErrorDetail {
    message: String,
}

/// An HTTP client with this program's usual headers and proxy handling.
pub fn default_client() -> HttpClient {
    codex_login::default_client::create_client()
}

/// Reads a JSON answer, turning an error status into the gateway's own message.
async fn read_json<T: DeserializeOwned>(
    request: codex_http_client::RequestBuilder,
    what: &str,
) -> Result<T, HouseError> {
    let response = request
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(|err| HouseError(format!("Could not reach the server to {what}: {err}")))?;
    let status = response.status();
    let body = response
        .text()
        .await
        .map_err(|err| HouseError(format!("Could not read the server's answer: {err}")))?;
    if !status.is_success() {
        let message = serde_json::from_str::<ErrorBody>(&body)
            .map(|body| body.error.message)
            .unwrap_or_else(|_| format!("the server answered {status}"));
        return Err(HouseError(format!("Could not {what}: {message}")));
    }
    serde_json::from_str(&body)
        .map_err(|err| HouseError(format!("Could not {what}: unexpected answer ({err})")))
}

/// The balance of the account that `auth_headers` (an `Authorization` header) belongs to.
pub async fn fetch_credits(
    client: &HttpClient,
    auth_headers: HeaderMap,
) -> Result<Credits, HouseError> {
    read_json(
        client.get(house_url("credits")).headers(auth_headers),
        "read your balance",
    )
    .await
}

/// Like [`fetch_credits`], for a caller that holds the key itself.
pub async fn fetch_credits_with_key(
    client: &HttpClient,
    api_key: &str,
) -> Result<Credits, HouseError> {
    read_json(
        client.get(house_url("credits")).bearer_auth(api_key),
        "read your balance",
    )
    .await
}

/// Asks the gateway to open a sign-in.
pub async fn start_login(client: &HttpClient) -> Result<LoginStart, HouseError> {
    read_json(client.post(house_url("cli/login")), "start the sign-in").await
}

/// Waits until the user confirms in the bot, then returns the new API key.
pub async fn wait_for_login(client: &HttpClient, login: &LoginStart) -> Result<String, HouseError> {
    let deadline = Instant::now() + Duration::from_secs(login.expires_in);
    let interval = Duration::from_secs(login.interval.clamp(1, 30));
    let body = serde_json::json!({ "device_code": login.device_code });
    loop {
        tokio::time::sleep(interval).await;
        let poll: PollResponse = read_json(
            client.post(house_url("cli/login/poll")).json(&body),
            "finish the sign-in",
        )
        .await?;
        match (poll.status.as_str(), poll.api_key) {
            ("approved", Some(key)) => return Ok(key),
            ("pending", _) if Instant::now() < deadline => {}
            _ => {
                return Err(HouseError(
                    "The sign-in expired before it was confirmed. Please try again.".to_string(),
                ));
            }
        }
    }
}

/// Opens `url` in the user's browser when this looks like a desktop session.
/// Returns whether a browser was started; the caller always prints the link too.
pub async fn open_in_browser(url: &str) -> bool {
    // Over SSH, or on Linux without a display, "opening a browser" at best does
    // nothing and at worst starts a text browser inside the terminal.
    let remote = std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some();
    let headless = cfg!(all(unix, not(target_os = "macos")))
        && std::env::var_os("DISPLAY").is_none()
        && std::env::var_os("WAYLAND_DISPLAY").is_none();
    if remote || headless {
        return false;
    }
    let url = url.to_string();
    tokio::task::spawn_blocking(move || webbrowser::open(&url).is_ok())
        .await
        .unwrap_or(false)
}

/// Revokes `api_key` on the gateway, so a key removed from this machine stops working everywhere.
pub async fn revoke_key(client: &HttpClient, api_key: &str) -> Result<(), HouseError> {
    let _: serde_json::Value = read_json(
        client.post(house_url("cli/logout")).bearer_auth(api_key),
        "sign out on the server",
    )
    .await?;
    Ok(())
}

/// On logout: revokes the stored key when `provider` is ours. Any other provider's
/// key is left alone and never sent to our gateway. Failing to reach the gateway
/// must not stop the local logout, so problems are only logged.
pub async fn revoke_stored_key(provider: &ModelProviderInfo, auth: Option<&CodexAuth>) {
    let Some(auth) = auth.filter(|auth| provider.is_house() && auth.is_api_key_auth()) else {
        return;
    };
    let Ok(api_key) = auth.get_token() else {
        return;
    };
    if let Err(err) = revoke_key(&default_client(), &api_key).await {
        tracing::warn!("could not revoke the key on the server during logout: {err}");
    }
}

/// `12.3456` → `$12.35`; small amounts keep four decimals so they don't read as zero.
pub fn format_usd(amount: f64) -> String {
    if amount.abs() < 1.0 {
        format!("${amount:.4}")
    } else {
        format!("${amount:.2}")
    }
}

/// The balance in one line, as `/balance` shows it.
pub fn describe_credits(credits: &Credits) -> String {
    let mut text = format!("Balance: {}", format_usd(credits.available));
    if credits.balance - credits.available > 0.000_05 {
        text.push_str(&format!(
            " ({} more is held by requests in progress)",
            format_usd(credits.balance - credits.available)
        ));
    }
    if let Some(left) = credits.key_limit {
        text.push_str(&format!(
            " · this key can spend {} more",
            format_usd(left)
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn reads_the_gateway_credits_answer() {
        let credits: Credits = serde_json::from_str(
            r#"{"object":"credits","balance":12.5,"reserved":0.5,"available":12.0,
                "key_limit":null,"key_spent":3.25,"unit":"usd","updated_at":1,
                "topup_url":"https://t.me/some_bot?start=topup"}"#,
        )
        .expect("credits should parse");
        assert_eq!(
            credits,
            Credits {
                balance: 12.5,
                available: 12.0,
                key_limit: None,
                key_spent: 3.25,
                topup_url: Some("https://t.me/some_bot?start=topup".to_string()),
            }
        );
        assert_eq!(
            describe_credits(&credits),
            "Balance: $12.00 ($0.5000 more is held by requests in progress)"
        );
    }

    #[test]
    fn describes_a_capped_key_and_small_amounts() {
        let credits = Credits {
            balance: 0.0421,
            available: 0.0421,
            key_limit: Some(4.5),
            key_spent: 0.5,
            topup_url: None,
        };
        assert_eq!(
            describe_credits(&credits),
            "Balance: $0.0421 · this key can spend $4.50 more"
        );
    }
}
