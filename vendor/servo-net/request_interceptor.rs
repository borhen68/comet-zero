/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use content_security_policy::Destination;
use embedder_traits::{GenericEmbedderProxy, WebResourceRequest, WebResourceResponseMsg};
use log::error;
use net_traits::http_status::HttpStatus;
use net_traits::request::Request;
use net_traits::response::{Response, ResponseBody, ResponseType};
use net_traits::{NetworkError, ResourceFetchTimingContainer};

use crate::embedder::NetToEmbedderMsg;

#[derive(Clone)]
pub struct RequestInterceptor {
    embedder_proxy: GenericEmbedderProxy<NetToEmbedderMsg>,
}

/// [Comet Zero patch] Whether the player opens files of this kind (`comet-media`, `kinds.rs`).
fn plays(kind: &str) -> bool {
    matches!(
        kind,
        "video/mp4" |
            "video/x-m4v" |
            "video/quicktime" |
            "video/webm" |
            "video/x-matroska" |
            "audio/mp4" |
            "audio/x-m4a" |
            "audio/m4a" |
            "audio/webm" |
            "audio/mpeg" |
            "audio/mp3" |
            "audio/aac" |
            "audio/aacp" |
            "audio/ogg" |
            "audio/opus" |
            "audio/wav" |
            "audio/wave" |
            "audio/x-wav" |
            "audio/vnd.wave" |
            "audio/flac" |
            "audio/x-flac"
    )
}

impl RequestInterceptor {
    pub fn new(embedder_proxy: GenericEmbedderProxy<NetToEmbedderMsg>) -> RequestInterceptor {
        RequestInterceptor { embedder_proxy }
    }

    /// [Comet Zero patch] If the answer to `request` is not for a page to show, tell the
    /// embedder about it. Returns where to send the file, and what the page gets instead.
    pub(crate) fn divert(
        &self,
        request: &Request,
        response: &Response,
    ) -> Option<(std::sync::mpsc::Sender<WebResourceResponseMsg>, Response)> {
        let response = response.actual_response();
        let webview_id = request.target_webview_id?;
        if response.is_network_error() || !response.status.is_success() {
            if let Some(name) = request.save_as.clone() {
                // There is no file. A body that ends at once says so.
                self.embedder_proxy.send(NetToEmbedderMsg::DownloadReceived(
                    webview_id,
                    embedder_traits::WebResourceResponse::new(request.current_url().into_url()),
                    Some(name).filter(|name| !name.is_empty()),
                    std::sync::mpsc::channel().1,
                ));
            }
            return None;
        }
        let is_download = Self::is_download(request, response);
        let is_pdf = !is_download && Self::is_pdf_page(request, response);
        if !is_download && !is_pdf {
            if !Self::is_media_page(request, response) {
                return None;
            }
            // The player in that page asks for the file itself, piece by piece, so nobody
            // waits for this copy of it. The cache must not either.
            response
                .aborted
                .store(true, std::sync::atomic::Ordering::Release);
            let mut stand_in = response.clone();
            stand_in.aborted = Default::default();
            stand_in.headers.remove(http::header::CONTENT_LENGTH);
            stand_in.headers.remove(http::header::CONTENT_ENCODING);
            stand_in.body =
                servo_arc::Arc::new(parking_lot::Mutex::new(ResponseBody::Done(Vec::new())));
            return Some((
                std::sync::mpsc::channel().0,
                stand_in.to_filtered(ResponseType::Basic),
            ));
        }
        let (sender, receiver) = std::sync::mpsc::channel();
        let head = embedder_traits::WebResourceResponse::new(request.current_url().into_url())
            .headers(response.headers.clone());
        self.embedder_proxy.send(if is_download {
            let name = request.save_as.clone().filter(|name| !name.is_empty());
            NetToEmbedderMsg::DownloadReceived(webview_id, head, name, receiver)
        } else {
            NetToEmbedderMsg::PdfReceived(webview_id, head, receiver)
        });
        let stand_in = if is_download {
            Response::network_error(NetworkError::LoadCancelled)
        } else {
            Self::empty_page(response).to_filtered(ResponseType::Basic)
        };
        Some((sender, stand_in))
    }

