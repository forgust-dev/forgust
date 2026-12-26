use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use forgust_storage::StorageError;

pub type ApiResult<T> = Result<T, ApiError>;

/// A refused token's reason as a `WWW-Authenticate` challenge's parameters
/// (RFC 6750, 3.1), for clients that read only the headers.
pub fn invalid_token_challenge(why: &str) -> String {
    format!("error=\"invalid_token\", error_description=\"{why}\"")
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct ErrorBody {
    error: &'static str,
    message: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("{0}")]
    BadRequest(String),
    #[error("authentication required")]
    Unauthorized,
    /// a personal access token that was real but no longer works: the caller
    /// holds it already, so saying why costs nothing and saves the guessing
    #[error("{0}")]
    TokenRefused(&'static str),
    /// a sign-in's second step, after its challenge expired or was used up:
    /// the password is asked again
    #[error("this sign-in has expired: enter your password again")]
    ChallengeExpired,
    #[error("{0}")]
    Forbidden(String),
    #[error("two-factor authentication is required by this organization")]
    TwoFactorRequired,
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    TooLarge(String),
    #[error("{0}")]
    TooMany(String),
    #[error("{0}")]
    Unavailable(String),
    #[error("internal error")]
    Internal(#[from] anyhow::Error),
}

impl ApiError {
    pub fn bad(msg: impl Into<String>) -> Self {
        ApiError::BadRequest(msg.into())
    }
    pub fn forbidden(msg: impl Into<String>) -> Self {
        ApiError::Forbidden(msg.into())
    }
    pub fn conflict(msg: impl Into<String>) -> Self {
        ApiError::Conflict(msg.into())
    }
    fn code(&self) -> (StatusCode, &'static str) {
        match self {
            ApiError::BadRequest(_) => (StatusCode::BAD_REQUEST, "bad_request"),
            ApiError::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized"),
            ApiError::TokenRefused(_) => (StatusCode::UNAUTHORIZED, "invalid_token"),
            ApiError::ChallengeExpired => (StatusCode::UNAUTHORIZED, "challenge_expired"),
            ApiError::Forbidden(_) => (StatusCode::FORBIDDEN, "forbidden"),
            ApiError::TwoFactorRequired => (StatusCode::FORBIDDEN, "two_factor_required"),
            ApiError::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            ApiError::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
            ApiError::TooLarge(_) => (StatusCode::PAYLOAD_TOO_LARGE, "too_large"),
            ApiError::TooMany(_) => (StatusCode::TOO_MANY_REQUESTS, "too_many_requests"),
            ApiError::Unavailable(_) => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
            ApiError::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code) = self.code();
        if let ApiError::Internal(e) = &self {
            // as an error (not its Debug text): Sentry reads its type and causes,
            // and files each kind of failure as its own issue
            let error: &(dyn std::error::Error + 'static) = e.as_ref();
            tracing::error!(error, "internal error");
        }
        let mut resp = (status, Json(ErrorBody { error: code, message: self.to_string() })).into_response();
        if let ApiError::TokenRefused(why) = &self
            && let Ok(v) = axum::http::HeaderValue::from_str(&format!("Bearer {}", invalid_token_challenge(why)))
        {
            resp.headers_mut().insert(axum::http::header::WWW_AUTHENTICATE, v);
        }
        resp
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        if forgust_db::is_unique_violation(&e) {
            return ApiError::Conflict("already exists".into());
        }
        ApiError::Internal(e.into())
    }
}

impl From<StorageError> for ApiError {
    fn from(e: StorageError) -> Self {
        match e {
            StorageError::RepoNotFound(_) | StorageError::RevisionNotFound(_) | StorageError::PathNotFound(_) => ApiError::NotFound,
            StorageError::Invalid(m) => ApiError::BadRequest(m),
            StorageError::RefInTheWay { name, existing } => {
                let (kind, prefix) = if name.starts_with("refs/tags/") { ("tag", "refs/tags/") } else { ("branch", "refs/heads/") };
                let short = |r: &str| r.strip_prefix(prefix).unwrap_or(r).replace('`', "'");
                ApiError::Conflict(format!(
                    "git cannot have the {kind} `{}` beside `{}`: rename or delete that one first",
                    short(&name),
                    short(&existing)
                ))
            }
            StorageError::RepoExists(_) => ApiError::Conflict("repository already exists".into()),
            e @ (StorageError::Busy | StorageError::Signing(_)) => ApiError::Unavailable(e.to_string()),
            other => ApiError::Internal(other.into()),
        }
    }
}
