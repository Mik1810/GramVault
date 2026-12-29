use serde_json::Value;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorClass {
    Retry,
    Permission,
    Authentication,
    Parameters,
    /// Telegram refused the app's api_id/api_hash (`API_ID_INVALID`,
    /// `API_ID_PUBLISHED_FLOOD`): the user must enter other credentials.
    ApiCredentials,
    /// A SOCKS5 proxy did not take the user name and password, or asks for
    /// them. An HTTP one does not say why it refuses.
    ProxyCredentials,
    Other,
}

/// Fixed descriptions that name the API credentials. They are matched
/// exactly, so no text from the user or the server is ever kept.
const API_CREDENTIAL_ERRORS: [&str; 2] = ["API_ID_INVALID", "API_ID_PUBLISHED_FLOOD"];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("invalid TDLib envelope")]
    InvalidEnvelope,
    #[error("invalid request")]
    InvalidRequest,
    #[error("request deadline elapsed; remote outcome remains unknown")]
    Timeout,
    #[error("adapter queue or pending-request limit reached")]
    Backpressure,
    #[error("adapter is closing or closed")]
    Closed,
    #[error("request ID space exhausted")]
    IdExhausted,
    #[error("TDLib error {code} ({class:?}); description redacted")]
    TdLib {
        code: i32,
        class: ErrorClass,
        /// Seconds Telegram asks to wait before asking again.
        wait: Option<u32>,
    },
    #[error("native TDLib initialization or call failed")]
    Native,
    #[error("TDLib did not confirm close before the deadline")]
    CloseTimeout,
    #[error("observation could not be committed; dispatcher stopped")]
    ObservationNotCommitted,
    #[error("confirmation journal full; reconciliation required")]
    JournalFull,
}

/// The same for a proxy that refuses who connects.
const PROXY_CREDENTIAL_ERRORS: [&str; 2] = [
    "Wrong username or password",
    "Unsupported authentication mode",
];

/// Arbitrary request JSON remains private to avoid accidental credential logging.
pub struct Request(Value);

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Request([REDACTED])")
    }
}

impl Request {
    pub fn new(value: Value) -> Result<Self, Error> {
        let object = value.as_object().ok_or(Error::InvalidRequest)?;
        if !object
            .get("@type")
            .and_then(Value::as_str)
            .is_some_and(valid_type)
            || object.contains_key("@extra")
            || object.contains_key("@client_id")
            || object["@type"] == "close"
            || object["@type"] == "logOut"
        {
            return Err(Error::InvalidRequest);
        }
        Ok(Self(value))
    }

    pub(crate) fn with_id(mut self, id: u64) -> String {
        // A decimal string preserves u64 exactly across language boundaries.
        self.0["@extra"] = Value::String(id.to_string());
        self.0.to_string()
    }
}

pub(crate) fn valid_type(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Owned payload, copied from TDLib storage before another native receive call.
pub struct Response(pub(crate) Value);

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Response([REDACTED])")
    }
}

impl Response {
    pub fn payload(&self) -> &Value {
        &self.0
    }

    /// Deserialize only into the strict DTO for the operation in question.
    pub fn decode<T: serde::de::DeserializeOwned>(&self) -> Result<T, Error> {
        serde_json::from_value(self.0.clone()).map_err(|_| Error::InvalidEnvelope)
    }
}

pub(crate) fn result(value: Value) -> Result<Response, Error> {
    if value["@type"] == "error" {
        let code = value["code"]
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .ok_or(Error::InvalidEnvelope)?;
        // Require a description but never retain, display or log it.
        let message = value["message"].as_str().ok_or(Error::InvalidEnvelope)?;
        let class = match code {
            400 if API_CREDENTIAL_ERRORS.contains(&message) => ErrorClass::ApiCredentials,
            400 if PROXY_CREDENTIAL_ERRORS.contains(&message) => ErrorClass::ProxyCredentials,
            429 | 500..=599 => ErrorClass::Retry,
            401 => ErrorClass::Authentication,
            403 => ErrorClass::Permission,
            400 | 404 | 406 => ErrorClass::Parameters,
            _ => ErrorClass::Other,
        };
        // Only a number is taken from the text.
        let wait = (code == 429)
            .then(|| message.rsplit(' ').next()?.parse().ok())
            .flatten();
        return Err(Error::TdLib { code, class, wait });
    }
    Ok(Response(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn requests_own_extra_and_redact_payloads() {
        let request =
            Request::new(json!({"@type":"checkAuthenticationCode","code":"secret"})).unwrap();
        assert!(!format!("{request:?}").contains("secret"));
        let encoded: Value = serde_json::from_str(&request.with_id(u64::MAX)).unwrap();
        assert_eq!(encoded["@extra"], u64::MAX.to_string());
        assert!(Request::new(json!({"@type":"getMe","@extra":"forged"})).is_err());
        assert!(Request::new(json!({"@type":"logOut"})).is_err());
    }

    #[test]
    fn errors_are_classified_without_description_leaks() {
        for (code, class) in [
            (429, ErrorClass::Retry),
            (401, ErrorClass::Authentication),
            (403, ErrorClass::Permission),
            (400, ErrorClass::Parameters),
        ] {
            let error =
                result(json!({"@type":"error","code":code,"message":"secret"})).unwrap_err();
            let wait = None;
            assert_eq!(error, Error::TdLib { code, class, wait });
            assert!(!format!("{error:?} {error}").contains("secret"));
        }
    }

    #[test]
    fn the_wait_telegram_asks_for_is_kept() {
        let asked =
            |message: &str| match result(json!({"@type":"error","code":429,"message":message})) {
                Err(Error::TdLib { wait, .. }) => wait,
                _ => panic!("an error"),
            };
        assert_eq!(asked("Too Many Requests: retry after 37"), Some(37));
        assert_eq!(asked("Too Many Requests"), None);
    }

    #[test]
    fn refused_api_credentials_are_recognised_only_by_exact_description() {
        for message in API_CREDENTIAL_ERRORS {
            let error = result(json!({"@type":"error","code":400,"message":message})).unwrap_err();
            assert_eq!(
                error,
                Error::TdLib {
                    code: 400,
                    class: ErrorClass::ApiCredentials,
                    wait: None
                }
            );
            assert!(error.to_string().contains("ApiCredentials"));
        }
        let other =
            result(json!({"@type":"error","code":400,"message":"API_ID_INVALID x"})).unwrap_err();
        assert_eq!(
            other,
            Error::TdLib {
                code: 400,
                class: ErrorClass::Parameters,
                wait: None
            }
        );
    }
}
