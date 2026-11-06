mod adapter;
mod auth_probe;
mod credentials;
#[cfg(windows)]
mod windows;

fn main() -> std::process::ExitCode {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--auth-probe")
    {
        return match auth_probe::run() {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Local authentication probe failed: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--adapter")
    {
        return match adapter::run() {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("TDLib adapter smoke failed: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--validate-env")
    {
        let arguments: Vec<_> = std::env::args_os().skip(2).collect();
        if arguments.len() != 1 {
            eprintln!("usage: gramvault-tdlib-smoke --validate-env ABSOLUTE_ENV_PATH");
            return std::process::ExitCode::FAILURE;
        }
        return match credentials::validate_file(std::path::Path::new(&arguments[0])) {
            Ok(()) => {
                println!(
                    "{}",
                    serde_json::json!({"credentials_valid":true,"values_printed":false,"logged_in":false})
                );
                std::process::ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("Credential configuration invalid: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    #[cfg(windows)]
    {
        match windows::run() {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("TDLib smoke test failed: {error}");
                std::process::ExitCode::FAILURE
            }
        }
    }
    #[cfg(not(windows))]
    {
        eprintln!(
            "Run this native DLL smoke test on Windows. WSL supports cross-target cargo check."
        );
        std::process::ExitCode::FAILURE
    }
}
