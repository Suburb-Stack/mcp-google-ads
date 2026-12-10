use std::time::Duration;

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use reqwest::Url;
use serde_json::json;

use crate::config::Config;
use crate::error::{McpGoogleAdsError, Result};
use crate::safety::guards::check_blocked_operation;
use crate::safety::preview::{store_plan, ChangePlan};

/// Google Ads refuses an image asset over 5120 KB.
pub const MAX_IMAGE_BYTES: usize = 5120 * 1024;
const IMAGE_FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_IMAGE_SIDE: u32 = 10_000;
const WEBP_JPEG_QUALITY: u8 = 92;

/// An image fetched from a URL and checked, ready to be sent as an asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageInfo {
    pub mime_type: &'static str,
    pub width: u32,
    pub height: u32,
}

/// Upload an image asset from base64-encoded image data.
///
/// The image is created as an asset that can be linked to campaigns or asset groups.
///
/// Returns a ChangePlan preview that must be confirmed via `confirm_and_apply`.
pub fn upload_image_asset(
    config: &Config,
    customer_id: &str,
    asset_name: &str,
    image_data_base64: &str,
) -> Result<serde_json::Value> {
    check_upload(config, asset_name)?;

    if image_data_base64.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "Image data (base64) cannot be empty".to_string(),
        ));
    }

    let changes = json!({
        "asset_name": asset_name,
        "asset_type": "IMAGE",
        "data_size_bytes": image_data_base64.len()
    });
    plan_image_asset(customer_id, asset_name, image_data_base64, changes)
}

/// Upload an image asset from an image at a URL: the server fetches the file,
/// so the caller passes a short address and never the image's bytes.
///
/// The URL must be `https` on one of `GOOGLE_ADS_IMAGE_URL_HOSTS`; with none
/// configured no URL is fetched. The file must be a JPEG, PNG, GIF or WebP of
/// at most [`MAX_IMAGE_BYTES`], judged by its content and not its name. Google
/// Ads takes no WebP, so one is converted (to a PNG when it has transparency, a
/// JPEG otherwise). The preview carries the type, size and dimensions of what
/// will be sent.
pub async fn upload_image_asset_from_url(
    config: &Config,
    customer_id: &str,
    asset_name: &str,
    image_url: &str,
) -> Result<serde_json::Value> {
    check_upload(config, asset_name)?;
    let url = validate_image_url(image_url, &config.safety.image_url_hosts)?;
    let fetched = download_image(url.clone()).await?;
    // Suburb Stack-style image libraries serve WebP, which Google Ads refuses.
    let converted = is_webp(&fetched);
    let data = if converted {
        webp_to_jpeg_or_png(&fetched)?
    } else {
        fetched
    };
    let info = inspect_image(&data)?;

    let mut changes = json!({
        "asset_name": asset_name,
        "asset_type": "IMAGE",
        "source_url": url.as_str(),
        "mime_type": info.mime_type,
        "width": info.width,
        "height": info.height,
        "data_size_bytes": data.len(),
    });
    if converted {
        changes["converted_from"] = json!("image/webp");
    }
    let suits = suited_field_types(info.width, info.height);
    changes["suits_field_types"] = json!(suits);
    if suits.is_empty() {
        changes["note"] = json!(
            "This image's shape matches none of the Performance Max image slots (1.91:1 landscape \
             from 600x314, 1:1 square from 300x300, 4:5 portrait from 480x600, 1:1 logo from \
             128x128, 4:1 landscape logo from 512x128). Google checks the shape when the asset \
             is linked."
        );
    }
    plan_image_asset(customer_id, asset_name, &BASE64.encode(&data), changes)
}

fn check_upload(config: &Config, asset_name: &str) -> Result<()> {
    check_blocked_operation("upload_image_asset", &config.safety)?;
    if asset_name.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "Asset name cannot be empty".to_string(),
        ));
    }
    Ok(())
}

