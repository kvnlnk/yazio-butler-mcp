//! Authenticated JSON transport. Errors may carry an HTTP status, but never URLs, bodies
//! or credentials.
use std::fmt;
use std::time::{Duration, Instant};

use butler_core::DiaryError;
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode, redirect, retry};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

pub const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 20 });
/// Renew tokens this long before they expire.
const EXPIRY_MARGIN: Duration = Duration::from_secs(60);
const MAX_TOKEN_LIFETIME_SECS: u64 = 366 * 24 * 60 * 60;

pub struct Credentials {
    pub username: String,
    pub password: String,
    pub client_id: String,
    pub client_secret: String,
}

impl Credentials {
    pub fn are_present(&self) -> bool {
        [
            &self.username,
            &self.password,
            &self.client_id,
            &self.client_secret,
        ]
        .iter()
        .all(|value| !value.trim().is_empty())
    }
}

#[derive(Serialize)]
struct TokenRequest<'a> {
    client_id: &'a str,
    client_secret: &'a str,
    #[serde(flatten)]
    grant: Grant<'a>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(tag = "grant_type", rename_all = "snake_case")]
enum Grant<'a> {
    Password {
        username: &'a str,
        password: &'a str,
    },
    RefreshToken {
        refresh_token: &'a str,
    },
}

#[derive(Deserialize)]
struct TokenResponse {
    token_type: String,
    access_token: String,
    refresh_token: String,
    expires_in: u64,
}

struct Token {
    access: String,
    refresh: String,
    renew_at: Instant,
}

impl TryFrom<TokenResponse> for Token {
    type Error = DiaryError;

    fn try_from(response: TokenResponse) -> Result<Self, DiaryError> {
        let is_token =
            |value: &str| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_graphic());
        let valid = response.token_type.eq_ignore_ascii_case("bearer")
            && is_token(&response.access_token)
            && is_token(&response.refresh_token)
            && (1..=MAX_TOKEN_LIFETIME_SECS).contains(&response.expires_in);
        if !valid {
            return Err(DiaryError::InvalidResponse);
        }
        let lifetime = Duration::from_secs(response.expires_in);
        Ok(Self {
            access: response.access_token,
            refresh: response.refresh_token,
            renew_at: Instant::now() + lifetime.saturating_sub(EXPIRY_MARGIN),
        })
    }
}

pub struct Http {
    client: Client,
    base_url: String,
    credentials: Credentials,
    /// Held while renewing, so concurrent requests share one login.
    token: Mutex<Option<Token>>,
}

impl fmt::Debug for Http {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Http").finish_non_exhaustive()
    }
}

impl Http {
    pub fn new(base_url: &str, credentials: Credentials) -> Result<Self, DiaryError> {
        let client = Client::builder()
            .https_only(base_url.starts_with("https://"))
            .redirect(redirect::Policy::none())
            .retry(retry::never())
            .timeout(TIMEOUT)
            .build()
            .map_err(|_| DiaryError::Unavailable)?;
        Ok(Self {
            client,
            base_url: format!("{base_url}/v15"),
            credentials,
            token: Mutex::new(None),
        })
    }

    /// Reads JSON from an endpoint that always exists.
    pub async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, DiaryError> {
        self.read(self.request(Method::GET, path).query(query))
            .await
            .map_err(endpoint_missing)
    }

    /// Reads a single record, which may be [`DiaryError::NotFound`].
    pub async fn find<T: DeserializeOwned>(&self, path: &str) -> Result<T, DiaryError> {
        self.read(self.request(Method::GET, path)).await
    }

    /// Like [`Self::find`], but never repeats a refused request. The token is still dropped.
    pub async fn find_once<T: DeserializeOwned>(&self, path: &str) -> Result<T, DiaryError> {
        let access = self.access_token().await?;
        let request = self.request(Method::GET, path);
        read_json(self.send_as(&access, request).await?).await
    }

