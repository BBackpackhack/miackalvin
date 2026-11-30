//! Native HTTP backend (reqwest + rustls).

use super::{Credentials, Inner, Method, ProgressFn, RawResponse, UploadData, UploadFile};
use crate::error::{ClientError, Result};
use std::time::Duration;

pub(super) fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("Miackalvin-client/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

fn method(m: Method) -> reqwest::Method {
    match m {
        Method::Get => reqwest::Method::GET,
        Method::Post => reqwest::Method::POST,
        Method::Put => reqwest::Method::PUT,
        Method::Patch => reqwest::Method::PATCH,
        Method::Delete => reqwest::Method::DELETE,
    }
}

fn authorize(rb: reqwest::RequestBuilder, creds: &Credentials) -> reqwest::RequestBuilder {
    match creds {
        Credentials::Bearer(t) => rb.bearer_auth(t),
        // Native clients have no cookie jar; cookie mode degrades to anonymous.
        Credentials::Cookie | Credentials::None => rb,
    }
}

async fn finish(
    resp: std::result::Result<reqwest::Response, reqwest::Error>,
) -> Result<RawResponse> {
    let resp = resp.map_err(|e| ClientError::Network(e.to_string()))?;
    let status = resp.status().as_u16();
    let body = resp
        .bytes()
        .await
        .map_err(|e| ClientError::Network(e.to_string()))?
        .to_vec();
    Ok(RawResponse { status, body })
}

pub(super) async fn send(
    inner: &Inner,
    creds: &Credentials,
    m: Method,
    url: String,
    body: Option<String>,
) -> Result<RawResponse> {
    let mut rb = authorize(inner.client.request(method(m), url), creds);
    if let Some(b) = body {
        rb = rb
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(b);
    }
    finish(rb.send().await).await
}

pub(super) async fn upload(
    inner: &Inner,
    creds: &Credentials,
    url: String,
    file: UploadFile,
    progress: Option<ProgressFn>,
) -> Result<RawResponse> {
    let UploadData::Bytes(data) = file.data;
    let total = data.len() as u64;
    if let Some(p) = &progress {
        p(0, total);
    }
    let part = reqwest::multipart::Part::bytes(data)
        .file_name(file.filename)
        .mime_str(&file.content_type)
        .map_err(|e| ClientError::Encode(e.to_string()))?;
    let form = reqwest::multipart::Form::new().part("file", part);
    let rb = authorize(inner.client.post(url), creds)
        .timeout(Duration::from_secs(600))
        .multipart(form);
    let out = finish(rb.send().await).await;
    if let Some(p) = &progress {
        p(total, total);
    }
    out
}
