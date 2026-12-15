use serde_json::json;

use crate::config::Config;
use crate::error::{McpGoogleAdsError, Result};
use crate::models::{AdStatus, NextActionHint};
use crate::safety::guards::{
    check_blocked_operation, check_budget_cap, validate_description, validate_display_path,
    validate_final_url, validate_headline,
};
use crate::safety::preview::{store_plan, ChangePlan};
use crate::tools::assets::VALID_ASSET_GROUP_FIELD_TYPES;
use crate::tools::audiences::{signal_operations, validate_search_themes};
use crate::tools::geo::CampaignLocations;
use crate::tools::pmax_settings::PmaxAutomation;

/// Convert a dollar amount to micros (Google Ads uses micros: $1 = 1_000_000).
fn dollars_to_micros(dollars: f64) -> i64 {
    (dollars * 1_000_000.0) as i64
}

/// Parameters for creating a Performance Max campaign.
pub struct CreatePmaxCampaignParams<'a> {
    pub config: &'a Config,
    pub customer_id: &'a str,
    pub campaign_name: &'a str,
    pub daily_budget: f64,
    pub bidding_strategy: &'a str,
    pub final_urls: Vec<String>,
    pub headlines: Vec<String>,
    pub long_headlines: Vec<String>,
    pub descriptions: Vec<String>,
    pub business_name: &'a str,
    pub geo_target_ids: Vec<String>,
    /// Radius targets, exclusions and the location option.
    pub locations: CampaignLocations,
    /// Image assets that already exist in the account, by asset ID.
    pub images: PmaxImageAssets,
    /// Brand Guidelines. `None` is Google's own default for a new campaign: on.
    pub brand_guidelines_enabled: Option<bool>,
    /// YouTube videos for the asset group, by video ID or URL. Up to 15,
    /// optional: without one Google may make videos from the other assets.
    pub youtube_video_ids: Vec<String>,
    /// Final URL expansion, text customisation and video enhancements. What
    /// is `None` stays at Google's default for Performance Max: on.
    pub automation: PmaxAutomation,
    pub start_paused: bool,
}

/// The image assets a Performance Max campaign is created with. Each is the
/// ID of an asset already in the account (`upload_image_asset`, applied):
/// Google wants the asset group and its minimum assets in one request, so
/// images cannot be linked afterwards.
#[derive(Debug, Clone, Default)]
pub struct PmaxImageAssets {
    /// Landscape images, 1.91:1. 1 to 20.
    pub marketing_image_asset_ids: Vec<String>,
    /// Square images, 1:1. 1 to 20.
    pub square_marketing_image_asset_ids: Vec<String>,
    /// Portrait images, 4:5. Up to 20, optional.
    pub portrait_marketing_image_asset_ids: Vec<String>,
    /// Square logos, 1:1. 1 to 5.
    pub logo_asset_ids: Vec<String>,
    /// Landscape logos, 4:1. Optional.
    pub landscape_logo_asset_ids: Vec<String>,
}

/// An asset ID as a bare number, from "123" or "customers/1/assets/123".
fn parse_asset_id(asset_id: &str, param: &str) -> Result<String> {
    let trimmed = asset_id.trim();
    let id = trimmed.rsplit("/assets/").next().unwrap_or(trimmed);
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        return Err(McpGoogleAdsError::Validation(format!(
            "{} takes the numeric IDs of image assets already in the account \
             (upload each with upload_image_asset and apply it first), got '{}'",
            param, asset_id
        )));
    }
    Ok(id.to_string())
}

/// Parse one list of asset IDs and hold it to Google's count for its role.
fn parse_asset_ids(ids: &[String], param: &str, min: usize, max: usize) -> Result<Vec<String>> {
    if ids.len() < min || ids.len() > max {
        return Err(McpGoogleAdsError::Validation(format!(
            "PMax requires {}-{} {}, got {}. Google creates the asset group only \
             with its images in the same request: upload each with upload_image_asset, \
             apply it, and pass the asset IDs here.",
            min,
            max,
            param,
            ids.len()
        )));
    }
    ids.iter().map(|id| parse_asset_id(id, param)).collect()
}

/// Hold an asset group's text to Google's counts and lengths: 3-15 headlines
/// (30 chars), 1-5 long headlines (90 chars), 2-5 descriptions (90 chars).
fn validate_text_assets(
    headlines: &[String],
    long_headlines: &[String],
    descriptions: &[String],
) -> Result<()> {
    if headlines.len() < 3 || headlines.len() > 15 {
        return Err(McpGoogleAdsError::Validation(format!(
            "PMax requires 3-15 headlines, got {}",
            headlines.len()
        )));
    }
    if long_headlines.is_empty() || long_headlines.len() > 5 {
        return Err(McpGoogleAdsError::Validation(format!(
            "PMax requires 1-5 long headlines, got {}",
            long_headlines.len()
        )));
    }
    if descriptions.len() < 2 || descriptions.len() > 5 {
        return Err(McpGoogleAdsError::Validation(format!(
            "PMax requires 2-5 descriptions, got {}",
            descriptions.len()
        )));
    }
    for headline in headlines {
        validate_headline(headline)?;
    }
    // Long headlines share the description limit, 90 chars.
    for text in long_headlines.iter().chain(descriptions) {
        validate_description(text)?;
    }
    Ok(())
}

/// Business name, max 25 chars.
fn validate_business_name(business_name: &str) -> Result<()> {
    if business_name.len() > 25 {
        return Err(McpGoogleAdsError::Validation(format!(
            "Business name exceeds 25 character limit ({} chars)",
            business_name.len()
        )));
    }
    Ok(())
}

/// One `assetOperation` creating a text asset under a temporary resource name.
fn text_asset_create(asset_resource: &str, text: &str) -> serde_json::Value {
    json!({
        "assetOperation": {
            "create": {
                "resourceName": asset_resource,
                "textAsset": {
                    "text": text
                }
            }
        }
    })
}

/// One `assetGroupAssetOperation` linking an asset to an asset group.
fn asset_group_asset_link(
    asset_group_resource: &str,
    asset_resource: &str,
    field_type: &str,
) -> serde_json::Value {
    json!({
        "assetGroupAssetOperation": {
            "create": {
                "assetGroup": asset_group_resource,
                "asset": asset_resource,
                "fieldType": field_type
            }
        }
    })
}

