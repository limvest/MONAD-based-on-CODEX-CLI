//! `/balance` and `/topup`: the account at the provider this build ships with.
//!
//! Both read the balance from the gateway with the signed-in key. `/topup` also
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

impl ChatWidget {
    /// Starts reading the balance; the answer arrives as [`AppEvent::HouseAccountLoaded`].
    pub(crate) fn request_house_account(&mut self, open_topup: bool) {
        let provider = self
            .config
            .model_providers
            .get(&self.config.model_provider_id)
            .unwrap_or(&self.config.model_provider)
            .clone();
        if !provider.is_house() {
            self.add_error_message(NOT_HOUSE_PROVIDER.to_string());
            return;
        }
        let config = self.config.clone();
        let tx = self.app_event_tx.clone();
        tokio::spawn(async move {
            let result = fetch(&config, provider).await;
            tx.send(AppEvent::HouseAccountLoaded { result, open_topup });
        });
    }

    pub(crate) fn on_house_account_loaded(
        &mut self,
        result: Result<Credits, String>,
        open_topup: bool,
    ) {
        let credits = match result {
            Ok(credits) => credits,
            Err(message) => {
                self.add_error_message(message);
                return;
            }
        };
        let balance = codex_house::describe_credits(&credits);
        if !open_topup {
            self.add_info_message(balance, Some("Use /topup to add balance.".to_string()));
            return;
        }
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
            Line::from("  The new balance is available as soon as the payment goes through.".dim()),
        ]));
        tokio::spawn(async move {
            codex_house::open_in_browser(&url).await;
        });
    }
}
