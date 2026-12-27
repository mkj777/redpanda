use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};

pub type Result<T, E = AppError> = std::result::Result<T, E>;

/// Errors returned to the frontend. Each variant maps to a stable `code` so the UI can show a
/// localized message, plus the raw `message` for details.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("IMAP error: {0}")]
    Imap(String),
    #[error("SMTP error: {0}")]
    Smtp(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("authentication failed: {0}")]
    Auth(String),
    #[error("sign-in required")]
    AuthRequired,
    #[error("OAuth is not configured for {0}")]
    OAuthNotConfigured(String),
    /// Microsoft gave the app no access; in an organization its IT has to approve the app.
    #[error("the organization has not approved the app: {0}")]
    OrgConsent(String),
    /// A policy of the organization stops the sign-in, whatever the user agrees to.
    #[error("the organization blocks this sign-in: {0}")]
    OrgBlocked(String),
    #[error("the client ID was not accepted: {0}")]
    OAuthClient(String),
    /// The sign-in worked, but the mailbox does not let mail programs in.
    #[error("the mailbox does not allow IMAP: {0}")]
    ImapDisabled(String),
    /// Exchange Online refuses to send over SMTP for this mailbox or organization.
    #[error("the organization does not allow sending over SMTP: {0}")]
    SmtpDisabled(String),
    #[error("secret store error: {0}")]
    Secrets(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("this account has no archive folder")]
    NoArchiveFolder,
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Other(String),
}

impl AppError {
    pub fn code(&self) -> &'static str {
        match self {
            AppError::Db(_) => "db",
            AppError::Imap(_) => "imap",
            AppError::Smtp(_) => "smtp",
            AppError::Network(_) => "network",
            AppError::Auth(_) => "auth",
            AppError::AuthRequired => "auth_required",
            AppError::OAuthNotConfigured(_) => "oauth_not_configured",
            AppError::OrgConsent(_) => "org_consent",
            AppError::OrgBlocked(_) => "org_blocked",
            AppError::OAuthClient(_) => "oauth_client",
            AppError::ImapDisabled(_) => "imap_disabled",
            AppError::SmtpDisabled(_) => "smtp_disabled",
            AppError::Secrets(_) => "secrets",
            AppError::NotFound(_) => "not_found",
            AppError::NoArchiveFolder => "no_archive_folder",
            AppError::Cancelled => "cancelled",
            AppError::Invalid(_) => "invalid",
            AppError::Other(_) => "other",
        }
    }

    /// Errors after which a fresh connection is worth a retry.
    pub fn is_connection_error(&self) -> bool {
        matches!(self, AppError::Network(_) | AppError::Imap(_))
    }

    pub fn is_auth_error(&self) -> bool {
        matches!(self, AppError::Auth(_) | AppError::AuthRequired)
    }
}

impl Serialize for AppError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("AppError", 2)?;
        s.serialize_field("code", self.code())?;
        s.serialize_field("message", &self.to_string())?;
        s.end()
    }
}

/// What an answer from the server that could not be parsed is reported as. async-imap puts the
/// raw answer into its message, which can hold mail content, so it never goes further than this.
pub const UNREADABLE_ANSWER: &str = "the server's answer could not be read (during parsing)";

impl AppError {
    /// An answer the IMAP parser could not read. The connection is out of step afterwards, but
    /// the network is fine, and the same request fails again.
    pub fn is_unreadable_answer(&self) -> bool {
        matches!(self, AppError::Imap(m) if m == UNREADABLE_ANSWER)
    }
}

impl From<async_imap::error::Error> for AppError {
    fn from(e: async_imap::error::Error) -> Self {
        use async_imap::error::Error as E;
        match e {
            E::Io(io) if io.to_string().contains(" during parsing of ") => {
                AppError::Imap(UNREADABLE_ANSWER.into())
            }
            E::Io(io) => AppError::Network(io.to_string()),
            E::ConnectionLost => AppError::Network("connection lost".into()),
            other => AppError::Imap(other.to_string()),
        }
    }
}

impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        AppError::Network(e.to_string())
    }
}

impl From<reqwest::Error> for AppError {
    fn from(e: reqwest::Error) -> Self {
        AppError::Network(e.to_string())
    }
}

impl From<serde_json::Error> for AppError {
    fn from(e: serde_json::Error) -> Self {
        AppError::Other(e.to_string())
    }
}

/// Exchange Online answers with 5.7.139 when a policy stops the login, mostly because authenticated
/// SMTP is switched off for the tenant or the mailbox. A bad or expired token gets 5.7.3 instead.
fn smtp_disabled(msg: &str) -> bool {
    msg.contains("5.7.139") && !msg.contains("credentials were incorrect")
}

impl From<lettre::transport::smtp::Error> for AppError {
    fn from(e: lettre::transport::smtp::Error) -> Self {
        let msg = e.to_string();
        if e.is_permanent() && smtp_disabled(&msg) {
            AppError::SmtpDisabled(msg)
        } else if e.is_permanent() && msg.contains("535") {
            AppError::Auth(msg)
        } else {
            AppError::Smtp(msg)
        }
    }
}

impl From<lettre::error::Error> for AppError {
    fn from(e: lettre::error::Error) -> Self {
        AppError::Invalid(e.to_string())
    }
}

impl From<lettre::address::AddressError> for AppError {
    fn from(e: lettre::address::AddressError) -> Self {
        AppError::Invalid(format!("invalid address: {e}"))
    }
}

impl From<tokio::time::error::Elapsed> for AppError {
    fn from(_: tokio::time::error::Elapsed) -> Self {
        AppError::Network("timed out".into())
    }
}
