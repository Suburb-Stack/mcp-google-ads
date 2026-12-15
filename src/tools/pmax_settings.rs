//! Call assets and the campaign-level settings of a Performance Max campaign:
//! Final URL expansion, text customisation, video enhancements, URL options
//! and the networks the campaign serves on.
//!
//! Checked against the Google Ads API v25 reference:
//! - `CallAsset`: `country_code` and `phone_number` required; the assets guide
//!   lists the call asset as mutable and linked by `CampaignAsset`
//!   (field type `CALL`). Performance Max takes it at campaign level: only the
//!   types in the asset group table can be linked to an asset group.
//! - `Campaign.asset_automation_settings`: one `AssetAutomationSetting` per
//!   `AssetAutomationType`. `Campaign.url_expansion_opt_out` is not in v25;
//!   Final URL expansion is `FINAL_URL_EXPANSION_TEXT_ASSET_AUTOMATION`.
//! - URL exclusions for Final URL expansion are negative `WEBPAGE` campaign
//!   criteria (Performance Max campaign criteria guide). `WebpageInfo` needs
//!   `criterion_name` and `conditions` on create; both are immutable, so an
//!   exclusion is changed by removing it and adding another.
//! - `Campaign.NetworkSettings`: six bools. The v25 reference does not say
//!   which of them a Performance Max campaign accepts, so the server sends
//!   what it is asked to and Google decides on apply.

use serde_json::json;

use crate::config::Config;
use crate::error::{McpGoogleAdsError, Result};
use crate::safety::guards::check_blocked_operation;
use crate::safety::preview::{store_plan, ChangePlan};
use crate::tools::pmax::{parse_campaign_id, parse_numeric_id};

// ── Asset automation ────────────────────────────────────────────────────

/// `AssetAutomationType` of Final URL expansion. On by default for
/// Performance Max.
pub const FINAL_URL_EXPANSION: &str = "FINAL_URL_EXPANSION_TEXT_ASSET_AUTOMATION";
/// `AssetAutomationType` of text customisation. On by default for
/// Performance Max.
pub const TEXT_ASSET_AUTOMATION: &str = "TEXT_ASSET_AUTOMATION";
/// `AssetAutomationType` of video enhancements, the vertical and shorter
/// versions Google makes of an advertiser's videos. On by default for
/// Performance Max.
pub const VIDEO_ENHANCEMENTS: &str = "GENERATE_ENHANCED_YOUTUBE_VIDEOS";

/// The asset automation switches of a Performance Max campaign this server
/// sets. `None` leaves a switch as it is (on, for a new campaign).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PmaxAutomation {
    /// Final URL expansion: Google may send people to pages of the site other
    /// than the final URL, with headlines written for them.
    pub final_url_expansion: Option<bool>,
    /// Text customisation: Google writes extra headlines and descriptions.
    pub text_asset_automation: Option<bool>,
    /// Video enhancements: Google makes vertical and shorter versions of the
    /// campaign's videos.
    pub video_enhancements: Option<bool>,
}

impl PmaxAutomation {
    pub fn is_empty(&self) -> bool {
        self.requested().is_empty()
    }

    /// (type, opted in) of each switch that was passed.
    fn requested(&self) -> Vec<(&'static str, bool)> {
        [
            (FINAL_URL_EXPANSION, self.final_url_expansion),
            (TEXT_ASSET_AUTOMATION, self.text_asset_automation),
            (VIDEO_ENHANCEMENTS, self.video_enhancements),
        ]
        .into_iter()
        .filter_map(|(kind, on)| on.map(|on| (kind, on)))
        .collect()
    }

    /// The campaign's `assetAutomationSettings` after these switches are
    /// laid over `current` (the list read from the campaign; empty for a new
    /// one). Entries of other types are kept as they were read.
    ///
    /// Refuses Final URL expansion on with text customisation off: Google
    /// documents that "there is no way to opt out of text asset automation
    /// and still use final URL expansion".
    pub fn merged_settings(&self, current: &[serde_json::Value]) -> Result<Vec<serde_json::Value>> {
        let mut settings = current.to_vec();
        for (kind, on) in self.requested() {
            let status = status_str(on);
            match settings
                .iter_mut()
                .find(|s| s["assetAutomationType"].as_str() == Some(kind))
            {
                Some(setting) => setting["assetAutomationStatus"] = json!(status),
                None => settings.push(json!({
                    "assetAutomationType": kind,
                    "assetAutomationStatus": status
                })),
            }
        }
        // A type with no entry is at Google's default for Performance Max: on.
        let is_on = |kind: &str| {
            settings
                .iter()
                .find(|s| s["assetAutomationType"].as_str() == Some(kind))
                .map(|s| s["assetAutomationStatus"].as_str() != Some("OPTED_OUT"))
                .unwrap_or(true)
        };
        if is_on(FINAL_URL_EXPANSION) && !is_on(TEXT_ASSET_AUTOMATION) {
            return Err(McpGoogleAdsError::Validation(
                "Final URL expansion cannot stay on with text customisation off: Google \
                 has no way to opt out of text asset automation and still use Final URL \
                 expansion. Pass final_url_expansion=false as well, or leave \
                 text_asset_automation on."
                    .to_string(),
            ));
        }
        Ok(settings)
    }
}

fn status_str(on: bool) -> &'static str {
    if on {
        "OPTED_IN"
    } else {
        "OPTED_OUT"
    }
}

// ── Campaign settings ───────────────────────────────────────────────────

