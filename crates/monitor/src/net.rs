use std::error::Error;

/// Describes a request error with its cause and without the URL.
///
/// Telegram URLs contain the bot token and node URLs are private, while these texts end
/// up in logs, API responses and alerts.
pub fn describe_error(e: reqwest::Error) -> String {
    if e.is_timeout() {
        return "timed out".into();
    }
    root_cause(&e.without_url())
}

/// The innermost cause is the useful part, e.g. "Connection refused (os error 111)".
pub fn root_cause(mut e: &dyn Error) -> String {
    while let Some(next) = e.source() {
        e = next;
    }
    e.to_string()
}
