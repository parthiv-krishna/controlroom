//! The models API: controller ↔ `controlroom-accounts`, over the accounts service's models socket
//! (line-delimited JSON-RPC 2.0, no `hello`: both run on the host and ship together).
//!
//! The UI's `models.*` methods pass through to it unchanged, except that the controller puts the
//! agent's catalog into [`ModelsState::models`] (the agent's own pi lists the models; see
//! [`crate::agentd::ModelsCatalog`]). `models.configuration` is the controller's own: what an
//! agent's pi gets for the accounts it declares, pushed to the agent as `models.configure`.
//!
//! The credentials socket the egress processes use is another interface of the same service,
//! with its own messages (`controlroom_credentials::credentials_socket`).

mod models;

pub use models::*;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::agentd::ModelsConfigureParams;
use crate::jsonrpc::NoParams;

/// Params of `models.configuration`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ModelsConfigurationParams {
    /// The accounts the agent declares (`models.accounts` in its Nix file, from the manifest).
    pub accounts: Vec<String>,
}

/// Marker types for every models API method; see [`crate::jsonrpc::Method`].
pub mod methods {
    use super::*;

    rpc_methods! {
        /// A typed models API request.
        pub enum AccountsRequest;

        /// Settings › Models: every provider, the models and the defaults.
        ModelsList = "models.list" (NoParams) -> ModelsState;
        /// Add or replace a provider's API key.
        ModelsSetKey = "models.set_key" (ModelsSetKeyParams) -> ModelsState;
        /// Add or edit a custom gateway.
        ModelsSetGateway = "models.set_gateway" (ModelsSetGatewayParams) -> ModelsState;
        /// Remove a provider's API key, or a gateway.
        ModelsRemove = "models.remove" (ModelsProviderParams) -> ModelsState;
        /// Sign out of a subscription.
        ModelsSignOut = "models.sign_out" (ModelsProviderParams) -> ModelsState;
        /// Test a provider with one cheap request, through its route and its credential.
        ModelsTest = "models.test" (ModelsProviderParams) -> ModelsState;
        /// Set the defaults of new sessions.
        ModelsSetDefaults = "models.set_defaults" (ModelsSetDefaultsParams) -> ModelsState;
        /// Start signing in to a subscription.
        ModelsLoginStart = "models.login_start" (LoginStartParams) -> LoginState;
        /// Answer a sign-in step.
        ModelsLoginInput = "models.login_input" (LoginInputParams) -> LoginState;
        /// Wait for a sign-in's next step.
        ModelsLoginWait = "models.login_wait" (LoginWaitParams) -> LoginState;
        /// Cancel a sign-in.
        ModelsLoginCancel = "models.login_cancel" (LoginCancelParams) -> LoginState;
        /// Add a named account to a provider.
        ModelsAddAccount = "models.add_account" (ModelsAddAccountParams) -> ModelsState;
        /// Rename an account.
        ModelsRenameAccount = "models.rename_account" (ModelsRenameAccountParams) -> ModelsState;
        /// The accounts of providers with several (cheap; for labeling models).
        ModelsAccountsList = "models.accounts" (NoParams) -> ModelsAccounts;
        /// What an agent's pi gets for the accounts it declares (no secrets): the controller
        /// pushes it to the agent as `models.configure`.
        ModelsConfiguration = "models.configuration" (ModelsConfigurationParams) -> ModelsConfigureParams;
    }
}

pub use methods::AccountsRequest;
