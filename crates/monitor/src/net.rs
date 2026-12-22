use std::error::Error;

/// Describes a request error with its cause and without the URL.
///
/// Telegram URLs contain the bot token and node URLs are private, while these texts end
/// up in logs, API responses and alerts.
pub fn describe_error(e: reqwest::Error) -> String {
    if e.is_timeout() {
        return "timed out".into();
    }
    let e = e.without_url();
    // The innermost cause is the useful part, e.g. "Connection refused (os error 111)".
    let mut cause: &dyn Error = &e;
    while let Some(next) = cause.source() {
        cause = next;
    }
    cause.to_string()
}
