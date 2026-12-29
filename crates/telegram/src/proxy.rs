//! A proxy TDLib reaches Telegram through: MTProto, SOCKS5 or HTTP.
use crate::requests::{Error, Request};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt;

/// The data centre `test` reaches: any of the production ones would do.
const TEST_DC: i32 = 2;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ProxyKind {
    Mtproto {
        secret: String,
    },
    Socks5 {
        #[serde(default)]
        username: String,
        #[serde(default)]
        password: String,
    },
    Http {
        #[serde(default)]
        username: String,
        #[serde(default)]
        password: String,
    },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proxy {
    pub server: String,
    pub port: u16,
    #[serde(flatten)]
    pub kind: ProxyKind,
}

/// Never the server either: it tells where the user connects from.
impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Proxy([REDACTED])")
    }
}

/// The bytes of an MTProto key, hexadecimal or base64url as in the links:
/// 16 bytes, or longer with the prefix of its transport. TDLib refuses any
/// other one.
fn secret_bytes(secret: &str) -> Option<Vec<u8>> {
    let hex = secret.len().is_multiple_of(2) && secret.bytes().all(|byte| byte.is_ascii_hexdigit());
    let bytes = if hex {
        (0..secret.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&secret[at..at + 2], 16).ok())
            .collect::<Option<Vec<u8>>>()?
    } else {
        let text = secret.trim_end_matches('=');
        let text = text.replace('+', "-").replace('/', "_");
        URL_SAFE_NO_PAD.decode(text).ok()?
    };
    let known = match bytes.len() {
        16 => true,
        17 => bytes[0] == 0xdd,
        18..=199 => bytes[0] == 0xee,
        _ => false,
    };
    known.then_some(bytes)
}

fn visible(text: &str, limit: usize) -> bool {
    text.len() <= limit && !text.chars().any(char::is_control)
}

impl Proxy {
    /// What TDLib would refuse is refused here, before anything is saved.
    pub fn valid(&self) -> bool {
        let server = !self.server.is_empty()
            && visible(&self.server, 255)
            && !self.server.contains(char::is_whitespace);
        server
            && self.port != 0
            && match &self.kind {
                ProxyKind::Mtproto { secret } => secret_bytes(secret).is_some(),
                // The lengths of the SOCKS5 sign-in fields.
                ProxyKind::Socks5 { username, password } => {
                    visible(username, 127) && visible(password, 127)
                }
                ProxyKind::Http { username, password } => {
                    visible(username, 255) && visible(password, 255)
                }
            }
    }

    fn payload(&self) -> Result<Value, Error> {
        if !self.valid() {
            return Err(Error::InvalidRequest);
        }
        let kind = match &self.kind {
            ProxyKind::Mtproto { secret } => {
                let bytes = secret_bytes(secret).ok_or(Error::InvalidRequest)?;
                let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
                json!({"@type":"proxyTypeMtproto","secret":hex})
            }
            ProxyKind::Socks5 { username, password } => {
                json!({"@type":"proxyTypeSocks5","username":username,"password":password})
            }
            ProxyKind::Http { username, password } => {
                json!({"@type":"proxyTypeHttp","username":username,"password":password,"http_only":false})
            }
        };
        Ok(json!({"@type":"proxy","server":self.server,"port":self.port,"type":kind}))
    }

    /// Reaches Telegram through it, without using it for the session. TDLib
    /// answers even before the sign-in and its parameters.
    pub fn test(&self, seconds: u32) -> Result<Request, Error> {
        Request::new(json!({
            "@type":"testProxy","proxy":self.payload()?,"dc_id":TEST_DC,"timeout":seconds
        }))
    }

    /// Uses it from now on. TDLib keeps it in its database.
    pub fn enable(&self) -> Result<Request, Error> {
        Request::new(json!({
            "@type":"addProxy","proxy":self.payload()?,"enable":true,"comment":""
        }))
    }
}

/// Back to the direct connection.
pub fn disable() -> Result<Request, Error> {
    Request::new(json!({"@type":"disableProxy"}))
}