/// The networks of `Campaign.NetworkSettings` this server sets. `None`
/// leaves a network as it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PmaxNetworks {
    /// `target_google_search`: google.com search results.
    pub google_search: Option<bool>,
    /// `target_search_network`: the Google Search Partners Network.
    pub search_partners: Option<bool>,
    /// `target_content_network`: the Google Display Network.
    pub display_network: Option<bool>,
    /// `target_youtube`: YouTube.
    pub youtube: Option<bool>,
}

impl PmaxNetworks {
    /// (REST field, value) of each network that was passed.
    fn requested(&self) -> Vec<(&'static str, bool)> {
        [
            ("targetGoogleSearch", self.google_search),
            ("targetSearchNetwork", self.search_partners),
            ("targetContentNetwork", self.display_network),
            ("targetYoutube", self.youtube),
        ]
        .into_iter()
        .filter_map(|(field, on)| on.map(|on| (field, on)))
        .collect()
    }
}

/// Parameters for changing the settings of an existing Performance Max campaign.
pub struct UpdatePmaxCampaignSettingsParams<'a> {
    pub config: &'a Config,
    pub customer_id: &'a str,
    pub campaign_id: &'a str,
    pub automation: PmaxAutomation,
    pub networks: PmaxNetworks,
    /// Query parameters appended to every landing page URL. An empty string
    /// clears it.
    pub final_url_suffix: Option<&'a str>,
    /// Tracking template. An empty string clears it.
    pub tracking_url_template: Option<&'a str>,
    /// Pages Final URL expansion must not send people to, each an exact URL.
    pub exclude_urls: Vec<String>,
    /// The same, by rule: any page whose URL contains the text.
    pub exclude_urls_containing: Vec<String>,
    /// URL exclusions to take off, by criterion ID.
    pub remove_url_exclusion_ids: Vec<String>,
}

/// What the settings tool reads from the campaign before it changes it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PmaxCampaignSettings {
    pub name: String,
    /// `assetAutomationSettings` as Google returned them.
    pub asset_automation_settings: Vec<serde_json::Value>,
    /// `networkSettings` as Google returned it. A bool that is false is left
    /// out of the REST response.
    pub network_settings: serde_json::Value,
    /// Criterion IDs of the campaign's URL exclusions (negative `WEBPAGE`
    /// criteria). Read only when a removal is asked for.
    pub url_exclusion_ids: Vec<String>,
}

/// Read the campaign out of the search rows (REST, camelCase) and refuse one
/// that is not a live Performance Max campaign.
pub fn parse_pmax_campaign_settings(
    rows: &[serde_json::Value],
    campaign_id: &str,
) -> Result<PmaxCampaignSettings> {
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
            "Campaign {} is a {} campaign. This tool changes Performance Max settings only.",
            campaign_id, channel_type
        )));
    }
    if campaign["status"].as_str() == Some("REMOVED") {
        return Err(McpGoogleAdsError::Validation(format!(
            "Campaign {} has been removed and cannot be changed",
            campaign_id
        )));
    }
    Ok(PmaxCampaignSettings {
        name: campaign["name"].as_str().unwrap_or_default().to_string(),
        asset_automation_settings: campaign["assetAutomationSettings"]
            .as_array()
            .cloned()
            .unwrap_or_default(),
        network_settings: campaign["networkSettings"].clone(),
        url_exclusion_ids: Vec::new(),
    })
}

/// A final URL suffix: query parameters without the leading `?`.
fn validate_final_url_suffix(suffix: &str) -> Result<()> {
    if suffix.starts_with('?') || suffix.starts_with('&') || suffix.contains(char::is_whitespace) {
        return Err(McpGoogleAdsError::Validation(format!(
            "final_url_suffix is query parameters without a leading '?' or '&' and \
             without spaces, e.g. 'utm_source=google&utm_medium=cpc', got '{}'",
            suffix
        )));
    }
    Ok(())
}

/// A tracking template: a URL (or a `{lpurl}`-style tag) that carries the
/// landing page in a ValueTrack parameter.
fn validate_tracking_url_template(template: &str) -> Result<()> {
    let has_landing_page = ["{lpurl", "{escapedlpurl", "{unescapedlpurl"]
        .iter()
        .any(|tag| template.to_lowercase().contains(tag));
    if !has_landing_page || template.contains(char::is_whitespace) {
        return Err(McpGoogleAdsError::Validation(format!(
            "tracking_url_template must contain a landing page parameter such as \
             {{lpurl}} and no spaces, e.g. '{{lpurl}}?src=google', got '{}'",
            template
        )));
    }
    Ok(())
}

/// Change the settings of an existing Performance Max campaign.
///
/// Reads the campaign first: it must be Performance Max, and its current
/// asset automation settings are needed, since that field is one list and
/// the update carries the whole of it.
///
/// Returns a ChangePlan preview that must be confirmed via `confirm_and_apply`.
pub async fn update_pmax_campaign_settings(
    params: &UpdatePmaxCampaignSettingsParams<'_>,
    client: &crate::client::GoogleAdsClient,
) -> Result<serde_json::Value> {
    check_blocked_operation("update_pmax_campaign_settings", &params.config.safety)?;
    let campaign_id = parse_campaign_id(params.campaign_id)?;
    let query = format!(
        "SELECT campaign.id, campaign.name, campaign.status, \
         campaign.advertising_channel_type, campaign.asset_automation_settings, \
         campaign.network_settings.target_google_search, \
         campaign.network_settings.target_search_network, \
         campaign.network_settings.target_content_network, \
         campaign.network_settings.target_youtube \
         FROM campaign WHERE campaign.id = {}",
        campaign_id
    );
    let rows = client.search(params.customer_id, &query).await?;
    let mut campaign = parse_pmax_campaign_settings(&rows, &campaign_id)?;
    if !params.remove_url_exclusion_ids.is_empty() {
        // A removal names a criterion by ID alone, and a campaign's locations
        // and schedule are criteria too: only its URL exclusions may go.
        let query = format!(
            "SELECT campaign_criterion.criterion_id FROM campaign_criterion \
             WHERE campaign.id = {} AND campaign_criterion.type = 'WEBPAGE' \
             AND campaign_criterion.negative = TRUE",
            campaign_id
        );
        let rows = client.search(params.customer_id, &query).await?;
        campaign.url_exclusion_ids = rows
            .iter()
            .filter_map(|row| {
                let id = &row["campaignCriterion"]["criterionId"];
                id.as_str()
                    .map(str::to_string)
                    .or_else(|| id.as_i64().map(|n| n.to_string()))
            })
            .collect();
    }
    draft_pmax_campaign_settings(params, &campaign)
}

