//! Blocking HTTP client for the crew ssh service.
//!
//! Redirects are off, timeouts are bounded, and every failure maps to a fixed
//! `Failure`: response bodies, URLs and the token never reach an error.

use std::io::Read;
use std::time::Duration;

use reqwest::blocking::Client as Http;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use reqwest::{StatusCode, redirect};

use super::env::CrewEnv;
use super::{CREW_DENIED, CREW_ERROR, CREW_INVALID, CREW_UNREACHABLE};
use crate::Failure;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BODY_BYTES: u64 = 256 * 1024;

pub(super) struct Reply {
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

pub(super) struct Client<'a> {
    http: Http,
    env: &'a CrewEnv,
}

impl<'a> Client<'a> {
    pub fn new(env: &'a CrewEnv) -> Result<Self, Failure> {
        let http = Http::builder()
            .redirect(redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|_| CREW_ERROR)?;
        Ok(Self { http, env })
    }

    pub fn fetch_hosts(&self) -> Result<Reply, Failure> {
        self.get(&["v1", "ssh", "hosts"], None)
    }

    pub fn fetch_config(&self, from: &str) -> Result<Reply, Failure> {
        self.get(&["v1", "ssh", "config"], Some(from))
    }

    fn get(&self, segments: &[&str], from: Option<&str>) -> Result<Reply, Failure> {
        let mut url = self.env.base.clone();
        url.path_segments_mut()
            .map_err(|_| CREW_ERROR)?
            .pop_if_empty()
            .extend(segments);
        if let Some(from) = from {
            url.query_pairs_mut().append_pair("from", from);
        }
        let mut auth =
            HeaderValue::from_str(&format!("Bearer {}", self.env.token)).map_err(|_| CREW_ERROR)?;
        auth.set_sensitive(true);

        let response = self
            .http
            .get(url)
            .header(AUTHORIZATION, auth)
            .send()
            .map_err(|_| CREW_UNREACHABLE)?;
        match response.status() {
            StatusCode::BAD_REQUEST => return Err(CREW_DENIED),
            status if !status.is_success() => return Err(CREW_ERROR),
            _ => {}
        }
        let headers = response.headers().clone();
        let mut body = Vec::new();
        response
            .take(MAX_BODY_BYTES + 1)
            .read_to_end(&mut body)
            .map_err(|_| CREW_UNREACHABLE)?;
        if body.len() as u64 > MAX_BODY_BYTES {
            return Err(CREW_INVALID);
        }
        Ok(Reply { headers, body })
    }
}