/// Create a Performance Max campaign as an atomic batch.
///
/// Uses temporary resource IDs: -1 for budget, -2 for campaign, -3 for asset group.
/// Text assets (headlines, long headlines, descriptions, business name) are
/// created in the request. Images and logos are assets already in the account
/// (`upload_image_asset`), named by ID, and linked in the same request: Google
/// refuses an asset group created without its minimum images.
///
/// Brand Guidelines (on unless `brand_guidelines_enabled` is `Some(false)`,
/// as for any new campaign at Google): the business name and the logos are
/// linked to the campaign. Off, they are linked to the asset group.
///
/// Operation order follows Google's guidance: budget, campaign, location
/// criteria, every asset create, campaign assets, the asset group, then every
/// asset group link, so nothing is referenced before it is created.
///
/// Validations:
/// - 3-15 headlines (max 30 chars each)
/// - 1-5 long headlines (max 90 chars each)
/// - 2-5 descriptions (max 90 chars each)
/// - business_name max 25 chars
/// - budget cap check
/// - at least one final URL
/// - 1-20 landscape and 1-20 square images, 1-5 logos (5 logos of both shapes
///   in all under Brand Guidelines)
/// - geo target IDs numeric, proximity targets within Google's ranges
///
/// Returns a ChangePlan preview that must be confirmed via `confirm_and_apply`.
pub fn create_pmax_campaign(params: &CreatePmaxCampaignParams) -> Result<serde_json::Value> {
    check_blocked_operation("create_pmax_campaign", &params.config.safety)?;
    check_budget_cap(params.daily_budget, &params.config.safety)?;

    validate_text_assets(
        &params.headlines,
        &params.long_headlines,
        &params.descriptions,
    )?;
    validate_business_name(params.business_name)?;

    if params.final_urls.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "At least one final URL is required".to_string(),
        ));
    }

    params.locations.validate(&params.geo_target_ids)?;

    let images = &params.images;
    let marketing_images = parse_asset_ids(
        &images.marketing_image_asset_ids,
        "marketing_image_asset_ids (landscape 1.91:1)",
        1,
        20,
    )?;
    let square_images = parse_asset_ids(
        &images.square_marketing_image_asset_ids,
        "square_marketing_image_asset_ids (1:1)",
        1,
        20,
    )?;
    let portrait_images = parse_asset_ids(
        &images.portrait_marketing_image_asset_ids,
        "portrait_marketing_image_asset_ids (4:5)",
        0,
        20,
    )?;
    let logos = parse_asset_ids(&images.logo_asset_ids, "logo_asset_ids (1:1)", 1, 5)?;
    let landscape_logos = parse_asset_ids(
        &images.landscape_logo_asset_ids,
        "landscape_logo_asset_ids (4:1)",
        0,
        20,
    )?;
    let brand_guidelines = params.brand_guidelines_enabled.unwrap_or(true);
    if brand_guidelines && logos.len() + landscape_logos.len() > 5 {
        return Err(McpGoogleAdsError::Validation(format!(
            "With Brand Guidelines on, a campaign takes at most 5 logos in all \
             (logo_asset_ids plus landscape_logo_asset_ids), got {}",
            logos.len() + landscape_logos.len()
        )));
    }

    let youtube_videos = parse_youtube_video_ids(&params.youtube_video_ids, "youtube_video_ids")?;
    let asset_automation_settings = params.automation.merged_settings(&[])?;

    let cid = crate::client::GoogleAdsClient::normalize_customer_id(params.customer_id);
    let mut operations: Vec<serde_json::Value> = Vec::new();

    // 1. Campaign budget (temp resource ID -1)
    let budget_resource = format!("customers/{}/campaignBudgets/-1", cid);
    operations.push(json!({
        "campaignBudgetOperation": {
            "create": {
                "name": format!("{} Budget", params.campaign_name),
                "amountMicros": dollars_to_micros(params.daily_budget).to_string(),
                "deliveryMethod": "STANDARD",
                // Must be explicit: budgets default to shared, and Google rejects
                // a shared budget on a Performance Max campaign with
                // BIDDING_STRATEGY_TYPE_INCOMPATIBLE_WITH_SHARED_BUDGET.
                "explicitlyShared": false,
                "resourceName": budget_resource
            }
        }
    }));

    // 2. Campaign (temp resource ID -2)
    let campaign_resource = format!("customers/{}/campaigns/-2", cid);
    let resolved_status = if params.start_paused {
        AdStatus::Paused
    } else {
        AdStatus::Enabled
    };

    let mut campaign_create = json!({
        "name": params.campaign_name,
        "status": resolved_status.as_api_str(),
        "advertisingChannelType": "PERFORMANCE_MAX",
        "campaignBudget": budget_resource,
        // Required on every campaign create since the EU political ads
        // regulation; omitting it fails with fieldError=REQUIRED.
        "containsEuPoliticalAdvertising": "DOES_NOT_CONTAIN_EU_POLITICAL_ADVERTISING",
        // Always stated. Left out, Google turns Brand Guidelines on for a new
        // campaign and then refuses the create for want of campaign-level
        // brand assets; it cannot be changed afterwards.
        "brandGuidelinesEnabled": brand_guidelines,
        "resourceName": campaign_resource
    });

    params.locations.apply_geo_target_type(&mut campaign_create);
    // Only the switches that were passed: the rest stay at Google's defaults.
    if !asset_automation_settings.is_empty() {
        campaign_create["assetAutomationSettings"] = json!(asset_automation_settings);
    }

    // Apply bidding strategy
    match params.bidding_strategy {
        "MAXIMIZE_CONVERSIONS" => {
            campaign_create
                .as_object_mut()
                .map(|o| o.insert("maximizeConversions".to_string(), json!({})));
        }
        "MAXIMIZE_CONVERSION_VALUE" => {
            campaign_create
                .as_object_mut()
                .map(|o| o.insert("maximizeConversionValue".to_string(), json!({})));
        }
        "TARGET_CPA" => {
            campaign_create
                .as_object_mut()
                .map(|o| o.insert("maximizeConversions".to_string(), json!({})));
        }
        _ => {
            campaign_create
                .as_object_mut()
                .map(|o| o.insert("maximizeConversions".to_string(), json!({})));
        }
    }

    operations.push(json!({
        "campaignOperation": {
            "create": campaign_create
        }
    }));

    // 3. Geo targets
    for geo_id in &params.geo_target_ids {
        operations.push(json!({
            "campaignCriterionOperation": {
                "create": {
                    "campaign": campaign_resource,
                    "location": {
                        "geoTargetConstant": format!("geoTargetConstants/{}", geo_id)
                    }
                }
            }
        }));
    }

    // 3b. Radius targets and excluded locations
    operations.extend(params.locations.criterion_operations(&campaign_resource));

    // 4. Text assets. Every asset create comes before any link (Google's
    // "all AssetOperations before all AssetGroupAssetOperations").
    let asset_group_resource = format!("customers/{}/assetGroups/-3", cid);
    let asset_resource_for = |asset_id: &str| format!("customers/{}/assets/{}", cid, asset_id);
    let mut campaign_links: Vec<serde_json::Value> = Vec::new();
    let mut asset_group_links: Vec<serde_json::Value> = Vec::new();
    let campaign_link = |asset: &str, field_type: &str| {
        json!({
            "campaignAssetOperation": {
                "create": {
                    "campaign": campaign_resource,
                    "asset": asset,
                    "fieldType": field_type
                }
            }
        })
    };
    let asset_group_link = |asset: &str, field_type: &str| {
        asset_group_asset_link(&asset_group_resource, asset, field_type)
    };

    let mut temp_asset_id: i64 = -100;
    let text_assets = params
        .headlines
        .iter()
        .map(|t| (t.as_str(), "HEADLINE"))
        .chain(
            params
                .long_headlines
                .iter()
                .map(|t| (t.as_str(), "LONG_HEADLINE")),
        )
        .chain(
            params
                .descriptions
                .iter()
                .map(|t| (t.as_str(), "DESCRIPTION")),
        )
        .chain(std::iter::once((params.business_name, "BUSINESS_NAME")));
    for (text, field_type) in text_assets {
        let asset_resource = asset_resource_for(&temp_asset_id.to_string());
        operations.push(text_asset_create(&asset_resource, text));
        // 5. The business name is a brand asset: the campaign's under Brand
        // Guidelines, the asset group's without.
        if field_type == "BUSINESS_NAME" && brand_guidelines {
            campaign_links.push(campaign_link(&asset_resource, field_type));
        } else {
            asset_group_links.push(asset_group_link(&asset_resource, field_type));
        }
        temp_asset_id -= 1;
    }

    for video_id in &youtube_videos {
        let asset_resource = asset_resource_for(&temp_asset_id.to_string());
        operations.push(youtube_asset_create(&asset_resource, video_id));
        asset_group_links.push(asset_group_link(&asset_resource, "YOUTUBE_VIDEO"));
        temp_asset_id -= 1;
    }

    // 6. Images already in the account. Logos are brand assets too.
    for (ids, field_type) in [
        (&marketing_images, "MARKETING_IMAGE"),
        (&square_images, "SQUARE_MARKETING_IMAGE"),
        (&portrait_images, "PORTRAIT_MARKETING_IMAGE"),
    ] {
        for id in ids {
            asset_group_links.push(asset_group_link(&asset_resource_for(id), field_type));
        }
    }
    for (ids, field_type) in [(&logos, "LOGO"), (&landscape_logos, "LANDSCAPE_LOGO")] {
        for id in ids {
            let asset_resource = asset_resource_for(id);
            if brand_guidelines {
                campaign_links.push(campaign_link(&asset_resource, field_type));
            } else {
                asset_group_links.push(asset_group_link(&asset_resource, field_type));
            }
        }
    }

    // 7. Campaign-level brand assets, in the campaign's own create request as
    // Google requires.
    operations.extend(campaign_links);

    // 8. Asset group (temp resource ID -3) — inherits the campaign-level
    // status so a PMax campaign that opted into ENABLED doesn't ship with
    // a paused asset group blocking traffic.
    operations.push(json!({
        "assetGroupOperation": {
            "create": {
                "name": format!("{} Asset Group", params.campaign_name),
                "campaign": campaign_resource,
                "finalUrls": params.final_urls,
                "status": resolved_status.as_api_str(),
                "resourceName": asset_group_resource
            }
        }
    }));

    // 9. Everything the asset group shows.
    operations.extend(asset_group_links);

    let changes = json!({
        "campaign_name": params.campaign_name,
        "daily_budget": params.daily_budget,
        "bidding_strategy": params.bidding_strategy,
        "channel_type": "PERFORMANCE_MAX",
        "headlines_count": params.headlines.len(),
        "long_headlines_count": params.long_headlines.len(),
        "descriptions_count": params.descriptions.len(),
        "business_name": params.business_name,
        "final_urls": params.final_urls,
        "geo_targets": params.geo_target_ids,
        "proximity_targets": params.locations.proximity_targets,
        "excluded_geo_targets": params.locations.excluded_geo_target_ids,
        "positive_geo_target_type": params.locations.positive_geo_target_type,
        "negative_geo_target_type": params.locations.negative_geo_target_type,
        "start_paused": params.start_paused,
        "brand_guidelines_enabled": brand_guidelines,
        "marketing_image_assets": marketing_images,
        "square_marketing_image_assets": square_images,
        "portrait_marketing_image_assets": portrait_images,
        "logo_assets": logos,
        "landscape_logo_assets": landscape_logos,
        "youtube_video_ids": youtube_videos,
        "asset_automation_settings": if asset_automation_settings.is_empty() {
            json!("Google's defaults: Final URL expansion, text customisation and video enhancements on")
        } else {
            json!(asset_automation_settings)
        },
        "note": if brand_guidelines {
            "Brand Guidelines on: the business name and logos are linked to the campaign. Google checks each image's aspect ratio when it is linked, on apply."
        } else {
            "Brand Guidelines off, and it cannot be turned off or on by this tool afterwards. Google checks each image's aspect ratio when it is linked, on apply."
        }
    });

    let mut plan = ChangePlan::new(
        "create_pmax_campaign".to_string(),
        "campaign".to_string(),
        "new".to_string(),
        cid,
        changes,
        false,
        operations,
    )
    .with_status_after_apply(resolved_status);

    if resolved_status == AdStatus::Paused {
        plan = plan.with_next_action_hint(NextActionHint::enable_parent_campaign_after_create(
            "customers/{cid}/campaigns/-2",
        ));
    }

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

/// The call to action values Google Ads takes (`CallToActionType`).
pub const VALID_CALL_TO_ACTIONS: &[&str] = &[
    "LEARN_MORE",
    "GET_QUOTE",
    "APPLY_NOW",
    "SIGN_UP",
    "CONTACT_US",
    "SUBSCRIBE",
    "DOWNLOAD",
    "BOOK_NOW",
    "SHOP_NOW",
    "BUY_NOW",
    "DONATE_NOW",
    "ORDER_NOW",
    "PLAY_NOW",
    "SEE_MORE",
    "START_NOW",
    "VISIT_SITE",
    "WATCH_NOW",
];

/// Most YouTube videos one asset group takes.
const MAX_YOUTUBE_VIDEOS: usize = 15;

fn parse_call_to_action(call_to_action: &str) -> Result<String> {
    let value = call_to_action
        .trim()
        .to_uppercase()
        .replace([' ', '-'], "_");
    if !VALID_CALL_TO_ACTIONS.contains(&value.as_str()) {
        return Err(McpGoogleAdsError::Validation(format!(
            "Invalid call_to_action '{}'. Must be one of: {}. Leave it out for \
             Google's automated call to action.",
            call_to_action,
            VALID_CALL_TO_ACTIONS.join(", ")
        )));
    }
    Ok(value)
}

/// A YouTube video ID, from the bare 11-character ID or a watch, share,
/// shorts or embed URL.
fn parse_youtube_video_id(video: &str) -> Result<String> {
    let trimmed = video.trim();
    let after = ["v=", "youtu.be/", "/shorts/", "/embed/"]
        .iter()
        .find_map(|marker| trimmed.split_once(marker).map(|(_, rest)| rest))
        .unwrap_or(trimmed);
    let id = after.split(['&', '?', '#', '/']).next().unwrap_or(after);
    let valid = id.len() == 11
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !valid {
        return Err(McpGoogleAdsError::Validation(format!(
            "'{}' is not a YouTube video: pass the 11-character video ID or the video's URL",
            video
        )));
    }
    Ok(id.to_string())
}

fn parse_youtube_video_ids(videos: &[String], param: &str) -> Result<Vec<String>> {
    if videos.len() > MAX_YOUTUBE_VIDEOS {
        return Err(McpGoogleAdsError::Validation(format!(
            "An asset group takes at most {} YouTube videos, {} has {}",
            MAX_YOUTUBE_VIDEOS,
            param,
            videos.len()
        )));
    }
    videos.iter().map(|v| parse_youtube_video_id(v)).collect()
}

/// One `assetOperation` creating a YouTube video asset.
fn youtube_asset_create(asset_resource: &str, video_id: &str) -> serde_json::Value {
    json!({
        "assetOperation": {
            "create": {
                "resourceName": asset_resource,
                "youtubeVideoAsset": {
                    "youtubeVideoId": video_id
                }
            }
        }
    })
}

/// Google's limit on an asset group's name.
const MAX_ASSET_GROUP_NAME_LEN: usize = 128;

/// An asset group name: 1 to 128 characters.
fn validate_asset_group_name(name: &str) -> Result<()> {
    let chars = name.chars().count();
    if chars == 0 || chars > MAX_ASSET_GROUP_NAME_LEN {
        return Err(McpGoogleAdsError::Validation(format!(
            "An asset group name is 1 to {} characters, got {}",
            MAX_ASSET_GROUP_NAME_LEN, chars
        )));
    }
    Ok(())
}

/// A numeric ID that becomes part of a resource name.
pub(crate) fn parse_numeric_id(id: &str, what: &str) -> Result<String> {
    let id = id.trim();
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        return Err(McpGoogleAdsError::Validation(format!(
            "{} must be a numeric ID, got '{}'",
            what, id
        )));
    }
    Ok(id.to_string())
}

