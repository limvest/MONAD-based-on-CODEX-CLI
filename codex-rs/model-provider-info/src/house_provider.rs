//! The provider this build ships with and uses by default: our own gateway, which
//! serves the Responses API, a Codex-format model catalog, balance and sign-in.
//!
//! Everything that names the service lives in this file, so rebranding or moving
//! the service is a change here and nowhere else.

use crate::ModelProviderInfo;
use crate::OPENAI_PROVIDER_ID;
use crate::WireApi;

/// What the product is called on screen.
pub const PRODUCT_NAME: &str = "MONAD";
/// Provider id, as written in `config.toml` (`model_provider = "..."`) and in saved sessions.
pub const HOUSE_PROVIDER_ID: &str = "monad";
/// Display name. Must differ from the names upstream gives special treatment ("OpenAI", ...).
pub const HOUSE_PROVIDER_NAME: &str = PRODUCT_NAME;
/// Set (to anything) to get upstream's defaults instead of this build's: OpenAI as
/// the provider, analytics and feedback uploads on.
///
/// The test suite inherited from upstream is written against those defaults, so it
/// runs with this set (`.cargo/config.toml`). That keeps the suite meaningful when
/// upstream changes are merged in. An installed binary never has it set.
pub const UPSTREAM_DEFAULTS_ENV: &str = "CODEX_UPSTREAM_DEFAULTS";

/// Whether to behave like upstream where this build's defaults differ.
pub fn upstream_defaults() -> bool {
    std::env::var_os(UPSTREAM_DEFAULTS_ENV).is_some_and(|value| !value.is_empty())
}

/// The product's name inside a sentence ("Ask MONAD to ..."). Upstream's name when the
/// inherited tests run, since their snapshots spell it out.
pub fn product_name() -> &'static str {
    if upstream_defaults() { "Codex" } else { PRODUCT_NAME }
}

/// The product's name as a title, as on the header of a new session.
pub fn product_title() -> &'static str {
    if upstream_defaults() { "OpenAI Codex" } else { PRODUCT_NAME }
}

/// The provider used when `config.toml` names none.
pub fn default_provider_id() -> &'static str {
    if upstream_defaults() {
        OPENAI_PROVIDER_ID
    } else {
        HOUSE_PROVIDER_ID
    }
}

/// Overrides the gateway address at run time, for staging and local testing.
pub const HOUSE_BASE_URL_ENV: &str = "MONAD_BASE_URL";
/// The gateway address baked into the binary. Set `MONAD_DEFAULT_BASE_URL` when
/// building a release; without it the binary talks to a gateway on this machine.
pub const HOUSE_DEFAULT_BASE_URL: &str = match option_env!("MONAD_DEFAULT_BASE_URL") {
    Some(url) => url,
    None => "http://localhost:8080/v1",
};

/// The gateway's OpenAI-style base URL (ends in `/v1`), without a trailing slash.
pub fn house_base_url() -> String {
    let url = std::env::var(HOUSE_BASE_URL_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| HOUSE_DEFAULT_BASE_URL.to_string());
    url.trim().trim_end_matches('/').to_string()
}

/// `{base}/{path}` on the gateway, e.g. `house_url("credits")`.
pub fn house_url(path: &str) -> String {
    format!("{}/{}", house_base_url(), path.trim_start_matches('/'))
}

impl ModelProviderInfo {
    /// Our gateway. The key comes from the login store (`auth.json` or the keyring),
    /// which is why `requires_openai_auth` is set: that flag is what routes a
    /// provider through the stored credential and the sign-in check.
    pub fn create_house_provider() -> ModelProviderInfo {
        ModelProviderInfo {
            name: HOUSE_PROVIDER_NAME.into(),
            base_url: Some(house_base_url()),
            // The model picker lists what the gateway sells, with its prices.
            model_catalog_url: Some(house_url("codex/models").into()),
            wire_api: WireApi::Responses,
            requires_openai_auth: true,
            supports_websockets: false,
            supports_standalone_web_search: false,
            include_internal_metadata: false,
            ..Default::default()
        }
    }

    /// Whether this is the provider the build ships with.
    pub fn is_house(&self) -> bool {
        self.name == HOUSE_PROVIDER_NAME
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::built_in_model_providers;
    use pretty_assertions::assert_eq;

    #[test]
    fn house_provider_is_built_in_and_the_default() {
        let providers = built_in_model_providers(/*openai_base_url*/ None);
        // Tests run with upstream's defaults switched on; an installed binary does not.
        let expected_default = if upstream_defaults() {
            OPENAI_PROVIDER_ID
        } else {
            HOUSE_PROVIDER_ID
        };
        assert_eq!(default_provider_id(), expected_default);
        assert!(providers.contains_key(default_provider_id()));
        let house = providers
            .get(HOUSE_PROVIDER_ID)
            .expect("our provider must be built in");
        assert_eq!(house, &ModelProviderInfo::create_house_provider());
        assert!(house.is_house());
        // Upstream switches on these names; ours must never match them.
        assert!(!house.is_openai() && !house.is_amazon_bedrock() && !house.is_gcp());
        assert!(!house.supports_codex_backend_routes());
    }

    #[test]
    fn house_provider_reads_the_key_from_the_login_store() {
        let house = ModelProviderInfo::create_house_provider();
        // This combination is what sends the stored API key as a bearer token.
        assert!(house.requires_openai_auth);
        assert_eq!(house.env_key, None);
        assert_eq!(house.experimental_bearer_token, None);
        assert_eq!(house.auth, None);
        assert_eq!(house.wire_api, WireApi::Responses);
    }

    #[test]
    fn catalog_lives_under_the_base_url() {
        let house = ModelProviderInfo::create_house_provider();
        let base_url = house.base_url.clone().expect("base_url is always set");
        assert!(!base_url.ends_with('/'));
        assert_eq!(
            house.model_catalog_url,
            Some(format!("{base_url}/codex/models").into())
        );
        assert_eq!(house_url("/credits"), format!("{base_url}/credits"));
    }
}
