//! The access token of Microsoft Entra ID and when it must be replaced (pure module,
//! `REQ-TEAMS-05`).
//!
//! The client credentials flow answers `access_token`, `token_type`, and `expires_in`. A token
//! obtained at `obtained_at` expires `expires_in` seconds later; the adapter replaces it from
//! [`REFRESH_MARGIN`] seconds before that on, so that a request made with a token completes
//! before the token expires.

use std::fmt;
use std::time::Duration;

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

/// The bytes `application/x-www-form-urlencoded` leaves as they are: `A-Z a-z 0-9 * - . _`;
/// every other byte is percent-encoded.
const FORM_UNENCODED: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC
    .remove(b'*')
    .remove(b'-')
    .remove(b'.')
    .remove(b'_');
use serde::Deserialize;

/// How long before a token expires it is replaced rather than used.
pub const REFRESH_MARGIN: Duration = Duration::from_secs(60);

/// An access token and when it was obtained.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// The `access_token` of the token response, sent as `Authorization: Bearer {access_token}`.
    pub access_token: String,
    /// When the token was obtained, in seconds after the Unix epoch.
    pub obtained_at: u64,
    /// The `expires_in` of the token response: the seconds the token is valid after it was
    /// obtained.
    pub expires_in: u64,
}

impl Token {
    /// The body of a token request, `application/x-www-form-urlencoded`: each name and value
    /// with every byte but `A-Z a-z 0-9 * - . _` percent-encoded, joined with `&` and `=`.
    #[must_use]
    pub fn request_body(fields: &[(&str, &str)]) -> String {
        fields
            .iter()
            .map(|(name, value)| {
                format!(
                    "{}={}",
                    utf8_percent_encode(name, FORM_UNENCODED),
                    utf8_percent_encode(value, FORM_UNENCODED)
                )
            })
            .collect::<Vec<_>>()
            .join("&")
    }

    /// The token of the body of a token response, obtained at `obtained_at`.
    ///
    /// # Errors
    ///
    /// [`TokenError::Json`] when `body` is not the JSON of a token response with a string
    /// `access_token` and an integer `expires_in`; [`TokenError::NoAccessToken`] when
    /// `access_token` is empty.
    pub fn parse_response(body: &str, obtained_at: u64) -> Result<Self, TokenError> {
        #[derive(Deserialize)]
        struct Raw {
            access_token: String,
            expires_in: u64,
        }
        let raw: Raw = serde_json::from_str(body).map_err(TokenError::Json)?;
        if raw.access_token.is_empty() {
            return Err(TokenError::NoAccessToken);
        }
        Ok(Self {
            access_token: raw.access_token,
            obtained_at,
            expires_in: raw.expires_in,
        })
    }

    /// The second the token expires.
    #[must_use]
    pub const fn expires_at(&self) -> u64 {
        self.obtained_at.saturating_add(self.expires_in)
    }

    /// The second from which the token is replaced rather than used: [`REFRESH_MARGIN`] before
    /// it expires.
    #[must_use]
    pub const fn replace_at(&self) -> u64 {
        self.expires_at().saturating_sub(REFRESH_MARGIN.as_secs())
    }

    /// Whether a request made at `now` must get a new token first, so that the token is replaced
    /// before it expires (`REQ-TEAMS-05`).
    #[must_use]
    pub const fn needs_replacement_at(&self, now: u64) -> bool {
        now >= self.replace_at()
    }
}

/// A response of the token endpoint that gives no usable token.
#[derive(Debug)]
pub enum TokenError {
    /// The endpoint answered a status other than 200.
    Status(u16),
    /// The body is not the JSON of a token response.
    Json(serde_json::Error),
    /// `access_token` is empty.
    NoAccessToken,
}

impl fmt::Display for TokenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Status(status) => write!(f, "the token endpoint answered {status}"),
            Self::Json(error) => write!(f, "not the JSON of a token response: {error}"),
            Self::NoAccessToken => f.write_str("the token response has an empty access_token"),
        }
    }
}

impl std::error::Error for TokenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Json(error) => Some(error),
            Self::Status(_) | Self::NoAccessToken => None,
        }
    }
}
