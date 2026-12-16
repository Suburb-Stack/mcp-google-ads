//! Channel controls: which network channels a campaign's budget funds first,
//! and the most of the budget a lower-priority channel may spend.
//!
//! Checked against the Google Ads API v26 reference (the fields arrived in
//! v26.1):
//! - `CampaignBudget.budget_network_settings` (`BudgetNetworkSettings`) holds
//!   `settings[]`, at most one `BudgetNetworkSetting` per advertising channel
//!   type. Unset, the account defaults in `CustomerBudgetNetworkSetting` apply.
//! - `BudgetNetworkSetting`: `advertising_channel_type`,
//!   `channel_priorities[]` (`ChannelPriorityConfig`: `priority_tier` TIER1 or
//!   TIER2, `network_channels[]`) and `budget_caps[]` (`BudgetCapConfig`:
//!   `network_channel`, `cap_percent_millis` 0 to 100,000, where 100,000 is
//!   100% and 0 opts the channel out).
//! - `NetworkChannelType`: `OWNED_AND_OPERATED`, `SEARCH_PARTNER`,
//!   `GOOGLE_DISPLAY`.
//! - `BudgetNetworkSettingError` gives the rules checked here before a round
//!   trip: a TIER1 channel is required, a channel sits in one tier only, and a
//!   cap goes on a TIER2 channel only. Google also wants every channel the
//!   campaign type supports assigned to a tier; the reference does not list
//!   them per type, so that one is left to Google on apply.
//! - `CampaignBudget.budget_network_eligibility` is output only: `eligible`
//!   and `ineligible_reasons[]`.
//!
//! The settings live on the budget, not the campaign. A shared budget carries
//! them for every campaign on it.

use serde_json::json;

use crate::client::GoogleAdsClient;
use crate::config::Config;
use crate::error::{McpGoogleAdsError, Result};
use crate::safety::guards::check_blocked_operation;
use crate::safety::preview::{store_plan, ChangePlan};
use crate::tools::pmax::parse_campaign_id;

/// `NetworkChannelType` values a caller may assign to a tier.
pub const NETWORK_CHANNELS: &[&str] = &["OWNED_AND_OPERATED", "SEARCH_PARTNER", "GOOGLE_DISPLAY"];

/// Campaign types `BudgetNetworkSetting.advertising_channel_type` documents.
pub const SUPPORTED_CHANNEL_TYPES: &[&str] =
    &["SEARCH", "SHOPPING", "PERFORMANCE_MAX", "DEMAND_GEN"];

/// The fields both tools read, selected from `campaign`.
const CHANNEL_CONTROL_FIELDS: &str = "campaign.id, campaign.name, campaign.status, \
     campaign.advertising_channel_type, campaign.campaign_budget, \
     campaign_budget.name, campaign_budget.explicitly_shared, \
     campaign_budget.reference_count, campaign_budget.period, \
     campaign_budget.budget_network_settings.settings, \
     campaign_budget.budget_network_eligibility.eligible, \
     campaign_budget.budget_network_eligibility.ineligible_reasons";

/// A channel funded after the high-priority ones, with an optional cap.
#[derive(Debug, Clone, PartialEq)]
pub struct LowPriorityChannel {
    pub channel: String,
    /// The most of the budget this channel may spend, in percent (0 to 100).
    /// 0 opts the channel out. `None` leaves it uncapped.
    pub cap_percent: Option<f64>,
}

/// Parameters for setting a campaign's channel controls.
pub struct SetChannelControlsParams<'a> {
    pub config: &'a Config,
    pub customer_id: &'a str,
    pub campaign_id: &'a str,
    /// Channels funded first (TIER1).
    pub high_priority: Vec<String>,
    /// Channels funded with what is left (TIER2).
    pub low_priority: Vec<LowPriorityChannel>,
    /// Remove this campaign type's entry so the account defaults apply.
    pub use_account_defaults: bool,
}

/// What is read from the campaign and its budget before the change.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CampaignChannelControls {
    pub campaign_name: String,
    pub advertising_channel_type: String,
    /// `customers/{cid}/campaignBudgets/{id}`.
    pub budget_resource_name: String,
    pub budget_shared: bool,
    /// How many campaigns use the budget.
    pub budget_reference_count: u64,
    /// `budgetNetworkSettings.settings` as Google returned it.
    pub settings: Vec<serde_json::Value>,
    /// `None` when Google returned no eligibility.
    pub eligible: Option<bool>,
    pub ineligible_reasons: Vec<String>,
}

