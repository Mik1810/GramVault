//! State-driven authentication for the pinned TDLib schema. No automatic login chain.
use crate::requests::{Error, Request};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fmt;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthKind {
    Parameters,
    Phone,
    Code,
    Password,
    EmailAddress,
    EmailCode,
    OtherDeviceConfirmation,
    PremiumPurchase,
    Registration,
    Ready,
    LoggingOut,
    Closing,
    Closed,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeDelivery {
    Telegram,
    Sms,
    SmsWord,
    SmsPhrase,
    Call,
    FlashCall,
    MissedCall,
    Fragment,
    FirebaseAndroid,
    FirebaseIos,
    Unsupported,
}

#[derive(Deserialize)]
struct CodeInfo {
    #[serde(rename = "type")]
    method: Value,
    timeout: i32,
}

#[derive(Deserialize)]
struct EmailCodeInfo {
    email_address_pattern: String,
    length: i32,
}

#[derive(Deserialize)]
#[serde(tag = "@type")]
enum WireState {
    #[serde(rename = "authorizationStateWaitTdlibParameters")]
    Parameters,
    #[serde(rename = "authorizationStateWaitPhoneNumber")]
    Phone,
    #[serde(rename = "authorizationStateWaitCode")]
    Code { code_info: CodeInfo },
    #[serde(rename = "authorizationStateWaitPassword")]
    Password { password_hint: String },
    #[serde(rename = "authorizationStateWaitEmailAddress")]
    EmailAddress {
        allow_apple_id: bool,
        allow_google_id: bool,
    },
    #[serde(rename = "authorizationStateWaitEmailCode")]
    EmailCode { code_info: EmailCodeInfo },
    #[serde(rename = "authorizationStateWaitOtherDeviceConfirmation")]
    OtherDevice { link: String },
    #[serde(rename = "authorizationStateWaitPremiumPurchase")]
    Premium,
    #[serde(rename = "authorizationStateWaitRegistration")]
    Registration,
    #[serde(rename = "authorizationStateReady")]
    Ready,
    #[serde(rename = "authorizationStateLoggingOut")]
    LoggingOut,
    #[serde(rename = "authorizationStateClosing")]
    Closing,
    #[serde(rename = "authorizationStateClosed")]
    Closed,
    #[serde(other)]
    Unsupported,
}

impl WireState {
    fn kind(&self) -> AuthKind {
        match self {
            Self::Parameters => AuthKind::Parameters,
            Self::Phone => AuthKind::Phone,
            Self::Code { .. } => AuthKind::Code,
            Self::Password { .. } => AuthKind::Password,
            Self::EmailAddress { .. } => AuthKind::EmailAddress,
            Self::EmailCode { .. } => AuthKind::EmailCode,
            Self::OtherDevice { .. } => AuthKind::OtherDeviceConfirmation,
            Self::Premium => AuthKind::PremiumPurchase,
            Self::Registration => AuthKind::Registration,
            Self::Ready => AuthKind::Ready,
            Self::LoggingOut => AuthKind::LoggingOut,
            Self::Closing => AuthKind::Closing,
            Self::Closed => AuthKind::Closed,
            Self::Unsupported => AuthKind::Unsupported,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Challenge {
    pub generation: u64,
    pub kind: AuthKind,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    #[error("invalid authentication update; payload redacted")]
    InvalidUpdate,
    #[error("authentication state changed; refresh the requested input")]
    StaleChallenge,
    #[error("an authentication request is already pending")]
    AlreadyPending,
    #[error("input does not match the current authentication state")]
    WrongInput,
    #[error("invalid authentication input; value redacted")]
    InvalidInput,
}

pub enum AuthInput {
    Phone(String),
    Code(String),
    Password(String),
    EmailAddress(String),
    EmailCode(String),
    /// Asks for a code to scan with a phone already signed in (#144).
    QrCode,
}

impl fmt::Debug for AuthInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AuthInput([REDACTED])")
    }
}

/// Sensitive values are serialized only for TDLib, never for settings or diagnostics.
pub struct Parameters {
    pub database_directory: PathBuf,
    pub files_directory: PathBuf,
    pub api_id: i32,
    pub api_hash: String,
    pub database_key: [u8; 32],
    pub language_code: String,
    pub application_version: String,
}

impl fmt::Debug for Parameters {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Parameters([REDACTED])")
    }
}

impl Parameters {
    fn into_request(self) -> Result<Request, AuthError> {
        let database_directory = self
            .database_directory
            .to_str()
            .filter(|_| self.database_directory.is_absolute())
            .ok_or(AuthError::InvalidInput)?;
        let files_directory = self
            .files_directory
            .to_str()
            .filter(|_| self.files_directory.is_absolute())
            .ok_or(AuthError::InvalidInput)?;
        if self.api_id <= 0
            || self.api_hash.len() != 32
            || !self.api_hash.bytes().all(|b| b.is_ascii_hexdigit())
            || self.database_key.iter().all(|b| *b == 0)
            || self.language_code.is_empty()
            || self.language_code.len() > 35
            || self.application_version.is_empty()
            || self.application_version.len() > 64
        {
            return Err(AuthError::InvalidInput);
        }
        Request::new(json!({
            "@type":"setTdlibParameters", "use_test_dc":false,
            "database_directory":database_directory, "files_directory":files_directory,
            "database_encryption_key":STANDARD.encode(self.database_key),
            "use_file_database":true,"use_chat_info_database":true,"use_message_database":true,
            "use_secret_chats":false,"api_id":self.api_id,"api_hash":self.api_hash,
            "system_language_code":self.language_code,"device_model":"GramVault Desktop",
            "system_version":"", "application_version":self.application_version
        }))
        .map_err(|_| AuthError::InvalidInput)
    }
}

#[derive(Default)]
pub struct AuthMachine {
    state: Option<WireState>,
    generation: u64,
    pending: bool,
    last_error: Option<Error>,
}

impl fmt::Debug for AuthMachine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthMachine")
            .field("challenge", &self.challenge())
            .field("pending", &self.pending)
            .field("last_error", &self.last_error)
            .finish()
    }
}