    /// [Comet Zero patch] Whether to save the answer rather than show it: because the page
    /// asked for that, or because a navigation led to something that no page can be.
    fn is_download(request: &Request, response: &Response) -> bool {
        use http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
        use net_traits::mime_classifier::{MediaType, MimeClassifier};

        if request.save_as.is_some() {
            return true;
        }
        if !Self::is_navigation(request) ||
            !matches!(
                request.current_url().scheme(),
                "http" | "https" | "blob" | "data"
            )
        {
            return false;
        }
        let is_attachment = response
            .headers
            .get(CONTENT_DISPOSITION)
            .is_some_and(|value| {
                value
                    .as_bytes()
                    .trim_ascii_start()
                    .get(..10)
                    .is_some_and(|kind| kind.eq_ignore_ascii_case(b"attachment"))
            });
        if is_attachment {
            return true;
        }
        // `is_pdf_page` takes care of these.
        if Self::is_pdf_page(request, response) {
            return false;
        }
        response
            .headers
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()?.parse::<mime::Mime>().ok())
            .is_some_and(|mime| match MimeClassifier::get_media_type(&mime) {
                None | Some(MediaType::Font) => true,
                Some(MediaType::AudioVideo) => !plays(mime.essence_str()),
                Some(_) => false,
            })
    }

    fn is_navigation(request: &Request) -> bool {
        matches!(
            request.destination,
            Destination::Document | Destination::IFrame | Destination::Frame
        )
    }

    /// [Comet Zero patch] Whether a page or a frame is nothing but a film or a sound that the
    /// player knows.
    fn is_media_page(request: &Request, response: &Response) -> bool {
        Self::is_navigation(request) &&
            response
                .headers
                .get(http::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()?.parse::<mime::Mime>().ok())
                .is_some_and(|mime| plays(mime.essence_str()))
    }

    /// [Comet Zero patch] Whether a whole page, not only a frame in one, is a PDF.
    fn is_pdf_page(request: &Request, response: &Response) -> bool {
        matches!(request.destination, Destination::Document) &&
            request.target_webview_id.is_some() &&
            response.status.is_success() &&
            response
                .headers
                .get(http::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()?.parse::<mime::Mime>().ok())
                .is_some_and(|mime| mime.essence_str() == "application/pdf")
    }

    /// [Comet Zero patch] What stands in for a PDF: an empty document that is otherwise like
    /// the response, so that history and reloading work as for any page.
    fn empty_page(response: &Response) -> Response {
        use http::header::{
            CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HeaderValue,
            REFRESH,
        };

        let mut stand_in = response.clone();
        for header in [CONTENT_ENCODING, CONTENT_LENGTH, REFRESH] {
            stand_in.headers.remove(header);
        }
        stand_in.headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        stand_in.headers.insert(
            CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'none'"),
        );
        stand_in.body = servo_arc::Arc::new(parking_lot::Mutex::new(ResponseBody::Done(
            b"<!DOCTYPE html><title></title>".to_vec(),
        )));
        stand_in
    }

    pub(crate) async fn intercept_request(
        &self,
        request: &mut Request,
        response: &mut Option<Response>,
        timing_info: &ResourceFetchTimingContainer,
    ) {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        // [Comet Zero patch] A file that the page saves does not replace the page.
        let is_for_main_frame =
            matches!(request.destination, Destination::Document) && request.save_as.is_none();
        let web_resource_request = WebResourceRequest {
            method: request.method.clone(),
            url: request.url(),
            headers: request.headers.clone(),
            destination: request.destination,
            referrer_url: request.referrer.to_url().cloned(),
            is_for_main_frame,
            is_redirect: request.redirect_count > 0,
        };

        self.embedder_proxy
            .send(NetToEmbedderMsg::WebResourceRequested(
                request.target_webview_id,
                web_resource_request,
                sender,
            ));

        // TODO: use done_chan and run in CoreResourceThreadPool.
        let mut accumulated_body = Vec::new();
        while let Some(message) = receiver.recv().await {
            match message {
                WebResourceResponseMsg::Start(webresource_response) => {
                    let timing = timing_info.inner().clone();
                    let mut response_override =
                        Response::new(webresource_response.url.into(), timing);
                    response_override.headers = webresource_response.headers;
                    response_override.status = HttpStatus::new(
                        webresource_response.status_code,
                        webresource_response.status_message,
                    );
                    *response = Some(response_override);
                },
                WebResourceResponseMsg::SendBodyData(data) => {
                    accumulated_body.push(data);
                },
                WebResourceResponseMsg::FinishLoad => {
                    if accumulated_body.is_empty() {
                        break;
                    }
                    let Some(response) = response.as_mut() else {
                        error!("Received unexpected FinishLoad message");
                        break;
                    };
                    *response.body.lock() =
                        ResponseBody::Done(accumulated_body.into_iter().flatten().collect());
                    break;
                },
                WebResourceResponseMsg::CancelLoad => {
                    *response = Some(Response::network_error(NetworkError::LoadCancelled));
                    break;
                },
                WebResourceResponseMsg::DoNotIntercept => break,
            }
        }
    }
}