/// Read the campaign and its budget out of the search rows (REST, camelCase)
/// and refuse a campaign channel controls do not apply to.
pub fn parse_campaign_channel_controls(
    rows: &[serde_json::Value],
    campaign_id: &str,
) -> Result<CampaignChannelControls> {
    let row = rows.first().ok_or_else(|| {
        McpGoogleAdsError::Validation(format!(
            "No campaign with ID {} in this account",
            campaign_id
        ))
    })?;
    let campaign = &row["campaign"];
    let budget = &row["campaignBudget"];
    let channel_type = campaign["advertisingChannelType"]
        .as_str()
        .unwrap_or("UNKNOWN");
    if !SUPPORTED_CHANNEL_TYPES.contains(&channel_type) {
        return Err(McpGoogleAdsError::Validation(format!(
            "Campaign {} is a {} campaign. Channel controls apply to {} campaigns.",
            campaign_id,
            channel_type,
            SUPPORTED_CHANNEL_TYPES.join(", ")
        )));
    }
    if campaign["status"].as_str() == Some("REMOVED") {
        return Err(McpGoogleAdsError::Validation(format!(
            "Campaign {} has been removed and cannot be changed",
            campaign_id
        )));
    }
    let budget_resource_name = campaign["campaignBudget"]
        .as_str()
        .or_else(|| budget["resourceName"].as_str())
        .ok_or_else(|| {
            McpGoogleAdsError::Validation(format!(
                "Campaign {} has no campaign budget to carry channel controls",
                campaign_id
            ))
        })?
        .to_string();
    let reference_count = &budget["referenceCount"];
    Ok(CampaignChannelControls {
        campaign_name: campaign["name"].as_str().unwrap_or_default().to_string(),
        advertising_channel_type: channel_type.to_string(),
        budget_resource_name,
        budget_shared: budget["explicitlyShared"].as_bool().unwrap_or(false),
        // int64 comes back as a string over REST.
        budget_reference_count: reference_count
            .as_u64()
            .or_else(|| reference_count.as_str().and_then(|s| s.parse().ok()))
            .unwrap_or(1),
        settings: budget["budgetNetworkSettings"]["settings"]
            .as_array()
            .cloned()
            .unwrap_or_default(),
        eligible: budget["budgetNetworkEligibility"]["eligible"].as_bool(),
        ineligible_reasons: budget["budgetNetworkEligibility"]["ineligibleReasons"]
            .as_array()
            .map(|reasons| {
                reasons
                    .iter()
                    .filter_map(|r| r.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
    })
}

fn parse_network_channel(channel: &str) -> Result<String> {
    let normalized = channel.trim().to_uppercase().replace([' ', '-'], "_");
    if NETWORK_CHANNELS.contains(&normalized.as_str()) {
        Ok(normalized)
    } else {
        Err(McpGoogleAdsError::Validation(format!(
            "Unknown channel '{}'. Channels: OWNED_AND_OPERATED (Google's own \
             properties: Search, YouTube, Maps, Gmail, Discover), SEARCH_PARTNER, \
             GOOGLE_DISPLAY",
            channel
        )))
    }
}

/// Percent to milli-percent: 50 is 50,000.
fn cap_percent_to_millis(channel: &str, percent: f64) -> Result<i64> {
    if !percent.is_finite() || !(0.0..=100.0).contains(&percent) {
        return Err(McpGoogleAdsError::Validation(format!(
            "cap_percent for {} must be between 0 and 100 (0 opts the channel out), got {}",
            channel, percent
        )));
    }
    Ok((percent * 1000.0).round() as i64)
}

/// The `BudgetNetworkSetting` for one campaign type, from the two tiers.
fn build_setting(
    advertising_channel_type: &str,
    high_priority: &[String],
    low_priority: &[LowPriorityChannel],
) -> Result<serde_json::Value> {
    let mut seen: Vec<String> = Vec::new();
    let mut tier1: Vec<String> = Vec::new();
    for channel in high_priority {
        let channel = parse_network_channel(channel)?;
        if seen.contains(&channel) {
            return Err(McpGoogleAdsError::Validation(format!(
                "{} is listed more than once. A channel sits in one priority tier.",
                channel
            )));
        }
        seen.push(channel.clone());
        tier1.push(channel);
    }
    if tier1.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "high_priority needs at least one channel: Google requires a primary tier. \
             To go back to the account defaults pass use_account_defaults=true."
                .to_string(),
        ));
    }
    let mut tier2: Vec<String> = Vec::new();
    let mut caps: Vec<serde_json::Value> = Vec::new();
    for low in low_priority {
        let channel = parse_network_channel(&low.channel)?;
        if seen.contains(&channel) {
            return Err(McpGoogleAdsError::Validation(format!(
                "{} is listed more than once. A channel sits in one priority tier.",
                channel
            )));
        }
        seen.push(channel.clone());
        if let Some(percent) = low.cap_percent {
            caps.push(json!({
                "networkChannel": channel,
                // int64 travels as a string over REST.
                "capPercentMillis": cap_percent_to_millis(&channel, percent)?.to_string()
            }));
        }
        tier2.push(channel);
    }

    let mut priorities = vec![json!({"priorityTier": "TIER1", "networkChannels": tier1})];
    if !tier2.is_empty() {
        priorities.push(json!({"priorityTier": "TIER2", "networkChannels": tier2}));
    }
    let mut setting = json!({
        "advertisingChannelType": advertising_channel_type,
        "channelPriorities": priorities
    });
    if !caps.is_empty() {
        setting["budgetCaps"] = json!(caps);
    }
    Ok(setting)
}