/// Build the plan for a settings change on a campaign already read: one
/// `campaignOperation.update` whose field mask names only what was passed.
///
/// `assetAutomationSettings` is sent whole (the campaign's current list with
/// the requested switches laid over it), so the result is the same whether
/// Google replaces the list or merges it by type. Network settings are
/// masked one field at a time.
pub fn draft_pmax_campaign_settings(
    params: &UpdatePmaxCampaignSettingsParams,
    campaign: &PmaxCampaignSettings,
) -> Result<serde_json::Value> {
    check_blocked_operation("update_pmax_campaign_settings", &params.config.safety)?;
    let campaign_id = parse_campaign_id(params.campaign_id)?;
    let cid = crate::client::GoogleAdsClient::normalize_customer_id(params.customer_id);

    let mut update = json!({
        "resourceName": format!("customers/{}/campaigns/{}", cid, campaign_id)
    });
    let mut update_mask: Vec<String> = Vec::new();
    let mut changes = serde_json::Map::new();
    let mut notes: Vec<&str> = Vec::new();
    changes.insert("campaign_id".to_string(), json!(campaign_id));
    changes.insert("campaign_name".to_string(), json!(campaign.name));

    if !params.automation.is_empty() {
        let settings = params
            .automation
            .merged_settings(&campaign.asset_automation_settings)?;
        update["assetAutomationSettings"] = json!(settings);
        update_mask.push("assetAutomationSettings".to_string());
        for (key, on) in [
            ("final_url_expansion", params.automation.final_url_expansion),
            (
                "text_asset_automation",
                params.automation.text_asset_automation,
            ),
            ("video_enhancements", params.automation.video_enhancements),
        ] {
            if let Some(on) = on {
                changes.insert(key.to_string(), json!(status_str(on)));
            }
        }
        changes.insert(
            "asset_automation_settings_after".to_string(),
            json!(settings),
        );
        if params.automation.video_enhancements == Some(false) {
            notes.push(
                "Video enhancements off stops the vertical and shorter versions Google makes \
                 of the campaign's own videos. It does not stop the videos Google generates \
                 for an asset group that has none: those stop when the asset group has a \
                 video of its own (update_asset_group, add_youtube_video_ids).",
            );
        }
    }

    let networks = params.networks.requested();
    if !networks.is_empty() {
        // The campaign's networks as they will be: what was read, with the
        // request laid over it. A false bool is absent from the REST response.
        let after = |field: &str| {
            networks
                .iter()
                .find(|(f, _)| *f == field)
                .map(|(_, on)| *on)
                .unwrap_or_else(|| campaign.network_settings[field].as_bool().unwrap_or(false))
        };
        if after("targetSearchNetwork") && !after("targetGoogleSearch") {
            return Err(McpGoogleAdsError::Validation(
                "Search partners needs Google Search: target_search_network requires \
                 target_google_search to be true as well. Turn search_partners off too, \
                 or leave google_search on."
                    .to_string(),
            ));
        }
        if ![
            "targetGoogleSearch",
            "targetSearchNetwork",
            "targetContentNetwork",
            "targetYoutube",
        ]
        .iter()
        .any(|field| after(field))
        {
            return Err(McpGoogleAdsError::Validation(
                "A campaign must target at least one network; this change would turn \
                 every one of them off"
                    .to_string(),
            ));
        }
        let mut network_settings = serde_json::Map::new();
        let mut network_changes = serde_json::Map::new();
        for (field, on) in &networks {
            network_settings.insert(field.to_string(), json!(on));
            update_mask.push(format!("networkSettings.{}", field));
        }
        for (key, on) in [
            ("google_search", params.networks.google_search),
            ("search_partners", params.networks.search_partners),
            ("display_network", params.networks.display_network),
            ("youtube", params.networks.youtube),
        ] {
            if let Some(on) = on {
                network_changes.insert(key.to_string(), json!(on));
            }
        }
        update["networkSettings"] = serde_json::Value::Object(network_settings);
        changes.insert(
            "networks".to_string(),
            serde_json::Value::Object(network_changes),
        );
        notes.push(
            "Google's v25 reference lists these network settings but does not say which \
             of them a Performance Max campaign accepts. Google decides when the plan is \
             applied: if it refuses one, nothing in this plan is written.",
        );
    }

    if let Some(suffix) = params.final_url_suffix {
        let suffix = suffix.trim();
        if !suffix.is_empty() {
            validate_final_url_suffix(suffix)?;
        }
        update["finalUrlSuffix"] = json!(suffix);
        update_mask.push("finalUrlSuffix".to_string());
        changes.insert("final_url_suffix".to_string(), json!(suffix));
    }
    if let Some(template) = params.tracking_url_template {
        let template = template.trim();
        if !template.is_empty() {
            validate_tracking_url_template(template)?;
        }
        update["trackingUrlTemplate"] = json!(template);
        update_mask.push("trackingUrlTemplate".to_string());
        changes.insert("tracking_url_template".to_string(), json!(template));
    }

    let mut operations: Vec<serde_json::Value> = Vec::new();
    if !update_mask.is_empty() {
        operations.push(json!({
            "campaignOperation": {
                "update": update,
                "updateMask": update_mask.join(",")
            }
        }));
    }

    // URL exclusions: one negative WEBPAGE criterion each, a single URL
    // condition. The criterion's name is the URL or text it excludes.
    let campaign_resource = format!("customers/{}/campaigns/{}", cid, campaign_id);
    let mut exclusions: Vec<serde_json::Value> = Vec::new();
    for (urls, operator) in [
        (&params.exclude_urls, "EQUALS"),
        (&params.exclude_urls_containing, "CONTAINS"),
    ] {
        for url in urls {
            let url = url.trim();
            if operator == "EQUALS" {
                crate::safety::guards::validate_final_url(url)?;
            } else if url.is_empty() || url.contains(char::is_whitespace) {
                return Err(McpGoogleAdsError::Validation(format!(
                    "exclude_urls_containing takes text found in a URL, without spaces, \
                     e.g. '/blog/', got '{}'",
                    url
                )));
            }
            operations.push(json!({
                "campaignCriterionOperation": {
                    "create": {
                        "campaign": campaign_resource,
                        "negative": true,
                        "webpage": {
                            "criterionName": url,
                            "conditions": [{
                                "operand": "URL",
                                "operator": operator,
                                "argument": url
                            }]
                        }
                    }
                }
            }));
            exclusions.push(json!({"url": url, "match": operator}));
        }
    }
    if !exclusions.is_empty() {
        changes.insert("exclude_urls".to_string(), json!(exclusions));
        notes.push(
            "URL exclusions only matter while Final URL expansion is on. Google's reference \
             does not say which webpage conditions a Performance Max campaign accepts; \
             if it refuses one, nothing in this plan is written.",
        );
    }
    let mut removed: Vec<String> = Vec::new();
    for id in &params.remove_url_exclusion_ids {
        let id = parse_numeric_id(id, "remove_url_exclusion_ids")?;
        if !campaign.url_exclusion_ids.contains(&id) {
            return Err(McpGoogleAdsError::Validation(format!(
                "Criterion {} is not a URL exclusion of campaign {}. Its URL exclusions: {}",
                id,
                campaign_id,
                if campaign.url_exclusion_ids.is_empty() {
                    "none".to_string()
                } else {
                    campaign.url_exclusion_ids.join(", ")
                }
            )));
        }
        operations.push(json!({
            "campaignCriterionOperation": {
                "remove": format!(
                    "customers/{}/campaignCriteria/{}~{}",
                    cid, campaign_id, id
                )
            }
        }));
        removed.push(id);
    }
    if !removed.is_empty() {
        changes.insert("remove_url_exclusion_ids".to_string(), json!(removed));
    }

    if operations.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "Nothing to change: pass at least one of final_url_expansion, \
             text_asset_automation, video_enhancements, google_search, search_partners, \
             display_network, youtube, final_url_suffix, tracking_url_template, \
             exclude_urls, exclude_urls_containing or remove_url_exclusion_ids"
                .to_string(),
        ));
    }
    if !notes.is_empty() {
        changes.insert("notes".to_string(), json!(notes));
    }

    let plan = ChangePlan::new(
        "update_pmax_campaign_settings".to_string(),
        "campaign".to_string(),
        campaign_id,
        cid,
        serde_json::Value::Object(changes),
        false,
        operations,
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

// ── Call assets ─────────────────────────────────────────────────────────

/// `CallConversionReportingState` values a caller may set.
pub const VALID_CALL_CONVERSION_REPORTING_STATES: &[&str] = &[
    "DISABLED",
    "USE_ACCOUNT_LEVEL_CALL_CONVERSION_ACTION",
    "USE_RESOURCE_LEVEL_CALL_CONVERSION_ACTION",
];

/// The fields of a call asset. On create, `country_code` and `phone_number`
/// are required; on update, only what is passed changes.
#[derive(Debug, Clone, Copy, Default)]
pub struct CallAssetFields<'a> {
    /// Two-letter country code of the phone number, e.g. "AU".
    pub country_code: Option<&'a str>,
    /// The phone number as the advertiser writes it.
    pub phone_number: Option<&'a str>,
    /// How calls from this asset count as conversions.
    pub call_conversion_reporting_state: Option<&'a str>,
    /// The conversion action calls from this asset count towards. Implies
    /// `USE_RESOURCE_LEVEL_CALL_CONVERSION_ACTION`.
    pub call_conversion_action_id: Option<&'a str>,
}