impl AuthMachine {
    pub fn challenge(&self) -> Option<Challenge> {
        self.state.as_ref().map(|state| Challenge {
            generation: self.generation,
            kind: state.kind(),
        })
    }

    pub fn is_ready(&self) -> bool {
        matches!(self.state, Some(WireState::Ready))
    }
    pub fn pending(&self) -> bool {
        self.pending
    }
    pub fn last_error(&self) -> Option<&Error> {
        self.last_error.as_ref()
    }

    /// False for non-auth updates. Invalid auth updates cannot change the machine.
    pub fn observe(&mut self, update: &Value) -> Result<bool, AuthError> {
        if update["@type"] != "updateAuthorizationState" {
            return Ok(false);
        }
        let state: WireState = serde_json::from_value(update["authorization_state"].clone())
            .map_err(|_| AuthError::InvalidUpdate)?;
        match &state {
            WireState::Code { code_info }
                if code_info.timeout < 0 || delivery(&code_info.method).is_err() =>
            {
                return Err(AuthError::InvalidUpdate);
            }
            WireState::EmailCode { code_info }
                if code_info.length <= 0
                    || code_info.length > 1024
                    || code_info.email_address_pattern.is_empty() =>
            {
                return Err(AuthError::InvalidUpdate);
            }
            WireState::OtherDevice { link }
                if !link.starts_with("tg://login?token=") || link.len() > 8192 =>
            {
                return Err(AuthError::InvalidUpdate);
            }
            _ => {}
        }
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(AuthError::InvalidUpdate)?;
        self.state = Some(state);
        self.pending = false;
        self.last_error = None;
        Ok(true)
    }

    pub fn code_delivery(&self) -> Option<CodeDelivery> {
        match &self.state {
            Some(WireState::Code { code_info }) => delivery(&code_info.method).ok(),
            _ => None,
        }
    }

    /// Explicit UI access only; callers must not log the returned hint or link.
    pub fn hint(&self) -> Option<&str> {
        match &self.state {
            Some(WireState::Password { password_hint }) => Some(password_hint),
            Some(WireState::EmailCode { code_info }) => Some(&code_info.email_address_pattern),
            Some(WireState::OtherDevice { link }) => Some(link),
            _ => None,
        }
    }

    /// The link to show as a QR code while TDLib waits for another device.
    /// Whoever confirms it gives this session access to their account: it goes
    /// to the window only, never to a log.
    pub fn qr_link(&self) -> Option<&str> {
        match &self.state {
            Some(WireState::OtherDevice { link }) => Some(link),
            _ => None,
        }
    }

    pub fn email_identity_providers(&self) -> Option<(bool, bool)> {
        match self.state {
            Some(WireState::EmailAddress {
                allow_apple_id,
                allow_google_id,
            }) => Some((allow_apple_id, allow_google_id)),
            _ => None,
        }
    }

    fn require(&self, challenge: Challenge) -> Result<(), AuthError> {
        if self.challenge() != Some(challenge) {
            return Err(AuthError::StaleChallenge);
        }
        if self.pending {
            return Err(AuthError::AlreadyPending);
        }
        Ok(())
    }