/// Parameters for creating an asset group in an existing Performance Max campaign.
pub struct CreateAssetGroupParams<'a> {
    pub config: &'a Config,
    pub customer_id: &'a str,
    /// The Performance Max campaign the asset group is added to.
    pub campaign_id: &'a str,
    /// Unique among the campaign's asset groups.
    pub asset_group_name: &'a str,
    pub final_urls: Vec<String>,
    pub headlines: Vec<String>,
    pub long_headlines: Vec<String>,
    pub descriptions: Vec<String>,
    /// The asset group's own business name. Required when the campaign has
    /// Brand Guidelines off, refused when it has them on.
    pub business_name: Option<&'a str>,
    /// Image assets already in the account. The logos follow the business
    /// name: required with Brand Guidelines off, refused with them on.
    pub images: PmaxImageAssets,
    /// Display URL paths, 15 chars each. Optional.
    pub path1: Option<&'a str>,
    pub path2: Option<&'a str>,
    /// YouTube videos, by video ID or URL. Up to 15, optional: without one
    /// Google may make videos from the other assets.
    pub youtube_video_ids: Vec<String>,
    /// Call to action (GET_QUOTE, BOOK_NOW...). `None` leaves it automated.
    pub call_to_action: Option<&'a str>,
    /// Search themes for the asset group's signal. Optional.
    pub search_themes: Vec<String>,
    /// Audiences for the asset group's signal, by audience ID. Optional.
    pub audience_ids: Vec<String>,
    pub start_paused: bool,
}

/// What `create_asset_group` needs to know about the campaign it adds to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PmaxCampaignFacts {
    pub name: String,
    /// With Brand Guidelines on, the business name and logos belong to the
    /// campaign and Google refuses them on an asset group.
    pub brand_guidelines_enabled: bool,
}

/// A numeric campaign ID, from "123" or "customers/1/campaigns/123".
pub(crate) fn parse_campaign_id(campaign_id: &str) -> Result<String> {
    let trimmed = campaign_id.trim();
    let id = trimmed.rsplit("/campaigns/").next().unwrap_or(trimmed);
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        return Err(McpGoogleAdsError::Validation(format!(
            "campaign_id must be a numeric campaign ID, got '{}'",
            campaign_id
        )));
    }
    Ok(id.to_string())
}

/// Read the campaign out of the search rows (REST, camelCase) and refuse
/// one an asset group cannot be added to.
pub fn parse_pmax_campaign(
    rows: &[serde_json::Value],
    campaign_id: &str,
) -> Result<PmaxCampaignFacts> {
    let campaign = rows.first().map(|row| &row["campaign"]).ok_or_else(|| {
        McpGoogleAdsError::Validation(format!(
            "No campaign with ID {} in this account",
            campaign_id
        ))
    })?;
    let channel_type = campaign["advertisingChannelType"]
        .as_str()
        .unwrap_or("UNKNOWN");
    if channel_type != "PERFORMANCE_MAX" {
        return Err(McpGoogleAdsError::Validation(format!(
            "Campaign {} is a {} campaign. Asset groups belong to Performance Max              campaigns only; a Search campaign takes ad groups (create_ad_group).",
            campaign_id, channel_type
        )));
    }
    if campaign["status"].as_str() == Some("REMOVED") {
        return Err(McpGoogleAdsError::Validation(format!(
            "Campaign {} has been removed, so nothing can be added to it",
            campaign_id
        )));
    }
    Ok(PmaxCampaignFacts {
        name: campaign["name"].as_str().unwrap_or_default().to_string(),
        // A bool that is false is left out of the REST response.
        brand_guidelines_enabled: campaign["brandGuidelinesEnabled"]
            .as_bool()
            .unwrap_or(false),
    })
}

/// Add an asset group to an existing Performance Max campaign.
///
/// Reads the campaign first: it must be a Performance Max campaign, and
/// whether it has Brand Guidelines on decides where the business name and
/// logos live (see [`draft_asset_group`]).
///
/// Returns a ChangePlan preview that must be confirmed via `confirm_and_apply`.
pub async fn create_asset_group(
    params: &CreateAssetGroupParams<'_>,
    client: &crate::client::GoogleAdsClient,
) -> Result<serde_json::Value> {
    check_blocked_operation("create_asset_group", &params.config.safety)?;
    let campaign_id = parse_campaign_id(params.campaign_id)?;
    let query = format!(
        "SELECT campaign.id, campaign.name, campaign.status,             campaign.advertising_channel_type, campaign.brand_guidelines_enabled         FROM campaign WHERE campaign.id = {}",
        campaign_id
    );
    let rows = client.search(params.customer_id, &query).await?;
    let campaign = parse_pmax_campaign(&rows, &campaign_id)?;
    draft_asset_group(params, &campaign)
}

/// Build the plan for a new asset group in a campaign already read.
///
/// One atomic request, as Google requires: an asset group is created only
/// together with its minimum assets. Text assets are created in the request
/// (temporary IDs from -100 down); images are assets already in the account
/// (`upload_image_asset`), named by ID. The asset group's temporary ID is -1.
///
/// Brand Guidelines on at the campaign: the business name and logos are the
/// campaign's and apply to every asset group, so passing either here is
/// refused. Off: this asset group needs its own business name and 1-5 logos.
///
/// The recommended extras ride in the same request: display paths on the
/// asset group, YouTube videos and a call to action as new assets, search
/// themes and audiences as the asset group's signal.
///
/// Operation order: every asset create, the asset group, every link, then
/// the signals.
pub fn draft_asset_group(
    params: &CreateAssetGroupParams,
    campaign: &PmaxCampaignFacts,
) -> Result<serde_json::Value> {
    check_blocked_operation("create_asset_group", &params.config.safety)?;
    let campaign_id = parse_campaign_id(params.campaign_id)?;

    let name = params.asset_group_name.trim();
    validate_asset_group_name(name)?;
    validate_text_assets(
        &params.headlines,
        &params.long_headlines,
        &params.descriptions,
    )?;
    if params.final_urls.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "At least one final URL is required".to_string(),
        ));
    }
    for url in &params.final_urls {
        validate_final_url(url)?;
    }
    let path1 = params.path1.map(str::trim).filter(|p| !p.is_empty());
    let path2 = params.path2.map(str::trim).filter(|p| !p.is_empty());
    if path2.is_some() && path1.is_none() {
        return Err(McpGoogleAdsError::Validation(
            "path2 needs path1: the display URL is site/path1/path2".to_string(),
        ));
    }
    for (field, path) in [("path1", path1), ("path2", path2)] {
        if let Some(path) = path {
            validate_display_path(field, path)?;
        }
    }
    let youtube_videos = parse_youtube_video_ids(&params.youtube_video_ids, "youtube_video_ids")?;
    let call_to_action = params
        .call_to_action
        .filter(|c| !c.trim().is_empty())
        .map(parse_call_to_action)
        .transpose()?;
    validate_search_themes(&params.search_themes)?;
    let audience_ids = params
        .audience_ids
        .iter()
        .map(|id| parse_numeric_id(id, "Audience ID"))
        .collect::<Result<Vec<_>>>()?;

    let images = &params.images;
    let marketing_images = parse_asset_ids(
        &images.marketing_image_asset_ids,
        "marketing_image_asset_ids (landscape 1.91:1)",
        1,
        20,
    )?;
    let square_images = parse_asset_ids(
        &images.square_marketing_image_asset_ids,
        "square_marketing_image_asset_ids (1:1)",
        1,
        20,
    )?;
    let portrait_images = parse_asset_ids(
        &images.portrait_marketing_image_asset_ids,
        "portrait_marketing_image_asset_ids (4:5)",
        0,
        20,
    )?;

    let brand_guidelines = campaign.brand_guidelines_enabled;
    let business_name = params
        .business_name
        .map(str::trim)
        .filter(|n| !n.is_empty());
    let (logos, landscape_logos) = if brand_guidelines {
        if business_name.is_some()
            || !images.logo_asset_ids.is_empty()
            || !images.landscape_logo_asset_ids.is_empty()
        {
            return Err(McpGoogleAdsError::Validation(format!(
                "Campaign {} has Brand Guidelines on: its business name and logos are                  linked to the campaign and show with every asset group, and Google                  refuses them on an asset group. Leave out business_name, logo_asset_ids                  and landscape_logo_asset_ids.",
                campaign_id
            )));
        }
        (Vec::new(), Vec::new())
    } else {
        if business_name.is_none() {
            return Err(McpGoogleAdsError::Validation(format!(
                "Campaign {} has Brand Guidelines off, so each asset group carries its                  own business name: business_name is required",
                campaign_id
            )));
        }
        (
            parse_asset_ids(&images.logo_asset_ids, "logo_asset_ids (1:1)", 1, 5)?,
            parse_asset_ids(
                &images.landscape_logo_asset_ids,
                "landscape_logo_asset_ids (4:1)",
                0,
                20,
            )?,
        )
    };
    if let Some(business_name) = business_name {
        validate_business_name(business_name)?;
    }

    let cid = crate::client::GoogleAdsClient::normalize_customer_id(params.customer_id);
    let campaign_resource = format!("customers/{}/campaigns/{}", cid, campaign_id);
    let asset_group_resource = format!("customers/{}/assetGroups/-1", cid);
    let asset_resource_for = |asset_id: &str| format!("customers/{}/assets/{}", cid, asset_id);
    let resolved_status = if params.start_paused {
        AdStatus::Paused
    } else {
        AdStatus::Enabled
    };

    let mut operations: Vec<serde_json::Value> = Vec::new();
    let mut links: Vec<serde_json::Value> = Vec::new();

    // 1. Text assets, every create before the asset group and any link.
    let text_assets = params
        .headlines
        .iter()
        .map(|t| (t.as_str(), "HEADLINE"))
        .chain(
            params
                .long_headlines
                .iter()
                .map(|t| (t.as_str(), "LONG_HEADLINE")),
        )
        .chain(
            params
                .descriptions
                .iter()
                .map(|t| (t.as_str(), "DESCRIPTION")),
        )
        .chain(business_name.map(|n| (n, "BUSINESS_NAME")));
    let mut temp_asset_id: i64 = -100;
    for (text, field_type) in text_assets {
        let asset_resource = asset_resource_for(&temp_asset_id.to_string());
        operations.push(text_asset_create(&asset_resource, text));
        links.push(asset_group_asset_link(
            &asset_group_resource,
            &asset_resource,
            field_type,
        ));
        temp_asset_id -= 1;
    }

    for video_id in &youtube_videos {
        let asset_resource = asset_resource_for(&temp_asset_id.to_string());
        operations.push(youtube_asset_create(&asset_resource, video_id));
        links.push(asset_group_asset_link(
            &asset_group_resource,
            &asset_resource,
            "YOUTUBE_VIDEO",
        ));
        temp_asset_id -= 1;
    }
    if let Some(call_to_action) = &call_to_action {
        let asset_resource = asset_resource_for(&temp_asset_id.to_string());
        operations.push(json!({
            "assetOperation": {
                "create": {
                    "resourceName": asset_resource,
                    "callToActionAsset": {
                        "callToAction": call_to_action
                    }
                }
            }
        }));
        links.push(asset_group_asset_link(
            &asset_group_resource,
            &asset_resource,
            "CALL_TO_ACTION_SELECTION",
        ));
    }

    // 2. Images and logos already in the account.
    for (ids, field_type) in [
        (&marketing_images, "MARKETING_IMAGE"),
        (&square_images, "SQUARE_MARKETING_IMAGE"),
        (&portrait_images, "PORTRAIT_MARKETING_IMAGE"),
        (&logos, "LOGO"),
        (&landscape_logos, "LANDSCAPE_LOGO"),
    ] {
        for id in ids {
            links.push(asset_group_asset_link(
                &asset_group_resource,
                &asset_resource_for(id),
                field_type,
            ));
        }
    }

    // 3. The asset group (temp resource ID -1), then everything it shows.
    let mut asset_group = json!({
        "name": name,
        "campaign": campaign_resource,
        "finalUrls": params.final_urls,
        "status": resolved_status.as_api_str(),
        "resourceName": asset_group_resource
    });
    if let Some(path1) = path1 {
        asset_group["path1"] = json!(path1);
    }
    if let Some(path2) = path2 {
        asset_group["path2"] = json!(path2);
    }
    operations.push(json!({
        "assetGroupOperation": {
            "create": asset_group
        }
    }));
    operations.extend(links);

    // 4. The signal: search themes and audiences, last.
    operations.extend(signal_operations(
        &asset_group_resource,
        &cid,
        &params.search_themes,
        &audience_ids,
    ));

    // What Google recommends and this asset group will not have.
    let mut not_supplied: Vec<&str> = Vec::new();
    if portrait_images.is_empty() {
        not_supplied.push("portrait image (4:5)");
    }
    if youtube_videos.is_empty() {
        not_supplied.push("YouTube video (Google may generate one)");
    }
    if params.search_themes.is_empty() {
        not_supplied.push("search themes");
    }
    if audience_ids.is_empty() {
        not_supplied.push("audience signal");
    }

    let changes = json!({
        "campaign_id": campaign_id,
        "campaign_name": campaign.name,
        "asset_group_name": name,
        "final_urls": params.final_urls,
        "headlines_count": params.headlines.len(),
        "long_headlines_count": params.long_headlines.len(),
        "descriptions_count": params.descriptions.len(),
        "business_name": business_name,
        "campaign_brand_guidelines_enabled": brand_guidelines,
        "marketing_image_assets": marketing_images,
        "square_marketing_image_assets": square_images,
        "portrait_marketing_image_assets": portrait_images,
        "logo_assets": logos,
        "landscape_logo_assets": landscape_logos,
        "path1": path1,
        "path2": path2,
        "youtube_video_ids": youtube_videos,
        "call_to_action": call_to_action.as_deref().unwrap_or("AUTOMATED"),
        "search_themes": params.search_themes,
        "audience_ids": audience_ids,
        "start_paused": params.start_paused,
        "not_supplied": not_supplied,
        "note": if brand_guidelines {
            "The campaign has Brand Guidelines on: its business name and logos show with this asset group too. Google checks each image's aspect ratio when it is linked, on apply."
        } else {
            "Google checks each image's aspect ratio when it is linked, on apply."
        }
    });

    let mut plan = ChangePlan::new(
        "create_asset_group".to_string(),
        "asset_group".to_string(),
        "new".to_string(),
        cid,
        changes,
        false,
        operations,
    )
    .with_status_after_apply(resolved_status);

    if resolved_status == AdStatus::Paused {
        plan = plan.with_next_action_hint(NextActionHint::enable_asset_group_after_create());
    }

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