    /// Sends a change exactly once and ignores the response body.
    pub async fn write<B: Serialize + ?Sized>(
        &self,
        method: Method,
        path: &str,
        body: &B,
    ) -> Result<(), DiaryError> {
        let access = self.access_token().await?;
        self.send_as(&access, self.request(method, path).json(body))
            .await
            .map_err(endpoint_missing)?;
        Ok(())
    }

    /// If the server refuses the token before it expires, renews it and asks once more.
    async fn read<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T, DiaryError> {
        let retry = request.try_clone();
        let access = self.access_token().await?;
        let response = match (self.send_as(&access, request).await, retry) {
            (Err(DiaryError::Authentication), Some(retry)) => {
                let access = self.access_token().await?;
                self.send_as(&access, retry).await?
            }
            (result, _) => result?,
        };
        read_json(response).await
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.client
            .request(method, format!("{}{path}", self.base_url))
    }

    async fn send_as(&self, access: &str, request: RequestBuilder) -> Result<Response, DiaryError> {
        let result = send(request.bearer_auth(access)).await;
        if matches!(result, Err(DiaryError::Authentication)) {
            self.expire(access).await;
        }
        result
    }

    async fn access_token(&self) -> Result<String, DiaryError> {
        let mut current = self.token.lock().await;
        if let Some(token) = &*current
            && Instant::now() < token.renew_at
        {
            return Ok(token.access.clone());
        }
        let token = self.renew(current.as_ref()).await?;
        Ok(current.insert(token).access.clone())
    }

    /// Marks a refused token for renewal, unless another request already replaced it.
    async fn expire(&self, access: &str) {
        if let Some(token) = &mut *self.token.lock().await
            && token.access == access
        {
            token.renew_at = Instant::now();
        }
    }

    async fn renew(&self, expired: Option<&Token>) -> Result<Token, DiaryError> {
        if let Some(Token { refresh, .. }) = expired {
            let grant = Grant::RefreshToken {
                refresh_token: refresh,
            };
            match self.request_token(grant).await {
                Err(DiaryError::Authentication) => {}
                result => return result,
            }
        }
        self.request_token(Grant::Password {
            username: &self.credentials.username,
            password: &self.credentials.password,
        })
        .await
    }

    async fn request_token(&self, grant: Grant<'_>) -> Result<Token, DiaryError> {
        let request = self
            .request(Method::POST, "/oauth/token")
            .json(&TokenRequest {
                client_id: &self.credentials.client_id,
                client_secret: &self.credentials.client_secret,
                grant,
            });
        let response = send(request).await.map_err(|error| match error {
            // OAuth reports bad credentials and expired refresh tokens as 400.
            DiaryError::RejectedStatus(_) | DiaryError::NotFound => DiaryError::Authentication,
            error => error,
        })?;
        read_json::<TokenResponse>(response).await?.try_into()
    }
}

/// A 404 from a fixed endpoint says nothing about a product.
fn endpoint_missing(error: DiaryError) -> DiaryError {
    match error {
        DiaryError::NotFound => DiaryError::RejectedStatus(StatusCode::NOT_FOUND.as_u16()),
        error => error,
    }
}

async fn send(request: RequestBuilder) -> Result<Response, DiaryError> {
    let response = request.send().await.map_err(|_| DiaryError::Unavailable)?;
    match response.status() {
        status if status.is_success() => Ok(response),
        StatusCode::UNAUTHORIZED => Err(DiaryError::Authentication),
        StatusCode::NOT_FOUND => Err(DiaryError::NotFound),
        StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS => Err(DiaryError::Unavailable),
        status if status.is_client_error() => Err(DiaryError::RejectedStatus(status.as_u16())),
        status if status.is_server_error() => Err(DiaryError::Unavailable),
        _ => Err(DiaryError::InvalidResponse),
    }
}

async fn read_json<T: DeserializeOwned>(mut response: Response) -> Result<T, DiaryError> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| DiaryError::Unavailable)?
    {
        if body.len() + chunk.len() > MAX_BODY_BYTES {
            return Err(DiaryError::InvalidResponse);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| DiaryError::InvalidResponse)
}
