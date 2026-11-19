//! The account at the provider this build ships with: the balance in the status
//! line, `/balance` and `/topup`.
//!
//! All three read the balance from the gateway with the signed-in key. `/topup` also
//! shows (and opens) the link where balance is added; paying happens there, so
//! this side never handles money.

use super::ChatWidget;
use crate::app_event::AppEvent;
use crate::history_cell;
use crate::legacy_core::config::Config;
use codex_house::Credits;
use codex_model_provider::create_model_provider_from_local_config;
use codex_model_provider::prepare_provider_request;
use codex_model_provider_info::ModelProviderInfo;
use http::HeaderMap;
use ratatui::style::Stylize;
use ratatui::text::Line;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

const NOT_HOUSE_PROVIDER: &str =
    "This command works with the built-in provider only. The current session uses another one.";

/// Reads the balance with the credentials this machine is signed in with.
async fn fetch(config: &Config, provider: ModelProviderInfo) -> Result<Credits, String> {
    let provider = create_model_provider_from_local_config(provider, config)
        .await
        .map_err(|err| format!("Could not load your sign-in: {err}"))?;
    let (_, resolved_auth) =
        prepare_provider_request(provider.as_ref(), provider.info().auth.is_none(), |_| {
            provider.request_provider_and_auth(/*scope*/ None)
        })
        .await
        .map_err(|err| format!("Could not load your sign-in: {err}"))?;
    let headers = resolved_auth
        .auth
        .apply_auth_headers(HeaderMap::new())
        .await
        .map_err(|err| format!("Could not load your sign-in: {err}"))?;
    codex_house::fetch_credits(&codex_house::default_client(), headers)
        .await
        .map_err(|err| err.to_string())
}

/// Why the balance was asked for, which decides what is shown when it arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HouseAccountRequest {
    /// Keep the status line current. Says nothing, also when it fails.
    StatusLine,
    /// `/balance`
    Balance,
    /// `/topup`
    Topup,
}

/// The balance as last read, for the status line. One account per process, whatever
/// the number of open threads, so this is shared rather than kept per widget.
static LAST_BALANCE: Mutex<Option<String>> = Mutex::new(None);

/// The balance to show in the status line, once it has been read.
pub(crate) fn status_line_balance() -> Option<String> {
    LAST_BALANCE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Whether the session in this process runs on our provider. Set when a session starts.
static HOUSE_SESSION: AtomicBool = AtomicBool::new(false);

/// Whether commands that only work with OpenAI's own services should be left out.
pub(crate) fn session_uses_house_provider() -> bool {
    HOUSE_SESSION.load(Ordering::Relaxed)
}

fn remember_balance(credits: &Credits) {
    *LAST_BALANCE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some(codex_house::format_usd(credits.available));
}

impl ChatWidget {
    fn house_provider(&self) -> Option<ModelProviderInfo> {
        self.config
            .model_providers
            .get(&self.config.model_provider_id)
            .or(Some(&self.config.model_provider))
            .filter(|provider| provider.is_house())
            .cloned()
    }

    /// Starts reading the balance; the answer arrives as [`AppEvent::HouseAccountLoaded`].
    pub(crate) fn request_house_account(&mut self, request: HouseAccountRequest) {
        let provider = self.house_provider();
        if request == HouseAccountRequest::StatusLine {
            // Asked at the start of every session, so this is where the session's provider is known.
            HOUSE_SESSION.store(provider.is_some(), Ordering::Relaxed);
        }
        let Some(provider) = provider else {
            if request != HouseAccountRequest::StatusLine {
                self.add_error_message(NOT_HOUSE_PROVIDER.to_string());
            }
            return;
        };
        let config = self.config.clone();
        let tx = self.app_event_tx.clone();
        tokio::spawn(async move {
            let result = fetch(&config, provider).await;
            tx.send(AppEvent::HouseAccountLoaded { result, request });
        });
    }

    pub(crate) fn on_house_account_loaded(
        &mut self,
        result: Result<Credits, String>,
        request: HouseAccountRequest,
    ) {
        let credits = match result {
            Ok(credits) => credits,
            Err(message) => {
                if request != HouseAccountRequest::StatusLine {
                    self.add_error_message(message);
                }
                return;
            }
        };
        remember_balance(&credits);
        self.refresh_status_line();
        let balance = codex_house::describe_credits(&credits);
        match request {
            HouseAccountRequest::StatusLine => {}
            HouseAccountRequest::Balance => {
                self.add_info_message(balance, Some("Use /topup to add balance.".to_string()));
            }
            HouseAccountRequest::Topup => {
                let Some(url) = credits.topup_url else {
                    self.add_info_message(balance, /*hint*/ None);
                    self.add_error_message("The server did not say where to top up.".to_string());
                    return;
                };
                self.add_to_history(history_cell::WebHyperlinkHistoryCell::new(vec![
                    Line::from(vec!["• ".dim(), balance.into()]),
                    Line::from(vec![
                        "  Top up here: ".into(),
                        url.clone().fg(crate::style::accent_color()).underlined(),
                    ]),
                    Line::from(
                        "  The new balance is available as soon as the payment goes through."
                            .dim(),
                    ),
                ]));
                tokio::spawn(async move {
                    codex_house::open_in_browser(&url).await;
                });
            }
        }
    }
}
