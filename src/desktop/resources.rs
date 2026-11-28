use std::borrow::Cow;
use wry::http::{Method, Request, Response, StatusCode, header};

const INDEX: &str = include_str!("../../ui/index.html");
const JAVASCRIPT: &str = "text/javascript; charset=utf-8";
const STYLESHEET: &str = "text/css; charset=utf-8";
const FONT: &str = "font/ttf";

pub fn serve(request: Request<Vec<u8>>, media_origin: &str) -> Response<Cow<'static, [u8]>> {
    if request.method() != Method::GET {
        return empty(StatusCode::METHOD_NOT_ALLOWED);
    }
    if request.uri().host() != Some("app") {
        return empty(StatusCode::NOT_FOUND);
    }
    let (content_type, data): (&str, Cow<'static, [u8]>) = match request.uri().path() {
        "/index.html" => (
            "text/html; charset=utf-8",
            INDEX
                .replace("openlib-media:", media_origin)
                .replace(
                    "object-src 'none'",
                    "frame-src 'none'; form-action 'none'; object-src 'none'",
                )
                .into_bytes()
                .into(),
        ),
        "/app.js" => (
            JAVASCRIPT,
            include_bytes!("../../ui/app.js").as_slice().into(),
        ),
        "/duplicates.js" => (
            JAVASCRIPT,
            include_bytes!("../../ui/duplicates.js").as_slice().into(),
        ),
        "/filetools.js" => (
            JAVASCRIPT,
            include_bytes!("../../ui/filetools.js").as_slice().into(),
        ),
        "/localapi.js" => (
            JAVASCRIPT,
            include_bytes!("../../ui/localapi.js").as_slice().into(),
        ),
        "/precision.js" => (
            JAVASCRIPT,
            include_bytes!("../../ui/precision.js").as_slice().into(),
        ),
        "/tools.js" => (
            JAVASCRIPT,
            include_bytes!("../../ui/tools.js").as_slice().into(),
        ),
        "/watch.js" => (
            JAVASCRIPT,
            include_bytes!("../../ui/watch.js").as_slice().into(),
        ),
        "/localapi.css" => (
            STYLESHEET,
            include_bytes!("../../ui/localapi.css").as_slice().into(),
        ),
        "/precision.css" => (
            STYLESHEET,
            include_bytes!("../../ui/precision.css").as_slice().into(),
        ),
        "/style.css" => (
            STYLESHEET,
            include_bytes!("../../ui/style.css").as_slice().into(),
        ),
        "/tools.css" => (
            STYLESHEET,
            include_bytes!("../../ui/tools.css").as_slice().into(),
        ),
        "/watch.css" => (
            STYLESHEET,
            include_bytes!("../../ui/watch.css").as_slice().into(),
        ),
        "/fonts/DMSans.ttf" => (
            FONT,
            include_bytes!("../../ui/fonts/DMSans.ttf")
                .as_slice()
                .into(),
        ),
        "/fonts/InstrumentSerif.ttf" => (
            FONT,
            include_bytes!("../../ui/fonts/InstrumentSerif.ttf")
                .as_slice()
                .into(),
        ),
        _ => return empty(StatusCode::NOT_FOUND),
    };
    Response::builder()
        .header(header::CONTENT_TYPE, content_type)
        .header("Referrer-Policy", "no-referrer")
        .header("X-Content-Type-Options", "nosniff")
        .body(data)
        .expect("valid resource response")
}

fn empty(status: StatusCode) -> Response<Cow<'static, [u8]>> {
    let mut response = Response::new(Cow::Borrowed(&[][..]));
    *response.status_mut() = status;
    response
}