/// Set the channel controls of a campaign's budget.
///
/// Reads the campaign first: the settings live on its budget, as one list
/// with an entry per campaign type, and the update carries the whole list.
///
/// Returns a ChangePlan preview that must be confirmed via `confirm_and_apply`.
pub async fn set_channel_controls(
    params: &SetChannelControlsParams<'_>,
    client: &GoogleAdsClient,
) -> Result<serde_json::Value> {
    check_blocked_operation("set_channel_controls", &params.config.safety)?;
    let campaign_id = parse_campaign_id(params.campaign_id)?;
    let query = format!(
        "SELECT {} FROM campaign WHERE campaign.id = {}",
        CHANNEL_CONTROL_FIELDS, campaign_id
    );
    let rows = client.search(params.customer_id, &query).await?;
    let current = parse_campaign_channel_controls(&rows, &campaign_id)?;
    draft_channel_controls(params, &current)
}

/// Build the plan for a campaign already read: one `campaignBudgetOperation`
/// update masked to `budgetNetworkSettings.settings`. The mask names the
/// list, not the message that holds it: Google refuses a mask entry for a
/// field that has subfields (`FIELD_HAS_SUBFIELDS`).
///
/// The list is sent whole. Entries for other campaign types (a shared budget
/// may hold them) are kept as Google returned them; only this campaign type's
/// entry is replaced or, with `use_account_defaults`, dropped.
pub fn draft_channel_controls(
    params: &SetChannelControlsParams,
    current: &CampaignChannelControls,
) -> Result<serde_json::Value> {
    check_blocked_operation("set_channel_controls", &params.config.safety)?;
    let campaign_id = parse_campaign_id(params.campaign_id)?;
    let cid = GoogleAdsClient::normalize_customer_id(params.customer_id);
    let channel_type = current.advertising_channel_type.as_str();

    let has_tiers = !params.high_priority.is_empty() || !params.low_priority.is_empty();
    if params.use_account_defaults && has_tiers {
        return Err(McpGoogleAdsError::Validation(
            "use_account_defaults removes the campaign's own channel controls; \
             pass it without high_priority and low_priority"
                .to_string(),
        ));
    }
    if !params.use_account_defaults && !has_tiers {
        return Err(McpGoogleAdsError::Validation(
            "Nothing to change: pass high_priority (and optionally low_priority), \
             or use_account_defaults=true"
                .to_string(),
        ));
    }

    let previous = current
        .settings
        .iter()
        .find(|s| s["advertisingChannelType"].as_str() == Some(channel_type))
        .cloned();
    let mut settings: Vec<serde_json::Value> = current
        .settings
        .iter()
        .filter(|s| s["advertisingChannelType"].as_str() != Some(channel_type))
        .cloned()
        .collect();

    let new_setting = if params.use_account_defaults {
        if previous.is_none() {
            return Err(McpGoogleAdsError::Validation(format!(
                "Campaign {} has no channel controls of its own: the account \
                 defaults already apply",
                campaign_id
            )));
        }
        None
    } else {
        let setting = build_setting(channel_type, &params.high_priority, &params.low_priority)?;
        settings.push(setting.clone());
        Some(setting)
    };

    let mut update = json!({ "resourceName": current.budget_resource_name });
    if !settings.is_empty() {
        update["budgetNetworkSettings"] = json!({ "settings": settings });
    }
    let operations = vec![json!({
        "campaignBudgetOperation": {
            "update": update,
            "updateMask": "budgetNetworkSettings.settings"
        }
    })];

    let mut notes: Vec<String> = vec![
        "Google asks for every channel the campaign type supports to be assigned to a \
         tier; if one is missing it refuses the change and nothing is written. Caps \
         are kept on a best-effort basis."
            .to_string(),
    ];
    if current.budget_shared || current.budget_reference_count > 1 {
        notes.push(format!(
            "The settings live on the budget, which {} campaigns use: every {} \
             campaign on it gets this change.",
            current.budget_reference_count, channel_type
        ));
    }
    // A false bool is left out of the REST response, so the reasons count too.
    if current.eligible == Some(false) || !current.ineligible_reasons.is_empty() {
        notes.push(format!(
            "Google reports this budget as not eligible for channel controls ({}). \
             The settings may be refused or have no effect until that changes.",
            if current.ineligible_reasons.is_empty() {
                "no reason given".to_string()
            } else {
                current.ineligible_reasons.join(", ")
            }
        ));
    }

    let changes = json!({
        "campaign_id": campaign_id,
        "campaign_name": current.campaign_name,
        "advertising_channel_type": channel_type,
        "campaign_budget": current.budget_resource_name,
        "before": previous.unwrap_or_else(|| json!("account defaults")),
        "after": new_setting.unwrap_or_else(|| json!("account defaults")),
        "notes": notes,
    });

    let plan = ChangePlan::new(
        "set_channel_controls".to_string(),
        "campaign_budget".to_string(),
        campaign_id,
        cid,
        changes,
        false,
        operations,
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

/// The GAQL behind [`get_channel_controls`].
pub fn channel_controls_query(campaign_id: Option<&str>) -> Result<String> {
    let mut query = format!(
        "SELECT {} FROM campaign WHERE campaign.status != 'REMOVED'",
        CHANNEL_CONTROL_FIELDS
    );
    if let Some(id) = campaign_id {
        query.push_str(&format!(" AND campaign.id = {}", parse_campaign_id(id)?));
    }
    query.push_str(" ORDER BY campaign.name");
    Ok(query)
}

/// The GAQL for the account's default channel controls.
pub const ACCOUNT_DEFAULTS_QUERY: &str = "SELECT customer_budget_network_setting.resource_name, \
     customer_budget_network_setting.budget_network_settings.settings \
     FROM customer_budget_network_setting";

/// Read channel controls: each campaign's budget settings and eligibility,
/// and the account defaults that apply where a budget has none.
///
/// The account defaults are a second query. If it fails the campaigns are
/// still returned, with the error in `account_defaults_error`.
pub async fn get_channel_controls(
    client: &GoogleAdsClient,
    customer_id: &str,
    campaign_id: Option<&str>,
) -> Result<String> {
    let query = channel_controls_query(campaign_id)?;
    let rows = client.search(customer_id, &query).await?;

    let mut result = json!({
        "campaigns": rows,
        "total_count": rows.len(),
        "note": "A budget with no budgetNetworkSettings uses the account defaults. \
                 capPercentMillis is milli-percent: 50000 is 50%, 0 opts the channel \
                 out. TIER1 is high priority (funded first), TIER2 low priority. \
                 Settings live on the budget, so campaigns sharing a budget share them.",
    });
    match client.search(customer_id, ACCOUNT_DEFAULTS_QUERY).await {
        Ok(defaults) => {
            result["account_defaults"] = defaults
                .first()
                .map(|row| row["customerBudgetNetworkSetting"].clone())
                .unwrap_or(serde_json::Value::Null);
        }
        Err(e) => {
            result["account_defaults_error"] = json!(e.to_string());
        }
    }

    serde_json::to_string_pretty(&result).map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safety::preview::get_plan;

    fn params(config: &Config) -> SetChannelControlsParams<'_> {
        SetChannelControlsParams {
            config,
            customer_id: "123-456-7890",
            campaign_id: "555",
            high_priority: vec![],
            low_priority: vec![],
            use_account_defaults: false,
        }
    }

    fn search_campaign() -> CampaignChannelControls {
        CampaignChannelControls {
            campaign_name: "Search".to_string(),
            advertising_channel_type: "SEARCH".to_string(),
            budget_resource_name: "customers/1234567890/campaignBudgets/987".to_string(),
            budget_reference_count: 1,
            ..Default::default()
        }
    }

    fn budget_op(preview: &serde_json::Value) -> serde_json::Value {
        let plan = get_plan(preview["plan_id"].as_str().unwrap()).unwrap();
        assert_eq!(plan.mutate_operations.len(), 1);
        plan.mutate_operations[0]["campaignBudgetOperation"].clone()
    }

    #[test]
    fn tiers_and_caps_become_one_budget_update() {
        let config = Config::default();
        let mut p = params(&config);
        p.high_priority = vec!["owned_and_operated".to_string()];
        p.low_priority = vec![
            LowPriorityChannel {
                channel: "SEARCH_PARTNER".to_string(),
                cap_percent: None,
            },
            LowPriorityChannel {
                channel: "GOOGLE_DISPLAY".to_string(),
                cap_percent: Some(12.5),
            },
        ];
        let preview = draft_channel_controls(&p, &search_campaign()).unwrap();
        let op = budget_op(&preview);
        assert_eq!(op["updateMask"], "budgetNetworkSettings.settings");
        assert_eq!(
            op["update"],
            json!({
                "resourceName": "customers/1234567890/campaignBudgets/987",
                "budgetNetworkSettings": {"settings": [{
                    "advertisingChannelType": "SEARCH",
                    "channelPriorities": [
                        {"priorityTier": "TIER1", "networkChannels": ["OWNED_AND_OPERATED"]},
                        {"priorityTier": "TIER2", "networkChannels": ["SEARCH_PARTNER", "GOOGLE_DISPLAY"]}
                    ],
                    "budgetCaps": [
                        {"networkChannel": "GOOGLE_DISPLAY", "capPercentMillis": "12500"}
                    ]
                }]}
            })
        );
    }

    #[test]
    fn other_campaign_types_on_the_budget_are_kept() {
        let config = Config::default();
        let pmax_entry = json!({
            "advertisingChannelType": "PERFORMANCE_MAX",
            "channelPriorities": [{"priorityTier": "TIER1", "networkChannels": ["OWNED_AND_OPERATED"]}]
        });
        let old_search_entry = json!({
            "advertisingChannelType": "SEARCH",
            "channelPriorities": [{"priorityTier": "TIER1", "networkChannels": ["GOOGLE_DISPLAY"]}]
        });
        let mut current = search_campaign();
        current.settings = vec![pmax_entry.clone(), old_search_entry.clone()];
        current.budget_shared = true;
        current.budget_reference_count = 3;
        current.eligible = Some(false);
        current.ineligible_reasons = vec!["MIXED_CAMPAIGN_TYPES".to_string()];

        let mut p = params(&config);
        p.high_priority = vec!["OWNED_AND_OPERATED".to_string()];
        let preview = draft_channel_controls(&p, &current).unwrap();
        let settings = budget_op(&preview)["update"]["budgetNetworkSettings"]["settings"].clone();
        let settings = settings.as_array().unwrap();
        assert_eq!(settings.len(), 2);
        assert_eq!(settings[0], pmax_entry);
        assert_eq!(settings[1]["advertisingChannelType"], "SEARCH");
        assert_eq!(
            settings[1]["channelPriorities"][0]["networkChannels"],
            json!(["OWNED_AND_OPERATED"])
        );
        assert!(settings[1].get("budgetCaps").is_none());

        let text = preview.to_string();
        assert!(text.contains("3 campaigns use"), "{text}");
        assert!(text.contains("MIXED_CAMPAIGN_TYPES"), "{text}");

        // Back to the account defaults: this type's entry goes, the other stays.
        let mut p = params(&config);
        p.use_account_defaults = true;
        let preview = draft_channel_controls(&p, &current).unwrap();
        let op = budget_op(&preview);
        assert_eq!(op["updateMask"], "budgetNetworkSettings.settings");
        assert_eq!(
            op["update"]["budgetNetworkSettings"]["settings"],
            json!([pmax_entry])
        );
    }

    #[test]
    fn account_defaults_clear_the_field_when_nothing_else_is_on_the_budget() {
        let config = Config::default();
        let mut current = search_campaign();
        current.settings = vec![json!({"advertisingChannelType": "SEARCH"})];
        let mut p = params(&config);
        p.use_account_defaults = true;
        let op = budget_op(&draft_channel_controls(&p, &current).unwrap());
        assert_eq!(op["updateMask"], "budgetNetworkSettings.settings");
        assert_eq!(
            op["update"],
            json!({"resourceName": "customers/1234567890/campaignBudgets/987"})
        );

        // Nothing of its own to remove.
        let err = draft_channel_controls(&p, &search_campaign())
            .unwrap_err()
            .to_string();
        assert!(err.contains("account defaults already apply"), "{err}");
    }

    #[test]
    fn invalid_tiers_are_refused_before_a_round_trip() {
        let config = Config::default();
        let low = |channel: &str, cap: Option<f64>| LowPriorityChannel {
            channel: channel.to_string(),
            cap_percent: cap,
        };
        let draft = |high: &[&str], low: Vec<LowPriorityChannel>, defaults: bool| {
            let mut p = params(&config);
            p.high_priority = high.iter().map(|s| s.to_string()).collect();
            p.low_priority = low;
            p.use_account_defaults = defaults;
            draft_channel_controls(&p, &search_campaign()).map_err(|e| e.to_string())
        };

        let err = draft(&[], vec![], false).unwrap_err();
        assert!(err.contains("Nothing to change"), "{err}");
        let err = draft(&[], vec![low("GOOGLE_DISPLAY", None)], false).unwrap_err();
        assert!(err.contains("at least one channel"), "{err}");
        let err = draft(
            &["OWNED_AND_OPERATED"],
            vec![low("OWNED_AND_OPERATED", None)],
            false,
        )
        .unwrap_err();
        assert!(err.contains("more than once"), "{err}");
        let err = draft(&["YOUTUBE"], vec![], false).unwrap_err();
        assert!(err.contains("Unknown channel"), "{err}");
        for cap in [-1.0, 100.5, f64::NAN] {
            let err = draft(
                &["OWNED_AND_OPERATED"],
                vec![low("GOOGLE_DISPLAY", Some(cap))],
                false,
            )
            .unwrap_err();
            assert!(err.contains("between 0 and 100"), "{err}");
        }
        let err = draft(&["OWNED_AND_OPERATED"], vec![], true).unwrap_err();
        assert!(err.contains("use_account_defaults"), "{err}");

        // 0 is a valid cap: it opts the channel out.
        assert!(draft(
            &["OWNED_AND_OPERATED"],
            vec![low("GOOGLE_DISPLAY", Some(0.0))],
            false
        )
        .is_ok());

        let mut blocked = Config::default();
        blocked.safety.blocked_operations = vec!["set_channel_controls".to_string()];
        let mut p = params(&blocked);
        p.high_priority = vec!["OWNED_AND_OPERATED".to_string()];
        assert!(draft_channel_controls(&p, &search_campaign()).is_err());
    }

    #[test]
    fn campaign_rows_are_parsed_and_unsupported_campaigns_refused() {
        let rows = json!([{
            "campaign": {
                "name": "PMax", "status": "ENABLED",
                "advertisingChannelType": "PERFORMANCE_MAX",
                "campaignBudget": "customers/1234567890/campaignBudgets/42"
            },
            "campaignBudget": {
                "explicitlyShared": true,
                "referenceCount": "2",
                "budgetNetworkSettings": {"settings": [
                    {"advertisingChannelType": "PERFORMANCE_MAX"}
                ]},
                "budgetNetworkEligibility": {
                    "ineligibleReasons": ["UNSUPPORTED_BIDDING_STRATEGY"]
                }
            }
        }]);
        let current = parse_campaign_channel_controls(rows.as_array().unwrap(), "555").unwrap();
        assert_eq!(
            current.budget_resource_name,
            "customers/1234567890/campaignBudgets/42"
        );
        assert!(current.budget_shared);
        assert_eq!(current.budget_reference_count, 2);
        assert_eq!(current.settings.len(), 1);
        // A false bool is left out of the REST response.
        assert_eq!(current.eligible, None);
        assert_eq!(
            current.ineligible_reasons,
            vec!["UNSUPPORTED_BIDDING_STRATEGY"]
        );

        let display = json!([{"campaign": {
            "name": "Display", "status": "ENABLED", "advertisingChannelType": "DISPLAY"
        }}]);
        let err = parse_campaign_channel_controls(display.as_array().unwrap(), "555")
            .unwrap_err()
            .to_string();
        assert!(err.contains("DISPLAY campaign"), "{err}");
        assert!(parse_campaign_channel_controls(&[], "555").is_err());

        let query = channel_controls_query(Some("555")).unwrap();
        assert!(query.contains("campaign_budget.budget_network_settings.settings"));
        assert!(query.ends_with("AND campaign.id = 555 ORDER BY campaign.name"));
        assert!(channel_controls_query(Some("abc")).is_err());
    }
}
