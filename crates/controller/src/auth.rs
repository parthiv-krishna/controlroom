//! Who may use the controller: identities, the allow-list, admins, and login sessions.
//!
//! The web shell authenticates (OIDC or the dev token) and hands the controller an
//! [`Identity`]; [`AuthPolicy::resolve`] admits it or not and maps it to an owner: the user,
//! by their subject. A login session ([`crate::Controller::create_login`]) stores the mode,
//! subject and groups, so the allow-list and the roles are re-checked on every request and a
//! session made under another auth mode is never accepted.
//!
//! **Roles.** The allow-list (`allowed_subjects`, `allowed_groups`) admits users; admins
//! (`admin_subjects`, `admin_groups`) are users with Settings › Models and every agent without
//! an access list, and being one admits a user too. The dev-token identity is one admin. Which
//! agents a user may use is the agents' `access` (`crate::hub::Viewer`).

use controlroom_protocol::UnixMillis;
use controlroom_protocol::ids::DeviceId;
use controlroom_protocol::ui::{AuthMode, UserInfo};
use data_encoding::{BASE64URL_NOPAD, HEXLOWER};
use sha2::{Digest, Sha256};

use crate::config::Services;
use crate::store::{AuthSessionRow, OwnerId, StoreError};

/// The subject of dev-token logins.
pub const DEV_SUBJECT: &str = "dev";

/// An authenticated principal, as established by the web shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Identity {
    /// A verified OIDC login.
    Oidc {
        /// The `sub` claim.
        subject: String,
        /// The groups claim.
        groups: Vec<String>,
        /// The display name, if supplied.
        name: Option<String>,
        /// The email, if supplied.
        email: Option<String>,
    },
    /// The development token (loopback only).
    DevToken,
}

/// Who may sign in, and who is an admin.
#[derive(Debug, Clone)]
pub struct AuthPolicy {
    /// The deployment's auth mode; identities and sessions of another mode are refused.
    pub mode: AuthMode,
    /// OIDC subjects that may sign in.
    pub allowed_subjects: Vec<String>,
    /// OIDC groups whose members may sign in.
    pub allowed_groups: Vec<String>,
    /// OIDC subjects that are admins (and may sign in).
    pub admin_subjects: Vec<String>,
    /// OIDC groups whose members are admins (and may sign in).
    pub admin_groups: Vec<String>,
}

/// An admitted identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    /// Whose data it may access: the user, by subject.
    pub owner: OwnerId,
    /// How it signed in.
    pub mode: AuthMode,
    /// The OIDC subject or [`DEV_SUBJECT`].
    pub subject: String,
    /// The OIDC groups (as of the sign-in).
    pub groups: Vec<String>,
    /// Display name.
    pub name: Option<String>,
    /// Email.
    pub email: Option<String>,
    /// An admin (as the policy says now).
    pub admin: bool,
}

impl Principal {
    /// The `hello` user.
    pub fn user_info(&self) -> UserInfo {
        UserInfo {
            id: self.subject.clone(),
            name: self.name.clone(),
            email: self.email.clone(),
            admin: self.admin,
        }
    }

    /// Who did something, for the log: the subject, and the name if there is one.
    pub(crate) fn user(&self) -> String {
        match &self.name {
            Some(name) => format!("{} ({name})", self.subject),
            None => self.subject.clone(),
        }
    }

    fn from_session(row: &AuthSessionRow, policy: &AuthPolicy) -> Self {
        Self {
            owner: row.owner.clone(),
            mode: row.mode,
            subject: row.subject.clone(),
            groups: row.groups.clone(),
            name: row.name.clone(),
            email: row.email.clone(),
            admin: policy.is_admin(row.mode, &row.subject, &row.groups),
        }
    }
}

/// Why a request isn't authenticated.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// No live login session for the token.
    #[error("not signed in")]
    NoSession,
    /// The identity or session uses another auth mode than the deployment.
    #[error("signed in with another authentication mode")]
    WrongMode,
    /// The allow-list doesn't admit the subject (anymore).
    #[error("{0} is not allowed to sign in")]
    NotAllowed(String),
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl AuthPolicy {
    /// Whether the policy admits `subject` with `groups` under `mode`: a user or an admin.
    pub fn admits(&self, mode: AuthMode, subject: &str, groups: &[String]) -> bool {
        if mode != self.mode {
            return false;
        }
        match mode {
            AuthMode::DevToken => subject == DEV_SUBJECT,
            AuthMode::Oidc => {
                listed(
                    &self.allowed_subjects,
                    &self.allowed_groups,
                    subject,
                    groups,
                ) || self.is_admin(mode, subject, groups)
            }
            AuthMode::Unknown => false,
        }
    }

    /// Whether `subject` with `groups` is an admin under `mode` (the dev-token identity is).
    pub fn is_admin(&self, mode: AuthMode, subject: &str, groups: &[String]) -> bool {
        mode == self.mode
            && match mode {
                AuthMode::DevToken => subject == DEV_SUBJECT,
                AuthMode::Oidc => listed(&self.admin_subjects, &self.admin_groups, subject, groups),
                AuthMode::Unknown => false,
            }
    }

    /// Admits `identity` or says why not.
    pub fn resolve(&self, identity: &Identity) -> Result<Principal, AuthError> {
        let (mode, subject, groups, name, email) = match identity {
            Identity::Oidc {
                subject,
                groups,
                name,
                email,
            } => (
                AuthMode::Oidc,
                subject.clone(),
                groups.clone(),
                name.clone(),
                email.clone(),
            ),
            Identity::DevToken => (
                AuthMode::DevToken,
                DEV_SUBJECT.into(),
                Vec::new(),
                None,
                None,
            ),
        };
        let principal = Principal {
            owner: OwnerId::new(&subject),
            admin: self.is_admin(mode, &subject, &groups),
            mode,
            subject,
            groups,
            name,
            email,
        };
        self.check(&principal)?;
        Ok(principal)
    }

    /// Re-checks an admitted principal against the current policy.
    pub(crate) fn check(&self, p: &Principal) -> Result<(), AuthError> {
        if p.mode != self.mode {
            return Err(AuthError::WrongMode);
        }
        if !self.admits(p.mode, &p.subject, &p.groups) {
            return Err(AuthError::NotAllowed(p.subject.clone()));
        }
        Ok(())
    }

    /// The principal of a stored login session, checked against the current policy.
    pub(crate) fn session_principal(&self, row: &AuthSessionRow) -> Result<Principal, AuthError> {
        let principal = Principal::from_session(row, self);
        self.check(&principal)?;
        Ok(principal)
    }
}