fn plan_image_asset(
    customer_id: &str,
    asset_name: &str,
    image_data_base64: &str,
    changes: serde_json::Value,
) -> Result<serde_json::Value> {
    let cid = crate::client::GoogleAdsClient::normalize_customer_id(customer_id);

    let operation = json!({
        "assetOperation": {
            "create": {
                "name": asset_name,
                "type": "IMAGE",
                "imageAsset": {
                    "data": image_data_base64
                }
            }
        }
    });

    let plan = ChangePlan::new(
        "upload_image_asset".to_string(),
        "asset".to_string(),
        "new".to_string(),
        cid,
        changes,
        false,
        vec![operation],
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

/// The URL as one this server will fetch: `https`, no credentials, the default
/// port, and a host the operator listed. The list is the whole defence against
/// being pointed at an address inside the server's own network, so there is no
/// "any host" setting.
pub fn validate_image_url(image_url: &str, allowed_hosts: &[String]) -> Result<Url> {
    let invalid = |why: &str| McpGoogleAdsError::Validation(format!("image_url {why}"));
    let allowed: Vec<String> = allowed_hosts
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| !h.is_empty())
        .collect();
    if allowed.is_empty() {
        return Err(invalid(
            "is not enabled on this server: no host is listed in GOOGLE_ADS_IMAGE_URL_HOSTS",
        ));
    }
    let url = Url::parse(image_url.trim()).map_err(|_| invalid("is not a URL"))?;
    if url.scheme() != "https" {
        return Err(invalid("must be an https URL"));
    }
    if !url.username().is_empty() || url.password().is_some() || url.port().is_some() {
        return Err(invalid("must not carry credentials or a port"));
    }
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    if !allowed.contains(&host) {
        return Err(invalid(&format!(
            "must be on one of this server's image hosts ({}), got '{}'",
            allowed.join(", "),
            host
        )));
    }
    Ok(url)
}

/// Fetch the file at `url`, refusing a redirect (it could lead off the allowed
/// host) and anything over [`MAX_IMAGE_BYTES`].
async fn download_image(url: Url) -> Result<Vec<u8>> {
    let failed = |why: String| McpGoogleAdsError::Validation(format!("image_url {why}"));
    let too_large = || {
        failed(format!(
            "is larger than the {} KB Google Ads takes for an image",
            MAX_IMAGE_BYTES / 1024
        ))
    };
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(IMAGE_FETCH_TIMEOUT)
        .build()?;
    let mut response = client
        .get(url)
        .header(reqwest::header::ACCEPT, "image/jpeg, image/png, image/gif")
        .send()
        .await
        .map_err(|e| failed(format!("could not be fetched: {}", e.without_url())))?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(failed(format!(
            "could not be fetched: the host answered {}",
            response.status().as_u16()
        )));
    }
    if response
        .content_length()
        .is_some_and(|n| n > MAX_IMAGE_BYTES as u64)
    {
        return Err(too_large());
    }
    let mut data = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| failed(format!("could not be read: {}", e.without_url())))?
    {
        if data.len() + chunk.len() > MAX_IMAGE_BYTES {
            return Err(too_large());
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

/// What the bytes are, from the bytes themselves: Google Ads takes a JPEG, a
/// PNG or a (static) GIF as an image asset, and nothing else.
pub fn inspect_image(data: &[u8]) -> Result<ImageInfo> {
    let refused = |what: &str| {
        McpGoogleAdsError::Validation(format!(
            "{what}. Google Ads takes a JPEG, PNG or static GIF image asset"
        ))
    };
    let be16 = |at: usize| u32::from(u16::from_be_bytes([data[at], data[at + 1]]));

    if data.starts_with(b"\x89PNG\r\n\x1a\n") && data.len() >= 24 {
        return Ok(ImageInfo {
            mime_type: "image/png",
            width: u32::from_be_bytes([data[16], data[17], data[18], data[19]]),
            height: u32::from_be_bytes([data[20], data[21], data[22], data[23]]),
        });
    }
    if (data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a")) && data.len() >= 10 {
        return Ok(ImageInfo {
            mime_type: "image/gif",
            width: u32::from(u16::from_le_bytes([data[6], data[7]])),
            height: u32::from(u16::from_le_bytes([data[8], data[9]])),
        });
    }
    if data.starts_with(b"\xff\xd8") {
        // Walk the segments to the frame header, which holds the dimensions.
        let mut at = 2;
        while at + 9 <= data.len() && data[at] == 0xff {
            let marker = data[at + 1];
            match marker {
                0xff => at += 1,
                0x01 | 0xd0..=0xd9 => at += 2,
                0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                    return Ok(ImageInfo {
                        mime_type: "image/jpeg",
                        width: be16(at + 7),
                        height: be16(at + 5),
                    });
                }
                _ => at += 2 + be16(at + 2) as usize,
            }
        }
        return Err(refused("The file is a JPEG that could not be read"));
    }
    if is_webp(data) {
        return Err(refused("The file is a WebP image"));
    }
    let head = String::from_utf8_lossy(&data[..data.len().min(512)]).to_ascii_lowercase();
    if head.contains("<svg") {
        return Err(refused("The file is an SVG"));
    }
    if head.contains("<html") || head.contains("<!doctype") {
        return Err(refused("The URL answered a web page, not an image file"));
    }
    Err(refused("The file is not an image Google Ads can use"))
}

fn is_webp(data: &[u8]) -> bool {
    data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP"
}

/// A WebP as a file Google Ads takes: a PNG when any pixel is transparent (a
/// logo, usually), a JPEG otherwise. An animation is read as its first frame.
fn webp_to_jpeg_or_png(data: &[u8]) -> Result<Vec<u8>> {
    let refused = |why: String| McpGoogleAdsError::Validation(format!("image_url {why}"));
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(data), image::ImageFormat::WebP);
    // A small file can claim a very large canvas.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_SIDE);
    limits.max_image_height = Some(MAX_IMAGE_SIDE);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|e| refused(format!("is a WebP that could not be converted: {e}")))?;

    let mut out = Vec::new();
    let transparent =
        decoded.color().has_alpha() && decoded.to_rgba8().pixels().any(|pixel| pixel.0[3] != 255);
    let written = if transparent {
        decoded.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
    } else {
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, WEBP_JPEG_QUALITY)
            .encode_image(&decoded.to_rgb8())
    };
    written.map_err(|e| refused(format!("is a WebP that could not be converted: {e}")))?;
    if out.len() > MAX_IMAGE_BYTES {
        return Err(refused(format!(
            "is a WebP that is larger than the {} KB Google Ads takes once converted",
            MAX_IMAGE_BYTES / 1024
        )));
    }
    Ok(out)
}