/// The proxies TDLib remembers.
pub fn known() -> Result<Request, Error> {
    Request::new(json!({"@type":"getProxies"}))
}

/// Forgets, of the answer to [`known`], every proxy not in use.
pub fn forget_unused(known: &Value) -> Result<Vec<Request>, Error> {
    known["proxies"]
        .as_array()
        .ok_or(Error::InvalidEnvelope)?
        .iter()
        .filter(|proxy| proxy["is_enabled"] == false)
        .filter_map(|proxy| proxy["id"].as_i64())
        .map(|id| Request::new(json!({"@type":"removeProxy","proxy_id":id})))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mtproto(secret: &str) -> Proxy {
        Proxy {
            server: "proxy.example.org".into(),
            port: 443,
            kind: ProxyKind::Mtproto {
                secret: secret.into(),
            },
        }
    }

    fn sent(request: Request) -> Value {
        serde_json::from_str(&request.with_id(1)).unwrap()
    }

    #[test]
    fn keys_are_read_as_in_the_links_and_sent_in_one_form() {
        let plain = "000102030405060708090a0b0c0d0e0f";
        assert!(mtproto(plain).valid());
        assert!(mtproto(&format!("dd{plain}")).valid());
        assert!(mtproto(&format!("ee{plain}6578616d706c65")).valid());
        let encoded = URL_SAFE_NO_PAD.encode([0xdd; 17]);
        let request = sent(mtproto(&encoded).enable().unwrap());
        assert_eq!(request["proxy"]["type"]["secret"], "dd".repeat(17));
        assert!(mtproto(&format!("{encoded}=")).valid());
        for wrong in ["", "zz", "0001", &format!("aa{plain}"), "not a key at all!"] {
            assert!(!mtproto(wrong).valid(), "{wrong}");
        }
    }

    #[test]
    fn bad_addresses_are_refused_before_any_request() {
        let good = mtproto("000102030405060708090a0b0c0d0e0f");
        for server in ["", "a b", "a\nb", &"a".repeat(256)] {
            let bad = Proxy {
                server: server.into(),
                ..good.clone()
            };
            assert!(!bad.valid());
            assert_eq!(bad.test(5).unwrap_err(), Error::InvalidRequest);
        }
        let port = Proxy { port: 0, ..good };
        assert!(!port.valid());
        let long = Proxy {
            server: "a".into(),
            port: 1,
            kind: ProxyKind::Socks5 {
                username: "u".repeat(128),
                password: String::new(),
            },
        };
        assert!(!long.valid());
    }

    #[test]
    fn it_round_trips_and_is_never_shown() {
        let text =
            r#"{"server":"h","port":1080,"kind":"socks5","username":"anna","password":"private"}"#;
        let proxy: Proxy = serde_json::from_str(text).unwrap();
        assert_eq!(
            serde_json::to_value(&proxy).unwrap(),
            serde_json::from_str::<Value>(text).unwrap()
        );
        let shown = format!("{proxy:?} {:?}", proxy.enable().unwrap());
        assert!(!shown.contains("private") && !shown.contains("anna"));
        // The user and the password may be left out.
        let open: Proxy =
            serde_json::from_str(r#"{"server":"h","port":8080,"kind":"http"}"#).unwrap();
        assert_eq!(sent(open.test(9).unwrap())["proxy"]["type"]["username"], "");
    }

    #[test]
    fn only_the_proxies_not_in_use_are_forgotten() {
        let known = json!({"@type":"addedProxies","proxies":[
            {"id":1,"is_enabled":false},{"id":2,"is_enabled":true},{"id":3,"is_enabled":false}]});
        let ids: Vec<Value> = forget_unused(&known)
            .unwrap()
            .into_iter()
            .map(|request| sent(request)["proxy_id"].clone())
            .collect();
        assert_eq!(ids, [json!(1), json!(3)]);
        assert!(forget_unused(&json!({"@type":"ok"})).is_err());
    }
}