/// One asset in one field type of an asset group.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssetLinkInput {
    /// The asset's numeric ID.
    pub asset_id: String,
    /// The field type: HEADLINE, LONG_HEADLINE, DESCRIPTION, BUSINESS_NAME,
    /// MARKETING_IMAGE, SQUARE_MARKETING_IMAGE, PORTRAIT_MARKETING_IMAGE, LOGO,
    /// LANDSCAPE_LOGO, YOUTUBE_VIDEO, CALL_TO_ACTION_SELECTION.
    pub field_type: String,
}

/// Parameters for editing an existing Performance Max asset group. Every
/// field is optional; what is left out is not touched.
pub struct UpdateAssetGroupParams<'a> {
    pub config: &'a Config,
    pub customer_id: &'a str,
    pub asset_group_id: &'a str,
    pub name: Option<&'a str>,
    /// Replaces the asset group's final URLs.
    pub final_urls: Option<Vec<String>>,
    /// Display URL paths. An empty string clears the path.
    pub path1: Option<&'a str>,
    pub path2: Option<&'a str>,
    /// New text, created as assets and linked in the same request.
    pub add_headlines: Vec<String>,
    pub add_long_headlines: Vec<String>,
    pub add_descriptions: Vec<String>,
    /// New YouTube videos, by video ID or URL.
    pub add_youtube_video_ids: Vec<String>,
    /// Assets already in the account to link (images, logos...).
    pub link_assets: Vec<AssetLinkInput>,
    /// Links to take off the asset group. The assets stay in the library.
    pub remove_assets: Vec<AssetLinkInput>,
}

/// (asset ID, field type) of each link, checked.
fn parse_asset_links(links: &[AssetLinkInput], param: &str) -> Result<Vec<(String, String)>> {
    links
        .iter()
        .map(|link| {
            let asset_id = parse_numeric_id(&link.asset_id, &format!("{param} asset_id"))?;
            let field_type = link.field_type.trim().to_uppercase();
            if !VALID_ASSET_GROUP_FIELD_TYPES.contains(&field_type.as_str()) {
                return Err(McpGoogleAdsError::Validation(format!(
                    "Invalid asset group field type '{}' in {}. Must be one of: {}",
                    link.field_type,
                    param,
                    VALID_ASSET_GROUP_FIELD_TYPES.join(", ")
                )));
            }
            Ok((asset_id, field_type))
        })
        .collect()
}

