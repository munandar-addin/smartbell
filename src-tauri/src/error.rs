use crate::models::MissingAudioDetail;
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("Database error: {0}")]
    Database(#[from] rusqlite::Error),

    #[error("Unauthorized: {0}")]
    Unauthorized(String),

    #[error("Forbidden: {0}")]
    Forbidden(String),

    #[error("Bad request: {0}")]
    BadRequest(String),

    #[error("Restore dibatalkan: {message}")]
    MissingAudio {
        message: String,
        missing_audio_files: Vec<MissingAudioDetail>,
    },

    #[error("Not found: {0}")]
    NotFound(String),

    #[error("Conflict: {0}")]
    Conflict(String),

    #[error("Audio engine error: {0}")]
    Audio(String),

    #[error("Internal error: {0}")]
    Internal(String),
}

#[derive(Serialize)]
struct ErrorBody {
    error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    missing_audio_files: Option<Vec<MissingAudioDetail>>,
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        match self {
            AppError::MissingAudio {
                message,
                missing_audio_files,
            } => (
                StatusCode::BAD_REQUEST,
                Json(ErrorBody {
                    error: message,
                    missing_audio_files: Some(missing_audio_files),
                }),
            )
                .into_response(),
            other => {
                let status = match &other {
                    AppError::Unauthorized(_) => StatusCode::UNAUTHORIZED,
                    AppError::Forbidden(_) => StatusCode::FORBIDDEN,
                    AppError::BadRequest(_) => StatusCode::BAD_REQUEST,
                    AppError::NotFound(_) => StatusCode::NOT_FOUND,
                    AppError::Conflict(_) => StatusCode::CONFLICT,
                    AppError::Database(_) | AppError::Audio(_) | AppError::Internal(_) => {
                        StatusCode::INTERNAL_SERVER_ERROR
                    }
                    AppError::MissingAudio { .. } => StatusCode::BAD_REQUEST,
                };
                (
                    status,
                    Json(ErrorBody {
                        error: other.to_string(),
                        missing_audio_files: None,
                    }),
                )
                    .into_response()
            }
        }
    }
}

impl From<AppError> for String {
    fn from(err: AppError) -> Self {
        err.to_string()
    }
}

pub type AppResult<T> = Result<T, AppError>;