/// The Performance Max image slots an image of this size fits, by Google's
/// aspect ratios (within 1%) and minimum sizes. A hint for the preview: Google
/// makes the real check when the asset is linked.
fn suited_field_types(width: u32, height: u32) -> Vec<&'static str> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let ratio = f64::from(width) / f64::from(height);
    [
        ("MARKETING_IMAGE", 1.91, 600, 314),
        ("SQUARE_MARKETING_IMAGE", 1.0, 300, 300),
        ("PORTRAIT_MARKETING_IMAGE", 0.8, 480, 600),
        ("LOGO", 1.0, 128, 128),
        ("LANDSCAPE_LOGO", 4.0, 512, 128),
    ]
    .into_iter()
    .filter(|(_, wanted, min_width, min_height)| {
        (ratio - wanted).abs() <= wanted * 0.01 && width >= *min_width && height >= *min_height
    })
    .map(|(field_type, ..)| field_type)
    .collect()
}

/// Upload a text asset.
///
/// Creates a reusable text asset that can be linked to campaigns or asset groups.
///
/// Returns a ChangePlan preview that must be confirmed via `confirm_and_apply`.
pub fn upload_text_asset(
    config: &Config,
    customer_id: &str,
    asset_name: &str,
    text_content: &str,
) -> Result<serde_json::Value> {
    check_blocked_operation("upload_text_asset", &config.safety)?;

    if asset_name.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "Asset name cannot be empty".to_string(),
        ));
    }

    if text_content.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "Text content cannot be empty".to_string(),
        ));
    }

    let cid = crate::client::GoogleAdsClient::normalize_customer_id(customer_id);

    let operation = json!({
        "assetOperation": {
            "create": {
                "name": asset_name,
                "textAsset": {
                    "text": text_content
                }
            }
        }
    });

    let changes = json!({
        "asset_name": asset_name,
        "asset_type": "TEXT",
        "text_content": text_content
    });

    let plan = ChangePlan::new(
        "upload_text_asset".to_string(),
        "asset".to_string(),
        "new".to_string(),
        cid,
        changes,
        false,
        vec![operation],
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

/// Asset group field types accepted by `link_asset_to_asset_group`.
///
/// Performance Max rejects any other field type on an `assetGroupAsset`, and the
/// API error for a bad one is opaque, so we reject client-side instead.
pub const VALID_ASSET_GROUP_FIELD_TYPES: &[&str] = &[
    "HEADLINE",
    "DESCRIPTION",
    "LONG_HEADLINE",
    "BUSINESS_NAME",
    "MARKETING_IMAGE",
    "SQUARE_MARKETING_IMAGE",
    "PORTRAIT_MARKETING_IMAGE",
    "LOGO",
    "LANDSCAPE_LOGO",
    "YOUTUBE_VIDEO",
    "CALL_TO_ACTION_SELECTION",
];

/// Link an existing asset to a Performance Max asset group.
///
/// `upload_image_asset` only creates the asset — it lands in the account's asset
/// library unattached. A PMax asset group with no MARKETING_IMAGE,
/// SQUARE_MARKETING_IMAGE and LOGO is "Not eligible" and never serves, so this
/// is the step that actually makes an asset group deliverable.
///
/// Returns a ChangePlan preview that must be confirmed via `confirm_and_apply`.
pub fn link_asset_to_asset_group(
    config: &Config,
    customer_id: &str,
    asset_group_id: &str,
    asset_id: &str,
    field_type: &str,
) -> Result<serde_json::Value> {
    check_blocked_operation("link_asset_to_asset_group", &config.safety)?;

    if asset_group_id.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "Asset group ID cannot be empty".to_string(),
        ));
    }

    if asset_id.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "Asset ID cannot be empty".to_string(),
        ));
    }

    let field_type = field_type.to_uppercase();
    if !VALID_ASSET_GROUP_FIELD_TYPES.contains(&field_type.as_str()) {
        return Err(McpGoogleAdsError::Validation(format!(
            "Invalid asset group field type '{}'. Must be one of: {}",
            field_type,
            VALID_ASSET_GROUP_FIELD_TYPES.join(", ")
        )));
    }

    let cid = crate::client::GoogleAdsClient::normalize_customer_id(customer_id);

    let operation = json!({
        "assetGroupAssetOperation": {
            "create": {
                "assetGroup": format!("customers/{}/assetGroups/{}", cid, asset_group_id),
                "asset": format!("customers/{}/assets/{}", cid, asset_id),
                "fieldType": field_type
            }
        }
    });

    let changes = json!({
        "asset_group_id": asset_group_id,
        "asset_id": asset_id,
        "field_type": field_type
    });

    let plan = ChangePlan::new(
        "link_asset_to_asset_group".to_string(),
        "asset_group_asset".to_string(),
        asset_group_id.to_string(),
        cid,
        changes,
        false,
        vec![operation],
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

/// Take an asset off a Performance Max asset group: the reverse of
/// [`link_asset_to_asset_group`].
///
/// Only the link is removed. The asset stays in the account's asset library,
/// and any other asset group or campaign it is linked to keeps it. A link is
/// one asset in one field type, so an image linked as both MARKETING_IMAGE and
/// LOGO is two links and each is removed by its own call.
///
/// Google refuses a removal that would leave the asset group under its
/// minimums (a headline, a landscape image, a square image, a logo...), on
/// apply: link the replacement first.
///
/// Returns a ChangePlan preview that must be confirmed via `confirm_and_apply`.
pub fn remove_asset_from_asset_group(
    config: &Config,
    customer_id: &str,
    asset_group_id: &str,
    asset_id: &str,
    field_type: &str,
) -> Result<serde_json::Value> {
    check_blocked_operation("remove_asset_from_asset_group", &config.safety)?;

    // The IDs become a resource name, so they are held to digits.
    for (id, what) in [(asset_group_id, "Asset group ID"), (asset_id, "Asset ID")] {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(McpGoogleAdsError::Validation(format!(
                "{what} must be a numeric ID, got '{id}'"
            )));
        }
    }

    let field_type = field_type.to_uppercase();
    if !VALID_ASSET_GROUP_FIELD_TYPES.contains(&field_type.as_str()) {
        return Err(McpGoogleAdsError::Validation(format!(
            "Invalid asset group field type '{}'. Must be one of: {}",
            field_type,
            VALID_ASSET_GROUP_FIELD_TYPES.join(", ")
        )));
    }

    let cid = crate::client::GoogleAdsClient::normalize_customer_id(customer_id);
    let resource_name =
        format!("customers/{cid}/assetGroupAssets/{asset_group_id}~{asset_id}~{field_type}");

    let operation = json!({
        "assetGroupAssetOperation": {
            "remove": resource_name
        }
    });

    let changes = json!({
        "action": "REMOVE",
        "asset_group_id": asset_group_id,
        "asset_id": asset_id,
        "field_type": field_type,
        "resource_name": resource_name,
        "note": "Removes the link only: the asset stays in the account's asset library. Google refuses it on apply if it would leave the asset group under its minimum for this field type."
    });

    let plan = ChangePlan::new(
        "remove_asset_from_asset_group".to_string(),
        "asset_group_asset".to_string(),
        asset_group_id.to_string(),
        cid,
        changes,
        false,
        vec![operation],
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn hosts() -> Vec<String> {
        vec!["static.example.com".to_string()]
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut data = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR".to_vec();
        data.extend_from_slice(&width.to_be_bytes());
        data.extend_from_slice(&height.to_be_bytes());
        data.extend_from_slice(&[8, 6, 0, 0, 0]);
        data
    }

    fn webp(width: u32, height: u32, alpha: u8) -> Vec<u8> {
        let pixels = image::RgbaImage::from_pixel(width, height, image::Rgba([200, 30, 30, alpha]));
        let mut data = Vec::new();
        image::DynamicImage::ImageRgba8(pixels)
            .write_to(
                &mut std::io::Cursor::new(&mut data),
                image::ImageFormat::WebP,
            )
            .unwrap();
        data
    }

    #[test]
    fn test_webp_becomes_a_jpeg_or_a_png_with_transparency() {
        let opaque = webp_to_jpeg_or_png(&webp(600, 314, 255)).unwrap();
        assert_eq!(
            inspect_image(&opaque).unwrap(),
            ImageInfo {
                mime_type: "image/jpeg",
                width: 600,
                height: 314
            }
        );
        let logo = webp_to_jpeg_or_png(&webp(128, 128, 0)).unwrap();
        assert_eq!(
            inspect_image(&logo).unwrap(),
            ImageInfo {
                mime_type: "image/png",
                width: 128,
                height: 128
            }
        );
        let err = webp_to_jpeg_or_png(b"RIFF\x00\x00\x00\x00WEBPVP8 ").unwrap_err();
        assert!(err.to_string().contains("could not be converted"));
    }

    #[test]
    fn test_validate_image_url_accepts_an_allowed_host() {
        let url = validate_image_url(" https://Static.Example.com/acme/global/a.png ", &hosts());
        assert_eq!(
            url.unwrap().as_str(),
            "https://static.example.com/acme/global/a.png"
        );
    }

    #[test]
    fn test_validate_image_url_refusals() {
        for (url, why) in [
            ("http://static.example.com/a.png", "https"),
            ("https://evil.example.com/a.png", "image hosts"),
            ("https://static.example.com.evil.com/a.png", "image hosts"),
            (
                "https://static.example.com@169.254.169.254/a.png",
                "credentials",
            ),
            ("https://static.example.com:8443/a.png", "port"),
            ("file:///etc/passwd", "https"),
            ("not a url", "not a URL"),
        ] {
            let err = validate_image_url(url, &hosts()).unwrap_err().to_string();
            assert!(err.contains(why), "{url}: '{err}'");
        }
    }

    #[test]
    fn test_validate_image_url_needs_a_configured_host() {
        for none in [vec![], vec![String::new()]] {
            let err = validate_image_url("https://static.example.com/a.png", &none)
                .unwrap_err()
                .to_string();
            assert!(err.contains("GOOGLE_ADS_IMAGE_URL_HOSTS"), "'{err}'");
        }
    }

    #[test]
    fn test_inspect_image_reads_each_format() {
        assert_eq!(
            inspect_image(&png(1200, 628)).unwrap(),
            ImageInfo {
                mime_type: "image/png",
                width: 1200,
                height: 628
            }
        );
        let gif = b"GIF89a\x2c\x01\xc8\x00\x00\x00\x00";
        assert_eq!(
            inspect_image(gif).unwrap(),
            ImageInfo {
                mime_type: "image/gif",
                width: 300,
                height: 200
            }
        );
        // SOI, an APP0 segment, then a baseline frame header: 628 high, 1200 wide.
        let mut jpeg = b"\xff\xd8\xff\xe0\x00\x04JF".to_vec();
        jpeg.extend_from_slice(b"\xff\xc0\x00\x11\x08\x02\x74\x04\xb0\x03\x01\x22\x00");
        assert_eq!(
            inspect_image(&jpeg).unwrap(),
            ImageInfo {
                mime_type: "image/jpeg",
                width: 1200,
                height: 628
            }
        );
    }

    #[test]
    fn test_inspect_image_refuses_what_google_ads_does_not_take() {
        for (data, why) in [
            (&b"RIFF\x00\x00\x00\x00WEBPVP8 "[..], "WebP"),
            (&b"<?xml version=\"1.0\"?><svg xmlns=\"\">"[..], "SVG"),
            (&b"<!DOCTYPE html><html>"[..], "web page"),
            (&b"\xff\xd8\xff"[..], "JPEG that could not be read"),
            (&b""[..], "not an image"),
        ] {
            let err = inspect_image(data).unwrap_err().to_string();
            assert!(err.contains(why) && err.contains("JPEG, PNG"), "'{err}'");
        }
    }

    #[test]
    fn test_suited_field_types() {
        assert_eq!(suited_field_types(1200, 628), vec!["MARKETING_IMAGE"]);
        assert_eq!(
            suited_field_types(1200, 1200),
            vec!["SQUARE_MARKETING_IMAGE", "LOGO"]
        );
        assert_eq!(suited_field_types(200, 200), vec!["LOGO"]);
        assert_eq!(
            suited_field_types(960, 1200),
            vec!["PORTRAIT_MARKETING_IMAGE"]
        );
        assert_eq!(suited_field_types(1200, 300), vec!["LANDSCAPE_LOGO"]);
        assert!(suited_field_types(1600, 900).is_empty());
        assert!(suited_field_types(100, 100).is_empty());
    }

    #[tokio::test]
    async fn test_download_image_returns_the_bytes() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/a.png"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(png(600, 314)))
            .mount(&server)
            .await;
        let url = Url::parse(&format!("{}/a.png", server.uri())).unwrap();
        assert_eq!(download_image(url).await.unwrap(), png(600, 314));
    }

    #[tokio::test]
    async fn test_download_image_refuses_a_redirect_a_miss_and_a_large_file() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        for (at, response, why) in [
            (
                "/moved",
                ResponseTemplate::new(302).insert_header("location", "http://127.0.0.1:1/x"),
                "answered 302",
            ),
            ("/missing", ResponseTemplate::new(404), "answered 404"),
            (
                "/large",
                ResponseTemplate::new(200).set_body_bytes(vec![0u8; MAX_IMAGE_BYTES + 1]),
                "larger than the 5120 KB",
            ),
        ] {
            Mock::given(method("GET"))
                .and(path(at))
                .respond_with(response)
                .mount(&server)
                .await;
            let url = Url::parse(&format!("{}{at}", server.uri())).unwrap();
            let err = download_image(url).await.unwrap_err().to_string();
            assert!(err.contains(why), "{at}: '{err}'");
        }
    }

    #[tokio::test]
    async fn test_upload_image_asset_from_url_checks_before_it_fetches() {
        let mut config = Config::default();
        let url = "https://static.example.com/a.png";
        let err = upload_image_asset_from_url(&config, "123", "Logo", url).await;
        assert!(err.unwrap_err().to_string().contains("not enabled"));

        config.safety.image_url_hosts = hosts();
        let err = upload_image_asset_from_url(&config, "123", "", url).await;
        assert!(err.unwrap_err().to_string().contains("name"));

        config.safety.blocked_operations = vec!["upload_image_asset".to_string()];
        assert!(upload_image_asset_from_url(&config, "123", "Logo", url)
            .await
            .is_err());
    }

    #[test]
    fn test_upload_image_asset_success() {
        let config = Config::default();
        let result = upload_image_asset(&config, "123-456-7890", "Logo", "iVBORw0KGgoAAAANS");
        assert!(result.is_ok());
        let preview = result.ok().unwrap_or_default();
        assert_eq!(preview["operation"], "upload_image_asset");
    }

    #[test]
    fn test_upload_image_asset_empty_name() {
        let config = Config::default();
        let result = upload_image_asset(&config, "123-456-7890", "", "data");
        assert!(result.is_err());
    }

    #[test]
    fn test_upload_image_asset_empty_data() {
        let config = Config::default();
        let result = upload_image_asset(&config, "123-456-7890", "Logo", "");
        assert!(result.is_err());
    }

    #[test]
    fn test_upload_image_asset_blocked() {
        let mut config = Config::default();
        config.safety.blocked_operations = vec!["upload_image_asset".to_string()];
        let result = upload_image_asset(&config, "123-456-7890", "Logo", "data");
        assert!(result.is_err());
    }

    #[test]
    fn test_upload_text_asset_success() {
        let config = Config::default();
        let result = upload_text_asset(&config, "123-456-7890", "Headline Asset", "Buy Now");
        assert!(result.is_ok());
        let preview = result.ok().unwrap_or_default();
        assert_eq!(preview["operation"], "upload_text_asset");
    }

    #[test]
    fn test_upload_text_asset_empty_name() {
        let config = Config::default();
        let result = upload_text_asset(&config, "123-456-7890", "", "text");
        assert!(result.is_err());
    }

    #[test]
    fn test_upload_text_asset_empty_content() {
        let config = Config::default();
        let result = upload_text_asset(&config, "123-456-7890", "Name", "");
        assert!(result.is_err());
    }

    #[test]
    fn test_upload_text_asset_blocked() {
        let mut config = Config::default();
        config.safety.blocked_operations = vec!["upload_text_asset".to_string()];
        let result = upload_text_asset(&config, "123-456-7890", "Asset", "Some text");
        assert!(result.is_err());
        let err = result.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(err.contains("blocked"));
    }

    #[test]
    fn test_link_asset_to_asset_group_success() {
        let config = Config::default();
        let result = link_asset_to_asset_group(
            &config,
            "123-456-7890",
            "6738426770",
            "404988595285",
            "MARKETING_IMAGE",
        );
        assert!(result.is_ok());
        let preview = result.ok().unwrap_or_default();
        assert_eq!(preview["operation"], "link_asset_to_asset_group");
        assert_eq!(preview["changes"]["field_type"], "MARKETING_IMAGE");
    }

    #[test]
    fn test_link_asset_to_asset_group_lowercase_field_type_is_normalized() {
        let config = Config::default();
        let result = link_asset_to_asset_group(
            &config,
            "123-456-7890",
            "123",
            "456",
            "square_marketing_image",
        );
        assert!(result.is_ok());
        let preview = result.ok().unwrap_or_default();
        assert_eq!(preview["changes"]["field_type"], "SQUARE_MARKETING_IMAGE");
    }

    #[test]
    fn test_link_asset_to_asset_group_invalid_field_type() {
        let config = Config::default();
        let result = link_asset_to_asset_group(&config, "123-456-7890", "123", "456", "SITELINK");
        assert!(result.is_err());
        let err = result.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(err.contains("Invalid asset group field type"));
    }

    #[test]
    fn test_link_asset_to_asset_group_empty_ids() {
        let config = Config::default();
        assert!(link_asset_to_asset_group(&config, "123-456-7890", "", "456", "LOGO").is_err());
        assert!(link_asset_to_asset_group(&config, "123-456-7890", "123", "", "LOGO").is_err());
    }

    #[test]
    fn test_link_asset_to_asset_group_blocked() {
        let mut config = Config::default();
        config.safety.blocked_operations = vec!["link_asset_to_asset_group".to_string()];
        let result = link_asset_to_asset_group(&config, "123-456-7890", "123", "456", "LOGO");
        assert!(result.is_err());
        let err = result.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(err.contains("blocked"));
    }
    #[test]
    fn test_remove_asset_from_asset_group_names_the_link() {
        let config = Config::default();
        let preview = remove_asset_from_asset_group(
            &config,
            "123-456-7890",
            "6738426770",
            "404988595285",
            "marketing_image",
        )
        .unwrap();
        assert_eq!(preview["operation"], "remove_asset_from_asset_group");
        assert_eq!(preview["changes"]["action"], "REMOVE");
        assert_eq!(
            preview["changes"]["resource_name"],
            "customers/1234567890/assetGroupAssets/6738426770~404988595285~MARKETING_IMAGE"
        );
    }

    #[test]
    fn test_remove_asset_from_asset_group_refusals() {
        let config = Config::default();
        for (group, asset, field_type, why) in [
            ("", "456", "LOGO", "Asset group ID"),
            ("123", "", "LOGO", "Asset ID"),
            ("123~9", "456", "LOGO", "Asset group ID"),
            ("123", "customers/1/assets/456", "LOGO", "Asset ID"),
            ("123", "456", "SITELINK", "Invalid asset group field type"),
        ] {
            let err = remove_asset_from_asset_group(&config, "123", group, asset, field_type)
                .unwrap_err()
                .to_string();
            assert!(err.contains(why), "'{err}'");
        }
        let mut blocked = Config::default();
        blocked.safety.blocked_operations = vec!["remove_asset_from_asset_group".to_string()];
        let err = remove_asset_from_asset_group(&blocked, "123", "123", "456", "LOGO").unwrap_err();
        assert!(err.to_string().contains("blocked"));
    }
}
