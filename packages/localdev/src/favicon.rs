//! Read a site's title and icon from the configured HTTP backend only.
use crate::config::{Route, authority};
use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::Bytes;
use html5ever::{parse_document, tendril::TendrilSink};
use http_body_util::{BodyExt, Empty};
use hyper::{Request, client::conn::http1, header};
use hyper_util::rt::TokioIo;
use image::{ImageFormat, ImageReader, Limits, RgbaImage};
use markup5ever_rcdom::{Handle, NodeData, RcDom};
use std::{io::Cursor, mem::DropGuard, time::Duration};
use tokio::{net::TcpStream, task::spawn_blocking, time::timeout};
use url::{Position, Url};

const HEAD_BYTES: usize = 96 * 1024;
const ICON_BYTES: usize = 512 * 1024;
const ICON_SIDE: u32 = 64;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SiteInfo {
    pub title: Option<String>,
    pub icon: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Icon {
    Remote(Url),
    Inline(Vec<u8>),
}

pub async fn discover(route: &Route, https_port: u16) -> Option<SiteInfo> {
    let root = Url::parse(&format!(
        "https://{}/",
        authority(&route.domain, https_port)
    ))
    .ok()?;
    let fallback = Icon::Remote(root.join("/favicon.ico").ok()?);
    let mut info = SiteInfo::default();
    // Keep the title even if a later icon request uses up the time budget.
    let _ = timeout(Duration::from_secs(3), async {
        let mut icons = Vec::new();
        if let Some((page, bytes)) = fetch(route, root, HEAD_BYTES).await
            && let Ok((title, links)) = spawn_blocking(move || head(&page, &bytes)).await
        {
            info.title = title;
            icons = links;
        }
        if !icons.contains(&fallback) {
            icons.push(fallback);
        }
        for icon in icons {
            let bytes = match icon {
                Icon::Remote(url) => fetch(route, url, ICON_BYTES).await.map(|(_, bytes)| bytes),
                Icon::Inline(bytes) => Some(bytes),
            };
            if let Some(bytes) = bytes
                && let Ok(Some(icon)) = spawn_blocking(move || png(&bytes)).await
            {
                info.icon = Some(icon);
                break;
            }
        }
    })
    .await;
    (info.title.is_some() || info.icon.is_some()).then_some(info)
}

fn same_origin(page: &Url, mut url: Url) -> Option<Url> {
    url.set_fragment(None);
    (url.origin() == page.origin()
        && url.username().is_empty()
        && url.password().is_none()
        && !url.path().starts_with("//")
        && url.as_str().len() <= 4096)
        .then_some(url)
}

async fn fetch(route: &Route, mut url: Url, limit: usize) -> Option<(Url, Vec<u8>)> {
    for _ in 0..3 {
        // Never resolve names from the page or follow a URL via the system proxy.
        let request = Request::get(&url[Position::BeforePath..Position::AfterQuery])
            .header(header::HOST, url.authority())
            .header("x-forwarded-host", url.authority())
            .header("x-forwarded-port", url.port_or_known_default()?)
            .header("x-forwarded-proto", "https")
            .header(header::ACCEPT_ENCODING, "identity")
            .header(header::CONNECTION, "close")
            .body(Empty::<Bytes>::new())
            .ok()?;
        let tcp = TcpStream::connect(route.target()).await.ok()?;
        let (mut sender, connection) = http1::handshake(TokioIo::new(tcp)).await.ok()?;
        // Abort the connection task on timeout, redirect or a body reaching its size limit.
        let _driver = DropGuard::new(tokio::spawn(connection), |task| task.abort());
        let response = sender.send_request(request).await.ok()?;
        if response.status().is_redirection() {
            let location = response.headers().get(header::LOCATION)?.to_str().ok()?;
            url = same_origin(&url, url.join(location).ok()?)?;
            continue;
        }
        if !response.status().is_success() {
            return None;
        }
        let mut bytes = Vec::new();
        let mut body = response.into_body();
        while let Some(frame) = body.frame().await {
            let Ok(chunk) = frame.ok()?.into_data() else {
                continue;
            };
            if chunk.len() > limit - bytes.len() {
                if limit == ICON_BYTES {
                    return None;
                }
                bytes.extend_from_slice(&chunk[..limit - bytes.len()]);
                break;
            }
            bytes.extend_from_slice(&chunk);
            if limit == HEAD_BYTES && bytes.len() == limit {
                break;
            }
        }
        return Some((url, bytes));
    }
    None
}

fn is_tag(node: &Handle, tag: &str) -> bool {
    matches!(&node.data, NodeData::Element { name, .. } if name.local == *tag)
}

fn element(parent: &Handle, tag: &str) -> Option<Handle> {
    parent
        .children
        .borrow()
        .iter()
        .find(|node| is_tag(node, tag))
        .cloned()
}

fn attr(node: &Handle, key: &str) -> Option<String> {
    let NodeData::Element { attrs, .. } = &node.data else {
        return None;
    };
    attrs
        .borrow()
        .iter()
        .find(|a| a.name.local == *key)
        .map(|a| a.value.to_string())
}

fn icon_link(node: &Handle, page: &Url, base: &Url) -> Option<Icon> {
    if !is_tag(node, "link")
        || !attr(node, "rel")?
            .split_ascii_whitespace()
            .any(|s| s.eq_ignore_ascii_case("icon") || s.eq_ignore_ascii_case("apple-touch-icon"))
    {
        return None;
    }
    let href = attr(node, "href").filter(|s| !s.trim().is_empty())?;
    let mut url = base.join(&href).ok()?;
    if url.scheme() == "data" {
        url.set_fragment(None);
        let (mime, bytes) = nsh_core::image::decode_data_uri(url.as_str()).ok()?;
        let matches_type = match mime.split(';').next()?.trim().to_ascii_lowercase().as_str() {
            "image/svg+xml" => is_svg(&bytes),
            "image/png" => image::guess_format(&bytes).ok()? == ImageFormat::Png,
            "image/jpeg" => image::guess_format(&bytes).ok()? == ImageFormat::Jpeg,
            "image/x-icon" | "image/vnd.microsoft.icon" => {
                image::guess_format(&bytes).ok()? == ImageFormat::Ico
            }
            _ => false,
        };
        return (matches_type && bytes.len() <= ICON_BYTES).then_some(Icon::Inline(bytes));
    }
    same_origin(page, url)
        .filter(|url| url != page)
        .map(Icon::Remote)
}

fn head(page: &Url, bytes: &[u8]) -> (Option<String>, Vec<Icon>) {
    // Wait for a real body node. Script text can contain fake tags, and
    // metadata after </head> can still be attached to the head before <body>.
    let dom = RcDom::default();
    let document = dom.document.clone();
    let mut parser = parse_document(dom, Default::default()).from_utf8();
    for chunk in bytes.chunks(1024) {
        parser.process(chunk.into());
        if element(&document, "html")
            .and_then(|html| element(&html, "body"))
            .is_some()
        {
            break;
        }
    }
    let dom = parser.finish();
    let Some(head) = element(&dom.document, "html").and_then(|html| element(&html, "head")) else {
        return Default::default();
    };
    let title = element(&head, "title").and_then(|node| {
        let children = node.children.borrow();
        let NodeData::Text { contents } = &children.first()?.data else {
            return None;
        };
        let title = contents
            .borrow()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .filter(|c| {
                !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
            .take(100)
            .collect::<String>();
        let title = title.trim();
        (!title.is_empty()).then(|| title.to_owned())
    });
    let base = element(&head, "base")
        .and_then(|node| attr(&node, "href"))
        .and_then(|href| page.join(&href).ok())
        .unwrap_or_else(|| page.clone());
    let mut icons = Vec::new();
    for icon in head
        .children
        .borrow()
        .iter()
        .filter_map(|node| icon_link(node, page, &base))
    {
        if !icons.contains(&icon) {
            icons.push(icon);
            if icons.len() == 3 {
                break;
            }
        }
    }
    (title, icons)
}

fn is_svg(bytes: &[u8]) -> bool {
    !bytes.starts_with(&[0x1f, 0x8b]) && nsh_core::svg::sniff(bytes)
}

// Some SVG exporters put a wide-gamut paint after an sRGB fallback in
// the same style. usvg resolves the cascade before parsing the color, so
// the unsupported declaration otherwise overrides the fallback with black.
fn svg_with_color_fallbacks(bytes: &[u8]) -> Option<Vec<u8>> {
    let svg = std::str::from_utf8(bytes).ok()?;
    if !bytes
        .windows(10)
        .any(|w| w.eq_ignore_ascii_case(b"display-p3"))
    {
        return None;
    }
    let doc = roxmltree::Document::parse(svg).ok()?;
    let mut patched = None;
    for style in doc.descendants().filter_map(|n| n.attribute_node("style")) {
        // Change only the original inline declarations. Do not reserialize
        // XML, resolve entities or alter the mask, gradients or filters.
        let range = style.range_value();
        let mut at = range.start;
        for decl in svg[range].split_inclusive(';') {
            let start = at;
            at += decl.len();
            let Some((property, value)) = decl.split_once(':') else {
                continue;
            };
            if matches!(
                property.trim(),
                "fill" | "stroke" | "stop-color" | "color" | "flood-color"
            ) && let Some((function, args)) = value.trim().split_once('(')
                && function.eq_ignore_ascii_case("color")
                && args
                    .split_ascii_whitespace()
                    .next()
                    .is_some_and(|v| v.eq_ignore_ascii_case("display-p3"))
            {
                patched.get_or_insert_with(|| bytes.to_vec())[start..at].fill(b' ');
            }
        }
    }
    patched
}

fn png(bytes: &[u8]) -> Option<String> {
    let pixels = if is_svg(bytes) {
        // NSH disallows file/URL references and bounds SVG layers. PNG uses
        // straight alpha, whereas NSH returns premultiplied RGBA.
        let fallback = svg_with_color_fallbacks(bytes);
        let mut raster =
            nsh_core::svg::rasterize(fallback.as_deref().unwrap_or(bytes), ICON_SIDE).ok()?;
        let (pixels, _) = raster.pixels.as_chunks_mut::<4>();
        for pixel in pixels {
            let alpha = u16::from(pixel[3]);
            if (1..255).contains(&alpha) {
                for c in &mut pixel[..3] {
                    *c = ((u16::from(*c) * 255 + alpha / 2) / alpha).min(255) as u8;
                }
            }
        }
        RgbaImage::from_raw(raster.width, raster.height, raster.pixels)?
    } else {
        let mut reader = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .ok()?;
        if !matches!(
            reader.format()?,
            ImageFormat::Png | ImageFormat::Ico | ImageFormat::Jpeg
        ) {
            return None;
        }
        let mut limits = Limits::default();
        limits.max_image_width = Some(1024);
        limits.max_image_height = Some(1024);
        limits.max_alloc = Some(16 * 1024 * 1024);
        reader.limits(limits);
        reader
            .decode()
            .ok()?
            .thumbnail(ICON_SIDE, ICON_SIDE)
            .to_rgba8()
    };
    if !pixels.pixels().any(|p| p[3] != 0) {
        return None;
    }
    let mut out = Vec::new();
    pixels
        .write_with_encoder(image::codecs::png::PngEncoder::new(&mut out))
        .ok()?;
    Some(format!("data:image/png;base64,{}", STANDARD.encode(out)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[cfg(target_os = "macos")]
    #[test]
    fn svg_favicons_can_render_text_with_a_system_font() {
        // A text-only icon becomes fully transparent without SVG text shaping.
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
          <text x="4" y="52" font-family="Helvetica" font-size="52">A</text>
        </svg>"#;
        assert!(png(svg).is_some());
    }

    #[test]
    fn svg_favicons_can_embed_a_png() {
        let data = STANDARD.encode(include_bytes!("../assets/Localdev-128.png"));
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
              <image width="64" height="64" href="data:image/png;base64,{data}"/>
            </svg>"#
        );
        assert!(png(svg.as_bytes()).is_some());
    }

    #[test]
    fn svg_icons_keep_the_srgb_fallback_and_mask_with_wide_gamut_styles() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8">
          <mask id="a" style="mask-type:alpha"><rect width="8" height="6" fill="#000"/></mask>
          <g mask="url(#a)">
            <rect width="4" height="8" style="fill:#863bff;fill:color(display-p3 .5252 .23 1);fill-opacity:1"/>
            <rect x="4" width="4" height="8" fill="#47bfff" style="fill: color(display-p3 .28 .75 1)"/>
          </g>
        </svg>"##;
        let url = png(svg).unwrap();
        let (_, data) = nsh_core::image::decode_data_uri(&url).unwrap();
        let pixels = image::load_from_memory(&data).unwrap().to_rgba8();
        assert_eq!(pixels.get_pixel(16, 24).0, [0x86, 0x3b, 0xff, 255]);
        assert_eq!(pixels.get_pixel(48, 24).0, [0x47, 0xbf, 0xff, 255]);
        assert_eq!(pixels.get_pixel(16, 61).0[3], 0);
    }

    #[test]
    fn only_head_links_on_the_original_origin_are_candidates() {
        let page = Url::parse("https://app.localhost/home/").unwrap();
        let (title, icons) = head(
            &page,
            br#"
            <base href="../assets/">
            <title>  A &amp;
                B&#x7F; </title>
            <script>const x = '<link rel=icon href="not-an-icon">'</script>
            <link rel=icon href="//other.localhost/logo">
            <link rel=icon href="https://app.localhost:8443/logo">
            <link rel=icon href="file:///tmp/icon.svg">
            <link rel="Shortcut ICON" href="logo.png?x=1&amp;y=2#top">
            <link rel=apple-touch-icon href="/apple.png">
            <body><link rel=icon href="/outside">
        "#,
        );
        assert_eq!(title.as_deref(), Some("A & B"));
        assert_eq!(
            icons,
            [
                Icon::Remote(page.join("/assets/logo.png?x=1&y=2").unwrap()),
                Icon::Remote(page.join("/apple.png").unwrap())
            ]
        );
        let long = format!("<title>{}</title>", "楼".repeat(150));
        assert_eq!(head(&page, long.as_bytes()).0.unwrap().chars().count(), 100);
    }

    #[test]
    fn chunked_head_keeps_split_utf8_and_metadata_before_the_real_body() {
        let page = Url::parse("https://app.localhost/").unwrap();
        let script = "<script>const text = '<body>';</script>";
        // The first byte of the title falls at the end of the second chunk.
        let padding = " ".repeat(2047 - script.len() - "<title>".len());
        let html = format!(
            "{script}{padding}<title>主页</title></head>\
             <link rel=icon href='/ok.png'><body><link rel=icon href='/late.png'>"
        );
        let (title, icons) = head(&page, html.as_bytes());
        assert_eq!(title.as_deref(), Some("主页"));
        assert_eq!(icons, [Icon::Remote(page.join("/ok.png").unwrap())]);
    }

    #[test]
    fn inline_icons_require_matching_image_types_and_share_the_png_decoder() {
        let page = Url::parse("https://app.localhost/").unwrap();
        let svg = "data:image/svg+xml;charset=utf-8,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 8 8'%3E%3Cpath fill='%230087ff' d='M0 0H8V8H0Z'/%3E%3C/svg%3E";
        let html = format!(
            r#"
            <link rel="icon" href="data:image/png;base64,not-valid!">
            <link rel="icon" href="{}">
            <link rel="icon" href="{}">
            <link rel="icon" href="{svg}">
        "#,
            svg.replace("image/svg+xml", "text/html"),
            svg.replace("image/svg+xml", "image/png")
        );
        let (_, icons) = head(&page, html.as_bytes());
        let [Icon::Inline(bytes)] = icons.as_slice() else {
            panic!("only the SVG icon should be accepted");
        };
        let url = png(bytes).unwrap();
        let (_, icons) = head(&page, format!("<link rel=icon href='{url}'>").as_bytes());
        let [Icon::Inline(bytes)] = icons.as_slice() else {
            panic!("the base64 PNG should be accepted");
        };
        assert!(png(bytes).is_some());
    }

    #[test]
    fn icons_are_normalized_and_invalid_images_rejected() {
        let pixels = RgbaImage::from_pixel(128, 128, image::Rgba([0, 128, 255, 255]));
        let image = image::DynamicImage::from(pixels);
        for format in [ImageFormat::Png, ImageFormat::Ico, ImageFormat::Jpeg] {
            let mut buf = Cursor::new(Vec::new());
            image.write_to(&mut buf, format).unwrap();
            let url =
                png(buf.get_ref()).unwrap_or_else(|| panic!("failed to normalize {format:?}"));
            let bytes = STANDARD
                .decode(url.strip_prefix("data:image/png;base64,").unwrap())
                .unwrap();
            let decoded = image::load_from_memory_with_format(&bytes, ImageFormat::Png).unwrap();
            assert_eq!((decoded.width(), decoded.height()), (ICON_SIDE, ICON_SIDE));
        }
        let mut buf = Cursor::new(Vec::new());
        RgbaImage::from_pixel(1025, 1, image::Rgba([255; 4]))
            .write_to(&mut buf, ImageFormat::Png)
            .unwrap();
        assert!(png(buf.get_ref()).is_none());
        assert!(png(b"<html>Index</html>").is_none());
        assert!(png(br#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><image href="https://elsewhere.invalid/test" width="32" height="32"/></svg>"#).is_none());
    }

    async fn backend() -> (TcpListener, Route) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = listener.local_addr().unwrap();
        let route = Route {
            domain: "app.localhost".into(),
            ip: target.ip(),
            port: target.port(),
            enabled: true,
        };
        (listener, route)
    }

    #[tokio::test]
    async fn fetch_closes_the_connection_on_cancellation_or_truncation() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        timeout(Duration::from_secs(3), async {
            for cancel in [true, false] {
                let (listener, route) = backend().await;
                let url = Url::parse("https://app.localhost/").unwrap();
                let client = tokio::spawn(async move { fetch(&route, url, 4).await });
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(socket.read_u8().await.unwrap());
                }
                if cancel {
                    client.abort();
                    assert!(client.await.unwrap_err().is_cancelled());
                } else {
                    // Keep the response incomplete so only the client can close the connection.
                    socket
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabcde")
                        .await
                        .unwrap();
                    let (_, body) = client.await.unwrap().unwrap();
                    assert_eq!(body, b"abcd");
                }
                assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
            }
        })
        .await
        .expect("fetch left a connection open");
    }

    #[tokio::test]
    async fn follows_local_paths_and_falls_back_after_external_redirect() {
        use http_body_util::Full;
        use hyper::{Response, server::conn::http1::Builder, service::service_fn};
        let (listener, route) = backend().await;
        let server = tokio::spawn(async move {
            for (port, path, redirect, body) in [
                (443, "/", Some("/app/"), ""),
                (
                    443,
                    "/app/",
                    None,
                    "<title>Local</title><link rel=icon href='icon'>",
                ),
                (
                    443,
                    "/app/icon",
                    Some("https://other.localhost/bad.svg"),
                    "",
                ),
                (
                    443,
                    "/favicon.ico",
                    None,
                    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><circle cx="16" cy="16" r="10" fill="red"/></svg>"#,
                ),
                (
                    443,
                    "/",
                    None,
                    "<title>只有标题</title><link rel=icon href='data:image/png;base64,invalid!'>",
                ),
                (443, "/favicon.ico", None, ""),
                (
                    8443,
                    "/",
                    None,
                    "<link rel=icon href='https://app.localhost/wrong'><link rel=icon href='https://app.localhost:8443/icon.svg'>",
                ),
                (
                    8443,
                    "/icon.svg",
                    None,
                    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><rect width="8" height="8"/></svg>"#,
                ),
            ] {
                let (stream, _) = listener.accept().await.unwrap();
                let service = service_fn(move |req| async move {
                    assert_eq!(req.uri().path(), path);
                    let host = if port == 443 {
                        "app.localhost"
                    } else {
                        "app.localhost:8443"
                    };
                    assert_eq!(req.headers()[header::HOST], host);
                    assert_eq!(req.headers()["x-forwarded-host"], host);
                    assert_eq!(req.headers()["x-forwarded-port"], port.to_string().as_str());
                    assert_eq!(req.headers()["x-forwarded-proto"], "https");
                    let mut response = Response::builder();
                    if let Some(location) = redirect {
                        response = response.status(302).header(header::LOCATION, location);
                    } else if body.is_empty() {
                        response = response.status(404);
                    }
                    Ok::<_, std::convert::Infallible>(
                        response.body(Full::new(Bytes::from(body))).unwrap(),
                    )
                });
                Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await
                    .unwrap();
            }
        });
        let info = discover(&route, 443).await.unwrap();
        assert_eq!(info.title.as_deref(), Some("Local"));
        assert!(info.icon.is_some());
        let info = discover(&route, 443).await.unwrap();
        assert_eq!(info.title.as_deref(), Some("只有标题"));
        assert!(info.icon.is_none());
        let info = discover(&route, 8443).await.unwrap();
        assert!(info.icon.is_some());
        timeout(Duration::from_secs(1), server)
            .await
            .unwrap()
            .unwrap();
    }
}