/// Whether `subject` or one of `groups` is listed.
fn listed(subjects: &[String], listed_groups: &[String], subject: &str, groups: &[String]) -> bool {
    subjects.iter().any(|s| s == subject) || groups.iter().any(|g| listed_groups.contains(g))
}

/// Re-checks an open connection: its login session (when it has one; `principal` otherwise) is
/// still live, and the allow-list still admits it.
pub(crate) fn reauthorize(
    services: &Services,
    token_hash: Option<&str>,
    principal: &Principal,
) -> Result<(), AuthError> {
    match token_hash {
        Some(hash) => {
            let row = services
                .store
                .auth_sessions()
                .get(hash, UnixMillis::now())?
                .ok_or(AuthError::NoSession)?;
            services.auth.session_principal(&row).map(drop)
        }
        None => services.auth.check(principal),
    }
}

/// A new login session's secrets, for the cookie and CSRF header.
#[derive(Debug, Clone)]
pub struct NewLogin {
    /// The cookie value. Only its hash is stored.
    pub token: String,
    /// The CSRF token for non-WebSocket POSTs.
    pub csrf_token: String,
    /// When it expires unless used.
    pub expires_at: UnixMillis,
}

/// An authenticated request.
#[derive(Debug, Clone)]
pub struct Authenticated {
    /// Who.
    pub principal: Principal,
    /// The login session's token hash (identifies it for revocation).
    pub token_hash: String,
    /// The login session's CSRF token.
    pub csrf_token: String,
    /// The browser the session belongs to, once known.
    pub device_id: Option<DeviceId>,
}

/// A random URL-safe token with 256 bits of entropy.
pub(crate) fn random_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the OS random number generator works");
    BASE64URL_NOPAD.encode(&bytes)
}

/// The stored form of a cookie token.
pub fn token_hash(token: &str) -> String {
    HEXLOWER.encode(&Sha256::digest(token.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(mode: AuthMode) -> AuthPolicy {
        AuthPolicy {
            mode,
            allowed_subjects: vec!["alice".into()],
            allowed_groups: vec!["staff".into()],
            admin_subjects: vec!["carol".into()],
            admin_groups: vec!["admins".into()],
        }
    }

    fn oidc(subject: &str, groups: &[&str]) -> Identity {
        Identity::Oidc {
            subject: subject.into(),
            groups: groups.iter().map(|g| g.to_string()).collect(),
            name: None,
            email: None,
        }
    }

    #[test]
    fn the_allow_list_and_mode_decide() {
        let p = policy(AuthMode::Oidc);
        assert!(p.resolve(&oidc("alice", &[])).is_ok());
        assert!(p.resolve(&oidc("bob", &["staff"])).is_ok());
        assert!(matches!(
            p.resolve(&oidc("bob", &["guests"])),
            Err(AuthError::NotAllowed(_))
        ));
        assert!(matches!(
            p.resolve(&Identity::DevToken),
            Err(AuthError::WrongMode)
        ));
        let dev = policy(AuthMode::DevToken);
        assert_eq!(
            dev.resolve(&Identity::DevToken).unwrap().subject,
            DEV_SUBJECT
        );
        assert!(dev.resolve(&oidc("alice", &[])).is_err());
        // A principal admitted earlier fails once the list changes.
        let alice = p.resolve(&oidc("alice", &[])).unwrap();
        let mut narrowed = p.clone();
        narrowed.allowed_subjects.clear();
        assert!(narrowed.check(&alice).is_err());
    }

    #[test]
    fn admins_sign_in_and_are_told_apart_from_users() {
        let p = policy(AuthMode::Oidc);
        let alice = p.resolve(&oidc("alice", &["staff"])).unwrap();
        assert_eq!((alice.owner.as_str(), alice.admin), ("alice", false));
        assert!(!alice.user_info().admin);
        // An admin needs no other listing to sign in, by subject or by group.
        assert!(p.resolve(&oidc("carol", &[])).unwrap().admin);
        let dave = p.resolve(&oidc("dave", &["admins"])).unwrap();
        assert!(dave.admin && dave.user_info().admin);
        assert_eq!(dave.owner, OwnerId::new("dave"));
        // The dev-token identity is one admin.
        let dev = policy(AuthMode::DevToken)
            .resolve(&Identity::DevToken)
            .unwrap();
        assert!(dev.admin);
        assert_eq!(dev.owner, OwnerId::new(DEV_SUBJECT));
    }

    #[test]
    fn tokens_are_random_and_hashed() {
        let (a, b) = (random_token(), random_token());
        assert_ne!(a, b);
        assert_eq!(a.len(), 43);
        assert_eq!(token_hash(&a).len(), 64);
        assert_ne!(token_hash(&a), token_hash(&b));
    }
}