    pub fn parameters(
        &mut self,
        challenge: Challenge,
        parameters: Parameters,
    ) -> Result<Request, AuthError> {
        self.require(challenge)?;
        if challenge.kind != AuthKind::Parameters {
            return Err(AuthError::WrongInput);
        }
        let request = parameters.into_request()?;
        self.pending = true;
        self.last_error = None;
        Ok(request)
    }

    pub fn answer(&mut self, challenge: Challenge, input: AuthInput) -> Result<Request, AuthError> {
        self.require(challenge)?;
        if matches!(input, AuthInput::QrCode) {
            if challenge.kind != AuthKind::Phone {
                return Err(AuthError::WrongInput);
            }
            let request =
                Request::new(json!({"@type":"requestQrCodeAuthentication","other_user_ids":[]}))
                    .map_err(|_| AuthError::InvalidInput)?;
            self.pending = true;
            self.last_error = None;
            return Ok(request);
        }
        let (kind, field, value) = match (challenge.kind, input) {
            (AuthKind::Phone, AuthInput::Phone(value)) => {
                ("setAuthenticationPhoneNumber", "phone_number", value)
            }
            (AuthKind::Code, AuthInput::Code(value)) => ("checkAuthenticationCode", "code", value),
            (AuthKind::Password, AuthInput::Password(value)) => {
                ("checkAuthenticationPassword", "password", value)
            }
            (AuthKind::EmailAddress, AuthInput::EmailAddress(value)) => {
                ("setAuthenticationEmailAddress", "email_address", value)
            }
            (AuthKind::EmailCode, AuthInput::EmailCode(value)) => {
                ("checkAuthenticationEmailCode", "code", value)
            }
            _ => return Err(AuthError::WrongInput),
        };
        if value.is_empty() || value.len() > 1024 || value.contains('\0') {
            return Err(AuthError::InvalidInput);
        }
        if challenge.kind == AuthKind::Phone
            && (!value.starts_with('+')
                || value.len() < 8
                || value.len() > 16
                || !value[1..].bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(AuthError::InvalidInput);
        }
        let mut request = json!({"@type":kind});
        request[field] = if challenge.kind == AuthKind::EmailCode {
            json!({"@type":"emailAddressAuthenticationCode","code":value})
        } else {
            Value::String(value)
        };
        if challenge.kind == AuthKind::Phone {
            request["settings"] = json!({"@type":"phoneNumberAuthenticationSettings","allow_flash_call":false,"allow_missed_call":false,"is_current_phone_number":false,"has_unknown_phone_number":false,"allow_sms_retriever_api":false,"firebase_authentication_settings":null,"authentication_tokens":[]});
        }
        let request = Request::new(request).map_err(|_| AuthError::InvalidInput)?;
        self.pending = true;
        self.last_error = None;
        Ok(request)
    }

    /// An error allows retry in the same state. A successful response does not
    /// advance authentication: only updateAuthorizationState can do that.
    pub fn request_finished(&mut self, generation: u64, outcome: Result<(), Error>) {
        if generation == self.generation {
            self.pending = false;
            self.last_error = outcome.err();
        }
    }
}

fn delivery(value: &Value) -> Result<CodeDelivery, AuthError> {
    let name = value["@type"].as_str().ok_or(AuthError::InvalidUpdate)?;
    let delivery = match name {
        "authenticationCodeTypeTelegramMessage" => CodeDelivery::Telegram,
        "authenticationCodeTypeSms" => CodeDelivery::Sms,
        "authenticationCodeTypeSmsWord" => CodeDelivery::SmsWord,
        "authenticationCodeTypeSmsPhrase" => CodeDelivery::SmsPhrase,
        "authenticationCodeTypeCall" => CodeDelivery::Call,
        "authenticationCodeTypeFlashCall" => CodeDelivery::FlashCall,
        "authenticationCodeTypeMissedCall" => CodeDelivery::MissedCall,
        "authenticationCodeTypeFragment" => CodeDelivery::Fragment,
        "authenticationCodeTypeFirebaseAndroid" => CodeDelivery::FirebaseAndroid,
        "authenticationCodeTypeFirebaseIos" => CodeDelivery::FirebaseIos,
        _ => return Ok(CodeDelivery::Unsupported),
    };
    if matches!(
        delivery,
        CodeDelivery::Telegram
            | CodeDelivery::Sms
            | CodeDelivery::Call
            | CodeDelivery::MissedCall
            | CodeDelivery::Fragment
            | CodeDelivery::FirebaseAndroid
            | CodeDelivery::FirebaseIos
    ) && !value["length"]
        .as_i64()
        .is_some_and(|length| (1..=1024).contains(&length))
    {
        return Err(AuthError::InvalidUpdate);
    }
    Ok(delivery)
}

#[cfg(test)]
mod tests;