/// Edit an existing Performance Max asset group in one atomic request: its
/// name, final URLs and display paths, new text and videos, and assets
/// linked or taken off.
///
/// Operation order: every asset create, the asset group update, every new
/// link, then every removal. Links come before removals so that a swap never
/// passes through a state under Google's minimums (3 headlines, a landscape
/// image...). An asset group already at a maximum (15 headlines) needs the
/// removal applied first, in a call of its own.
///
/// Status is not edited here: `pause_entity` / `enable_entity` with entity
/// type `asset_group`. Signals: `add_asset_group_signal`.
///
/// Returns a ChangePlan preview that must be confirmed via `confirm_and_apply`.
pub fn update_asset_group(params: &UpdateAssetGroupParams) -> Result<serde_json::Value> {
    check_blocked_operation("update_asset_group", &params.config.safety)?;
    let asset_group_id = parse_numeric_id(params.asset_group_id, "asset_group_id")?;

    let cid = crate::client::GoogleAdsClient::normalize_customer_id(params.customer_id);
    let asset_group_resource = format!("customers/{}/assetGroups/{}", cid, asset_group_id);
    let asset_resource_for = |asset_id: &str| format!("customers/{}/assets/{}", cid, asset_id);

    // The asset group's own fields.
    let mut asset_group = json!({ "resourceName": asset_group_resource });
    let mut update_mask: Vec<&str> = Vec::new();
    let mut changes = serde_json::Map::new();
    changes.insert("asset_group_id".to_string(), json!(asset_group_id));
    if let Some(name) = params.name {
        let name = name.trim();
        validate_asset_group_name(name)?;
        asset_group["name"] = json!(name);
        update_mask.push("name");
        changes.insert("name".to_string(), json!(name));
    }
    if let Some(final_urls) = &params.final_urls {
        if final_urls.is_empty() {
            return Err(McpGoogleAdsError::Validation(
                "final_urls replaces the asset group's final URLs and cannot be empty".to_string(),
            ));
        }
        for url in final_urls {
            validate_final_url(url)?;
        }
        asset_group["finalUrls"] = json!(final_urls);
        update_mask.push("finalUrls");
        changes.insert("final_urls".to_string(), json!(final_urls));
    }
    for (field, path) in [("path1", params.path1), ("path2", params.path2)] {
        if let Some(path) = path {
            let path = path.trim();
            validate_display_path(field, path)?;
            asset_group[field] = json!(path);
            update_mask.push(field);
            changes.insert(field.to_string(), json!(path));
        }
    }

    // New text and videos.
    for headline in &params.add_headlines {
        validate_headline(headline)?;
    }
    for text in params
        .add_long_headlines
        .iter()
        .chain(&params.add_descriptions)
    {
        validate_description(text)?;
    }
    for (texts, param, max) in [
        (&params.add_headlines, "add_headlines", 15),
        (&params.add_long_headlines, "add_long_headlines", 5),
        (&params.add_descriptions, "add_descriptions", 5),
    ] {
        if texts.len() > max {
            return Err(McpGoogleAdsError::Validation(format!(
                "An asset group takes at most {} of these, {} has {}",
                max,
                param,
                texts.len()
            )));
        }
        if texts.iter().any(|t| t.trim().is_empty()) {
            return Err(McpGoogleAdsError::Validation(format!(
                "{} has an empty text",
                param
            )));
        }
    }
    let youtube_videos =
        parse_youtube_video_ids(&params.add_youtube_video_ids, "add_youtube_video_ids")?;
    let link_assets = parse_asset_links(&params.link_assets, "link_assets")?;
    let remove_assets = parse_asset_links(&params.remove_assets, "remove_assets")?;
    if let Some((asset_id, field_type)) = link_assets.iter().find(|l| remove_assets.contains(l)) {
        return Err(McpGoogleAdsError::Validation(format!(
            "Asset {} is in both link_assets and remove_assets as {}",
            asset_id, field_type
        )));
    }

    let mut operations: Vec<serde_json::Value> = Vec::new();
    let mut links: Vec<serde_json::Value> = Vec::new();
    let mut temp_asset_id: i64 = -100;
    let text_assets = params
        .add_headlines
        .iter()
        .map(|t| (t, "HEADLINE"))
        .chain(
            params
                .add_long_headlines
                .iter()
                .map(|t| (t, "LONG_HEADLINE")),
        )
        .chain(params.add_descriptions.iter().map(|t| (t, "DESCRIPTION")));
    for (text, field_type) in text_assets {
        let asset_resource = asset_resource_for(&temp_asset_id.to_string());
        operations.push(text_asset_create(&asset_resource, text));
        links.push(asset_group_asset_link(
            &asset_group_resource,
            &asset_resource,
            field_type,
        ));
        temp_asset_id -= 1;
    }
    for video_id in &youtube_videos {
        let asset_resource = asset_resource_for(&temp_asset_id.to_string());
        operations.push(youtube_asset_create(&asset_resource, video_id));
        links.push(asset_group_asset_link(
            &asset_group_resource,
            &asset_resource,
            "YOUTUBE_VIDEO",
        ));
        temp_asset_id -= 1;
    }
    for (asset_id, field_type) in &link_assets {
        links.push(asset_group_asset_link(
            &asset_group_resource,
            &asset_resource_for(asset_id),
            field_type,
        ));
    }

    if !update_mask.is_empty() {
        operations.push(json!({
            "assetGroupOperation": {
                "update": asset_group,
                "updateMask": update_mask.join(",")
            }
        }));
    }
    operations.extend(links);
    for (asset_id, field_type) in &remove_assets {
        operations.push(json!({
            "assetGroupAssetOperation": {
                "remove": format!(
                    "customers/{}/assetGroupAssets/{}~{}~{}",
                    cid, asset_group_id, asset_id, field_type
                )
            }
        }));
    }

    if operations.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "Nothing to change: pass at least one of name, final_urls, path1, path2, \
             add_headlines, add_long_headlines, add_descriptions, add_youtube_video_ids, \
             link_assets or remove_assets"
                .to_string(),
        ));
    }

    let as_json = |links: &[(String, String)]| {
        links
            .iter()
            .map(|(asset_id, field_type)| json!({"asset_id": asset_id, "field_type": field_type}))
            .collect::<Vec<_>>()
    };
    for (key, texts) in [
        ("add_headlines", &params.add_headlines),
        ("add_long_headlines", &params.add_long_headlines),
        ("add_descriptions", &params.add_descriptions),
        ("add_youtube_video_ids", &youtube_videos),
    ] {
        if !texts.is_empty() {
            changes.insert(key.to_string(), json!(texts));
        }
    }
    if !link_assets.is_empty() {
        changes.insert("link_assets".to_string(), json!(as_json(&link_assets)));
    }
    if !remove_assets.is_empty() {
        changes.insert("remove_assets".to_string(), json!(as_json(&remove_assets)));
    }
    changes.insert(
        "note".to_string(),
        json!("One atomic request: new links are made before removals. Removed assets stay in the account's asset library. Google checks counts and image shapes on apply and refuses the whole change if the asset group would end outside its limits."),
    );

    let plan = ChangePlan::new(
        "update_asset_group".to_string(),
        "asset_group".to_string(),
        asset_group_id,
        cid,
        serde_json::Value::Object(changes),
        false,
        operations,
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::models::GeoTargetType;
    use crate::tools::geo::{ProximityTargetInput, RadiusUnits};

    fn default_params(config: &Config) -> CreatePmaxCampaignParams<'_> {
        CreatePmaxCampaignParams {
            config,
            customer_id: "123-456-7890",
            campaign_name: "Test PMax",
            daily_budget: 10.0,
            bidding_strategy: "MAXIMIZE_CONVERSIONS",
            final_urls: vec!["https://example.com".to_string()],
            headlines: vec![
                "Headline 1".to_string(),
                "Headline 2".to_string(),
                "Headline 3".to_string(),
            ],
            long_headlines: vec!["Long Headline 1".to_string()],
            descriptions: vec!["Description 1".to_string(), "Description 2".to_string()],
            business_name: "Test Business",
            geo_target_ids: vec!["2840".to_string()],
            locations: CampaignLocations::default(),
            images: test_images(),
            brand_guidelines_enabled: None,
            youtube_video_ids: vec![],
            automation: PmaxAutomation::default(),
            start_paused: true,
        }
    }

    fn test_images() -> PmaxImageAssets {
        PmaxImageAssets {
            marketing_image_asset_ids: vec!["111".to_string()],
            square_marketing_image_asset_ids: vec!["222".to_string()],
            portrait_marketing_image_asset_ids: vec![],
            logo_asset_ids: vec!["333".to_string()],
            landscape_logo_asset_ids: vec![],
        }
    }

    /// (asset resource, field type) of every link of one kind, in order.
    fn links(ops: &[serde_json::Value], operation: &str) -> Vec<(String, String)> {
        ops.iter()
            .filter_map(|op| op.pointer(&format!("/{}/create", operation)))
            .map(|c| {
                (
                    c["asset"].as_str().unwrap_or_default().to_string(),
                    c["fieldType"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect()
    }

    fn position(ops: &[serde_json::Value], operation: &str) -> Vec<usize> {
        ops.iter()
            .enumerate()
            .filter(|(_, op)| op.get(operation).is_some())
            .map(|(i, _)| i)
            .collect()
    }

    #[test]
    fn test_create_pmax_brand_guidelines_on_by_default() {
        // Google turns Brand Guidelines on for a new campaign and refuses the
        // create without a business name and logo linked to the campaign.
        let config = Config::default();
        let ops = ops_for(&default_params(&config));
        let campaign_create = ops
            .iter()
            .find_map(|op| op.pointer("/campaignOperation/create"))
            .expect("campaign operation present");
        assert_eq!(campaign_create["brandGuidelinesEnabled"], json!(true));

        let campaign_links = links(&ops, "campaignAssetOperation");
        assert_eq!(
            campaign_links,
            vec![
                (
                    "customers/1234567890/assets/-106".to_string(),
                    "BUSINESS_NAME".to_string()
                ),
                (
                    "customers/1234567890/assets/333".to_string(),
                    "LOGO".to_string()
                ),
            ]
        );
        for op in &ops {
            if let Some(link) = op.pointer("/campaignAssetOperation/create") {
                assert_eq!(link["campaign"], json!("customers/1234567890/campaigns/-2"));
            }
        }

        // Neither brand asset is also linked to the asset group.
        let group_links = links(&ops, "assetGroupAssetOperation");
        assert!(!group_links
            .iter()
            .any(|(_, t)| t == "BUSINESS_NAME" || t == "LOGO"));
        assert!(group_links.contains(&(
            "customers/1234567890/assets/111".to_string(),
            "MARKETING_IMAGE".to_string()
        )));
        assert!(group_links.contains(&(
            "customers/1234567890/assets/222".to_string(),
            "SQUARE_MARKETING_IMAGE".to_string()
        )));
    }

    #[test]
    fn test_create_pmax_brand_guidelines_off_links_to_asset_group() {
        let config = Config::default();
        let mut params = default_params(&config);
        params.brand_guidelines_enabled = Some(false);
        params.images.landscape_logo_asset_ids = vec!["444".to_string()];
        let ops = ops_for(&params);
        let campaign_create = ops
            .iter()
            .find_map(|op| op.pointer("/campaignOperation/create"))
            .expect("campaign operation present");
        assert_eq!(campaign_create["brandGuidelinesEnabled"], json!(false));
        assert!(links(&ops, "campaignAssetOperation").is_empty());

        let group_links = links(&ops, "assetGroupAssetOperation");
        for (asset, field_type) in [
            ("customers/1234567890/assets/-106", "BUSINESS_NAME"),
            ("customers/1234567890/assets/333", "LOGO"),
            ("customers/1234567890/assets/444", "LANDSCAPE_LOGO"),
        ] {
            assert!(
                group_links.contains(&(asset.to_string(), field_type.to_string())),
                "{field_type} linked to the asset group"
            );
        }
    }

    #[test]
    fn test_create_pmax_nothing_is_referenced_before_it_is_created() {
        let config = Config::default();
        let ops = ops_for(&default_params(&config));
        let campaign = position(&ops, "campaignOperation")[0];
        let asset_creates = position(&ops, "assetOperation");
        let campaign_links = position(&ops, "campaignAssetOperation");
        let asset_group = position(&ops, "assetGroupOperation")[0];
        let group_links = position(&ops, "assetGroupAssetOperation");

        assert_eq!(position(&ops, "campaignBudgetOperation"), vec![0]);
        assert_eq!(campaign, 1);
        let last_asset_create = *asset_creates.last().expect("text assets");
        assert!(campaign < asset_creates[0]);
        assert!(campaign_links.iter().all(|&i| i > last_asset_create));
        assert!(campaign_links.iter().all(|&i| i < asset_group));
        // Every asset create before every asset group link.
        assert!(group_links.iter().all(|&i| i > asset_group));
        assert!(group_links.iter().all(|&i| i > last_asset_create));
        // 3 headlines, 1 long headline, 2 descriptions, 1 business name.
        assert_eq!(asset_creates.len(), 7);
        // 6 text links and 2 images on the group; name and logo on the campaign.
        assert_eq!(group_links.len(), 8);
        assert_eq!(campaign_links.len(), 2);
    }

    #[test]
    fn test_create_pmax_video_and_automation_settings() {
        let config = Config::default();

        // Nothing passed: no videos, and Google's own automation defaults.
        let ops = ops_for(&default_params(&config));
        let campaign = ops
            .iter()
            .find_map(|op| op.get("campaignOperation"))
            .unwrap();
        assert!(campaign["create"].get("assetAutomationSettings").is_none());
        assert!(!links(&ops, "assetGroupAssetOperation")
            .iter()
            .any(|(_, field_type)| field_type == "YOUTUBE_VIDEO"));

        let mut params = default_params(&config);
        params.youtube_video_ids = vec!["https://youtu.be/dQw4w9WgXcQ".to_string()];
        params.automation.video_enhancements = Some(false);
        params.automation.final_url_expansion = Some(false);
        let ops = ops_for(&params);
        let campaign = ops
            .iter()
            .find_map(|op| op.get("campaignOperation"))
            .unwrap();
        assert_eq!(
            campaign["create"]["assetAutomationSettings"],
            json!([
                {"assetAutomationType": "FINAL_URL_EXPANSION_TEXT_ASSET_AUTOMATION", "assetAutomationStatus": "OPTED_OUT"},
                {"assetAutomationType": "GENERATE_ENHANCED_YOUTUBE_VIDEOS", "assetAutomationStatus": "OPTED_OUT"}
            ])
        );
        let video = ops
            .iter()
            .find(|op| {
                op["assetOperation"]["create"]
                    .get("youtubeVideoAsset")
                    .is_some()
            })
            .expect("video asset created");
        assert_eq!(
            video["assetOperation"]["create"]["youtubeVideoAsset"]["youtubeVideoId"],
            "dQw4w9WgXcQ"
        );
        let video_resource = video["assetOperation"]["create"]["resourceName"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(links(&ops, "assetGroupAssetOperation")
            .contains(&(video_resource, "YOUTUBE_VIDEO".to_string())));
        // Every asset create still comes before the asset group and its links.
        let last_create = *position(&ops, "assetOperation").last().unwrap();
        assert!(last_create < position(&ops, "assetGroupOperation")[0]);

        // Text customisation off needs Final URL expansion off too.
        let mut params = default_params(&config);
        params.automation.text_asset_automation = Some(false);
        assert!(create_pmax_campaign(&params).is_err());
        params.automation.final_url_expansion = Some(false);
        assert!(create_pmax_campaign(&params).is_ok());
    }

    #[test]
    fn test_create_pmax_missing_images_refused() {
        // Google needs a landscape image, a square image and a logo in the
        // request that creates the asset group; without them the whole create
        // fails at Google, so it is refused in the preview.
        let config = Config::default();
        for missing in ["landscape", "square", "logo"] {
            let mut params = default_params(&config);
            match missing {
                "landscape" => params.images.marketing_image_asset_ids = vec![],
                "square" => params.images.square_marketing_image_asset_ids = vec![],
                _ => params.images.logo_asset_ids = vec![],
            }
            let err = create_pmax_campaign(&params)
                .err()
                .map(|e| e.to_string())
                .unwrap_or_default();
            assert!(err.contains("upload_image_asset"), "{missing}: '{err}'");
        }
    }

    #[test]
    fn test_create_pmax_asset_ids_parsed_and_checked() {
        let config = Config::default();
        let mut params = default_params(&config);
        params.images.marketing_image_asset_ids =
            vec!["customers/1234567890/assets/987".to_string()];
        let ops = ops_for(&params);
        assert!(links(&ops, "assetGroupAssetOperation").contains(&(
            "customers/1234567890/assets/987".to_string(),
            "MARKETING_IMAGE".to_string()
        )));

        for bad in ["", "hero.jpg", "https://example.com/a.png", "-5"] {
            let mut params = default_params(&config);
            params.images.square_marketing_image_asset_ids = vec![bad.to_string()];
            assert!(create_pmax_campaign(&params).is_err(), "'{bad}'");
        }
    }

    #[test]
    fn test_create_pmax_logo_counts() {
        let config = Config::default();
        let ids = |n: usize| (0..n).map(|i| format!("{}", 500 + i)).collect::<Vec<_>>();

        // Brand Guidelines on: 5 logos of both shapes in all.
        let mut params = default_params(&config);
        params.images.logo_asset_ids = ids(3);
        params.images.landscape_logo_asset_ids = ids(2);
        assert!(create_pmax_campaign(&params).is_ok());
        params.images.landscape_logo_asset_ids = ids(3);
        assert!(create_pmax_campaign(&params).is_err());

        // Never more than 5 square logos, or 20 images of one shape.
        let mut params = default_params(&config);
        params.images.logo_asset_ids = ids(6);
        assert!(create_pmax_campaign(&params).is_err());
        let mut params = default_params(&config);
        params.images.marketing_image_asset_ids = ids(21);
        assert!(create_pmax_campaign(&params).is_err());
    }

    fn ops_for(params: &CreatePmaxCampaignParams) -> Vec<serde_json::Value> {
        let preview = create_pmax_campaign(params).unwrap();
        let plan_id = preview["plan_id"].as_str().unwrap_or_default();
        let plan = crate::safety::preview::get_plan(plan_id).expect("plan stored");
        plan.mutate_operations.clone()
    }

    fn port_kennedy() -> ProximityTargetInput {
        ProximityTargetInput {
            latitude: -32.3705,
            longitude: 115.7527,
            radius: 20.0,
            radius_units: None,
        }
    }

    #[test]
    fn test_create_pmax_no_budget_cap_by_default() {
        let config = Config::default();
        let mut params = default_params(&config);
        params.daily_budget = 60.0;
        assert!(create_pmax_campaign(&params).is_ok());
    }

    #[test]
    fn test_create_pmax_proximity_target_in_payload() {
        let config = Config::default();
        let mut params = default_params(&config);
        params.geo_target_ids = vec![];
        params.locations.proximity_targets = vec![port_kennedy()];
        let ops = ops_for(&params);
        let criteria: Vec<_> = ops
            .iter()
            .filter_map(|op| op.pointer("/campaignCriterionOperation/create"))
            .collect();
        assert_eq!(criteria.len(), 1);
        let proximity = &criteria[0]["proximity"];
        assert_eq!(
            proximity["geoPoint"]["latitudeInMicroDegrees"],
            json!(-32_370_500)
        );
        assert_eq!(
            proximity["geoPoint"]["longitudeInMicroDegrees"],
            json!(115_752_700)
        );
        assert_eq!(proximity["radius"], json!(20.0));
        assert_eq!(proximity["radiusUnits"], json!("KILOMETERS"));
        assert!(criteria[0].get("location").is_none());
    }

    #[test]
    fn test_create_pmax_proximity_out_of_range_rejected() {
        let config = Config::default();
        for (lat, lng, radius) in [
            (-91.0, 115.0, 20.0),
            (-32.0, 181.0, 20.0),
            (-32.0, 115.0, 0.0),
            (-32.0, 115.0, 0.5),
            (-32.0, 115.0, 801.0),
            (f64::NAN, 115.0, 20.0),
        ] {
            let mut params = default_params(&config);
            params.locations.proximity_targets = vec![ProximityTargetInput {
                latitude: lat,
                longitude: lng,
                radius,
                radius_units: None,
            }];
            assert!(
                create_pmax_campaign(&params).is_err(),
                "{lat} {lng} {radius}"
            );
        }
        // 600 is over the limit in miles, within it in kilometres.
        let mut params = default_params(&config);
        params.locations.proximity_targets = vec![ProximityTargetInput {
            radius: 600.0,
            radius_units: Some(RadiusUnits::Miles),
            ..port_kennedy()
        }];
        assert!(create_pmax_campaign(&params).is_err());
    }

    #[test]
    fn test_create_pmax_non_numeric_geo_id_rejected() {
        // A radius or a place name passed as a geo target ID used to be accepted
        // by the preview and the dry run, and only Google could refuse it.
        let config = Config::default();
        for bad in [
            "-32.3705,115.7527,20km",
            "Port Kennedy",
            "",
            "geoTargetConstants/2036",
        ] {
            let mut params = default_params(&config);
            params.geo_target_ids = vec![bad.to_string()];
            let err = create_pmax_campaign(&params)
                .err()
                .map(|e| e.to_string())
                .unwrap_or_default();
            assert!(err.contains("proximity_targets"), "'{bad}' gave '{err}'");

            let mut params = default_params(&config);
            params.locations.excluded_geo_target_ids = vec![bad.to_string()];
            assert!(create_pmax_campaign(&params).is_err());
        }
    }

    #[test]
    fn test_create_pmax_excluded_location_is_negative() {
        let config = Config::default();
        let mut params = default_params(&config);
        params.locations.excluded_geo_target_ids = vec!["1000567".to_string()];
        let ops = ops_for(&params);
        let negatives: Vec<_> = ops
            .iter()
            .filter_map(|op| op.pointer("/campaignCriterionOperation/create"))
            .filter(|c| c["negative"] == json!(true))
            .collect();
        assert_eq!(negatives.len(), 1);
        assert_eq!(
            negatives[0]["location"]["geoTargetConstant"],
            json!("geoTargetConstants/1000567")
        );
    }

    #[test]
    fn test_create_pmax_geo_target_type_setting() {
        let config = Config::default();
        let mut params = default_params(&config);
        params.locations.positive_geo_target_type = Some(GeoTargetType::Presence);
        params.locations.negative_geo_target_type = Some(GeoTargetType::Presence);
        let ops = ops_for(&params);
        let campaign_create = ops
            .iter()
            .find_map(|op| op.pointer("/campaignOperation/create"))
            .expect("campaign operation present");
        assert_eq!(
            campaign_create["geoTargetTypeSetting"],
            json!({"positiveGeoTargetType": "PRESENCE", "negativeGeoTargetType": "PRESENCE"})
        );

        // Left out, the field is not sent and Google's default applies.
        let ops = ops_for(&default_params(&config));
        let campaign_create = ops
            .iter()
            .find_map(|op| op.pointer("/campaignOperation/create"))
            .expect("campaign operation present");
        assert!(campaign_create.get("geoTargetTypeSetting").is_none());
    }

    #[test]
    fn test_create_pmax_success() {
        let config = Config::default();
        let params = default_params(&config);
        let result = create_pmax_campaign(&params);
        assert!(result.is_ok());
        let preview = result.ok().unwrap_or_default();
        assert_eq!(preview["operation"], "create_pmax_campaign");
        assert_eq!(preview["status"], "PENDING_CONFIRMATION");
    }

    #[test]
    fn test_create_pmax_budget_cap_exceeded() {
        let mut config = Config::default();
        config.safety.max_daily_budget = Some(5.0);
        let mut params = default_params(&config);
        params.daily_budget = 10.0;
        assert!(create_pmax_campaign(&params).is_err());
    }

    #[test]
    fn test_create_pmax_too_few_headlines() {
        let config = Config::default();
        let mut params = default_params(&config);
        params.headlines = vec!["H1".to_string(), "H2".to_string()];
        let result = create_pmax_campaign(&params);
        assert!(result.is_err());
        let err = result.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(err.contains("3-15 headlines"));
    }

    #[test]
    fn test_create_pmax_too_many_headlines() {
        let config = Config::default();
        let mut params = default_params(&config);
        params.headlines = (0..16).map(|i| format!("H{}", i)).collect();
        assert!(create_pmax_campaign(&params).is_err());
    }

    #[test]
    fn test_create_pmax_no_long_headlines() {
        let config = Config::default();
        let mut params = default_params(&config);
        params.long_headlines = vec![];
        assert!(create_pmax_campaign(&params).is_err());
    }

    #[test]
    fn test_create_pmax_too_few_descriptions() {
        let config = Config::default();
        let mut params = default_params(&config);
        params.descriptions = vec!["D1".to_string()];
        assert!(create_pmax_campaign(&params).is_err());
    }

    #[test]
    fn test_create_pmax_headline_too_long() {
        let config = Config::default();
        let mut params = default_params(&config);
        params.headlines[0] = "A".repeat(31);
        assert!(create_pmax_campaign(&params).is_err());
    }

    #[test]
    fn test_create_pmax_business_name_too_long() {
        let config = Config::default();
        let mut params = default_params(&config);
        params.business_name = Box::leak("A".repeat(26).into_boxed_str());
        assert!(create_pmax_campaign(&params).is_err());
    }

    #[test]
    fn test_create_pmax_no_final_urls() {
        let config = Config::default();
        let mut params = default_params(&config);
        params.final_urls = vec![];
        assert!(create_pmax_campaign(&params).is_err());
    }

    #[test]
    fn test_create_pmax_blocked() {
        let mut config = Config::default();
        config.safety.blocked_operations = vec!["create_pmax_campaign".to_string()];
        let params = default_params(&config);
        assert!(create_pmax_campaign(&params).is_err());
    }

    #[test]
    fn test_create_pmax_start_paused_true_sets_paused_in_payload() {
        let config = Config::default();
        let mut params = default_params(&config);
        params.start_paused = true;
        let preview = create_pmax_campaign(&params).unwrap();
        assert_eq!(preview["status_after_apply"], "PAUSED");
    }

    #[test]
    fn test_create_pmax_start_paused_false_sets_enabled_in_payload() {
        // Regression for the v0.2.x bug: `start_paused=false` was ignored and
        // the campaign always shipped PAUSED. The fix wires start_paused into
        // the actual mutate operation status.
        let config = Config::default();
        let mut params = default_params(&config);
        params.start_paused = false;
        let preview = create_pmax_campaign(&params).unwrap();
        assert_eq!(preview["status_after_apply"], "ENABLED");
        // No hint when ENABLED — the workflow is complete.
        assert!(preview.get("next_action_hint").is_none() || preview["next_action_hint"].is_null());
    }

    /// Pull the raw mutate operations back off the stored plan.
    fn pmax_ops() -> Vec<serde_json::Value> {
        let config = Config::default();
        let params = default_params(&config);
        let preview = create_pmax_campaign(&params).unwrap();
        let plan_id = preview["plan_id"].as_str().unwrap_or_default();
        let plan = crate::safety::preview::get_plan(plan_id).expect("plan stored");
        plan.mutate_operations.clone()
    }

    #[test]
    fn test_create_pmax_budget_not_shared() {
        // Budgets default to shared server-side, and PMax rejects a shared budget
        // with BIDDING_STRATEGY_TYPE_INCOMPATIBLE_WITH_SHARED_BUDGET. draft_campaign
        // got this fix in 5670d2d; create_pmax_campaign was missed.
        let ops = pmax_ops();
        let budget_create = ops
            .iter()
            .find_map(|op| op.pointer("/campaignBudgetOperation/create"))
            .expect("budget operation present");
        assert_eq!(budget_create["explicitlyShared"], json!(false));
    }

    #[test]
    fn test_create_pmax_sets_eu_political_advertising() {
        // Required on every campaign create; without it the whole mutate fails
        // with fieldError=REQUIRED on contains_eu_political_advertising.
        let ops = pmax_ops();
        let campaign_create = ops
            .iter()
            .find_map(|op| op.pointer("/campaignOperation/create"))
            .expect("campaign operation present");
        assert_eq!(
            campaign_create["containsEuPoliticalAdvertising"],
            json!("DOES_NOT_CONTAIN_EU_POLITICAL_ADVERTISING")
        );
    }

    // ── create_asset_group ───────────────────────────────────────────────

    fn asset_group_params(config: &Config) -> CreateAssetGroupParams<'_> {
        CreateAssetGroupParams {
            config,
            customer_id: "123-456-7890",
            campaign_id: "555",
            asset_group_name: "Driveways",
            final_urls: vec!["https://example.com/driveways".to_string()],
            headlines: vec![
                "Headline 1".to_string(),
                "Headline 2".to_string(),
                "Headline 3".to_string(),
            ],
            long_headlines: vec!["Long Headline 1".to_string()],
            descriptions: vec!["Description 1".to_string(), "Description 2".to_string()],
            business_name: None,
            images: PmaxImageAssets {
                marketing_image_asset_ids: vec!["111".to_string()],
                square_marketing_image_asset_ids: vec!["222".to_string()],
                ..Default::default()
            },
            path1: None,
            path2: None,
            youtube_video_ids: vec![],
            call_to_action: None,
            search_themes: vec![],
            audience_ids: vec![],
            start_paused: true,
        }
    }

    fn campaign_facts(brand_guidelines_enabled: bool) -> PmaxCampaignFacts {
        PmaxCampaignFacts {
            name: "Concrete PMax".to_string(),
            brand_guidelines_enabled,
        }
    }

    fn asset_group_ops(
        params: &CreateAssetGroupParams,
        campaign: &PmaxCampaignFacts,
    ) -> Vec<serde_json::Value> {
        let preview = draft_asset_group(params, campaign).unwrap();
        let plan_id = preview["plan_id"].as_str().unwrap_or_default();
        let plan = crate::safety::preview::get_plan(plan_id).expect("plan stored");
        plan.mutate_operations.clone()
    }

    #[test]
    fn test_asset_group_in_existing_campaign() {
        let config = Config::default();
        let ops = asset_group_ops(&asset_group_params(&config), &campaign_facts(true));

        // Nothing but assets, the asset group and its links: the campaign, its
        // budget and its brand assets are not touched.
        for op in &ops {
            let key = op.as_object().and_then(|o| o.keys().next()).unwrap();
            assert!(
                [
                    "assetOperation",
                    "assetGroupOperation",
                    "assetGroupAssetOperation"
                ]
                .contains(&key.as_str()),
                "{key}"
            );
        }

        let group = ops
            .iter()
            .find_map(|op| op.pointer("/assetGroupOperation/create"))
            .expect("asset group operation present");
        assert_eq!(
            group,
            &json!({
                "name": "Driveways",
                "campaign": "customers/1234567890/campaigns/555",
                "finalUrls": ["https://example.com/driveways"],
                "status": "PAUSED",
                "resourceName": "customers/1234567890/assetGroups/-1"
            })
        );

        // Every asset create, then the asset group, then every link.
        let asset_creates = position(&ops, "assetOperation");
        let asset_group = position(&ops, "assetGroupOperation");
        let group_links = position(&ops, "assetGroupAssetOperation");
        assert_eq!(asset_creates, (0..6).collect::<Vec<_>>());
        assert_eq!(asset_group, vec![6]);
        assert_eq!(group_links, (7..15).collect::<Vec<_>>());

        for op in &ops {
            if let Some(link) = op.pointer("/assetGroupAssetOperation/create") {
                assert_eq!(
                    link["assetGroup"],
                    json!("customers/1234567890/assetGroups/-1")
                );
            }
        }
        let links = links(&ops, "assetGroupAssetOperation");
        let field_types: Vec<&str> = links.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(
            field_types,
            vec![
                "HEADLINE",
                "HEADLINE",
                "HEADLINE",
                "LONG_HEADLINE",
                "DESCRIPTION",
                "DESCRIPTION",
                "MARKETING_IMAGE",
                "SQUARE_MARKETING_IMAGE"
            ]
        );
        assert_eq!(links[0].0, "customers/1234567890/assets/-100");
        assert_eq!(links[6].0, "customers/1234567890/assets/111");
        assert_eq!(links[7].0, "customers/1234567890/assets/222");
    }

    #[test]
    fn test_asset_group_brand_guidelines_on_refuses_brand_assets() {
        // The campaign owns the business name and logos; Google refuses them
        // on an asset group, which would fail the whole request on apply.
        let config = Config::default();
        let campaign = campaign_facts(true);

        let mut params = asset_group_params(&config);
        params.business_name = Some("Test Business");
        let err = draft_asset_group(&params, &campaign)
            .unwrap_err()
            .to_string();
        assert!(err.contains("Brand Guidelines on"), "{err}");

        let mut params = asset_group_params(&config);
        params.images.logo_asset_ids = vec!["333".to_string()];
        assert!(draft_asset_group(&params, &campaign).is_err());

        let mut params = asset_group_params(&config);
        params.images.landscape_logo_asset_ids = vec!["444".to_string()];
        assert!(draft_asset_group(&params, &campaign).is_err());

        // An empty business name is the same as none.
        let mut params = asset_group_params(&config);
        params.business_name = Some("  ");
        assert!(draft_asset_group(&params, &campaign).is_ok());
    }

    #[test]
    fn test_asset_group_brand_guidelines_off_needs_brand_assets() {
        let config = Config::default();
        let campaign = campaign_facts(false);

        let mut params = asset_group_params(&config);
        params.images.logo_asset_ids = vec!["333".to_string()];
        let err = draft_asset_group(&params, &campaign)
            .unwrap_err()
            .to_string();
        assert!(err.contains("business_name is required"), "{err}");

        let mut params = asset_group_params(&config);
        params.business_name = Some("Test Business");
        let err = draft_asset_group(&params, &campaign)
            .unwrap_err()
            .to_string();
        assert!(err.contains("logo_asset_ids"), "{err}");

        params.images.logo_asset_ids = vec!["333".to_string()];
        params.images.landscape_logo_asset_ids = vec!["444".to_string()];
        let ops = asset_group_ops(&params, &campaign);
        let links = links(&ops, "assetGroupAssetOperation");
        for (asset, field_type) in [
            ("customers/1234567890/assets/-106", "BUSINESS_NAME"),
            ("customers/1234567890/assets/333", "LOGO"),
            ("customers/1234567890/assets/444", "LANDSCAPE_LOGO"),
        ] {
            assert!(
                links.contains(&(asset.to_string(), field_type.to_string())),
                "{field_type} linked to the asset group"
            );
        }
        // The name's text asset is created before the asset group.
        assert_eq!(position(&ops, "assetOperation").len(), 7);
        assert_eq!(position(&ops, "assetGroupOperation"), vec![7]);

        params.business_name = Some("A business name over the limit");
        assert!(draft_asset_group(&params, &campaign).is_err());
    }

    #[test]
    fn test_asset_group_validation() {
        // 129 characters, one over Google's limit.
        const LONG_NAME: &str = concat!(
            "0123456789012345678901234567890123456789012345678901234567890123",
            "0123456789012345678901234567890123456789012345678901234567890123",
            "0"
        );
        let config = Config::default();
        let campaign = campaign_facts(true);
        let refused = |change: &dyn Fn(&mut CreateAssetGroupParams)| {
            let mut params = asset_group_params(&config);
            change(&mut params);
            draft_asset_group(&params, &campaign).is_err()
        };
        assert!(refused(&|p| p.asset_group_name = " "));
        assert!(refused(&|p| p.asset_group_name = LONG_NAME));
        assert!(refused(&|p| p.campaign_id = "Concrete PMax"));
        assert!(refused(&|p| p.campaign_id = ""));
        assert!(refused(&|p| p.final_urls = vec![]));
        assert!(refused(&|p| p.final_urls = vec!["example.com".to_string()]));
        assert!(refused(&|p| p.headlines.truncate(2)));
        assert!(refused(&|p| p.headlines[0] = "A".repeat(31)));
        assert!(refused(&|p| p.long_headlines = vec![]));
        assert!(refused(&|p| p.descriptions.truncate(1)));
        assert!(refused(&|p| p.images.marketing_image_asset_ids = vec![]));
        assert!(refused(
            &|p| p.images.square_marketing_image_asset_ids = vec![]
        ));
        assert!(refused(&|p| {
            p.images.square_marketing_image_asset_ids = vec!["hero.jpg".to_string()]
        }));
        assert!(!refused(&|_| {}));

        // A campaign resource name is taken as its ID.
        let mut params = asset_group_params(&config);
        params.campaign_id = "customers/1234567890/campaigns/555";
        let ops = asset_group_ops(&params, &campaign);
        let group = ops
            .iter()
            .find_map(|op| op.pointer("/assetGroupOperation/create"))
            .expect("asset group operation present");
        assert_eq!(
            group["campaign"],
            json!("customers/1234567890/campaigns/555")
        );
    }

    #[test]
    fn test_asset_group_status_and_hint() {
        let config = Config::default();
        let campaign = campaign_facts(true);
        let preview = draft_asset_group(&asset_group_params(&config), &campaign).unwrap();
        assert_eq!(preview["operation"], "create_asset_group");
        assert_eq!(preview["status"], "PENDING_CONFIRMATION");
        assert_eq!(preview["status_after_apply"], "PAUSED");
        assert_eq!(preview["next_action_hint"]["tool"], "enable_entity");
        assert_eq!(
            preview["next_action_hint"]["params"]["entity_type"],
            "asset_group"
        );

        let mut params = asset_group_params(&config);
        params.start_paused = false;
        let preview = draft_asset_group(&params, &campaign).unwrap();
        assert_eq!(preview["status_after_apply"], "ENABLED");
        assert!(preview.get("next_action_hint").is_none() || preview["next_action_hint"].is_null());
        let plan = crate::safety::preview::get_plan(preview["plan_id"].as_str().unwrap()).unwrap();
        let group = plan
            .mutate_operations
            .iter()
            .find_map(|op| op.pointer("/assetGroupOperation/create"))
            .expect("asset group operation present");
        assert_eq!(group["status"], json!("ENABLED"));
    }

    #[test]
    fn test_asset_group_blocked() {
        let mut config = Config::default();
        config.safety.blocked_operations = vec!["create_asset_group".to_string()];
        let params = asset_group_params(&config);
        assert!(draft_asset_group(&params, &campaign_facts(true)).is_err());
    }

    #[test]
    fn test_parse_pmax_campaign() {
        let row = |campaign: serde_json::Value| vec![json!({ "campaign": campaign })];

        let on = parse_pmax_campaign(
            &row(json!({
                "id": "555",
                "name": "Concrete PMax",
                "status": "ENABLED",
                "advertisingChannelType": "PERFORMANCE_MAX",
                "brandGuidelinesEnabled": true
            })),
            "555",
        )
        .unwrap();
        assert_eq!(on, campaign_facts(true));

        // Google leaves a false bool out of the response.
        let off = parse_pmax_campaign(
            &row(json!({
                "id": "555",
                "name": "Concrete PMax",
                "status": "PAUSED",
                "advertisingChannelType": "PERFORMANCE_MAX"
            })),
            "555",
        )
        .unwrap();
        assert_eq!(off, campaign_facts(false));

        let search = parse_pmax_campaign(
            &row(json!({"id": "555", "status": "ENABLED", "advertisingChannelType": "SEARCH"})),
            "555",
        )
        .unwrap_err()
        .to_string();
        assert!(
            search.contains("SEARCH") && search.contains("create_ad_group"),
            "{search}"
        );

        assert!(parse_pmax_campaign(
            &row(json!({
                "id": "555",
                "status": "REMOVED",
                "advertisingChannelType": "PERFORMANCE_MAX"
            })),
            "555",
        )
        .is_err());

        let missing = parse_pmax_campaign(&[], "555").unwrap_err().to_string();
        assert!(missing.contains("No campaign with ID 555"), "{missing}");
    }

    #[test]
    fn test_asset_group_recommended_extras() {
        let config = Config::default();
        let mut params = asset_group_params(&config);
        params.path1 = Some("driveways");
        params.path2 = Some("romsey");
        params.youtube_video_ids = vec![
            "dQw4w9WgXcQ".to_string(),
            "https://www.youtube.com/watch?v=abcdefghijk&t=10s".to_string(),
        ];
        params.call_to_action = Some("get quote");
        params.search_themes = vec!["concrete driveways".to_string()];
        params.audience_ids = vec!["777".to_string()];
        let preview = draft_asset_group(&params, &campaign_facts(true)).unwrap();
        assert_eq!(
            preview["changes"]["not_supplied"],
            json!(["portrait image (4:5)"])
        );
        let plan = crate::safety::preview::get_plan(preview["plan_id"].as_str().unwrap()).unwrap();
        let ops = plan.mutate_operations;

        let group = ops
            .iter()
            .find_map(|op| op.pointer("/assetGroupOperation/create"))
            .expect("asset group operation present");
        assert_eq!(group["path1"], json!("driveways"));
        assert_eq!(group["path2"], json!("romsey"));

        // 6 text assets, 2 videos and the call to action, all before the group.
        let creates: Vec<_> = ops
            .iter()
            .filter_map(|op| op.pointer("/assetOperation/create"))
            .collect();
        assert_eq!(creates.len(), 9);
        assert_eq!(
            creates[6],
            &json!({
                "resourceName": "customers/1234567890/assets/-106",
                "youtubeVideoAsset": {"youtubeVideoId": "dQw4w9WgXcQ"}
            })
        );
        assert_eq!(
            creates[7]["youtubeVideoAsset"]["youtubeVideoId"],
            json!("abcdefghijk")
        );
        assert_eq!(
            creates[8],
            &json!({
                "resourceName": "customers/1234567890/assets/-108",
                "callToActionAsset": {"callToAction": "GET_QUOTE"}
            })
        );
        assert_eq!(position(&ops, "assetGroupOperation"), vec![9]);

        let links = links(&ops, "assetGroupAssetOperation");
        for (asset, field_type) in [
            ("customers/1234567890/assets/-106", "YOUTUBE_VIDEO"),
            ("customers/1234567890/assets/-107", "YOUTUBE_VIDEO"),
            (
                "customers/1234567890/assets/-108",
                "CALL_TO_ACTION_SELECTION",
            ),
        ] {
            assert!(links.contains(&(asset.to_string(), field_type.to_string())));
        }

        // Signals last, on the new asset group.
        let signals = position(&ops, "assetGroupSignalOperation");
        assert_eq!(signals, vec![ops.len() - 2, ops.len() - 1]);
        assert_eq!(
            ops[signals[0]]["assetGroupSignalOperation"]["create"],
            json!({
                "assetGroup": "customers/1234567890/assetGroups/-1",
                "searchTheme": {"text": "concrete driveways"}
            })
        );
        assert_eq!(
            ops[signals[1]]["assetGroupSignalOperation"]["create"]["audience"]["audience"],
            json!("customers/1234567890/audiences/777")
        );
    }

    #[test]
    fn test_asset_group_extras_validation() {
        let config = Config::default();
        let campaign = campaign_facts(true);
        let refused = |change: &dyn Fn(&mut CreateAssetGroupParams)| {
            let mut params = asset_group_params(&config);
            change(&mut params);
            draft_asset_group(&params, &campaign).is_err()
        };
        assert!(refused(&|p| p.path1 = Some("a-path-over-the-limit")));
        assert!(refused(&|p| p.path2 = Some("romsey")));
        assert!(refused(
            &|p| p.youtube_video_ids = vec!["not a video".to_string()]
        ));
        assert!(refused(&|p| {
            p.youtube_video_ids = vec!["dQw4w9WgXcQ".to_string(); 16]
        }));
        assert!(refused(&|p| p.call_to_action = Some("CALL_US_MAYBE")));
        assert!(refused(&|p| p.search_themes = vec!["a".repeat(81)]));
        assert!(refused(
            &|p| p.audience_ids = vec!["my audience".to_string()]
        ));

        // Nothing optional given: every recommendation is named.
        let preview = draft_asset_group(&asset_group_params(&config), &campaign).unwrap();
        assert_eq!(
            preview["changes"]["not_supplied"].as_array().map(Vec::len),
            Some(4)
        );
        assert_eq!(preview["changes"]["call_to_action"], "AUTOMATED");
    }

    #[test]
    fn test_parse_youtube_video_id() {
        for input in [
            "dQw4w9WgXcQ",
            " dQw4w9WgXcQ ",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://youtu.be/dQw4w9WgXcQ?si=abc",
            "https://www.youtube.com/shorts/dQw4w9WgXcQ",
            "https://www.youtube.com/embed/dQw4w9WgXcQ",
        ] {
            assert_eq!(
                parse_youtube_video_id(input).unwrap(),
                "dQw4w9WgXcQ",
                "{input}"
            );
        }
        for bad in ["", "short", "https://example.com/video.mp4", "dQw4w9WgXcQ1"] {
            assert!(parse_youtube_video_id(bad).is_err(), "'{bad}'");
        }
    }

    // ── update_asset_group ───────────────────────────────────────────────

    fn update_params(config: &Config) -> UpdateAssetGroupParams<'_> {
        UpdateAssetGroupParams {
            config,
            customer_id: "123-456-7890",
            asset_group_id: "999",
            name: None,
            final_urls: None,
            path1: None,
            path2: None,
            add_headlines: vec![],
            add_long_headlines: vec![],
            add_descriptions: vec![],
            add_youtube_video_ids: vec![],
            link_assets: vec![],
            remove_assets: vec![],
        }
    }

    fn link_input(asset_id: &str, field_type: &str) -> AssetLinkInput {
        AssetLinkInput {
            asset_id: asset_id.to_string(),
            field_type: field_type.to_string(),
        }
    }

    fn update_ops(params: &UpdateAssetGroupParams) -> Vec<serde_json::Value> {
        let preview = update_asset_group(params).unwrap();
        assert_eq!(preview["operation"], "update_asset_group");
        assert_eq!(preview["entity_id"], "999");
        let plan = crate::safety::preview::get_plan(preview["plan_id"].as_str().unwrap()).unwrap();
        plan.mutate_operations
    }

    #[test]
    fn test_update_asset_group_fields_only_what_is_given() {
        let config = Config::default();
        let mut params = update_params(&config);
        params.name = Some("Driveways 2027");
        let ops = update_ops(&params);
        assert_eq!(
            ops,
            vec![json!({
                "assetGroupOperation": {
                    "update": {
                        "resourceName": "customers/1234567890/assetGroups/999",
                        "name": "Driveways 2027"
                    },
                    "updateMask": "name"
                }
            })]
        );

        let mut params = update_params(&config);
        params.final_urls = Some(vec!["https://example.com/new".to_string()]);
        params.path1 = Some("driveways");
        // An empty path clears the one the asset group has.
        params.path2 = Some("");
        let ops = update_ops(&params);
        assert_eq!(
            ops,
            vec![json!({
                "assetGroupOperation": {
                    "update": {
                        "resourceName": "customers/1234567890/assetGroups/999",
                        "finalUrls": ["https://example.com/new"],
                        "path1": "driveways",
                        "path2": ""
                    },
                    "updateMask": "finalUrls,path1,path2"
                }
            })]
        );
    }

    #[test]
    fn test_update_asset_group_swap_links_before_removals() {
        let config = Config::default();
        let mut params = update_params(&config);
        params.add_headlines = vec!["New headline".to_string()];
        params.add_descriptions = vec!["New description".to_string()];
        params.add_youtube_video_ids = vec!["dQw4w9WgXcQ".to_string()];
        params.link_assets = vec![link_input("111", "marketing_image")];
        params.remove_assets = vec![
            link_input("222", "HEADLINE"),
            link_input("333", "MARKETING_IMAGE"),
        ];
        let ops = update_ops(&params);

        // No field of the asset group itself is written.
        assert!(position(&ops, "assetGroupOperation").is_empty());
        assert_eq!(position(&ops, "assetOperation"), vec![0, 1, 2]);
        assert_eq!(
            links(&ops, "assetGroupAssetOperation"),
            vec![
                (
                    "customers/1234567890/assets/-100".to_string(),
                    "HEADLINE".to_string()
                ),
                (
                    "customers/1234567890/assets/-101".to_string(),
                    "DESCRIPTION".to_string()
                ),
                (
                    "customers/1234567890/assets/-102".to_string(),
                    "YOUTUBE_VIDEO".to_string()
                ),
                (
                    "customers/1234567890/assets/111".to_string(),
                    "MARKETING_IMAGE".to_string()
                ),
            ]
        );
        for op in &ops[3..7] {
            assert_eq!(
                op["assetGroupAssetOperation"]["create"]["assetGroup"],
                json!("customers/1234567890/assetGroups/999")
            );
        }
        assert_eq!(
            &ops[7..],
            &[
                json!({"assetGroupAssetOperation": {
                    "remove": "customers/1234567890/assetGroupAssets/999~222~HEADLINE"
                }}),
                json!({"assetGroupAssetOperation": {
                    "remove": "customers/1234567890/assetGroupAssets/999~333~MARKETING_IMAGE"
                }}),
            ]
        );
    }

    #[test]
    fn test_update_asset_group_validation() {
        let config = Config::default();
        let refused = |change: &dyn Fn(&mut UpdateAssetGroupParams)| {
            let mut params = update_params(&config);
            params.name = Some("Driveways");
            change(&mut params);
            update_asset_group(&params).is_err()
        };
        assert!(!refused(&|_| {}));
        assert!(refused(&|p| p.asset_group_id = "Driveways"));
        assert!(refused(&|p| p.asset_group_id = "999~1"));
        assert!(refused(&|p| p.name = Some(" ")));
        assert!(refused(&|p| p.final_urls = Some(vec![])));
        assert!(refused(
            &|p| p.final_urls = Some(vec!["example.com".to_string()])
        ));
        assert!(refused(&|p| p.path1 = Some("a-path-over-the-limit")));
        assert!(refused(&|p| p.add_headlines = vec!["A".repeat(31)]));
        assert!(refused(&|p| p.add_headlines = vec![" ".to_string()]));
        assert!(refused(&|p| p.add_descriptions = vec!["A".repeat(91)]));
        assert!(refused(
            &|p| p.add_long_headlines = vec!["Long".to_string(); 6]
        ));
        assert!(refused(
            &|p| p.add_youtube_video_ids = vec!["nope".to_string()]
        ));
        assert!(refused(
            &|p| p.link_assets = vec![link_input("hero.jpg", "LOGO")]
        ));
        assert!(refused(
            &|p| p.link_assets = vec![link_input("111", "SITELINK")]
        ));
        assert!(refused(
            &|p| p.remove_assets = vec![link_input("1~2", "LOGO")]
        ));
        assert!(refused(&|p| {
            p.link_assets = vec![link_input("111", "LOGO")];
            p.remove_assets = vec![link_input("111", "logo")];
        }));

        // Nothing to change.
        let err = update_asset_group(&update_params(&config))
            .unwrap_err()
            .to_string();
        assert!(err.contains("Nothing to change"), "{err}");

        let mut blocked = Config::default();
        blocked.safety.blocked_operations = vec!["update_asset_group".to_string()];
        let mut params = update_params(&blocked);
        params.name = Some("Driveways");
        assert!(update_asset_group(&params).is_err());
    }
}
