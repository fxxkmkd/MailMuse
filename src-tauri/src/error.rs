use serde::Serialize;

/// One error type for every command: the message is user-facing Chinese, the
/// status code mirrors the HTTP codes the previous Axum API used, so the
/// frontend's existing `error.status` branching keeps working unchanged.
/// Serialised as `{ status, error }` so the webview's existing
/// `data.error` reading keeps working without changes.
#[derive(Debug, Serialize)]
pub struct ApiError {
    pub status: u16,
    #[serde(rename = "error")]
    pub message: String,
}

impl ApiError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
    pub fn bad(message: impl Into<String>) -> Self {
        Self::new(400, message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(404, message)
    }
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(401, message)
    }
    pub fn upstream(message: impl Into<String>) -> Self {
        Self::new(502, message)
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(500, message)
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ApiError {}

impl From<anyhow::Error> for ApiError {
    fn from(err: anyhow::Error) -> Self {
        Self::internal(err.to_string())
    }
}

impl From<std::io::Error> for ApiError {
    fn from(err: std::io::Error) -> Self {
        Self::internal(format!("文件读写失败: {err}"))
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(err: serde_json::Error) -> Self {
        Self::internal(format!("JSON 解析失败: {err}"))
    }
}

impl From<reqwest::Error> for ApiError {
    fn from(err: reqwest::Error) -> Self {
        Self::upstream(format!("网络请求失败: {err}"))
    }
}

/// Protocol layers (`imap`, `smtp`, `ews`, `pop3`) return human-readable strings.
/// Those almost always mean "the remote server said no", hence 502.
impl From<String> for ApiError {
    fn from(message: String) -> Self {
        Self::upstream(message)
    }
}

impl From<&str> for ApiError {
    fn from(message: &str) -> Self {
        Self::upstream(message.to_string())
    }
}

pub type ApiResult<T> = Result<T, ApiError>;
