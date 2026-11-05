use std::collections::BTreeMap;
use std::fmt;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::registry::LookupSpan;
use uuid::Uuid;

const CODES: &[&str] = &[
    "startup",
    "shutdown",
    "config_invalid",
    "lock_failed",
    "credentials_invalid",
    "auth_failed",
    "request_started",
    "request_finished",
];

#[derive(Default)]
struct SafeFields(BTreeMap<&'static str, String>);

impl Visit for SafeFields {
    fn record_debug(&mut self, field: &Field, _: &dyn fmt::Debug) {
        self.0.insert(field.name(), "[REDACTED]".into());
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        let allowed = (field.name() == "event_code" && CODES.contains(&value))
            || (field.name() == "operation_id"
                && value.len() == 36
                && Uuid::parse_str(value).is_ok_and(|id| id.to_string() == value));
        self.0.insert(
            field.name(),
            if allowed {
                value.to_owned()
            } else {
                "[REDACTED]".into()
            },
        );
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.0.insert(
            field.name(),
            if field.name() == "request_id" {
                value.to_string()
            } else {
                "[REDACTED]".into()
            },
        );
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.0.insert(
            field.name(),
            if field.name() == "success" {
                value.to_string()
            } else {
                "[REDACTED]".into()
            },
        );
    }
}

pub struct SafeEventFormat;

impl<S, N> FormatEvent<S, N> for SafeEventFormat
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
    N: for<'writer> FormatFields<'writer> + 'static,
{
    fn format_event(
        &self,
        _: &FmtContext<'_, S, N>,
        mut writer: tracing_subscriber::fmt::format::Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let mut fields = SafeFields::default();
        event.record(&mut fields);
        write!(writer, "level={}", event.metadata().level())?;
        for (name, value) in fields.0 {
            write!(writer, " {name}={value}")?;
        }
        writeln!(writer)
    }
}

pub fn install(level: super::config::LogLevel) -> Result<(), &'static str> {
    use super::config::LogLevel;
    let level = match level {
        LogLevel::Error => tracing::Level::ERROR,
        LogLevel::Warn => tracing::Level::WARN,
        LogLevel::Info => tracing::Level::INFO,
        LogLevel::Debug => tracing::Level::DEBUG,
        LogLevel::Trace => tracing::Level::TRACE,
    };
    tracing_subscriber::fmt()
        .with_max_level(level)
        .event_format(SafeEventFormat)
        .with_writer(std::io::stderr)
        .try_init()
        .map_err(|_| "logging initialization failed")
}

pub fn record(
    event_code: &'static str,
    request_id: Option<u64>,
    operation_id: Option<Uuid>,
    success: bool,
) {
    let operation = operation_id.map(|id| id.to_string());
    tracing::info!(
        event_code,
        request_id,
        operation_id = operation.as_deref(),
        success
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);
    impl Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn auth_failure_never_logs_untrusted_fields_messages_or_span_secrets() {
        let output = Arc::new(Mutex::new(Vec::new()));
        let buffer = output.clone();
        let subscriber = tracing_subscriber::fmt()
            .event_format(SafeEventFormat)
            .with_writer(move || Buffer(buffer.clone()))
            .finish();
        let operation_id = Uuid::new_v4();
        tracing::subscriber::with_default(subscriber, || {
            let span = tracing::info_span!("login", password = "span-secret");
            let _guard = span.enter();
            tracing::info!(
                event_code = "auth_failed",
                request_id = 42_u64,
                operation_id = operation_id.to_string().as_str(),
                phone = "+391234567890",
                code = "734582",
                api_hash = "sensitive-api-hash",
                path = "private-filename",
                caption = "private-caption",
                "secret embedded in free-form message"
            );
        });
        let log = String::from_utf8(output.lock().unwrap().clone()).unwrap();
        for secret in [
            "span-secret",
            "+391234567890",
            "734582",
            "sensitive-api-hash",
            "private-filename",
            "private-caption",
            "secret embedded",
        ] {
            assert!(!log.contains(secret));
        }
        assert!(log.contains("auth_failed"));
        assert!(log.contains("request_id=42"));
        assert!(log.contains(&operation_id.to_string()));
    }
}