/// The `callAsset` body, its field mask and the preview's account of it.
struct CallAssetPayload {
    body: serde_json::Map<String, serde_json::Value>,
    mask: Vec<&'static str>,
    summary: serde_json::Map<String, serde_json::Value>,
}

fn parse_country_code(country_code: &str) -> Result<String> {
    let code = country_code.trim().to_uppercase();
    if code.len() != 2 || !code.chars().all(|c| c.is_ascii_alphabetic()) {
        return Err(McpGoogleAdsError::Validation(format!(
            "country_code is the two-letter country code of the phone number, \
             e.g. 'AU', got '{}'",
            country_code
        )));
    }
    Ok(code)
}

fn parse_phone_number(phone_number: &str) -> Result<String> {
    let phone = phone_number.trim();
    let digits = phone.chars().filter(char::is_ascii_digit).count();
    let allowed = phone
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '+' | '-' | '(' | ')' | '.'));
    if !allowed || !(5..=15).contains(&digits) {
        return Err(McpGoogleAdsError::Validation(format!(
            "phone_number is the number as dialled, 5 to 15 digits with optional \
             spaces, brackets, hyphens and a leading +, e.g. '(03) 9123 4567', got '{}'",
            phone_number
        )));
    }
    Ok(phone.to_string())
}

