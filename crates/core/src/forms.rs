//! An explicit native form submission, including its encoded request body.

use crate::Error;
use url::Url;

#[derive(Clone, Debug, serde::Deserialize)]
pub struct FormSubmission {
    pub url: String,
    pub method: String,
    pub content_type: String,
    pub body: String,
}

impl FormSubmission {
    pub fn validate(&self) -> Result<Url, Error> {
        let url = Url::parse(&self.url).map_err(|_| Error::msg("Invalid form action"))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(Error::msg("Forms require an HTTP or HTTPS action"));
        }
        if !matches!(self.method.as_str(), "GET" | "POST") {
            return Err(Error::msg("Unsupported form method"));
        }
        if self.body.len() > 8 * 1024 * 1024 {
            return Err(Error::msg("Form data exceeds the 8 MiB limit"));
        }
        if self.method == "GET" && !self.body.is_empty() {
            return Err(Error::msg("GET form fields must be in the query string"));
        }
        if self.method == "POST"
            && !(self.content_type == "application/x-www-form-urlencoded"
                || self.content_type == "text/plain"
                || self
                    .content_type
                    .starts_with("multipart/form-data; boundary=cyberdog-"))
        {
            return Err(Error::msg("Unsupported form encoding"));
        }
        if self.content_type.contains(['\r', '\n']) {
            return Err(Error::msg("Invalid form encoding"));
        }
        Ok(url)
    }
}
