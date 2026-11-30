//! Browser HTTP backend: `fetch` for JSON requests, `XMLHttpRequest` for
//! uploads (the only browser API with upload progress events).

use super::{Credentials, Method, ProgressFn, RawResponse, UploadData, UploadFile};
use crate::error::{ClientError, Result};
use futures::channel::oneshot;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

fn js_err(e: JsValue) -> ClientError {
    let msg = e
        .as_string()
        .or_else(|| {
            js_sys::Reflect::get(&e, &JsValue::from_str("message"))
                .ok()
                .and_then(|m| m.as_string())
        })
        .unwrap_or_else(|| "request failed".into());
    ClientError::Network(msg)
}

/// The double-submit CSRF token (`mk_csrf` cookie), if present.
pub fn csrf_token() -> Option<String> {
    let doc = web_sys::window()?
        .document()?
        .dyn_into::<web_sys::HtmlDocument>()
        .ok()?;
    let cookies = doc.cookie().ok()?;
    cookies
        .split(';')
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == "mk_csrf")
        .map(|(_, v)| v.to_string())
        .filter(|v| !v.is_empty())
}

pub(super) async fn send(
    creds: &Credentials,
    method: Method,
    url: String,
    body: Option<String>,
) -> Result<RawResponse> {
    let init = web_sys::RequestInit::new();
    init.set_method(method.as_str());
    let headers = web_sys::Headers::new().map_err(js_err)?;
    if let Some(b) = &body {
        headers
            .set("Content-Type", "application/json")
            .map_err(js_err)?;
        init.set_body(&JsValue::from_str(b));
    }
    match creds {
        Credentials::Bearer(t) => {
            headers
                .set("Authorization", &format!("Bearer {t}"))
                .map_err(js_err)?;
            init.set_credentials(web_sys::RequestCredentials::Omit);
        }
        Credentials::Cookie => {
            init.set_credentials(web_sys::RequestCredentials::Include);
            if method != Method::Get
                && let Some(c) = csrf_token()
            {
                headers.set("X-CSRF-Token", &c).map_err(js_err)?;
            }
        }
        Credentials::None => {
            init.set_credentials(web_sys::RequestCredentials::SameOrigin);
        }
    }
    init.set_headers(&headers);
    let req = web_sys::Request::new_with_str_and_init(&url, &init).map_err(js_err)?;
    let window = web_sys::window().ok_or_else(|| ClientError::Network("no window".into()))?;
    let resp: web_sys::Response = JsFuture::from(window.fetch_with_request(&req))
        .await
        .map_err(js_err)?
        .dyn_into()
        .map_err(js_err)?;
    let status = resp.status();
    let buf = JsFuture::from(resp.array_buffer().map_err(js_err)?)
        .await
        .map_err(js_err)?;
    let body = js_sys::Uint8Array::new(&buf).to_vec();
    Ok(RawResponse { status, body })
}

pub(super) async fn upload(
    creds: &Credentials,
    url: String,
    file: UploadFile,
    progress: Option<ProgressFn>,
) -> Result<RawResponse> {
    let blob = match file.data {
        UploadData::Blob(b) => b,
        UploadData::Bytes(bytes) => {
            let arr = js_sys::Uint8Array::from(bytes.as_slice());
            let parts = js_sys::Array::of1(&arr);
            let bag = web_sys::BlobPropertyBag::new();
            bag.set_type(&file.content_type);
            web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &bag).map_err(js_err)?
        }
    };
    let form = web_sys::FormData::new().map_err(js_err)?;
    form.append_with_blob_and_filename("file", &blob, &file.filename)
        .map_err(js_err)?;

    let xhr = web_sys::XmlHttpRequest::new().map_err(js_err)?;
    xhr.open_with_async("POST", &url, true).map_err(js_err)?;
    xhr.set_response_type(web_sys::XmlHttpRequestResponseType::Arraybuffer);
    match creds {
        Credentials::Bearer(t) => xhr
            .set_request_header("Authorization", &format!("Bearer {t}"))
            .map_err(js_err)?,
        Credentials::Cookie => {
            xhr.set_with_credentials(true);
            if let Some(c) = csrf_token() {
                xhr.set_request_header("X-CSRF-Token", &c).map_err(js_err)?;
            }
        }
        Credentials::None => {}
    }

    let (tx, rx) = oneshot::channel::<std::result::Result<(), String>>();
    let tx = std::rc::Rc::new(std::cell::RefCell::new(Some(tx)));
    let done = {
        let tx = tx.clone();
        Closure::<dyn FnMut(web_sys::Event)>::new(move |_e: web_sys::Event| {
            if let Some(t) = tx.borrow_mut().take() {
                let _ = t.send(Ok(()));
            }
        })
    };
    let failed = {
        let tx = tx.clone();
        Closure::<dyn FnMut(web_sys::Event)>::new(move |_e: web_sys::Event| {
            if let Some(t) = tx.borrow_mut().take() {
                let _ = t.send(Err("upload failed".into()));
            }
        })
    };
    xhr.set_onload(Some(done.as_ref().unchecked_ref()));
    xhr.set_onerror(Some(failed.as_ref().unchecked_ref()));
    xhr.set_onabort(Some(failed.as_ref().unchecked_ref()));
    let on_progress = progress.map(|p| {
        Closure::<dyn FnMut(web_sys::ProgressEvent)>::new(move |e: web_sys::ProgressEvent| {
            p(e.loaded() as u64, e.total() as u64);
        })
    });
    if let Some(cb) = &on_progress
        && let Ok(up) = xhr.upload()
    {
        up.set_onprogress(Some(cb.as_ref().unchecked_ref()));
    }
    xhr.send_with_opt_form_data(Some(&form)).map_err(js_err)?;
    let outcome = rx
        .await
        .map_err(|_| ClientError::Network("upload cancelled".into()))?;
    drop((done, failed, on_progress));
    outcome.map_err(ClientError::Network)?;
    let status = xhr.status().map_err(js_err)?;
    let body = xhr
        .response()
        .ok()
        .filter(|v| !v.is_null() && !v.is_undefined())
        .map(|buf| js_sys::Uint8Array::new(&buf).to_vec())
        .unwrap_or_default();
    Ok(RawResponse { status, body })
}