fn call_asset_payload(fields: &CallAssetFields, cid: &str) -> Result<CallAssetPayload> {
    let mut payload = CallAssetPayload {
        body: serde_json::Map::new(),
        mask: Vec::new(),
        summary: serde_json::Map::new(),
    };
    if let Some(country_code) = fields.country_code {
        let code = parse_country_code(country_code)?;
        payload.body.insert("countryCode".to_string(), json!(code));
        payload.mask.push("callAsset.countryCode");
        payload
            .summary
            .insert("country_code".to_string(), json!(code));
    }
    if let Some(phone_number) = fields.phone_number {
        let phone = parse_phone_number(phone_number)?;
        payload.body.insert("phoneNumber".to_string(), json!(phone));
        payload.mask.push("callAsset.phoneNumber");
        payload
            .summary
            .insert("phone_number".to_string(), json!(phone));
    }

    let action_id = fields
        .call_conversion_action_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(|id| {
            let id = id.rsplit("/conversionActions/").next().unwrap_or(id);
            parse_numeric_id(id, "call_conversion_action_id")
        })
        .transpose()?;
    let mut state = fields
        .call_conversion_reporting_state
        .map(|s| s.trim().to_uppercase())
        .filter(|s| !s.is_empty());
    if let Some(state) = &state {
        if !VALID_CALL_CONVERSION_REPORTING_STATES.contains(&state.as_str()) {
            return Err(McpGoogleAdsError::Validation(format!(
                "Invalid call_conversion_reporting_state '{}'. Must be one of: {}",
                state,
                VALID_CALL_CONVERSION_REPORTING_STATES.join(", ")
            )));
        }
    }
    if action_id.is_some() {
        // Google reads the conversion action only in this state.
        match state.as_deref() {
            None => state = Some("USE_RESOURCE_LEVEL_CALL_CONVERSION_ACTION".to_string()),
            Some("USE_RESOURCE_LEVEL_CALL_CONVERSION_ACTION") => {}
            Some(other) => {
                return Err(McpGoogleAdsError::Validation(format!(
                    "call_conversion_action_id only has effect with \
                     call_conversion_reporting_state \
                     USE_RESOURCE_LEVEL_CALL_CONVERSION_ACTION, got {}",
                    other
                )));
            }
        }
    }
    if let Some(state) = state {
        payload
            .body
            .insert("callConversionReportingState".to_string(), json!(state));
        payload.mask.push("callAsset.callConversionReportingState");
        payload
            .summary
            .insert("call_conversion_reporting_state".to_string(), json!(state));
    }
    if let Some(action_id) = action_id {
        payload.body.insert(
            "callConversionAction".to_string(),
            json!(format!("customers/{}/conversionActions/{}", cid, action_id)),
        );
        payload.mask.push("callAsset.callConversionAction");
        payload
            .summary
            .insert("call_conversion_action_id".to_string(), json!(action_id));
    }
    Ok(payload)
}

