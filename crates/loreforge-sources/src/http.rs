//! Fetching web pages, behind a trait so that tests can answer from recorded responses.

use std::fmt::Debug;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use crate::SourceError;

/// A future that can move between threads, boxed so traits holding async methods can be used
/// as `dyn Trait` (like an `async def` method on a Python protocol).
///
/// `Pin<Box<...>>` keeps the future at one address once it starts, which Rust requires of
/// futures that borrow from themselves; `'a` ties it to the values it borrows.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// How LoreForge names itself to web services: its name, version and project page, and no
/// personal details.
pub const USER_AGENT: &str = concat!(
    "LoreForge/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/Grubester2001/LoreForge)"
);

/// How long one request may take, as Calibre allows its sources.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// A server's answer: its status and body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    status: u16,
    body: Vec<u8>,
}

impl Response {
    /// An answer with HTTP `status` and `body`.
    #[must_use]
    pub const fn new(status: u16, body: Vec<u8>) -> Self {
        Self { status, body }
    }

    /// The HTTP status code.
    #[must_use]
    pub const fn status(&self) -> u16 {
        self.status
    }

    /// The body's bytes.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// The body, taking it out of the answer.
    #[must_use]
    pub fn into_body(self) -> Vec<u8> {
        self.body
    }

    /// The body if the status is a success (2xx).
    ///
    /// # Errors
    ///
    /// [`SourceError::Status`] naming `url` for any other status.
    pub fn success(self, url: &str) -> Result<Vec<u8>, SourceError> {
        if (200..300).contains(&self.status) {
            Ok(self.body)
        } else {
            Err(SourceError::Status {
                url: url.to_owned(),
                status: self.status,
            })
        }
    }
}

/// Something that can fetch a URL with HTTP GET.
///
/// `Send + Sync` lets one client be shared by sources running at the same time.
pub trait HttpClient: Debug + Send + Sync {
    /// Fetch `url`. Error statuses are answers, not errors: check [`Response::status`].
    ///
    /// # Errors
    ///
    /// [`SourceError::Network`] if no answer arrives.
    fn get<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Response, SourceError>>;
}

/// The real web, through `reqwest` with TLS from `rustls` and the operating system's
/// certificates, compressed answers accepted, a 30 second limit per request and LoreForge's
/// [`USER_AGENT`].
#[derive(Debug, Clone)]
pub struct ReqwestClient {
    client: reqwest::Client,
}

impl ReqwestClient {
    /// A client for the real web.
    ///
    /// # Errors
    ///
    /// [`SourceError::Client`] if TLS cannot be set up.
    pub fn new() -> Result<Self, SourceError> {
        reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map(|client| Self { client })
            .map_err(|error| SourceError::Client(error.to_string()))
    }
}

impl HttpClient for ReqwestClient {
    fn get<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Response, SourceError>> {
        // `Box::pin(async move { ... })` turns the async block into the boxed future the trait
        // returns.
        Box::pin(async move {
            let network = |error: reqwest::Error| SourceError::Network {
                url: url.to_owned(),
                reason: error.to_string(),
            };
            let response = self.client.get(url).send().await.map_err(network)?;
            let status = response.status().as_u16();
            let body = response.bytes().await.map_err(network)?;
            Ok(Response::new(status, body.to_vec()))
        })
    }
}

#[cfg(test)]
pub(crate) mod fake {
    //! Recorded answers for tests.

    use std::collections::HashMap;
    use std::sync::Mutex;

    use super::{BoxFuture, HttpClient, Response};
    use crate::SourceError;

    /// Answers each known URL with its recorded response, and anything else with 404; keeps
    /// the URLs asked for, in order.
    #[derive(Debug, Default)]
    pub struct FakeHttp {
        answers: HashMap<String, Response>,
        pub asked: Mutex<Vec<String>>,
    }

    impl FakeHttp {
        /// Answer `url` with `status` and `body`.
        pub fn answer(mut self, url: &str, status: u16, body: impl Into<Vec<u8>>) -> Self {
            self.answers
                .insert(url.to_owned(), Response::new(status, body.into()));
            self
        }

        /// The URLs asked for so far.
        pub fn asked(&self) -> Vec<String> {
            self.asked
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        }
    }

    impl HttpClient for FakeHttp {
        fn get<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Response, SourceError>> {
            self.asked
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(url.to_owned());
            let answer = self
                .answers
                .get(url)
                .cloned()
                .unwrap_or_else(|| Response::new(404, Vec::new()));
            Box::pin(async move { Ok(answer) })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn success_keeps_the_body_and_errors_name_the_url() {
        let ok = Response::new(200, b"body".to_vec()).success("https://a");
        let missing = Response::new(404, Vec::new()).success("https://b");

        assert_eq!(ok.ok(), Some(b"body".to_vec()));
        assert!(matches!(
            missing,
            Err(SourceError::Status { ref url, status: 404 }) if url == "https://b"
        ));
    }

    #[test]
    fn the_user_agent_names_only_the_project() {
        assert!(USER_AGENT.starts_with("LoreForge/"));
        assert!(USER_AGENT.contains("github.com/Grubester2001/LoreForge"));
    }
}
