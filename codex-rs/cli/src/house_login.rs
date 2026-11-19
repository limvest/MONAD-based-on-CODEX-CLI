//! Signing in to the provider this build ships with (see `codex_house`).
//!
//! The user confirms in the service's Telegram bot and the key arrives here on its
//! own, so there is nothing to copy. It is stored like any API key, which means
//! `login --with-api-key`, `login status` and `logout` keep working unchanged.

use codex_core::config::Config;
use codex_house::HOUSE_PROVIDER_NAME;
use codex_house::LoginStart;
use codex_login::login_with_api_key;
use codex_protocol::config_types::ForcedLoginMethod;
use codex_utils_cli::CliConfigOverrides;
use std::io::IsTerminal;

fn print_instructions(login: &LoginStart, browser_opened: bool) {
    let open = if browser_opened {
        "A browser window is opening. If it doesn't, open this link:"
    } else {
        "Open this link (on this device or your phone):"
    };
    eprintln!("Sign in to {HOUSE_PROVIDER_NAME} with Telegram\n");
    eprintln!("  1. {open}\n     {}\n", login.verification_url);
    eprintln!(
        "  2. Check that the bot shows this code:  {}\n",
        login.user_code
    );
    eprintln!("  3. Confirm there.\n");
    eprintln!("Waiting for you to confirm… (Ctrl-C to cancel)");
}

/// Runs the sign-in and stores the key. On success, returns a line about the account.
pub async fn sign_in(config: &Config) -> Result<String, String> {
    if !config
        .auth_config()
        .is_login_method_allowed(ForcedLoginMethod::Api)
    {
        return Err("API key login is disabled by this machine's configuration.".to_string());
    }
    let client = codex_house::default_client();
    let login = codex_house::start_login(&client)
        .await
        .map_err(|err| err.to_string())?;
    let browser_opened = codex_house::open_in_browser(&login.verification_url).await;
    print_instructions(&login, browser_opened);

    let api_key = codex_house::wait_for_login(&client, &login)
        .await
        .map_err(|err| err.to_string())?;
    login_with_api_key(
        &config.codex_home,
        &api_key,
        config.cli_auth_credentials_store_mode,
        config.auth_keyring_backend_kind(),
    )
    .map_err(|err| format!("Signed in, but the key could not be saved: {err}"))?;

    // The balance is a courtesy; signing in has already succeeded.
    Ok(
        match codex_house::fetch_credits_with_key(&client, &api_key).await {
            Ok(credits) if credits.available <= 0.0 => match &credits.topup_url {
                Some(url) => format!("Signed in. Your balance is empty. Top up here: {url}"),
                None => "Signed in. Your balance is empty.".to_string(),
            },
            Ok(credits) => format!("Signed in. {}", codex_house::describe_credits(&credits)),
            Err(_) => "Signed in.".to_string(),
        },
    )
}

/// `login` with no flags, when the configured provider is ours.
pub async fn run_house_login(config: Config) -> ! {
    match sign_in(&config).await {
        Ok(message) => {
            eprintln!("\n{message}");
            std::process::exit(0);
        }
        Err(message) => {
            eprintln!("\n{message}");
            std::process::exit(1);
        }
    }
}

/// Before the interactive UI starts: if our provider is selected and nobody is
/// signed in, sign in first. Anything unexpected is left for the UI to report.
pub async fn ensure_signed_in(cli_config_overrides: &CliConfigOverrides) -> Result<(), String> {
    if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        return Ok(());
    }
    let Ok(cli_overrides) = cli_config_overrides.parse_overrides() else {
        return Ok(());
    };
    let Ok(config) = Config::load_with_cli_overrides(cli_overrides).await else {
        return Ok(());
    };
    if !config.model_provider.is_house() {
        return Ok(());
    }
    let signed_in = config
        .auth_config()
        .load_auth(/*enable_codex_api_key_env*/ false)
        .await;
    if !matches!(signed_in, Ok(None)) {
        return Ok(());
    }
    let message = sign_in(&config).await?;
    eprintln!("\n{message}\n");
    Ok(())
}