/// Create a call asset and link it to a campaign (`CampaignAsset`, field type
/// `CALL`), in one request. This is the level a Performance Max campaign
/// takes a call asset at; it serves a Search campaign the same way.
///
/// Returns a ChangePlan preview that must be confirmed via `confirm_and_apply`.
pub fn create_call_asset(
    config: &Config,
    customer_id: &str,
    campaign_id: &str,
    fields: &CallAssetFields,
) -> Result<serde_json::Value> {
    check_blocked_operation("create_call_asset", &config.safety)?;
    let campaign_id = parse_campaign_id(campaign_id)?;
    if fields.country_code.is_none() || fields.phone_number.is_none() {
        return Err(McpGoogleAdsError::Validation(
            "A call asset needs both country_code and phone_number".to_string(),
        ));
    }
    let cid = crate::client::GoogleAdsClient::normalize_customer_id(customer_id);
    let payload = call_asset_payload(fields, &cid)?;
    let asset_resource = format!("customers/{}/assets/-400", cid);

    let operations = vec![
        json!({
            "assetOperation": {
                "create": {
                    "resourceName": asset_resource,
                    "callAsset": payload.body
                }
            }
        }),
        json!({
            "campaignAssetOperation": {
                "create": {
                    "campaign": format!("customers/{}/campaigns/{}", cid, campaign_id),
                    "asset": asset_resource,
                    "fieldType": "CALL"
                }
            }
        }),
    ];

    let mut changes = payload.summary;
    changes.insert("campaign_id".to_string(), json!(campaign_id));
    changes.insert(
        "note".to_string(),
        json!("The call asset is linked to the campaign. Take it off with remove_extension (field_type CALL); change its number with update_call_asset."),
    );

    let plan = ChangePlan::new(
        "create_call_asset".to_string(),
        "call_asset".to_string(),
        campaign_id,
        cid,
        serde_json::Value::Object(changes),
        false,
        operations,
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

/// Change an existing call asset in place: an `assetOperation.update` whose
/// field mask names only what was passed. The asset keeps its ID and its
/// links, so the change shows wherever the asset is used.
///
/// Returns a ChangePlan preview that must be confirmed via `confirm_and_apply`.
pub fn update_call_asset(
    config: &Config,
    customer_id: &str,
    asset_id: &str,
    fields: &CallAssetFields,
) -> Result<serde_json::Value> {
    check_blocked_operation("update_call_asset", &config.safety)?;
    let asset_id = asset_id.trim();
    let asset_id = parse_numeric_id(
        asset_id.rsplit("/assets/").next().unwrap_or(asset_id),
        "asset_id",
    )?;
    let cid = crate::client::GoogleAdsClient::normalize_customer_id(customer_id);
    let payload = call_asset_payload(fields, &cid)?;
    if payload.mask.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "Nothing to change: pass at least one of phone_number, country_code, \
             call_conversion_reporting_state or call_conversion_action_id"
                .to_string(),
        ));
    }

    let operations = vec![json!({
        "assetOperation": {
            "update": {
                "resourceName": format!("customers/{}/assets/{}", cid, asset_id),
                "callAsset": payload.body
            },
            "updateMask": payload.mask.join(",")
        }
    })];

    let mut changes = payload.summary;
    changes.insert("asset_id".to_string(), json!(asset_id));
    changes.insert(
        "note".to_string(),
        json!("The asset is edited in place: every campaign, ad group or account link that uses it shows the change. Google refuses the update if the asset is not a call asset."),
    );

    let plan = ChangePlan::new(
        "update_call_asset".to_string(),
        "call_asset".to_string(),
        asset_id,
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
    use crate::safety::preview::get_plan;

    fn ops(preview: &serde_json::Value) -> Vec<serde_json::Value> {
        get_plan(preview["plan_id"].as_str().unwrap())
            .unwrap()
            .mutate_operations
    }

    fn settings_params(config: &Config) -> UpdatePmaxCampaignSettingsParams<'_> {
        UpdatePmaxCampaignSettingsParams {
            config,
            customer_id: "123-456-7890",
            campaign_id: "555",
            automation: PmaxAutomation::default(),
            networks: PmaxNetworks::default(),
            final_url_suffix: None,
            tracking_url_template: None,
            exclude_urls: vec![],
            exclude_urls_containing: vec![],
            remove_url_exclusion_ids: vec![],
        }
    }

    fn pmax_campaign() -> PmaxCampaignSettings {
        PmaxCampaignSettings {
            name: "PMax".to_string(),
            asset_automation_settings: vec![
                json!({"assetAutomationType": "TEXT_ASSET_AUTOMATION", "assetAutomationStatus": "OPTED_IN"}),
                json!({"assetAutomationType": "GENERATE_IMAGE_ENHANCEMENT", "assetAutomationStatus": "OPTED_OUT"}),
            ],
            network_settings: json!({
                "targetGoogleSearch": true,
                "targetSearchNetwork": true,
                "targetContentNetwork": true,
                "targetYoutube": true
            }),
            url_exclusion_ids: vec![],
        }
    }

    #[test]
    fn video_enhancements_off_keeps_the_other_settings() {
        let config = Config::default();
        let mut params = settings_params(&config);
        params.automation.video_enhancements = Some(false);
        let preview = draft_pmax_campaign_settings(&params, &pmax_campaign()).unwrap();
        let ops = ops(&preview);
        assert_eq!(ops.len(), 1);
        let op = &ops[0]["campaignOperation"];
        assert_eq!(op["updateMask"], "assetAutomationSettings");
        assert_eq!(
            op["update"]["resourceName"],
            "customers/1234567890/campaigns/555"
        );
        assert_eq!(
            op["update"]["assetAutomationSettings"],
            json!([
                {"assetAutomationType": "TEXT_ASSET_AUTOMATION", "assetAutomationStatus": "OPTED_IN"},
                {"assetAutomationType": "GENERATE_IMAGE_ENHANCEMENT", "assetAutomationStatus": "OPTED_OUT"},
                {"assetAutomationType": "GENERATE_ENHANCED_YOUTUBE_VIDEOS", "assetAutomationStatus": "OPTED_OUT"}
            ])
        );
        assert!(op["update"].get("networkSettings").is_none());
    }

    #[test]
    fn final_url_expansion_follows_text_customisation() {
        let config = Config::default();

        // Expansion off alone: text customisation stays on.
        let mut params = settings_params(&config);
        params.automation.final_url_expansion = Some(false);
        let preview = draft_pmax_campaign_settings(&params, &pmax_campaign()).unwrap();
        let settings = ops(&preview)[0]["campaignOperation"]["update"]["assetAutomationSettings"]
            .as_array()
            .unwrap()
            .clone();
        assert!(settings.contains(&json!({
            "assetAutomationType": "FINAL_URL_EXPANSION_TEXT_ASSET_AUTOMATION",
            "assetAutomationStatus": "OPTED_OUT"
        })));

        // Text customisation off with expansion at its default (on): refused.
        let mut params = settings_params(&config);
        params.automation.text_asset_automation = Some(false);
        let err = draft_pmax_campaign_settings(&params, &pmax_campaign())
            .unwrap_err()
            .to_string();
        assert!(err.contains("final_url_expansion=false"), "{err}");

        // Both off: accepted, and the existing entry is changed, not doubled.
        params.automation.final_url_expansion = Some(false);
        let preview = draft_pmax_campaign_settings(&params, &pmax_campaign()).unwrap();
        let settings = ops(&preview)[0]["campaignOperation"]["update"]["assetAutomationSettings"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(settings.len(), 3);
        assert_eq!(settings[0]["assetAutomationStatus"], "OPTED_OUT");

        // Expansion on for a campaign that has text customisation off: refused.
        let mut campaign = pmax_campaign();
        campaign.asset_automation_settings[0]["assetAutomationStatus"] = json!("OPTED_OUT");
        let mut params = settings_params(&config);
        params.automation.final_url_expansion = Some(true);
        assert!(draft_pmax_campaign_settings(&params, &campaign).is_err());
    }

    #[test]
    fn networks_are_masked_one_field_at_a_time() {
        let config = Config::default();
        let mut params = settings_params(&config);
        params.networks.search_partners = Some(false);
        params.networks.display_network = Some(false);
        let preview = draft_pmax_campaign_settings(&params, &pmax_campaign()).unwrap();
        let op = &ops(&preview)[0]["campaignOperation"];
        assert_eq!(
            op["updateMask"],
            "networkSettings.targetSearchNetwork,networkSettings.targetContentNetwork"
        );
        assert_eq!(
            op["update"]["networkSettings"],
            json!({"targetSearchNetwork": false, "targetContentNetwork": false})
        );
        assert!(op["update"].get("assetAutomationSettings").is_none());
        assert!(preview["changes"]["notes"][0]
            .as_str()
            .unwrap()
            .contains("Google decides"));
    }

    #[test]
    fn network_combinations_google_documents_as_invalid_are_refused() {
        let config = Config::default();

        // Search partners needs Google Search.
        let mut params = settings_params(&config);
        params.networks.google_search = Some(false);
        let err = draft_pmax_campaign_settings(&params, &pmax_campaign())
            .unwrap_err()
            .to_string();
        assert!(err.contains("Search partners needs Google Search"), "{err}");
        params.networks.search_partners = Some(false);
        assert!(draft_pmax_campaign_settings(&params, &pmax_campaign()).is_ok());

        // A false bool is absent from the REST response.
        let mut campaign = pmax_campaign();
        campaign.network_settings = json!({"targetYoutube": true});
        let mut params = settings_params(&config);
        params.networks.search_partners = Some(true);
        assert!(draft_pmax_campaign_settings(&params, &campaign).is_err());

        // Not every network off.
        let mut params = settings_params(&config);
        params.networks.youtube = Some(false);
        let err = draft_pmax_campaign_settings(&params, &campaign)
            .unwrap_err()
            .to_string();
        assert!(err.contains("at least one network"), "{err}");
    }

    #[test]
    fn url_exclusions_are_negative_webpage_criteria() {
        let config = Config::default();
        let mut params = settings_params(&config);
        params.exclude_urls = vec!["https://example.com/careers".to_string()];
        params.exclude_urls_containing = vec!["/blog/".to_string()];
        params.remove_url_exclusion_ids = vec!["42".to_string()];
        let mut campaign = pmax_campaign();
        campaign.url_exclusion_ids = vec!["42".to_string()];
        let preview = draft_pmax_campaign_settings(&params, &campaign).unwrap();
        let ops = ops(&preview);
        // No campaign field changed: criteria only.
        assert_eq!(ops.len(), 3);
        assert_eq!(
            ops[0]["campaignCriterionOperation"]["create"],
            json!({
                "campaign": "customers/1234567890/campaigns/555",
                "negative": true,
                "webpage": {
                    "criterionName": "https://example.com/careers",
                    "conditions": [{
                        "operand": "URL",
                        "operator": "EQUALS",
                        "argument": "https://example.com/careers"
                    }]
                }
            })
        );
        assert_eq!(
            ops[1]["campaignCriterionOperation"]["create"]["webpage"]["conditions"][0],
            json!({"operand": "URL", "operator": "CONTAINS", "argument": "/blog/"})
        );
        assert_eq!(
            ops[2]["campaignCriterionOperation"]["remove"],
            "customers/1234567890/campaignCriteria/555~42"
        );

        // Only the campaign's own URL exclusions can be removed.
        let err = draft_pmax_campaign_settings(&params, &pmax_campaign())
            .unwrap_err()
            .to_string();
        assert!(err.contains("is not a URL exclusion"), "{err}");

        let mut params = settings_params(&config);
        params.exclude_urls = vec!["careers".to_string()];
        assert!(draft_pmax_campaign_settings(&params, &pmax_campaign()).is_err());
        let mut params = settings_params(&config);
        params.exclude_urls_containing = vec!["two words".to_string()];
        assert!(draft_pmax_campaign_settings(&params, &pmax_campaign()).is_err());
    }

    #[test]
    fn url_options_set_and_cleared() {
        let config = Config::default();
        let mut params = settings_params(&config);
        params.final_url_suffix = Some("utm_source=google&utm_medium=pmax");
        params.tracking_url_template = Some("");
        let preview = draft_pmax_campaign_settings(&params, &pmax_campaign()).unwrap();
        let op = &ops(&preview)[0]["campaignOperation"];
        assert_eq!(op["updateMask"], "finalUrlSuffix,trackingUrlTemplate");
        assert_eq!(
            op["update"]["finalUrlSuffix"],
            "utm_source=google&utm_medium=pmax"
        );
        assert_eq!(op["update"]["trackingUrlTemplate"], "");

        params.final_url_suffix = Some("?utm_source=google");
        assert!(draft_pmax_campaign_settings(&params, &pmax_campaign()).is_err());
        params.final_url_suffix = None;
        params.tracking_url_template = Some("https://track.example.com/?x=1");
        assert!(draft_pmax_campaign_settings(&params, &pmax_campaign()).is_err());
        params.tracking_url_template = Some("{lpurl}?src=google");
        assert!(draft_pmax_campaign_settings(&params, &pmax_campaign()).is_ok());
    }

    #[test]
    fn settings_need_a_change_and_a_pmax_campaign() {
        let config = Config::default();
        let err = draft_pmax_campaign_settings(&settings_params(&config), &pmax_campaign())
            .unwrap_err()
            .to_string();
        assert!(err.contains("Nothing to change"), "{err}");

        let search = json!([{"campaign": {
            "name": "Search", "status": "ENABLED", "advertisingChannelType": "SEARCH"
        }}]);
        let err = parse_pmax_campaign_settings(search.as_array().unwrap(), "555")
            .unwrap_err()
            .to_string();
        assert!(err.contains("SEARCH campaign"), "{err}");
        assert!(parse_pmax_campaign_settings(&[], "555").is_err());

        let pmax = json!([{"campaign": {
            "name": "PMax", "status": "PAUSED", "advertisingChannelType": "PERFORMANCE_MAX",
            "assetAutomationSettings": [
                {"assetAutomationType": "TEXT_ASSET_AUTOMATION", "assetAutomationStatus": "OPTED_IN"}
            ],
            "networkSettings": {"targetGoogleSearch": true}
        }}]);
        let campaign = parse_pmax_campaign_settings(pmax.as_array().unwrap(), "555").unwrap();
        assert_eq!(campaign.asset_automation_settings.len(), 1);
        assert_eq!(campaign.network_settings["targetGoogleSearch"], true);

        let mut blocked = Config::default();
        blocked.safety.blocked_operations = vec!["update_pmax_campaign_settings".to_string()];
        let mut params = settings_params(&blocked);
        params.automation.video_enhancements = Some(false);
        assert!(draft_pmax_campaign_settings(&params, &pmax_campaign()).is_err());
    }

    #[test]
    fn call_asset_is_created_and_linked_to_the_campaign() {
        let config = Config::default();
        let preview = create_call_asset(
            &config,
            "123-456-7890",
            "555",
            &CallAssetFields {
                country_code: Some("au"),
                phone_number: Some("(03) 9123 4567"),
                ..Default::default()
            },
        )
        .unwrap();
        let ops = ops(&preview);
        assert_eq!(ops.len(), 2);
        assert_eq!(
            ops[0]["assetOperation"]["create"],
            json!({
                "resourceName": "customers/1234567890/assets/-400",
                "callAsset": {"countryCode": "AU", "phoneNumber": "(03) 9123 4567"}
            })
        );
        assert_eq!(
            ops[1]["campaignAssetOperation"]["create"],
            json!({
                "campaign": "customers/1234567890/campaigns/555",
                "asset": "customers/1234567890/assets/-400",
                "fieldType": "CALL"
            })
        );
    }

    #[test]
    fn call_asset_validation() {
        let config = Config::default();
        let create = |fields: CallAssetFields| create_call_asset(&config, "1", "555", &fields);
        let base = CallAssetFields {
            country_code: Some("AU"),
            phone_number: Some("0391234567"),
            ..Default::default()
        };
        assert!(create(CallAssetFields {
            phone_number: None,
            ..base
        })
        .is_err());
        assert!(create(CallAssetFields {
            country_code: Some("AUS"),
            ..base
        })
        .is_err());
        assert!(create(CallAssetFields {
            phone_number: Some("call us"),
            ..base
        })
        .is_err());
        assert!(create(CallAssetFields {
            call_conversion_reporting_state: Some("SOMETIMES"),
            ..base
        })
        .is_err());
        assert!(create(CallAssetFields {
            call_conversion_reporting_state: Some("DISABLED"),
            call_conversion_action_id: Some("77"),
            ..base
        })
        .is_err());
        assert!(create_call_asset(&config, "1", "abc", &base).is_err());

        // A conversion action implies the resource-level state.
        let preview = create(CallAssetFields {
            call_conversion_action_id: Some("customers/1/conversionActions/77"),
            ..base
        })
        .unwrap();
        let call = ops(&preview)[0]["assetOperation"]["create"]["callAsset"].clone();
        assert_eq!(
            call["callConversionReportingState"],
            "USE_RESOURCE_LEVEL_CALL_CONVERSION_ACTION"
        );
        assert_eq!(
            call["callConversionAction"],
            "customers/1/conversionActions/77"
        );
    }

    #[test]
    fn call_asset_update_masks_only_what_is_passed() {
        let config = Config::default();
        let preview = update_call_asset(
            &config,
            "123-456-7890",
            "customers/1234567890/assets/987",
            &CallAssetFields {
                phone_number: Some("+61 3 9123 4567"),
                ..Default::default()
            },
        )
        .unwrap();
        let ops = ops(&preview);
        assert_eq!(ops.len(), 1);
        assert_eq!(
            ops[0]["assetOperation"],
            json!({
                "update": {
                    "resourceName": "customers/1234567890/assets/987",
                    "callAsset": {"phoneNumber": "+61 3 9123 4567"}
                },
                "updateMask": "callAsset.phoneNumber"
            })
        );

        let err = update_call_asset(&config, "1", "987", &CallAssetFields::default())
            .unwrap_err()
            .to_string();
        assert!(err.contains("Nothing to change"), "{err}");
        assert!(update_call_asset(&config, "1", "abc", &CallAssetFields::default()).is_err());
    }
}
