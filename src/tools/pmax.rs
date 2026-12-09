use serde_json::json;

use crate::config::Config;
use crate::error::{McpGoogleAdsError, Result};
use crate::models::{AdStatus, NextActionHint};
use crate::safety::guards::{
    check_blocked_operation, check_budget_cap, validate_description, validate_headline,
};
use crate::safety::preview::{store_plan, ChangePlan};
use crate::tools::geo::CampaignLocations;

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

    // Validate headline count
    if params.headlines.len() < 3 || params.headlines.len() > 15 {
        return Err(McpGoogleAdsError::Validation(format!(
            "PMax requires 3-15 headlines, got {}",
            params.headlines.len()
        )));
    }

    // Validate long headline count
    if params.long_headlines.is_empty() || params.long_headlines.len() > 5 {
        return Err(McpGoogleAdsError::Validation(format!(
            "PMax requires 1-5 long headlines, got {}",
            params.long_headlines.len()
        )));
    }

    // Validate description count
    if params.descriptions.len() < 2 || params.descriptions.len() > 5 {
        return Err(McpGoogleAdsError::Validation(format!(
            "PMax requires 2-5 descriptions, got {}",
            params.descriptions.len()
        )));
    }

    // Validate individual headline lengths (max 30 chars)
    for headline in &params.headlines {
        validate_headline(headline)?;
    }

    // Validate long headlines (max 90 chars)
    for lh in &params.long_headlines {
        validate_description(lh)?;
    }

    // Validate descriptions (max 90 chars)
    for desc in &params.descriptions {
        validate_description(desc)?;
    }

    // Validate business name (max 25 chars)
    if params.business_name.len() > 25 {
        return Err(McpGoogleAdsError::Validation(format!(
            "Business name exceeds 25 character limit ({} chars)",
            params.business_name.len()
        )));
    }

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
        json!({
            "assetGroupAssetOperation": {
                "create": {
                    "assetGroup": asset_group_resource,
                    "asset": asset,
                    "fieldType": field_type
                }
            }
        })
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
        operations.push(json!({
            "assetOperation": {
                "create": {
                    "resourceName": asset_resource,
                    "textAsset": {
                        "text": text
                    }
                }
            }
        }));
        // 5. The business name is a brand asset: the campaign's under Brand
        // Guidelines, the asset group's without.
        if field_type == "BUSINESS_NAME" && brand_guidelines {
            campaign_links.push(campaign_link(&asset_resource, field_type));
        } else {
            asset_group_links.push(asset_group_link(&asset_resource, field_type));
        }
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
}
