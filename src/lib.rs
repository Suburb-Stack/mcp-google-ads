pub mod auth;
pub mod client;
pub mod config;
pub mod error;
pub mod gaql;
pub mod models;
pub mod safety;
pub mod tools;

use client::GoogleAdsClient;
use config::Config;
use rmcp::handler::server::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub struct GoogleAdsMcp {
    config: Config,
    tool_router: ToolRouter<Self>,
}

// ── Parameter structs ───────────────────────────────────────────────────

/// Parameters for tools that accept an optional customer ID and optional date range.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DateRangeParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Start date YYYY-MM-DD
    pub date_range_start: Option<String>,
    /// End date YYYY-MM-DD
    pub date_range_end: Option<String>,
}

/// Parameters for the search terms report.
///
/// Separate from [`DateRangeParams`] because this report is the one that can
/// return thousands of rows: it needs a row cap the caller can set.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchTermsToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Start date YYYY-MM-DD. Both dates must be given, or the default
    /// 30-day window applies.
    pub date_range_start: Option<String>,
    /// End date YYYY-MM-DD.
    pub date_range_end: Option<String>,
    /// Rows to return, ordered by clicks descending. 1 to 10000, default 200.
    pub limit: Option<u32>,
}

/// Parameters for tools that accept only an optional customer ID.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CustomerIdParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
}

/// Parameters for run_gaql tool.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunGaqlParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// GAQL query string (e.g. SELECT campaign.id, campaign.name FROM campaign)
    pub query: String,
    /// Output format: json (default), table, or csv
    pub format: Option<String>,
}

/// Parameters for search_geo_targets tool.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchGeoParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Location name to search for (e.g. 'Paris', 'France', 'New York')
    pub query: String,
}

// ── Write tool parameter structs ────────────────────────────────────────

/// Parameters for drafting a new campaign.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DraftCampaignToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Name for the new campaign.
    pub campaign_name: String,
    /// Daily budget in dollars (e.g. 50.0).
    pub daily_budget: f64,
    /// Bidding strategy (e.g. MAXIMIZE_CONVERSIONS, TARGET_CPA, MANUAL_CPC).
    pub bidding_strategy: String,
    /// Target CPA in dollars, if using TARGET_CPA or MAXIMIZE_CONVERSIONS.
    pub target_cpa: Option<f64>,
    /// Target ROAS, if using TARGET_ROAS or MAXIMIZE_CONVERSION_VALUE.
    pub target_roas: Option<f64>,
    /// Channel type (default "SEARCH").
    pub channel_type: Option<String>,
    /// Name for the default ad group.
    pub ad_group_name: Option<String>,
    /// Optional keywords to add to the ad group.
    pub keywords: Option<Vec<tools::campaigns_write::KeywordInput>>,
    /// Geo target constant IDs of the places to target: numbers, found with
    /// `search_geo_targets` (2036 is Australia). May be empty when
    /// `proximity_targets` is given. A radius does not go here.
    #[serde(default)]
    pub geo_target_ids: Vec<String>,
    /// Radius targets: each a centre (`latitude`, `longitude` in decimal
    /// degrees) and a `radius` in `radius_units` (KILOMETERS by default, or
    /// MILES), e.g. `{"latitude": -32.3705, "longitude": 115.7527, "radius": 20}`.
    /// "Radius" location targeting in the Google Ads UI.
    pub proximity_targets: Option<Vec<tools::geo::ProximityTargetInput>>,
    /// Geo target constant IDs of places to exclude.
    pub excluded_geo_target_ids: Option<Vec<String>>,
    /// Who counts as in a targeted location: PRESENCE ("people in or regularly
    /// in") or PRESENCE_OR_INTEREST. Omitted, Google's default applies
    /// (PRESENCE_OR_INTEREST).
    pub positive_geo_target_type: Option<models::GeoTargetType>,
    /// Who counts as in an excluded location. Omitted, Google's default
    /// applies (PRESENCE). Google's guide says PRESENCE_OR_INTEREST is not
    /// supported for exclusions in most campaign types, so leave this out or
    /// pass PRESENCE.
    pub negative_geo_target_type: Option<models::GeoTargetType>,
    /// Language IDs for campaign targeting.
    pub language_ids: Vec<String>,
    /// Lifecycle status for the new campaign + ad group. Defaults to `PAUSED`
    /// for safety; pass `ENABLED` to start serving immediately.
    pub status: Option<models::AdStatus>,
}

/// Parameters for updating an existing campaign.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateCampaignToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign ID to update.
    pub campaign_id: String,
    /// New bidding strategy (e.g. MAXIMIZE_CONVERSIONS, TARGET_CPA, MANUAL_CPC).
    pub bidding_strategy: Option<String>,
    /// Target CPA in dollars.
    pub target_cpa: Option<f64>,
    /// Target ROAS.
    pub target_roas: Option<f64>,
    /// New daily budget in dollars.
    pub daily_budget: Option<f64>,
    /// Geographic target IDs to add.
    pub geo_target_ids: Option<Vec<String>>,
    /// Language IDs to add.
    pub language_ids: Option<Vec<String>>,
}

/// Parameters for drafting a Responsive Search Ad.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DraftRsaToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The ad group ID to create the ad in.
    pub ad_group_id: String,
    /// Headlines (3-15, max 30 chars each).
    pub headlines: Vec<String>,
    /// Descriptions (2-4, max 90 chars each).
    pub descriptions: Vec<String>,
    /// Final URL for the ad.
    pub final_url: String,
    /// Display URL path 1.
    pub path1: Option<String>,
    /// Display URL path 2.
    pub path2: Option<String>,
    /// Lifecycle status for the new ad. One of `ENABLED`, `PAUSED`, `REMOVED`.
    /// Defaults to `PAUSED` for safety — the response will include a
    /// `next_action_hint` describing how to call `enable_entity` via MCP.
    pub status: Option<models::AdStatus>,
}

/// Parameters for updating an existing Responsive Search Ad in place.
///
/// Every creative field is optional: only the ones provided are written, the
/// rest of the ad is left untouched. At least one must be provided.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateRsaToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Numeric ID of the ad to edit (`ad.id`), not a resource name.
    pub ad_id: String,
    /// Replacement headlines (3-15, max 30 chars each). Omit to keep the
    /// ad's current headlines.
    pub headlines: Option<Vec<String>>,
    /// Replacement descriptions (2-4, max 90 chars each). Omit to keep the
    /// ad's current descriptions.
    pub descriptions: Option<Vec<String>>,
    /// Replacement landing page. Absolute http(s) URL, max 2048 characters.
    pub final_url: Option<String>,
    /// Display URL path 1, max 15 characters. Empty string clears it.
    pub path1: Option<String>,
    /// Display URL path 2, max 15 characters. Empty string clears it.
    pub path2: Option<String>,
}

/// Parameters for drafting keyword additions.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DraftKeywordsToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The ad group ID to add keywords to.
    pub ad_group_id: String,
    /// Keywords with match types to add.
    pub keywords: Vec<tools::campaigns_write::KeywordInput>,
}

/// Parameters for adding negative keywords.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddNegativeKeywordsToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign ID to add negative keywords to.
    pub campaign_id: String,
    /// Keywords to add as negatives.
    pub keywords: Vec<String>,
    /// Match type for all keywords (default "EXACT"). One of: EXACT, PHRASE, BROAD.
    pub match_type: Option<String>,
}

// ── Negative keyword list (shared set) parameter structs ────────────────

/// Parameters for tools that address one negative keyword list.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NegativeKeywordListParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Numeric ID of the negative keyword list (shared set).
    pub shared_set_id: String,
}

/// Parameters for creating a negative keyword list.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateNegativeKeywordListParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Name for the list. Must be unique within the account.
    pub name: String,
    /// Keywords to seed the list with. May be empty.
    pub keywords: Option<Vec<String>>,
    /// Match type for all keywords (default "PHRASE"). One of: EXACT, PHRASE, BROAD.
    pub match_type: Option<String>,
    /// Campaign IDs to attach the new list to. May be empty.
    pub campaign_ids: Option<Vec<String>>,
}

/// Parameters for adding keywords to an existing negative keyword list.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddToNegativeKeywordListParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Numeric ID of the negative keyword list (shared set).
    pub shared_set_id: String,
    /// Keywords to add.
    pub keywords: Vec<String>,
    /// Match type for all keywords (default "PHRASE"). One of: EXACT, PHRASE, BROAD.
    pub match_type: Option<String>,
}

/// Parameters for removing keywords from a negative keyword list.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveFromNegativeKeywordListParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Numeric ID of the negative keyword list (shared set).
    pub shared_set_id: String,
    /// Criterion IDs to remove, as returned by get_negative_keyword_list.
    pub criterion_ids: Vec<String>,
}

/// Parameters for attaching/detaching a negative keyword list to campaigns.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NegativeKeywordListCampaignsParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Numeric ID of the negative keyword list (shared set).
    pub shared_set_id: String,
    /// Campaign IDs to attach to / detach from.
    pub campaign_ids: Vec<String>,
}

/// Parameters for excluding a geographic location from a campaign.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExcludeGeoTargetToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign ID to exclude the location from.
    pub campaign_id: String,
    /// Geo target constant ID to exclude — bare numeric ("2276") or full
    /// resource name ("geoTargetConstants/2276"). Find IDs via search_geo_targets.
    pub geo_target_id: String,
}

/// Parameters for adding a radius target to an existing campaign.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddProximityTargetToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign ID to add the radius target to.
    pub campaign_id: String,
    /// Latitude of the centre in decimal degrees (e.g. -32.3705).
    pub latitude: f64,
    /// Longitude of the centre in decimal degrees (e.g. 115.7527).
    pub longitude: f64,
    /// Radius around the centre, in `radius_units`. From 1 km (0.63 miles) to 800 km / 500 miles.
    pub radius: f64,
    /// KILOMETERS (default) or MILES.
    pub radius_units: Option<tools::geo::RadiusUnits>,
}

/// Parameters for removing a positive geographic target from a campaign.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveGeoTargetToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign ID to remove the location target from.
    pub campaign_id: String,
    /// Geo target constant ID currently targeted — bare numeric ("2276") or full
    /// resource name ("geoTargetConstants/2276").
    pub geo_target_id: String,
}

/// Parameters for excluding demographic tiers from ad groups.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExcludeDemographicsToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Ad group IDs to exclude the tiers from. Demographic criteria are
    /// ad-group scoped — there is no campaign-level equivalent — so list every
    /// ad group the exclusion should cover. Find them with
    /// `run_gaql("SELECT ad_group.id FROM ad_group WHERE campaign.id = ...")`.
    pub ad_group_ids: Vec<String>,
    /// Household income bands to exclude, e.g.
    /// `["INCOME_RANGE_0_50", "INCOME_RANGE_UNDETERMINED"]` for the common
    /// "lower 50% + unknown" cut. Bands are percentiles: `INCOME_RANGE_90_UP`
    /// is the top 10%. Note `INCOME_RANGE_UNDETERMINED` ("Unknown") is often the
    /// largest bucket in small or rural markets — excluding it can cut a lot of
    /// volume, so check the distribution first on a small budget.
    pub income_ranges: Option<Vec<models::IncomeRange>>,
    /// Age brackets to exclude, e.g. `["AGE_RANGE_18_24", "AGE_RANGE_65_UP"]`.
    pub age_ranges: Option<Vec<models::AgeRange>>,
    /// Genders to exclude, e.g. `["GENDER_MALE"]`. At most two of the three.
    pub genders: Option<Vec<models::Gender>>,
}

/// Parameters for removing a demographic criterion from an ad group.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveDemographicCriterionToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The ad group ID holding the criterion.
    pub ad_group_id: String,
    /// Fixed criterion ID of the tier — read it from `get_demographics`.
    /// Income: 510000 Unknown, 510001 lower 50%, 510002-510006 upward.
    /// Age: 503001-503006 by bracket, 503999 Unknown.
    /// Gender: 10 male, 11 female, 20 unknown.
    pub criterion_id: String,
}

/// Parameters for excluding demographic tiers from campaigns, at campaign level.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExcludeCampaignDemographicsToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Campaign IDs to exclude the tiers from. Google Ads has no account-level
    /// demographic exclusion: to cover the whole account, list every campaign.
    pub campaign_ids: Vec<String>,
    /// Household income bands to exclude, e.g.
    /// `["INCOME_RANGE_0_50", "INCOME_RANGE_UNDETERMINED"]`. Bands are
    /// percentiles: `INCOME_RANGE_90_UP` is the top 10%.
    pub income_ranges: Option<Vec<models::IncomeRange>>,
    /// Age brackets to exclude, e.g. `["AGE_RANGE_18_24", "AGE_RANGE_65_UP"]`.
    pub age_ranges: Option<Vec<models::AgeRange>>,
    /// Genders to exclude, e.g. `["GENDER_MALE"]`. At most two of the three.
    pub genders: Option<Vec<models::Gender>>,
    /// Parental statuses to exclude, e.g. `["PARENTAL_STATUS_NOT_A_PARENT"]`.
    /// At most two of the three.
    pub parental_statuses: Option<Vec<models::ParentalStatus>>,
}

/// Parameters for removing a campaign-level demographic criterion.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveCampaignDemographicCriterionToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign ID holding the criterion.
    pub campaign_id: String,
    /// Fixed criterion ID of the tier — read it from the exclusion's preview
    /// or `get_campaign_demographics`.
    /// Income: 510000 Unknown, 510001 lower 50%, 510002-510006 upward.
    /// Age: 503001-503006 by bracket, 503999 Unknown.
    /// Gender: 10 male, 11 female, 20 unknown.
    /// Parental status: 300 parent, 301 not a parent, 302 unknown.
    pub criterion_id: String,
}

/// Parameters for the "when ads showed" report.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AdSchedulePerformanceParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign to report on.
    pub campaign_id: String,
    /// Start date YYYY-MM-DD (default: last 30 days)
    pub date_range_start: Option<String>,
    /// End date YYYY-MM-DD
    pub date_range_end: Option<String>,
}

/// Parameters for giving time windows a bid adjustment.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetAdScheduleBidModifiersToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign whose ad schedule bids are adjusted.
    pub campaign_id: String,
    /// The time windows and the bid adjustment each gets.
    pub windows: Vec<tools::ad_schedule::BidWindow>,
}

/// Parameters for stopping ads in time windows.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExcludeAdScheduleTimesToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign whose ads stop in the windows.
    pub campaign_id: String,
    /// The time windows in which the ads stop showing.
    pub windows: Vec<tools::ad_schedule::ExcludedWindow>,
}

/// Parameters for starting ads again in time windows.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IncludeAdScheduleTimesToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign whose ads start again in the windows.
    pub campaign_id: String,
    /// The time windows in which the ads start showing again.
    pub windows: Vec<tools::ad_schedule::IncludedWindow>,
}

/// Parameters for writing an exact ad schedule.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReplaceAdScheduleToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign whose ad schedule is replaced.
    pub campaign_id: String,
    /// Every row the campaign should have afterwards. Empty removes the ad
    /// schedule, so the ads run at all hours.
    pub schedules: Vec<tools::ad_schedule::ScheduleRowInput>,
}

/// Parameters for the matched locations report.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MatchedLocationsParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign to report on.
    pub campaign_id: String,
    /// Start date YYYY-MM-DD (default: last 30 days)
    pub date_range_start: Option<String>,
    /// End date YYYY-MM-DD
    pub date_range_end: Option<String>,
    /// Maximum locations to return, costliest first (default 200, max 1000).
    pub limit: Option<u32>,
}

/// Parameters for targeting a location with a bid modifier.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddLocationTargetWithBidModifierToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign to add the location target to.
    pub campaign_id: String,
    /// Geo target constant ID of the location — bare numeric ("9240930") or
    /// full resource name. Take it from get_matched_locations.
    pub geo_target_id: String,
    /// Bid multiplier between 0.1 and 10.0: 1.0 = no adjustment, 0.8 = -20%,
    /// 1.2 = +20%.
    pub bid_modifier: f64,
}

/// Parameters for setting a location bid modifier on a campaign.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetLocationBidModifierToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign ID that already targets the location.
    pub campaign_id: String,
    /// Geo target constant ID of the targeted location — bare numeric ("2036")
    /// or full resource name ("geoTargetConstants/2036").
    pub geo_target_id: String,
    /// Bid multiplier between 0.1 and 10.0: 1.0 = no adjustment, 0.8 = -20%,
    /// 1.2 = +20%. Set 1.0 to undo a previous adjustment.
    pub bid_modifier: f64,
}

/// Parameters for giving a demographic tier its own row with a bid modifier.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddDemographicBidModifierToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The ad group to add the tier's row to.
    pub ad_group_id: String,
    /// Household income band, e.g. "INCOME_RANGE_0_50". Give exactly one of
    /// income_range, age_range and gender.
    pub income_range: Option<models::IncomeRange>,
    /// Age bracket, e.g. "AGE_RANGE_65_UP".
    pub age_range: Option<models::AgeRange>,
    /// Gender tier.
    pub gender: Option<models::Gender>,
    /// Bid multiplier between 0.1 and 10.0: 1.0 = no adjustment, 0.8 = -20%,
    /// 1.2 = +20%.
    pub bid_modifier: f64,
}

/// Parameters for setting a demographic bid modifier on an ad group.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetDemographicBidModifierToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The ad group ID holding the demographic criterion.
    pub ad_group_id: String,
    /// Fixed criterion ID of the tier — read it from `get_demographics`.
    /// Income: 510000 Unknown, 510001 lower 50%, 510002-510006 upward.
    /// Age: 503001-503006 by bracket, 503999 Unknown.
    /// Gender: 10 male, 11 female, 20 unknown.
    pub criterion_id: String,
    /// Bid multiplier between 0.1 and 10.0: 1.0 = no adjustment, 0.8 = -20%,
    /// 1.2 = +20%. Set 1.0 to undo a previous adjustment.
    pub bid_modifier: f64,
}

/// Parameters for reading demographic criteria.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetDemographicsToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Optional campaign ID to scope the read to a single campaign.
    pub campaign_id: Option<String>,
}

/// Parameters for reading channel controls.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetChannelControlsToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Optional campaign ID to scope the read to a single campaign.
    pub campaign_id: Option<String>,
}

/// A low-priority channel and, optionally, its budget cap.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LowPriorityChannelToolParam {
    /// OWNED_AND_OPERATED, SEARCH_PARTNER or GOOGLE_DISPLAY.
    pub channel: String,
    /// The most of the budget this channel may spend, in percent: 0 to 100,
    /// e.g. 20 for 20%. 0 opts the channel out. Omitted, the channel is
    /// uncapped.
    pub cap_percent: Option<f64>,
}

/// Parameters for setting a campaign's channel controls.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetChannelControlsToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// ID of the campaign (Search, Shopping, Performance Max or Demand Gen).
    pub campaign_id: String,
    /// Channels funded first ("High priority"): any of OWNED_AND_OPERATED
    /// (Google's own properties: Search, YouTube, Maps, Gmail, Discover),
    /// SEARCH_PARTNER, GOOGLE_DISPLAY. At least one unless
    /// use_account_defaults is true.
    pub high_priority: Option<Vec<String>>,
    /// Channels funded with what the high-priority channels leave ("Low
    /// priority"), each with an optional cap on its share of the budget.
    pub low_priority: Option<Vec<LowPriorityChannelToolParam>>,
    /// `true` removes the campaign's own channel controls so the account
    /// defaults apply. Pass it without high_priority and low_priority.
    pub use_account_defaults: Option<bool>,
}

/// Parameters for setting a campaign's geo target type.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetCampaignGeoTargetTypeToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign ID whose geo target type setting to change.
    pub campaign_id: String,
    /// Positive geo target type. `PRESENCE` serves only to people physically
    /// in (or regularly in) the targeted locations; `PRESENCE_OR_INTEREST`
    /// (the API default) also serves people who show interest in them.
    pub positive_geo_target_type: Option<models::GeoTargetType>,
    /// Negative geo target type. `PRESENCE` or `PRESENCE_OR_INTEREST`.
    pub negative_geo_target_type: Option<models::GeoTargetType>,
}

/// Parameters for drafting sitelink extensions.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DraftSitelinksToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign ID to add sitelinks to.
    pub campaign_id: String,
    /// Sitelink definitions.
    pub sitelinks: Vec<tools::extensions_write::SitelinkInput>,
}

/// Parameters for creating callout extensions.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateCalloutsToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign ID to add callouts to.
    pub campaign_id: String,
    /// Callout texts (max 25 chars each).
    pub callouts: Vec<String>,
}

/// Parameters for creating structured snippet extensions.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateSnippetsToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign ID to add snippets to.
    pub campaign_id: String,
    /// Snippet header, in the account's language (e.g. "Serviços" on a
    /// pt-BR account, "Service catalog" on an en account). Must match one of
    /// Google's predefined headers exactly, accents included.
    pub header: String,
    /// Snippet values.
    pub values: Vec<String>,
}

/// Parameters for creating a conversion action for server-side click uploads.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateConversionActionToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Name of the conversion action (e.g. "Activation").
    pub name: String,
    /// Conversion category (default "SIGNUP"). E.g. SIGNUP, LEAD, DEFAULT.
    pub category: Option<String>,
    /// Counting type (default "ONE_PER_CLICK"). One of ONE_PER_CLICK, MANY_PER_CLICK.
    pub counting_type: Option<String>,
    /// Click-through attribution window in days, 1-90 (default 30).
    pub click_through_lookback_window_days: Option<i64>,
}

/// Parameters for setting a conversion action's primary/secondary status.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetConversionActionPrimaryToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The conversion action ID (numeric — the trailing segment of the
    /// conversionAction resource name).
    pub conversion_action_id: String,
    /// true = primary (counts in the Conversions column and Smart Bidding);
    /// false = secondary (observation only, excluded from the bidding signal).
    pub primary: bool,
}

/// Parameters for pausing, enabling, or removing an entity.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EntityActionParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Entity type: campaign, ad_group, ad, keyword, or asset_group (a
    /// Performance Max asset group).
    pub entity_type: String,
    /// The entity ID.
    pub entity_id: String,
}

/// Parameters for confirming and applying a change plan.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfirmApplyParams {
    /// The plan ID returned from a draft/preview operation.
    pub plan_id: String,
    /// If true (default), returns a preview without executing. Set to false to apply changes.
    pub dry_run: Option<bool>,
    /// One-shot opt out of the `require_dry_run` safety guard for THIS apply.
    /// Defaults to `false`. Does NOT mutate the global config. Use this only
    /// when you explicitly know you want to apply without a prior dry-run.
    pub bypass_require_dry_run: Option<bool>,
    /// Acknowledgement for plans flagged `requires_double_confirm`. Without
    /// `confirmed_twice=true`, those plans return an error and do nothing.
    pub confirmed_twice: Option<bool>,
    /// Request a Google ad policy exemption if the mutate is rejected with
    /// *exemptible* violations (e.g. `HEALTH_IN_PERSONALIZED_ADS`, which nearly
    /// every medical/health keyword triggers). The operations are resubmitted
    /// once with `exemptPolicyViolationKeys` — the same thing the Google Ads UI
    /// does automatically. Defaults to `false`; when a mutate fails this way the
    /// error lists the exact policies and offending text, and the plan is kept
    /// so you can retry with this flag. Only keywords can be exempted —
    /// responsive search ads cannot.
    pub exempt_policy_violations: Option<bool>,
}

/// Parameters for creating a new ad group.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateAdGroupToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Campaign ID to create the ad group in.
    pub campaign_id: String,
    /// Name for the new ad group.
    pub ad_group_name: String,
    /// Optional CPC bid in micros (1 dollar = 1_000_000 micros).
    pub cpc_bid_micros: Option<i64>,
    /// Lifecycle status. Defaults to `PAUSED` for safety (was `ENABLED` in
    /// v0.2.x — corrected for consistency with the other write tools).
    pub status: Option<models::AdStatus>,
}

/// Parameters for updating an ad group.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateAdGroupToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The ad group ID to update.
    pub ad_group_id: String,
    /// New name for the ad group.
    pub name: Option<String>,
    /// New CPC bid in micros.
    pub cpc_bid_micros: Option<i64>,
    /// Ad rotation mode: OPTIMIZE (serve best-performing ad) or
    /// ROTATE_FOREVER ("Rotate indefinitely" in the Google Ads UI).
    pub ad_rotation_mode: Option<models::AdRotationMode>,
}

/// Parameters for keyword discovery.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiscoverKeywordsToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Seed keywords to generate ideas from.
    pub seed_keywords: Vec<String>,
}

/// Parameters for keyword forecasts.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeywordForecastsToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Keywords to get forecasts for.
    pub keyword_texts: Vec<String>,
}

// ── Phase 5 parameter structs ────────────────────────────────────────

/// Parameters for creating a Performance Max campaign.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreatePmaxCampaignToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Campaign name.
    pub campaign_name: String,
    /// Daily budget in dollars.
    pub daily_budget: f64,
    /// Bidding strategy (e.g. MAXIMIZE_CONVERSIONS, MAXIMIZE_CONVERSION_VALUE).
    pub bidding_strategy: String,
    /// Final URLs for the asset group.
    pub final_urls: Vec<String>,
    /// Headlines (3-15, max 30 chars each).
    pub headlines: Vec<String>,
    /// Long headlines (1-5, max 90 chars each).
    pub long_headlines: Vec<String>,
    /// Descriptions (2-5, max 90 chars each).
    pub descriptions: Vec<String>,
    /// Business name (max 25 chars).
    pub business_name: String,
    /// Asset IDs of 1-20 landscape images (1.91:1, at least 600x314). Each is
    /// an image already in the account: upload it with `upload_image_asset`,
    /// apply that, and pass the new asset's numeric ID (the end of its
    /// `customers/{id}/assets/{asset_id}` resource name). Required: Google
    /// creates the asset group only with its images in the same request.
    pub marketing_image_asset_ids: Vec<String>,
    /// Asset IDs of 1-20 square images (1:1, at least 300x300). Required.
    pub square_marketing_image_asset_ids: Vec<String>,
    /// Asset IDs of 1-5 square logos (1:1, at least 128x128). Required.
    pub logo_asset_ids: Vec<String>,
    /// Asset IDs of up to 20 portrait images (4:5, at least 480x600). Optional.
    pub portrait_marketing_image_asset_ids: Option<Vec<String>>,
    /// Asset IDs of landscape logos (4:1, at least 512x128). Optional. With
    /// Brand Guidelines on, logos of both shapes come to 5 at most.
    pub landscape_logo_asset_ids: Option<Vec<String>>,
    /// Brand Guidelines. Default `true`, as Google sets it for a new
    /// campaign: the business name and the logos are linked to the campaign.
    /// `false` creates the campaign without Brand Guidelines and links them
    /// to the asset group. Set at creation only; Google does not let it be
    /// turned off later.
    pub brand_guidelines_enabled: Option<bool>,
    /// Geo target constant IDs of the places to target: numbers, found with
    /// `search_geo_targets` (2036 is Australia). May be empty when
    /// `proximity_targets` is given. A radius does not go here.
    #[serde(default)]
    pub geo_target_ids: Vec<String>,
    /// Radius targets: each a centre (`latitude`, `longitude` in decimal
    /// degrees) and a `radius` in `radius_units` (KILOMETERS by default, or
    /// MILES), e.g. `{"latitude": -32.3705, "longitude": 115.7527, "radius": 20}`.
    /// "Radius" location targeting in the Google Ads UI.
    pub proximity_targets: Option<Vec<tools::geo::ProximityTargetInput>>,
    /// Geo target constant IDs of places to exclude.
    pub excluded_geo_target_ids: Option<Vec<String>>,
    /// Who counts as in a targeted location: PRESENCE ("people in or regularly
    /// in") or PRESENCE_OR_INTEREST. Omitted, Google's default applies
    /// (PRESENCE_OR_INTEREST).
    pub positive_geo_target_type: Option<models::GeoTargetType>,
    /// Who counts as in an excluded location. Omitted, Google's default
    /// applies (PRESENCE). Google's guide says PRESENCE_OR_INTEREST is not
    /// supported for exclusions in most campaign types, so leave this out or
    /// pass PRESENCE.
    pub negative_geo_target_type: Option<models::GeoTargetType>,
    /// Up to 15 YouTube videos for the asset group, each a video ID or its
    /// URL (at least 10 seconds long; horizontal, square or vertical).
    /// Optional and recommended: without a video Google may generate one from
    /// the images.
    pub youtube_video_ids: Option<Vec<String>>,
    /// Video enhancements: Google makes vertical and shorter versions of the
    /// campaign's videos. On by default at Google; `false` turns it off.
    pub video_enhancements: Option<bool>,
    /// Final URL expansion: Google may send people to pages of the site other
    /// than the final URLs. On by default at Google; `false` turns it off.
    pub final_url_expansion: Option<bool>,
    /// Text customisation: Google writes extra headlines and descriptions.
    /// On by default at Google. `false` needs `final_url_expansion` false too.
    pub text_asset_automation: Option<bool>,
    /// If true, campaign starts PAUSED (default true).
    pub start_paused: Option<bool>,
}

/// Parameters for changing the settings of an existing Performance Max campaign.
/// Only the fields passed are changed.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdatePmaxCampaignSettingsToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// ID of the Performance Max campaign.
    pub campaign_id: String,
    /// Final URL expansion: `false` keeps traffic on the asset groups' final
    /// URLs, `true` lets Google send people to other pages of the site.
    pub final_url_expansion: Option<bool>,
    /// Text customisation (automatically created headlines and descriptions).
    /// `false` needs Final URL expansion off as well.
    pub text_asset_automation: Option<bool>,
    /// Video enhancements: `false` stops Google making vertical and shorter
    /// versions of the campaign's videos.
    pub video_enhancements: Option<bool>,
    /// Serve with google.com search results (`network_settings.target_google_search`).
    pub google_search: Option<bool>,
    /// Serve on the Google Search Partners Network
    /// (`network_settings.target_search_network`). Needs google_search on.
    pub search_partners: Option<bool>,
    /// Serve on the Google Display Network
    /// (`network_settings.target_content_network`).
    pub display_network: Option<bool>,
    /// Serve on YouTube (`network_settings.target_youtube`).
    pub youtube: Option<bool>,
    /// Final URL suffix: query parameters added to every landing page URL,
    /// without the leading '?', e.g. "utm_source=google&utm_medium=pmax". An
    /// empty string clears it.
    pub final_url_suffix: Option<String>,
    /// Tracking template, e.g. "{lpurl}?src=google". An empty string clears it.
    pub tracking_url_template: Option<String>,
    /// URL exclusions to add: pages Final URL expansion must not send people
    /// to, each a full URL matched exactly.
    pub exclude_urls: Option<Vec<String>>,
    /// URL exclusions to add by rule: any page whose URL contains the text,
    /// e.g. "/blog/".
    pub exclude_urls_containing: Option<Vec<String>>,
    /// URL exclusions to take off, by criterion ID. An exclusion cannot be
    /// edited: remove it and add another.
    pub remove_url_exclusion_ids: Option<Vec<String>>,
}

/// Parameters for creating a call asset on a campaign.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateCallAssetToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// ID of the campaign the call asset is linked to.
    pub campaign_id: String,
    /// Two-letter country code of the phone number, e.g. "AU".
    pub country_code: String,
    /// The phone number as dialled, e.g. "(03) 9123 4567".
    pub phone_number: String,
    /// How calls count as conversions: USE_ACCOUNT_LEVEL_CALL_CONVERSION_ACTION,
    /// USE_RESOURCE_LEVEL_CALL_CONVERSION_ACTION or DISABLED. Left out,
    /// Google's default applies.
    pub call_conversion_reporting_state: Option<String>,
    /// ID of the conversion action calls from this asset count towards
    /// (get_conversion_actions). Sets the reporting state to
    /// USE_RESOURCE_LEVEL_CALL_CONVERSION_ACTION.
    pub call_conversion_action_id: Option<String>,
}

/// Parameters for changing an existing call asset. Only the fields passed
/// are changed.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateCallAssetToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// ID of the call asset (list_extensions shows it, field type CALL).
    pub asset_id: String,
    /// New two-letter country code of the phone number.
    pub country_code: Option<String>,
    /// New phone number.
    pub phone_number: Option<String>,
    /// USE_ACCOUNT_LEVEL_CALL_CONVERSION_ACTION,
    /// USE_RESOURCE_LEVEL_CALL_CONVERSION_ACTION or DISABLED.
    pub call_conversion_reporting_state: Option<String>,
    /// ID of the conversion action calls from this asset count towards.
    pub call_conversion_action_id: Option<String>,
}

/// Parameters for adding an asset group to an existing Performance Max campaign.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateAssetGroupToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// ID of the Performance Max campaign the asset group is added to.
    pub campaign_id: String,
    /// Name of the new asset group (max 128 chars), unique among the
    /// campaign's asset groups.
    pub asset_group_name: String,
    /// Final URLs: the landing page this asset group sends people to.
    pub final_urls: Vec<String>,
    /// Headlines (3-15, max 30 chars each).
    pub headlines: Vec<String>,
    /// Long headlines (1-5, max 90 chars each).
    pub long_headlines: Vec<String>,
    /// Descriptions (2-5, max 90 chars each).
    pub descriptions: Vec<String>,
    /// Asset IDs of 1-20 landscape images (1.91:1, at least 600x314). Each is
    /// an image already in the account: upload it with `upload_image_asset`,
    /// apply that, and pass the new asset's numeric ID, or reuse the ID of an
    /// image another asset group already shows. Required: Google creates an
    /// asset group only with its images in the same request.
    pub marketing_image_asset_ids: Vec<String>,
    /// Asset IDs of 1-20 square images (1:1, at least 300x300). Required.
    pub square_marketing_image_asset_ids: Vec<String>,
    /// Asset IDs of up to 20 portrait images (4:5, at least 480x600). Optional.
    pub portrait_marketing_image_asset_ids: Option<Vec<String>>,
    /// Business name (max 25 chars). Only for a campaign with Brand Guidelines
    /// off, where it is required. Leave out when the campaign has Brand
    /// Guidelines on: the campaign's business name applies.
    pub business_name: Option<String>,
    /// Asset IDs of 1-5 square logos (1:1, at least 128x128). Only for a
    /// campaign with Brand Guidelines off, where it is required. Leave out
    /// when the campaign has Brand Guidelines on: the campaign's logos apply.
    pub logo_asset_ids: Option<Vec<String>>,
    /// Asset IDs of landscape logos (4:1, at least 512x128). Optional,
    /// and only for a campaign with Brand Guidelines off.
    pub landscape_logo_asset_ids: Option<Vec<String>>,
    /// Display URL path 1 (max 15 chars), e.g. "driveways" in
    /// example.com/driveways. Optional.
    pub path1: Option<String>,
    /// Display URL path 2 (max 15 chars). Needs path1. Optional.
    pub path2: Option<String>,
    /// Up to 15 YouTube videos, each a video ID or its URL. Optional and
    /// recommended: without a video Google may generate one from the images.
    pub youtube_video_ids: Option<Vec<String>>,
    /// Call to action: LEARN_MORE, GET_QUOTE, APPLY_NOW, SIGN_UP, CONTACT_US,
    /// SUBSCRIBE, DOWNLOAD, BOOK_NOW, SHOP_NOW... Left out, Google picks one
    /// (Automated).
    pub call_to_action: Option<String>,
    /// Search themes (max 80 chars each): the searches this asset group's
    /// customers make. Optional and recommended.
    pub search_themes: Option<Vec<String>>,
    /// Audience IDs (customers/{cid}/audiences/{id}) for the audience signal.
    /// Optional.
    pub audience_ids: Option<Vec<String>>,
    /// If true, the asset group starts PAUSED (default true). Enable it
    /// afterwards with enable_entity, entity_type asset_group.
    pub start_paused: Option<bool>,
}

/// Parameters for editing an existing Performance Max asset group. Only the
/// fields passed are changed.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateAssetGroupToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// ID of the asset group to edit.
    pub asset_group_id: String,
    /// New name (max 128 chars), unique among the campaign's asset groups.
    pub name: Option<String>,
    /// New final URLs. Replaces the ones the asset group has.
    pub final_urls: Option<Vec<String>>,
    /// Display URL path 1 (max 15 chars). An empty string clears it.
    pub path1: Option<String>,
    /// Display URL path 2 (max 15 chars). An empty string clears it.
    pub path2: Option<String>,
    /// Headlines to add (max 30 chars each).
    pub add_headlines: Option<Vec<String>>,
    /// Long headlines to add (max 90 chars each).
    pub add_long_headlines: Option<Vec<String>>,
    /// Descriptions to add (max 90 chars each).
    pub add_descriptions: Option<Vec<String>>,
    /// YouTube videos to add, each a video ID or its URL.
    pub add_youtube_video_ids: Option<Vec<String>>,
    /// Assets already in the account to link, each `{asset_id, field_type}`:
    /// images and logos from upload_image_asset, or any asset another asset
    /// group uses.
    pub link_assets: Option<Vec<tools::pmax::AssetLinkInput>>,
    /// Links to take off the asset group, each `{asset_id, field_type}`. This
    /// is how a headline, description or image is replaced: add the new one
    /// and remove the old one in the same call. The asset stays in the library.
    pub remove_assets: Option<Vec<tools::pmax::AssetLinkInput>>,
}

/// Parameters for adding audience targeting to a campaign.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddAudienceTargetingToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Campaign ID to add targeting to.
    pub campaign_id: String,
    /// Audience/user list ID.
    pub audience_id: String,
    /// Targeting mode: TARGETING or OBSERVATION.
    pub targeting_mode: String,
}

/// Parameters for creating a portfolio bidding strategy.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreatePortfolioBiddingToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Strategy name.
    pub name: String,
    /// Strategy type: TARGET_CPA, TARGET_ROAS, or TARGET_IMPRESSION_SHARE.
    pub strategy_type: String,
    /// Target CPA in dollars (required for TARGET_CPA).
    pub target_cpa: Option<f64>,
    /// Target ROAS (required for TARGET_ROAS).
    pub target_roas: Option<f64>,
}

/// Parameters for updating a keyword bid.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateKeywordBidToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Ad group ID containing the keyword.
    pub ad_group_id: String,
    /// Criterion ID of the keyword.
    pub criterion_id: String,
    /// Current bid in dollars (for safety check).
    pub current_bid: f64,
    /// New bid in dollars.
    pub new_bid: f64,
}

/// Parameters for updating a keyword's landing page (final URL).
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateKeywordFinalUrlToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Ad group ID containing the keyword.
    pub ad_group_id: String,
    /// Criterion ID of the keyword.
    pub criterion_id: String,
    /// New landing page for clicks on this keyword. Absolute http(s) URL,
    /// bounded to 2048 characters. Sets `ad_group_criterion.final_urls`.
    pub final_url: String,
}

/// Parameters for uploading an image asset.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UploadImageAssetToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Name for the asset.
    pub asset_name: String,
    /// The image's address: an https URL on one of this server's image hosts
    /// (GOOGLE_ADS_IMAGE_URL_HOSTS). The server fetches the file itself. A JPEG,
    /// PNG, static GIF or WebP of at most 5120 KB. Preferred over image_data_base64.
    pub image_url: Option<String>,
    /// Base64-encoded image data, for an image that is at no URL the server
    /// can fetch. Pass this or image_url, not both.
    pub image_data_base64: Option<String>,
}

/// Parameters for uploading a text asset.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UploadTextAssetToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Name for the asset.
    pub asset_name: String,
    /// Text content for the asset.
    pub text_content: String,
}

/// Parameters for linking an asset to a Performance Max asset group.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkAssetToAssetGroupToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The asset group ID to link the asset to.
    pub asset_group_id: String,
    /// The asset ID to link (from upload_image_asset / upload_text_asset).
    pub asset_id: String,
    /// Field type: MARKETING_IMAGE, SQUARE_MARKETING_IMAGE, PORTRAIT_MARKETING_IMAGE,
    /// LOGO, LANDSCAPE_LOGO, YOUTUBE_VIDEO, HEADLINE, DESCRIPTION, LONG_HEADLINE,
    /// BUSINESS_NAME, CALL_TO_ACTION_SELECTION.
    pub field_type: String,
}

/// Parameters for taking an asset off a Performance Max asset group.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveAssetFromAssetGroupToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The asset group ID the asset is linked to.
    pub asset_group_id: String,
    /// The ID of the asset to take off the asset group.
    pub asset_id: String,
    /// The field type the asset is linked as: MARKETING_IMAGE, SQUARE_MARKETING_IMAGE,
    /// PORTRAIT_MARKETING_IMAGE, LOGO, LANDSCAPE_LOGO, YOUTUBE_VIDEO, HEADLINE,
    /// DESCRIPTION, LONG_HEADLINE, BUSINESS_NAME, CALL_TO_ACTION_SELECTION.
    pub field_type: String,
}

/// Parameters for adding signals to a Performance Max asset group.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddAssetGroupSignalToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The asset group ID to add signals to.
    pub asset_group_id: String,
    /// Search themes (max 80 chars each) telling PMax what queries to look for.
    pub search_themes: Option<Vec<String>>,
    /// Audience IDs referencing customers/{cid}/audiences/{id}.
    pub audience_ids: Option<Vec<String>>,
}

/// Parameters for setting campaign ad schedule.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetCampaignScheduleToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Campaign ID to set schedule for.
    pub campaign_id: String,
    /// Schedule entries (day, start/end times).
    pub schedules: Vec<tools::scheduling::ScheduleEntry>,
}

/// Parameters for applying or dismissing a recommendation.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecommendationActionToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Recommendation resource ID.
    pub recommendation_id: String,
}

/// Parameters for applying a recommendation.
///
/// Separate from [`RecommendationActionToolParams`] because dismissing takes
/// no payload: a dismiss is the same operation whatever the recommendation
/// type, while an apply may need to say what to apply.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplyRecommendationToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// Recommendation resource ID.
    pub recommendation_id: String,
    /// Type-specific `apply_parameters`, as a single-key object naming one
    /// variant of the oneof — for example
    /// `{"campaignBudget": {"newBudgetAmountMicros": "15000000"}}` or
    /// `{"sitelinkAsset": {"adAssetApplyParameters": {"newAssets": [...],
    /// "scope": "CAMPAIGN"}}}`.
    ///
    /// Omit it to let Google apply the values it recommended. Supply it for
    /// the types that cannot be applied from a bare resource name, or to
    /// override what Google proposed. Valid keys: callAsset, callExtension,
    /// calloutAsset, calloutExtension, campaignBudget, forecastingSetTargetCpa,
    /// forecastingSetTargetRoas, keyword, leadFormAsset, lowerTargetRoas,
    /// moveUnusedBudget, optimizeForNewCustomers,
    /// raiseBudgetPerformanceTooLow, raiseTargetCpa, raiseTargetCpaBidTooLow,
    /// responsiveSearchAd, responsiveSearchAdAsset,
    /// responsiveSearchAdImproveAdStrength, sitelinkAsset, sitelinkExtension,
    /// targetCpaOptIn, targetRoasOptIn, textAd, useBroadMatchKeyword.
    pub apply_parameters: Option<serde_json::Value>,
}

/// Parameters for removing a campaign asset (extension).
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveExtensionToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign ID the extension is linked to.
    pub campaign_id: String,
    /// The asset ID of the extension.
    pub asset_id: String,
    /// Extension type: SITELINK, CALLOUT, STRUCTURED_SNIPPET or CALL.
    pub field_type: String,
}

/// Parameters for removing keywords from an ad group.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveKeywordsToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The ad group ID containing the keywords.
    pub ad_group_id: String,
    /// Criterion IDs to remove.
    pub criterion_ids: Vec<String>,
}

/// Parameters for removing negative keywords from a campaign.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveNegativeKeywordsToolParams {
    /// Customer ID (e.g. 123-456-7890). Defaults to configured customer_id.
    pub customer_id: Option<String>,
    /// The campaign ID containing the negative keywords.
    pub campaign_id: String,
    /// Criterion IDs to remove.
    pub criterion_ids: Vec<String>,
}

// ── Tool router ─────────────────────────────────────────────────────────

#[rmcp::tool_router]
impl GoogleAdsMcp {
    /// Check the health of the MCP Google Ads server and its configuration.
    #[tool(description = "Check the health of the MCP Google Ads server and its configuration")]
    async fn health_check(&self) -> String {
        let mut status = Vec::new();
        status.push("MCP Google Ads Server: OK".to_string());
        status.push(format!(
            "Customer ID: {}",
            if self.config.ads.customer_id.is_empty() {
                "not configured"
            } else {
                &self.config.ads.customer_id
            }
        ));
        status.push(format!(
            "Developer token: {}",
            if self.config.ads.developer_token.is_empty() {
                "not configured"
            } else {
                "configured"
            }
        ));
        status.push(format!(
            "Credentials file: {}",
            if self.config.google.credentials_path.exists() {
                "found"
            } else {
                "not found"
            }
        ));
        status.push(format!(
            "Safety - dry run required: {}",
            self.config.safety.require_dry_run
        ));
        status.push(match self.config.safety.max_daily_budget {
            Some(max) => format!("Safety - max daily budget: {:.2}", max),
            None => "Safety - max daily budget: none".to_string(),
        });
        status.join("\n")
    }

    // ── Accounts ────────────────────────────────────────────────────────

    #[tool(
        description = "List all accessible Google Ads accounts. If a Manager (MCC) account is configured, lists all sub-accounts."
    )]
    async fn list_accounts(&self) -> String {
        let customer_id = self.resolve_mcc_or_customer_id();
        self.run_tool(|client| async move {
            tools::accounts::list_accounts(&client, &customer_id).await
        })
        .await
    }

    #[tool(
        description = "Get detailed information about a Google Ads account (currency, timezone, status)."
    )]
    async fn get_account_info(&self, Parameters(params): Parameters<CustomerIdParams>) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        self.run_tool(
            |client| async move { tools::accounts::get_account_info(&client, &cid).await },
        )
        .await
    }

    // ── Campaigns ───────────────────────────────────────────────────────

    #[tool(
        description = "Get campaign-level performance metrics (impressions, clicks, cost, conversions, CTR, CPC, CPA). Defaults to last 30 days if no dates given."
    )]
    async fn get_campaign_performance(
        &self,
        Parameters(params): Parameters<DateRangeParams>,
    ) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let ds = params.date_range_start;
        let de = params.date_range_end;
        self.run_tool(|client| async move {
            tools::campaigns::get_campaign_performance(&client, &cid, ds.as_deref(), de.as_deref())
                .await
        })
        .await
    }

    // ── Ads ─────────────────────────────────────────────────────────────

    #[tool(
        description = "Get ad-level performance metrics including headlines, descriptions, and final URLs. Defaults to last 30 days if no dates given."
    )]
    async fn get_ad_performance(&self, Parameters(params): Parameters<DateRangeParams>) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let ds = params.date_range_start;
        let de = params.date_range_end;
        self.run_tool(|client| async move {
            tools::ads::get_ad_performance(&client, &cid, ds.as_deref(), de.as_deref()).await
        })
        .await
    }

    // ── Keywords ────────────────────────────────────────────────────────

    #[tool(
        description = "Get keyword-level performance metrics including quality score, match type, CPC, and conversions. Defaults to last 30 days if no dates given."
    )]
    async fn get_keyword_performance(
        &self,
        Parameters(params): Parameters<DateRangeParams>,
    ) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let ds = params.date_range_start;
        let de = params.date_range_end;
        self.run_tool(|client| async move {
            tools::keywords::get_keyword_performance(&client, &cid, ds.as_deref(), de.as_deref())
                .await
        })
        .await
    }

    #[tool(
        description = "Get search terms report showing actual user queries that triggered your ads. Window: date_range_start/date_range_end, defaulting to the last 30 days. Rows: limit, 1 to 10000, defaulting to the top 200 by clicks."
    )]
    async fn get_search_terms(
        &self,
        Parameters(params): Parameters<SearchTermsToolParams>,
    ) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let ds = params.date_range_start;
        let de = params.date_range_end;
        let limit = params.limit;
        self.run_tool(|client| async move {
            tools::keywords::get_search_terms(&client, &cid, ds.as_deref(), de.as_deref(), limit)
                .await
        })
        .await
    }

    #[tool(
        description = "Get all campaign-level negative keywords. These are negatives written directly on a campaign — exclusions coming from a shared negative keyword list are NOT included here; call list_negative_keyword_lists for those. A campaign's effective exclusions are the union of both."
    )]
    async fn get_negative_keywords(
        &self,
        Parameters(params): Parameters<CustomerIdParams>,
    ) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        self.run_tool(|client| async move {
            tools::keywords::get_negative_keywords(&client, &cid).await
        })
        .await
    }

    // ── Negative keyword lists / shared sets (read) ────────────────────

    #[tool(
        description = "List the account's negative keyword lists (shared sets), each with its member count and the campaigns it is attached to. A list with zero attached campaigns excludes nothing."
    )]
    async fn list_negative_keyword_lists(
        &self,
        Parameters(params): Parameters<CustomerIdParams>,
    ) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        self.run_tool(|client| async move {
            tools::shared_sets::list_negative_keyword_lists(&client, &cid).await
        })
        .await
    }

    #[tool(
        description = "Get the keywords inside one negative keyword list, with the criterion_id of each — the handle remove_from_negative_keyword_list needs."
    )]
    async fn get_negative_keyword_list(
        &self,
        Parameters(params): Parameters<NegativeKeywordListParams>,
    ) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let shared_set_id = params.shared_set_id;
        self.run_tool(|client| async move {
            tools::shared_sets::get_negative_keyword_list(&client, &cid, &shared_set_id).await
        })
        .await
    }

    // ── Extensions (read) ──────────────────────────────────────────────

    #[tool(
        description = "List campaign-level extensions (sitelinks, callouts, structured snippets, call assets). Returns up to 500 non-removed extensions."
    )]
    async fn list_extensions(&self, Parameters(params): Parameters<CustomerIdParams>) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        self.run_tool(
            |client| async move { tools::extensions::list_extensions(&client, &cid).await },
        )
        .await
    }

    // ── Reporting ───────────────────────────────────────────────────────

    #[tool(
        description = "Execute an arbitrary GAQL (Google Ads Query Language) query. Supports json, table, and csv output formats."
    )]
    async fn run_gaql(&self, Parameters(params): Parameters<RunGaqlParams>) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let fmt = params.format.unwrap_or_else(|| "json".to_string());
        let query = params.query;
        self.run_tool(|client| async move {
            tools::reporting::run_gaql(&client, &cid, &query, &fmt).await
        })
        .await
    }

    // ── Geo ─────────────────────────────────────────────────────────────

    #[tool(
        description = "Search for geographic target constants by name. Useful for finding location IDs for geo-targeting."
    )]
    async fn search_geo_targets(&self, Parameters(params): Parameters<SearchGeoParams>) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let query = params.query;
        self.run_tool(|client| async move {
            tools::geo::search_geo_targets(&client, &cid, &query).await
        })
        .await
    }

    #[tool(
        description = "Get geographic performance data showing metrics broken down by location."
    )]
    async fn get_geo_performance(&self, Parameters(params): Parameters<DateRangeParams>) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let ds = params.date_range_start;
        let de = params.date_range_end;
        self.run_tool(|client| async move {
            tools::geo::get_geo_performance(&client, &cid, ds.as_deref(), de.as_deref()).await
        })
        .await
    }

    #[tool(
        description = "Matched locations for one campaign: where its ads actually showed at the most specific place recorded (usually suburb or postcode), with impressions, clicks, cost and conversions, costliest first. Each row has the place's name and `targeting`: TARGETED (with its bid_modifier, null when none is set), EXCLUDED, or NOT_A_TARGET (matched only because it is inside a wider target). `location_type` separates people in the place (LOCATION_OF_PRESENCE) from people interested in it (AREA_OF_INTEREST). Defaults to the last 30 days; pass a date range for longer history."
    )]
    async fn get_matched_locations(
        &self,
        Parameters(params): Parameters<MatchedLocationsParams>,
    ) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let campaign_id = params.campaign_id;
        let ds = params.date_range_start;
        let de = params.date_range_end;
        let limit = params.limit;
        self.run_tool(|client| async move {
            tools::geo::get_matched_locations(
                &client,
                &cid,
                &campaign_id,
                ds.as_deref(),
                de.as_deref(),
                limit,
            )
            .await
        })
        .await
    }

    // ── Ad Groups (write) ────────────────────────────────────────────────

    #[tool(
        description = "Draft a new ad group in an existing campaign. Defaults to PAUSED — pass status='ENABLED' to start serving immediately. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn create_ad_group(
        &self,
        Parameters(params): Parameters<CreateAdGroupToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();
        match tools::ad_groups_write::create_ad_group(
            &config,
            &cid,
            &params.campaign_id,
            &params.ad_group_name,
            params.cpc_bid_micros,
            params.status,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Draft ad group updates (name, CPC bid, ad rotation mode). ad_rotation_mode=ROTATE_FOREVER is 'Rotate indefinitely' in the UI. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn update_ad_group(
        &self,
        Parameters(params): Parameters<UpdateAdGroupToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();
        match tools::ad_groups_write::update_ad_group(
            &config,
            &cid,
            &params.ad_group_id,
            params.name.as_deref(),
            params.cpc_bid_micros,
            params.ad_rotation_mode,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    // ── Write tools ──────────────────────────────────────────────────────

    #[tool(
        description = "Draft a new campaign (PAUSED) with budget, ad group, and optional keywords. Locations are geo target constant IDs (geo_target_ids), radius targets around a point (proximity_targets), or both, with optional exclusions and the presence / presence-or-interest location option. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn draft_campaign(
        &self,
        Parameters(params): Parameters<DraftCampaignToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();
        let channel_type = params.channel_type.as_deref().unwrap_or("SEARCH");
        let ad_group_name = params
            .ad_group_name
            .as_deref()
            .unwrap_or("Default Ad Group");
        let keywords: Vec<tools::campaigns_write::KeywordInput> =
            params.keywords.unwrap_or_default();

        match tools::campaigns_write::draft_campaign(&tools::campaigns_write::DraftCampaignParams {
            config: &config,
            customer_id: &cid,
            campaign_name: &params.campaign_name,
            daily_budget: params.daily_budget,
            bidding_strategy: &params.bidding_strategy,
            target_cpa: params.target_cpa,
            target_roas: params.target_roas,
            channel_type,
            ad_group_name,
            keywords,
            geo_target_ids: params.geo_target_ids,
            language_ids: params.language_ids,
            locations: tools::geo::CampaignLocations {
                proximity_targets: params.proximity_targets.unwrap_or_default(),
                excluded_geo_target_ids: params.excluded_geo_target_ids.unwrap_or_default(),
                positive_geo_target_type: params.positive_geo_target_type,
                negative_geo_target_type: params.negative_geo_target_type,
            },
            status: params.status,
        }) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Draft campaign updates (budget, bidding, targeting). Returns a preview — call confirm_and_apply to execute."
    )]
    async fn update_campaign(
        &self,
        Parameters(params): Parameters<UpdateCampaignToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        // A daily-budget update targets the campaign's budget resource, which has
        // its own ID distinct from the campaign ID. Resolve it via the API first
        // so the mutate hits the real budget (issue #5).
        let budget_resource_name: Option<String> = if params.daily_budget.is_some() {
            let client = match GoogleAdsClient::new(&config) {
                Ok(c) => c,
                Err(e) => return e.to_json().to_string(),
            };
            match tools::campaigns_write::resolve_campaign_budget_resource(
                &client,
                &cid,
                &params.campaign_id,
            )
            .await
            {
                Ok(rn) => Some(rn),
                Err(e) => return e.to_json().to_string(),
            }
        } else {
            None
        };

        match tools::campaigns_write::update_campaign(
            &tools::campaigns_write::UpdateCampaignParams {
                config: &config,
                customer_id: &cid,
                campaign_id: &params.campaign_id,
                bidding_strategy: params.bidding_strategy.as_deref(),
                target_cpa: params.target_cpa,
                target_roas: params.target_roas,
                daily_budget: params.daily_budget,
                budget_resource_name: budget_resource_name.as_deref(),
                geo_target_ids: params.geo_target_ids.unwrap_or_default(),
                language_ids: params.language_ids.unwrap_or_default(),
            },
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Draft a Responsive Search Ad. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn draft_responsive_search_ad(
        &self,
        Parameters(params): Parameters<DraftRsaToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::ads_write::draft_responsive_search_ad(&tools::ads_write::DraftRsaParams {
            config: &config,
            customer_id: &cid,
            ad_group_id: &params.ad_group_id,
            headlines: params.headlines,
            descriptions: params.descriptions,
            final_url: &params.final_url,
            path1: params.path1.as_deref(),
            path2: params.path2.as_deref(),
            status: params.status,
        }) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Update an existing Responsive Search Ad in place (headlines, descriptions, final URL, display paths) via an update with field mask — preserves the ad's ID and its asset performance history, unlike remove + re-create. Only the fields provided are written; omitted fields are left untouched. Returns a preview; call confirm_and_apply to execute."
    )]
    async fn update_responsive_search_ad(
        &self,
        Parameters(params): Parameters<UpdateRsaToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::ads_write::update_responsive_search_ad(&tools::ads_write::UpdateRsaParams {
            config: &config,
            customer_id: &cid,
            ad_id: &params.ad_id,
            headlines: params.headlines,
            descriptions: params.descriptions,
            final_url: params.final_url.as_deref(),
            path1: params.path1.as_deref(),
            path2: params.path2.as_deref(),
        }) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Draft keyword additions with match types (EXACT, PHRASE, BROAD). Returns a preview."
    )]
    async fn draft_keywords(
        &self,
        Parameters(params): Parameters<DraftKeywordsToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        let keywords: Vec<tools::keywords_write::KeywordWithMatchType> = params
            .keywords
            .into_iter()
            .map(|kw| tools::keywords_write::KeywordWithMatchType {
                text: kw.text,
                match_type: kw.match_type,
                final_url: kw.final_url,
            })
            .collect();

        match tools::keywords_write::draft_keywords(&config, &cid, &params.ad_group_id, keywords) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Draft negative keyword additions to prevent ads from showing for irrelevant searches."
    )]
    async fn add_negative_keywords(
        &self,
        Parameters(params): Parameters<AddNegativeKeywordsToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();
        let match_type = params.match_type.as_deref().unwrap_or("EXACT");

        match tools::keywords_write::add_negative_keywords(
            &config,
            &cid,
            &params.campaign_id,
            params.keywords,
            match_type,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    // ── Negative keyword lists / shared sets (write) ───────────────────

    #[tool(
        description = "Create a negative keyword list (shared set) and, in the same atomic mutate, seed it with keywords and attach it to campaigns. Use this instead of repeating the same negatives on every campaign: one list edited once propagates to every campaign it is attached to. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn create_negative_keyword_list(
        &self,
        Parameters(params): Parameters<CreateNegativeKeywordListParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();
        let match_type = params.match_type.as_deref().unwrap_or("PHRASE");

        match tools::shared_sets_write::create_negative_keyword_list(
            &config,
            &cid,
            &params.name,
            params.keywords.unwrap_or_default(),
            match_type,
            &params.campaign_ids.unwrap_or_default(),
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => serde_json::json!({"error": e.to_string()}).to_string(),
        }
    }

    #[tool(
        description = "Add keywords to an existing negative keyword list. Adding a keyword the list already holds fails the whole batch — check get_negative_keyword_list first. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn add_to_negative_keyword_list(
        &self,
        Parameters(params): Parameters<AddToNegativeKeywordListParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();
        let match_type = params.match_type.as_deref().unwrap_or("PHRASE");

        match tools::shared_sets_write::add_to_negative_keyword_list(
            &config,
            &cid,
            &params.shared_set_id,
            params.keywords,
            match_type,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => serde_json::json!({"error": e.to_string()}).to_string(),
        }
    }

    #[tool(
        description = "Remove keywords from a negative keyword list by criterion ID (IRREVERSIBLE). Every campaign using the list loses these exclusions."
    )]
    async fn remove_from_negative_keyword_list(
        &self,
        Parameters(params): Parameters<RemoveFromNegativeKeywordListParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::shared_sets_write::remove_from_negative_keyword_list(
            &config,
            &cid,
            &params.shared_set_id,
            params.criterion_ids,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => serde_json::json!({"error": e.to_string()}).to_string(),
        }
    }

    #[tool(
        description = "Attach a negative keyword list to one or more campaigns. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn attach_negative_keyword_list(
        &self,
        Parameters(params): Parameters<NegativeKeywordListCampaignsParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::shared_sets_write::attach_negative_keyword_list(
            &config,
            &cid,
            &params.shared_set_id,
            &params.campaign_ids,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => serde_json::json!({"error": e.to_string()}).to_string(),
        }
    }

    #[tool(
        description = "Detach a negative keyword list from one or more campaigns (IRREVERSIBLE link removal). Those campaigns immediately lose every exclusion the list carries; the list itself is kept."
    )]
    async fn detach_negative_keyword_list(
        &self,
        Parameters(params): Parameters<NegativeKeywordListCampaignsParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::shared_sets_write::detach_negative_keyword_list(
            &config,
            &cid,
            &params.shared_set_id,
            &params.campaign_ids,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => serde_json::json!({"error": e.to_string()}).to_string(),
        }
    }

    #[tool(
        description = "Delete a negative keyword list entirely (IRREVERSIBLE). Every campaign attached to it loses those exclusions."
    )]
    async fn delete_negative_keyword_list(
        &self,
        Parameters(params): Parameters<NegativeKeywordListParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::shared_sets_write::delete_negative_keyword_list(
            &config,
            &cid,
            &params.shared_set_id,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => serde_json::json!({"error": e.to_string()}).to_string(),
        }
    }

    #[tool(
        description = "Exclude a geographic location from a campaign (negative location criterion — the inverse of update_campaign's positive geo targeting). Ads stop serving in that location. geo_target_id accepts a bare numeric ID or geoTargetConstants/{id}; find IDs via search_geo_targets. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn exclude_geo_target(
        &self,
        Parameters(params): Parameters<ExcludeGeoTargetToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::geo::exclude_geo_target(
            &config,
            &cid,
            &params.campaign_id,
            &params.geo_target_id,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Add a radius target to an existing campaign: a centre point (latitude, longitude in decimal degrees) and a radius in kilometres (default) or miles, 'Radius' under Locations in the Google Ads UI. It adds to the campaign's location targets and does not replace them, so it widens where ads run unless the radius lies inside a place already targeted. To take it off again, read its campaign_criterion.criterion_id (campaign_criterion.type = 'PROXIMITY') with run_gaql and pass that to remove_geo_target as geo_target_id. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn add_proximity_target(
        &self,
        Parameters(params): Parameters<AddProximityTargetToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::geo::add_proximity_target(
            &config,
            &cid,
            &params.campaign_id,
            &tools::geo::ProximityTargetInput {
                latitude: params.latitude,
                longitude: params.longitude,
                radius: params.radius,
                radius_units: params.radius_units,
            },
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Remove a positively-targeted geographic location from a campaign (stop serving in a location that is currently an included target — e.g. trimming one country out of a multi-country campaign). Use this rather than exclude_geo_target when the location is already targeted: a negative criterion would collide with the existing positive one. Destructive — requires confirmed_twice. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn remove_geo_target(
        &self,
        Parameters(params): Parameters<RemoveGeoTargetToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::geo::remove_geo_target(
            &config,
            &cid,
            &params.campaign_id,
            &params.geo_target_id,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Set a campaign's geo target type. positive_geo_target_type=PRESENCE restricts serving to people physically in (or regularly in) the targeted locations; PRESENCE_OR_INTEREST (the API default) also serves people who show interest in them. Optionally also set negative_geo_target_type. At least one must be provided. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn set_campaign_geo_target_type(
        &self,
        Parameters(params): Parameters<SetCampaignGeoTargetTypeToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::campaigns_write::set_campaign_geo_target_type(
            &config,
            &cid,
            &params.campaign_id,
            params.positive_geo_target_type,
            params.negative_geo_target_type,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    // ── Demographics ─────────────────────────────────────────────────────

    #[tool(
        description = "Exclude demographic tiers (household income band, age bracket, gender) from ad groups. Writes one NEGATIVE ad_group_criterion per ad group × tier — excluded users never see the ad, which is absolute, not a bid adjustment. Demographic criteria are ad-group scoped: there is no campaign-level equivalent, so pass every ad group the exclusion should cover. Common clinic cut: income_ranges=[\"INCOME_RANGE_0_50\",\"INCOME_RANGE_UNDETERMINED\"]. If a tier already exists as a POSITIVE row on the ad group the create collides on the shared resource name — clear it first with remove_demographic_criterion. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn exclude_demographics(
        &self,
        Parameters(params): Parameters<ExcludeDemographicsToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::demographics::exclude_demographics(
            &config,
            &cid,
            &params.ad_group_ids,
            &params.income_ranges.unwrap_or_default(),
            &params.age_ranges.unwrap_or_default(),
            &params.genders.unwrap_or_default(),
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => serde_json::json!({"error": e.to_string()}).to_string(),
        }
    }

    #[tool(
        description = "Remove a demographic criterion from an ad group. Two uses: undoing an exclusion, and clearing a positive row that blocks exclude_demographics. Destructive — removing a negative row re-opens the ad group to that tier — so requires confirmed_twice. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn remove_demographic_criterion(
        &self,
        Parameters(params): Parameters<RemoveDemographicCriterionToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::demographics::remove_demographic_criterion(
            &config,
            &cid,
            &params.ad_group_id,
            &params.criterion_id,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => serde_json::json!({"error": e.to_string()}).to_string(),
        }
    }

    #[tool(
        description = "Set the bid adjustment on a location a campaign already targets (updates bid_modifier on the existing positive location criterion; never adds a location). bid_modifier is a multiplier between 0.1 and 10.0: 1.0 = no adjustment, 0.8 = -20%, 1.2 = +20%. Read the current value first (run_gaql on campaign_criterion.bid_modifier) so it can be restored. Ignored by smart bidding strategies that set bids per auction. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn set_location_bid_modifier(
        &self,
        Parameters(params): Parameters<SetLocationBidModifierToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::geo::set_location_bid_modifier(
            &config,
            &cid,
            &params.campaign_id,
            &params.geo_target_id,
            params.bid_modifier,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Target a location in a campaign and set its bid adjustment in one step (the Google Ads UI's 'Matched locations → Add targets and set bid adjustment'). Creates a positive location criterion carrying bid_modifier. Use for a place get_matched_locations reports as NOT_A_TARGET; a TARGETED place takes set_location_bid_modifier instead. Adding a place inside an existing target does not widen where ads run; adding one outside every target does. bid_modifier is a multiplier between 0.1 and 10.0: 1.0 = no adjustment, 0.8 = -20%, 1.2 = +20%. Google documents Smart Bidding strategies as not using location bid adjustments. Reversible with remove_geo_target. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn add_location_target_with_bid_modifier(
        &self,
        Parameters(params): Parameters<AddLocationTargetWithBidModifierToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::geo::add_location_target_with_bid_modifier(
            &config,
            &cid,
            &params.campaign_id,
            &params.geo_target_id,
            params.bid_modifier,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Set the bid adjustment on a demographic tier (age bracket, gender or income band) of an ad group (updates bid_modifier on the existing criterion row; never creates or excludes a tier). bid_modifier is a multiplier between 0.1 and 10.0: 1.0 = no adjustment, 0.8 = -20%, 1.2 = +20%. Read the row and its current value with get_demographics first so it can be restored. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn set_demographic_bid_modifier(
        &self,
        Parameters(params): Parameters<SetDemographicBidModifierToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::demographics::set_demographic_bid_modifier(
            &config,
            &cid,
            &params.ad_group_id,
            &params.criterion_id,
            params.bid_modifier,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Give a demographic tier (one age bracket, gender or income band) of an ad group its own row with a bid adjustment. Use when get_demographics shows NO row for that tier in the ad group, which is the default for an untouched ad group; a tier that already has a positive row takes set_demographic_bid_modifier instead. Give exactly one of income_range, age_range and gender. bid_modifier is a multiplier between 0.1 and 10.0: 1.0 = no adjustment, 0.8 = -20%, 1.2 = +20%. Google documents Smart Bidding strategies as not using demographic bid adjustments. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn add_demographic_bid_modifier(
        &self,
        Parameters(params): Parameters<AddDemographicBidModifierToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::demographics::add_demographic_bid_modifier(
            &config,
            &cid,
            &params.ad_group_id,
            params.income_range,
            params.age_range,
            params.gender,
            params.bid_modifier,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "List the demographic criteria (income band, age bracket, gender) currently on the account's ad groups, positive and negative alike — the `negative` flag distinguishes them. Use it to verify an exclusion landed, or to find a positive row blocking one. Ad groups with no rows do not appear: absence means the ad group serves to everyone, which is the API default and not a misconfiguration."
    )]
    async fn get_demographics(
        &self,
        Parameters(params): Parameters<GetDemographicsToolParams>,
    ) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let campaign_id = params.campaign_id;
        self.run_tool(|client| async move {
            tools::demographics::get_demographics(&client, &cid, campaign_id.as_deref()).await
        })
        .await
    }

    #[tool(
        description = "Exclude demographic tiers (age bracket, gender, household income band, parental status) from one or more campaigns at CAMPAIGN level. Writes one NEGATIVE campaign_criterion per campaign × tier — excluded users never see the ads, which is absolute, not a bid adjustment. Use this for a campaign with no ad groups: Performance Max takes age bracket and gender exclusions here. For a Search campaign use exclude_demographics on its ad groups. Google decides which tiers a campaign type takes; one it does not take is rejected when the plan is applied and nothing in the plan is written. Google Ads has no account-level demographic exclusion: to cover the account, pass every campaign. Bid adjustments are not possible at this level. The preview lists each criterion's id for remove_campaign_demographic_criterion. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn exclude_campaign_demographics(
        &self,
        Parameters(params): Parameters<ExcludeCampaignDemographicsToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::demographics::exclude_campaign_demographics(
            &config,
            &cid,
            &params.campaign_ids,
            &params.income_ranges.unwrap_or_default(),
            &params.age_ranges.unwrap_or_default(),
            &params.genders.unwrap_or_default(),
            &params.parental_statuses.unwrap_or_default(),
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => serde_json::json!({"error": e.to_string()}).to_string(),
        }
    }

    #[tool(
        description = "Remove a campaign-level demographic criterion: the reverse of exclude_campaign_demographics. Only a demographic tier's criterion id is accepted, so it cannot remove a campaign's keywords, locations or ad schedule. Destructive — removing a negative row re-opens the campaign to that tier — so requires confirmed_twice. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn remove_campaign_demographic_criterion(
        &self,
        Parameters(params): Parameters<RemoveCampaignDemographicCriterionToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::demographics::remove_campaign_demographic_criterion(
            &config,
            &cid,
            &params.campaign_id,
            &params.criterion_id,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => serde_json::json!({"error": e.to_string()}).to_string(),
        }
    }

    #[tool(
        description = "List the demographic criteria (age bracket, gender, income band, parental status) set at CAMPAIGN level, with each campaign's channel type. A Performance Max campaign's exclusions appear here and never in get_demographics, which reads ad groups. Campaigns with no rows do not appear: they serve to every tier."
    )]
    async fn get_campaign_demographics(
        &self,
        Parameters(params): Parameters<GetDemographicsToolParams>,
    ) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let campaign_id = params.campaign_id;
        self.run_tool(|client| async move {
            tools::demographics::get_campaign_demographics(&client, &cid, campaign_id.as_deref())
                .await
        })
        .await
    }

    #[tool(description = "Draft sitelink extensions for a campaign. Returns a preview.")]
    async fn draft_sitelinks(
        &self,
        Parameters(params): Parameters<DraftSitelinksToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::extensions_write::draft_sitelinks(
            &config,
            &cid,
            &params.campaign_id,
            params.sitelinks,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(description = "Draft callout extensions for a campaign.")]
    async fn create_callouts(
        &self,
        Parameters(params): Parameters<CreateCalloutsToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::extensions_write::create_callouts(
            &config,
            &cid,
            &params.campaign_id,
            params.callouts,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Draft structured snippet extensions for a campaign. The header must be one of Google's predefined types IN THE ACCOUNT'S LANGUAGE (e.g. 'Serviços', not 'Service catalog', on a Portuguese account) — accents included. An unrecognized header is not blocked; it is sent to Google, and the preview carries a header_note listing known-good values."
    )]
    async fn create_structured_snippets(
        &self,
        Parameters(params): Parameters<CreateSnippetsToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::extensions_write::create_structured_snippets(
            &config,
            &cid,
            &params.campaign_id,
            &params.header,
            params.values,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Draft REMOVING a campaign extension (IRREVERSIBLE): takes the asset off the campaign; the asset itself stays in the account. Specify campaign_id, asset_id, and field_type (SITELINK, CALLOUT, STRUCTURED_SNIPPET or CALL; list_extensions shows each link's field type). Applying it needs confirm_and_apply with dry_run=false and confirmed_twice=true."
    )]
    async fn remove_extension(
        &self,
        Parameters(params): Parameters<RemoveExtensionToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::extensions_write::remove_extension(
            &config,
            &cid,
            &params.campaign_id,
            &params.asset_id,
            &params.field_type,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Draft REMOVING keywords from an ad group by criterion IDs (IRREVERSIBLE)."
    )]
    async fn remove_keywords(
        &self,
        Parameters(params): Parameters<RemoveKeywordsToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::keywords_write::remove_keywords(
            &config,
            &cid,
            &params.ad_group_id,
            params.criterion_ids,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Draft REMOVING negative keywords from a campaign by criterion IDs (IRREVERSIBLE)."
    )]
    async fn remove_negative_keywords(
        &self,
        Parameters(params): Parameters<RemoveNegativeKeywordsToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::keywords_write::remove_negative_keywords(
            &config,
            &cid,
            &params.campaign_id,
            params.criterion_ids,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Draft pausing a campaign, ad group, ad, keyword, or Performance Max asset group (entity_type asset_group)."
    )]
    async fn pause_entity(&self, Parameters(params): Parameters<EntityActionParams>) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let entity_id = match self
            .resolve_entity_id_for_status(&cid, &params.entity_type, &params.entity_id)
            .await
        {
            Ok(id) => id,
            Err(e) => return serde_json::json!({"error": e}).to_string(),
        };
        let config = self.config.clone();

        match tools::entity_lifecycle::pause_entity(&config, &cid, &params.entity_type, &entity_id)
        {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Draft enabling a paused campaign, ad group, ad, keyword, or Performance Max asset group (entity_type asset_group)."
    )]
    async fn enable_entity(&self, Parameters(params): Parameters<EntityActionParams>) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let entity_id = match self
            .resolve_entity_id_for_status(&cid, &params.entity_type, &params.entity_id)
            .await
        {
            Ok(id) => id,
            Err(e) => return serde_json::json!({"error": e}).to_string(),
        };
        let config = self.config.clone();

        match tools::entity_lifecycle::enable_entity(&config, &cid, &params.entity_type, &entity_id)
        {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Draft REMOVING a campaign, ad group, ad, keyword, or Performance Max asset group (IRREVERSIBLE). Use pause_entity instead if temporary."
    )]
    async fn remove_entity(&self, Parameters(params): Parameters<EntityActionParams>) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let entity_id = match self
            .resolve_entity_id_for_status(&cid, &params.entity_type, &params.entity_id)
            .await
        {
            Ok(id) => id,
            Err(e) => return serde_json::json!({"error": e}).to_string(),
        };
        let config = self.config.clone();

        match tools::entity_lifecycle::remove_entity(&config, &cid, &params.entity_type, &entity_id)
        {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    // ── Phase 5: PMax ─────────────────────────────────────────────────

    #[tool(
        description = "Create a Performance Max campaign with its text assets, images and logo in one request. Upload the images first (upload_image_asset, applied) and pass their asset IDs: at least one landscape image, one square image and one square logo, without which Google refuses the whole create. Brand Guidelines is on by default (business name and logo linked to the campaign); brand_guidelines_enabled=false creates it without. Locations are geo target constant IDs (geo_target_ids), radius targets around a point (proximity_targets), or both, with optional exclusions and the presence / presence-or-interest location option. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn create_pmax_campaign(
        &self,
        Parameters(params): Parameters<CreatePmaxCampaignToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();
        let start_paused = params.start_paused.unwrap_or(true);

        match tools::pmax::create_pmax_campaign(&tools::pmax::CreatePmaxCampaignParams {
            config: &config,
            customer_id: &cid,
            campaign_name: &params.campaign_name,
            daily_budget: params.daily_budget,
            bidding_strategy: &params.bidding_strategy,
            final_urls: params.final_urls,
            headlines: params.headlines,
            long_headlines: params.long_headlines,
            descriptions: params.descriptions,
            business_name: &params.business_name,
            geo_target_ids: params.geo_target_ids,
            locations: tools::geo::CampaignLocations {
                proximity_targets: params.proximity_targets.unwrap_or_default(),
                excluded_geo_target_ids: params.excluded_geo_target_ids.unwrap_or_default(),
                positive_geo_target_type: params.positive_geo_target_type,
                negative_geo_target_type: params.negative_geo_target_type,
            },
            images: tools::pmax::PmaxImageAssets {
                marketing_image_asset_ids: params.marketing_image_asset_ids,
                square_marketing_image_asset_ids: params.square_marketing_image_asset_ids,
                portrait_marketing_image_asset_ids: params
                    .portrait_marketing_image_asset_ids
                    .unwrap_or_default(),
                logo_asset_ids: params.logo_asset_ids,
                landscape_logo_asset_ids: params.landscape_logo_asset_ids.unwrap_or_default(),
            },
            brand_guidelines_enabled: params.brand_guidelines_enabled,
            youtube_video_ids: params.youtube_video_ids.unwrap_or_default(),
            automation: tools::pmax_settings::PmaxAutomation {
                final_url_expansion: params.final_url_expansion,
                text_asset_automation: params.text_asset_automation,
                video_enhancements: params.video_enhancements,
            },
            start_paused,
        }) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Change the campaign-level settings of an existing Performance Max campaign; only what is passed changes. Final URL: final_url_expansion (false keeps traffic on the asset groups' final URLs) and text_asset_automation (automatically created text; turning it off needs Final URL expansion off too), plus the URL options final_url_suffix and tracking_url_template (empty string clears). URL exclusions keep Final URL expansion off chosen pages: exclude_urls (exact URLs) and exclude_urls_containing (text in the URL) add them, remove_url_exclusion_ids takes them off; list them with run_gaql: SELECT campaign_criterion.criterion_id, campaign_criterion.webpage.criterion_name, campaign_criterion.webpage.conditions FROM campaign_criterion WHERE campaign.id = <id> AND campaign_criterion.type = 'WEBPAGE' AND campaign_criterion.negative = TRUE. Video: video_enhancements=false stops Google making vertical and shorter versions of the campaign's videos; add the videos themselves with update_asset_group (add_youtube_video_ids). Channels: google_search, search_partners, display_network and youtube set the campaign's network settings; search_partners needs google_search on. Google's v26 reference does not say which network settings a Performance Max campaign accepts, so Google decides on apply and nothing is written if it refuses. The tool reads the campaign first and refuses one that is not Performance Max. Read the current values with run_gaql: SELECT campaign.asset_automation_settings, campaign.network_settings.target_google_search, campaign.network_settings.target_search_network, campaign.network_settings.target_content_network, campaign.network_settings.target_youtube, campaign.final_url_suffix, campaign.tracking_url_template FROM campaign WHERE campaign.id = <id>. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn update_pmax_campaign_settings(
        &self,
        Parameters(params): Parameters<UpdatePmaxCampaignSettingsToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();
        let client = match GoogleAdsClient::new(&config) {
            Ok(c) => c,
            Err(e) => return e.to_json().to_string(),
        };

        match tools::pmax_settings::update_pmax_campaign_settings(
            &tools::pmax_settings::UpdatePmaxCampaignSettingsParams {
                config: &config,
                customer_id: &cid,
                campaign_id: &params.campaign_id,
                automation: tools::pmax_settings::PmaxAutomation {
                    final_url_expansion: params.final_url_expansion,
                    text_asset_automation: params.text_asset_automation,
                    video_enhancements: params.video_enhancements,
                },
                networks: tools::pmax_settings::PmaxNetworks {
                    google_search: params.google_search,
                    search_partners: params.search_partners,
                    display_network: params.display_network,
                    youtube: params.youtube,
                },
                final_url_suffix: params.final_url_suffix.as_deref(),
                tracking_url_template: params.tracking_url_template.as_deref(),
                exclude_urls: params.exclude_urls.unwrap_or_default(),
                exclude_urls_containing: params.exclude_urls_containing.unwrap_or_default(),
                remove_url_exclusion_ids: params.remove_url_exclusion_ids.unwrap_or_default(),
            },
            &client,
        )
        .await
        {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Read channel controls: for each campaign, the channel priorities and budget caps on its budget (budgetNetworkSettings: TIER1 is high priority and funded first, TIER2 low priority; capPercentMillis is milli-percent, 50000 = 50%), whether Google counts the budget eligible and why not, whether the budget is shared, and the account defaults that apply to a budget with no settings of its own. Channels: OWNED_AND_OPERATED (Google's own properties), SEARCH_PARTNER, GOOGLE_DISPLAY."
    )]
    async fn get_channel_controls(
        &self,
        Parameters(params): Parameters<GetChannelControlsToolParams>,
    ) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let campaign_id = params.campaign_id;
        self.run_tool(|client| async move {
            tools::channel_controls::get_channel_controls(&client, &cid, campaign_id.as_deref())
                .await
        })
        .await
    }

    #[tool(
        description = "Set a campaign's channel controls (Search, Shopping, Performance Max, Demand Gen): which channels its budget funds first and the most of the budget a low-priority channel may spend. high_priority lists the channels funded first; low_priority lists the rest, each with an optional cap_percent (0 to 100; 0 opts the channel out). Channels: OWNED_AND_OPERATED (Google's own properties: Search, YouTube, Maps, Gmail, Discover), SEARCH_PARTNER, GOOGLE_DISPLAY. Every channel the campaign type supports must be in one of the two lists, or Google refuses the change. use_account_defaults=true removes the campaign's own settings instead. The settings live on the campaign's budget: on a shared budget every campaign of the same type gets them, and the preview says so. The whole of the campaign type's entry is replaced, so pass the full arrangement wanted; read the current one with get_channel_controls. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn set_channel_controls(
        &self,
        Parameters(params): Parameters<SetChannelControlsToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();
        let client = match GoogleAdsClient::new(&config) {
            Ok(c) => c,
            Err(e) => return e.to_json().to_string(),
        };

        match tools::channel_controls::set_channel_controls(
            &tools::channel_controls::SetChannelControlsParams {
                config: &config,
                customer_id: &cid,
                campaign_id: &params.campaign_id,
                high_priority: params.high_priority.unwrap_or_default(),
                low_priority: params
                    .low_priority
                    .unwrap_or_default()
                    .into_iter()
                    .map(|low| tools::channel_controls::LowPriorityChannel {
                        channel: low.channel,
                        cap_percent: low.cap_percent,
                    })
                    .collect(),
                use_account_defaults: params.use_account_defaults.unwrap_or(false),
            },
            &client,
        )
        .await
        {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Create a call asset (a phone number shown with the ads) and link it to a campaign. This is how a Performance Max campaign gets a call asset: it is linked to the campaign, not to an asset group. Works the same for a Search campaign. Takes the two-letter country_code and the phone_number; optionally how calls count as conversions (call_conversion_reporting_state, call_conversion_action_id). See what a campaign has with list_extensions (field type CALL); change the number with update_call_asset; take it off with remove_extension (field_type CALL). Returns a preview — call confirm_and_apply to execute."
    )]
    async fn create_call_asset(
        &self,
        Parameters(params): Parameters<CreateCallAssetToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::pmax_settings::create_call_asset(
            &config,
            &cid,
            &params.campaign_id,
            &tools::pmax_settings::CallAssetFields {
                country_code: Some(&params.country_code),
                phone_number: Some(&params.phone_number),
                call_conversion_reporting_state: params.call_conversion_reporting_state.as_deref(),
                call_conversion_action_id: params.call_conversion_action_id.as_deref(),
            },
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Change an existing call asset in place: its phone_number, country_code, or how its calls count as conversions (call_conversion_reporting_state, call_conversion_action_id). Only what is passed changes. The asset keeps its ID and links, so every campaign that uses it shows the new number. Find the asset ID with list_extensions (field type CALL). Returns a preview — call confirm_and_apply to execute."
    )]
    async fn update_call_asset(
        &self,
        Parameters(params): Parameters<UpdateCallAssetToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::pmax_settings::update_call_asset(
            &config,
            &cid,
            &params.asset_id,
            &tools::pmax_settings::CallAssetFields {
                country_code: params.country_code.as_deref(),
                phone_number: params.phone_number.as_deref(),
                call_conversion_reporting_state: params.call_conversion_reporting_state.as_deref(),
                call_conversion_action_id: params.call_conversion_action_id.as_deref(),
            },
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Add a new asset group to an existing Performance Max campaign, with its headlines, long headlines, descriptions and images in one request. Images are assets already in the account, by asset ID (upload_image_asset, applied, or the IDs another asset group uses): at least one landscape and one square image, without which Google refuses the create. Whether business_name and logo_asset_ids are passed depends on the campaign's Brand Guidelines, which this tool reads: on (the default for campaigns made with create_pmax_campaign), leave them out, the campaign's own apply; off, both are required. Check with run_gaql: SELECT campaign.brand_guidelines_enabled FROM campaign WHERE campaign.id = <id>. Google's recommended extras go in the same request, all optional: portrait images, youtube_video_ids, call_to_action, display paths (path1, path2), search_themes and audience_ids; the preview lists the recommended ones not supplied. The asset group starts PAUSED unless start_paused=false; enable it with enable_entity (entity_type asset_group). Edit it later with update_asset_group. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn create_asset_group(
        &self,
        Parameters(params): Parameters<CreateAssetGroupToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();
        let client = match GoogleAdsClient::new(&config) {
            Ok(c) => c,
            Err(e) => return e.to_json().to_string(),
        };

        match tools::pmax::create_asset_group(
            &tools::pmax::CreateAssetGroupParams {
                config: &config,
                customer_id: &cid,
                campaign_id: &params.campaign_id,
                asset_group_name: &params.asset_group_name,
                final_urls: params.final_urls,
                headlines: params.headlines,
                long_headlines: params.long_headlines,
                descriptions: params.descriptions,
                business_name: params.business_name.as_deref(),
                images: tools::pmax::PmaxImageAssets {
                    marketing_image_asset_ids: params.marketing_image_asset_ids,
                    square_marketing_image_asset_ids: params.square_marketing_image_asset_ids,
                    portrait_marketing_image_asset_ids: params
                        .portrait_marketing_image_asset_ids
                        .unwrap_or_default(),
                    logo_asset_ids: params.logo_asset_ids.unwrap_or_default(),
                    landscape_logo_asset_ids: params.landscape_logo_asset_ids.unwrap_or_default(),
                },
                path1: params.path1.as_deref(),
                path2: params.path2.as_deref(),
                youtube_video_ids: params.youtube_video_ids.unwrap_or_default(),
                call_to_action: params.call_to_action.as_deref(),
                search_themes: params.search_themes.unwrap_or_default(),
                audience_ids: params.audience_ids.unwrap_or_default(),
                start_paused: params.start_paused.unwrap_or(true),
            },
            &client,
        )
        .await
        {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Edit an existing Performance Max asset group in one request; only what is passed changes. Its own fields: name, final_urls (replaces them), path1 and path2 (empty string clears). Its assets: add_headlines, add_long_headlines, add_descriptions and add_youtube_video_ids create and link new ones; link_assets links assets already in the account (images, logos) and remove_assets takes links off, each {asset_id, field_type}. To replace a headline or image, add the new one and remove the old one in the same call: links are made before removals, so the asset group never drops under Google's minimums. An asset group already at a maximum (15 headlines, 5 long headlines, 5 descriptions, 20 images of a shape) needs the removal applied first in its own call. Find what is linked with run_gaql: SELECT asset.id, asset.text_asset.text, asset.name, asset_group_asset.field_type FROM asset_group_asset WHERE asset_group.id = <id> AND asset_group_asset.status != 'REMOVED'. Status is changed with pause_entity / enable_entity (entity_type asset_group), signals with add_asset_group_signal. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn update_asset_group(
        &self,
        Parameters(params): Parameters<UpdateAssetGroupToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::pmax::update_asset_group(&tools::pmax::UpdateAssetGroupParams {
            config: &config,
            customer_id: &cid,
            asset_group_id: &params.asset_group_id,
            name: params.name.as_deref(),
            final_urls: params.final_urls,
            path1: params.path1.as_deref(),
            path2: params.path2.as_deref(),
            add_headlines: params.add_headlines.unwrap_or_default(),
            add_long_headlines: params.add_long_headlines.unwrap_or_default(),
            add_descriptions: params.add_descriptions.unwrap_or_default(),
            add_youtube_video_ids: params.add_youtube_video_ids.unwrap_or_default(),
            link_assets: params.link_assets.unwrap_or_default(),
            remove_assets: params.remove_assets.unwrap_or_default(),
        }) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    // ── Phase 5: Audiences ──────────────────────────────────────────────

    #[tool(
        description = "Add audience targeting (TARGETING or OBSERVATION) to a campaign. Returns a preview."
    )]
    async fn add_audience_targeting(
        &self,
        Parameters(params): Parameters<AddAudienceTargetingToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::audiences::add_audience_targeting(
            &config,
            &cid,
            &params.campaign_id,
            &params.audience_id,
            &params.targeting_mode,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    // ── Phase 5: Bidding ────────────────────────────────────────────────

    #[tool(
        description = "Create a portfolio bidding strategy (TARGET_CPA, TARGET_ROAS, TARGET_IMPRESSION_SHARE). Returns a preview."
    )]
    async fn create_portfolio_bidding_strategy(
        &self,
        Parameters(params): Parameters<CreatePortfolioBiddingToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::bidding::create_portfolio_bidding_strategy(
            &config,
            &cid,
            &params.name,
            &params.strategy_type,
            params.target_cpa,
            params.target_roas,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Update a keyword's CPC bid. Checks bid increase safety limit. Returns a preview."
    )]
    async fn update_keyword_bid(
        &self,
        Parameters(params): Parameters<UpdateKeywordBidToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::bidding::update_keyword_bid(
            &config,
            &cid,
            &params.ad_group_id,
            &params.criterion_id,
            params.current_bid,
            params.new_bid,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Update an existing keyword's landing page (ad_group_criterion.final_urls) in place via an update with field mask — preserves quality score history, unlike remove + re-create. Use to route a keyword to a page whose title matches its vocabulary. Returns a preview; call confirm_and_apply to execute."
    )]
    async fn update_keyword_final_url(
        &self,
        Parameters(params): Parameters<UpdateKeywordFinalUrlToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::keywords_write::update_keyword_final_url(
            &config,
            &cid,
            &params.ad_group_id,
            &params.criterion_id,
            &params.final_url,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    // ── Phase 5: Assets ─────────────────────────────────────────────────

    #[tool(
        description = "Upload an image asset from image_url: the server fetches the file, so pass \
                       the image's address and never its bytes. The URL must be https on one of \
                       this server's image hosts, and the file a JPEG, PNG, static GIF or WebP of \
                       at most 5120 KB (a WebP is converted, since Google Ads takes none; an SVG \
                       is refused). The preview reports the image's type, dimensions \
                       and the Performance Max slots its shape suits. image_data_base64 is the \
                       fallback for an image at no fetchable URL. Returns a preview."
    )]
    async fn upload_image_asset(
        &self,
        Parameters(params): Parameters<UploadImageAssetToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();
        let image_url = params.image_url.as_deref().map(str::trim).unwrap_or("");
        let image_data = params.image_data_base64.as_deref().unwrap_or("");

        let result = match (image_url.is_empty(), image_data.is_empty()) {
            (false, true) => {
                tools::assets::upload_image_asset_from_url(
                    &config,
                    &cid,
                    &params.asset_name,
                    image_url,
                )
                .await
            }
            (true, false) => {
                tools::assets::upload_image_asset(&config, &cid, &params.asset_name, image_data)
            }
            _ => Err(error::McpGoogleAdsError::Validation(
                "Pass exactly one of image_url (preferred) or image_data_base64".to_string(),
            )),
        };
        match result {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(description = "Upload a reusable text asset. Returns a preview.")]
    async fn upload_text_asset(
        &self,
        Parameters(params): Parameters<UploadTextAssetToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::assets::upload_text_asset(
            &config,
            &cid,
            &params.asset_name,
            &params.text_content,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Link an uploaded asset to a Performance Max asset group. Required for images \
                       to serve — upload_image_asset alone leaves the asset unattached. Returns a preview."
    )]
    async fn link_asset_to_asset_group(
        &self,
        Parameters(params): Parameters<LinkAssetToAssetGroupToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::assets::link_asset_to_asset_group(
            &config,
            &cid,
            &params.asset_group_id,
            &params.asset_id,
            &params.field_type,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => serde_json::json!({"error": e.to_string()}).to_string(),
        }
    }

    #[tool(
        description = "Take an asset (an image, a logo, a headline...) off a Performance Max asset \
                       group: the reverse of link_asset_to_asset_group. Removes the link only; the \
                       asset stays in the account's asset library. Named by asset_group_id, asset_id \
                       and the field_type it is linked as; find them with run_gaql: SELECT \
                       asset_group.id, asset.id, asset.name, asset_group_asset.field_type FROM \
                       asset_group_asset WHERE asset_group_asset.status != 'REMOVED'. Google refuses \
                       a removal that leaves the asset group under its minimum for that field type, \
                       so link the replacement first. Returns a preview."
    )]
    async fn remove_asset_from_asset_group(
        &self,
        Parameters(params): Parameters<RemoveAssetFromAssetGroupToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::assets::remove_asset_from_asset_group(
            &config,
            &cid,
            &params.asset_group_id,
            &params.asset_id,
            &params.field_type,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Add search themes and/or audience signals to a Performance Max asset group. \
                       Use this for PMax audiences — add_audience_targeting writes a campaign \
                       criterion, which PMax rejects. Returns a preview."
    )]
    async fn add_asset_group_signal(
        &self,
        Parameters(params): Parameters<AddAssetGroupSignalToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::audiences::add_asset_group_signal(
            &config,
            &cid,
            &params.asset_group_id,
            &params.search_themes.unwrap_or_default(),
            &params.audience_ids.unwrap_or_default(),
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => serde_json::json!({"error": e.to_string()}).to_string(),
        }
    }

    // ── Phase 5: Scheduling ─────────────────────────────────────────────

    #[tool(
        description = "Set ad schedule for a campaign (day-of-week + time windows). Returns a preview."
    )]
    async fn set_campaign_schedule(
        &self,
        Parameters(params): Parameters<SetCampaignScheduleToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::scheduling::set_campaign_schedule(
            &config,
            &cid,
            &params.campaign_id,
            params.schedules,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "When a campaign's ads showed: impressions, clicks, cost and conversions for every hour of every day of the week (`hours`), with totals by day (`by_day_of_week`) and by hour of day (`by_hour_of_day`), beside the campaign's current ad schedule (`schedule`, each row with its bid_modifier). Each hour has `status`: RUNNING (with its bid_modifier, 1.0 when none is set), NOT_SCHEDULED or PARTLY_SCHEDULED. `has_schedule: false` means the campaign has no ad schedule and runs at all hours. Hours are in the account's time zone (`time_zone`). Defaults to the last 30 days; pass a date range for longer history."
    )]
    async fn get_ad_schedule_performance(
        &self,
        Parameters(params): Parameters<AdSchedulePerformanceParams>,
    ) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let campaign_id = params.campaign_id;
        let ds = params.date_range_start;
        let de = params.date_range_end;
        self.run_tool(|client| async move {
            tools::ad_schedule::get_ad_schedule_performance(
                &client,
                &cid,
                &campaign_id,
                ds.as_deref(),
                de.as_deref(),
            )
            .await
        })
        .await
    }

    #[tool(
        description = "Give one or more time windows of a campaign's week a bid adjustment (ad schedule bid modifiers). Each window names its days, a start and end time in the account's time zone, and bid_modifier, a multiplier between 0.1 and 10.0: 1.0 = no adjustment, 0.8 = -20%, 1.2 = +20%. The adjustment lands only on the part of a window in which the ads already run; it never changes when the ads run, and a campaign with no ad schedule still runs at all hours afterwards. The campaign's schedule rows are re-cut as needed (Google allows 6 rows a day). A window cannot cross midnight. The preview shows the whole schedule before and after. Google documents Smart Bidding strategies as not using ad schedule bid adjustments. Reversible with replace_ad_schedule and the preview's `before` rows. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn set_ad_schedule_bid_modifiers(
        &self,
        Parameters(params): Parameters<SetAdScheduleBidModifiersToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();
        let client = match GoogleAdsClient::new(&config) {
            Ok(c) => c,
            Err(e) => return e.to_json().to_string(),
        };
        match tools::ad_schedule::set_ad_schedule_bid_modifiers(
            &config,
            &client,
            &cid,
            &params.campaign_id,
            &params.windows,
        )
        .await
        {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Stop a campaign's ads showing in one or more time windows of the week. Each window names its days and a start and end time in the account's time zone. Google Ads has no excluded ad schedule, so the campaign's schedule is re-cut to leave the windows out: a campaign with no ad schedule gets rows for every other hour. Bid adjustments on the remaining time are kept. Refused when it would leave no time to run at all. A window cannot cross midnight. The preview shows the whole schedule before and after. Reversible with replace_ad_schedule and the preview's `before` rows. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn exclude_ad_schedule_times(
        &self,
        Parameters(params): Parameters<ExcludeAdScheduleTimesToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();
        let client = match GoogleAdsClient::new(&config) {
            Ok(c) => c,
            Err(e) => return e.to_json().to_string(),
        };
        match tools::ad_schedule::exclude_ad_schedule_times(
            &config,
            &client,
            &cid,
            &params.campaign_id,
            &params.windows,
        )
        .await
        {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Start a campaign's ads showing again in one or more time windows of the week that its ad schedule leaves out: the reverse direction of exclude_ad_schedule_times. Each window names its days and a start and end time in the account's time zone. The schedule is re-cut to take the windows in. The added time has no bid adjustment, and bid adjustments on the time that already runs are kept. Refused for a campaign with no ad schedule (it already runs at all hours) and when the ads already run in every window. A window cannot cross midnight. Works on Search and Performance Max campaigns. The preview shows the whole schedule before and after. Reversible with replace_ad_schedule and the preview's `before` rows. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn include_ad_schedule_times(
        &self,
        Parameters(params): Parameters<IncludeAdScheduleTimesToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();
        let client = match GoogleAdsClient::new(&config) {
            Ok(c) => c,
            Err(e) => return e.to_json().to_string(),
        };
        match tools::ad_schedule::include_ad_schedule_times(
            &config,
            &client,
            &cid,
            &params.campaign_id,
            &params.windows,
        )
        .await
        {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Write a campaign's exact ad schedule, replacing whatever it has: `schedules` is every row it should have afterwards (day_of_week, start and end time, optional bid_modifier). An empty list removes the ad schedule, so the ads run at all hours. Rows already there with the same window and bid modifier are not touched. This is how set_ad_schedule_bid_modifiers, exclude_ad_schedule_times and include_ad_schedule_times are undone: pass the `before` rows from that change's preview. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn replace_ad_schedule(
        &self,
        Parameters(params): Parameters<ReplaceAdScheduleToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();
        let client = match GoogleAdsClient::new(&config) {
            Ok(c) => c,
            Err(e) => return e.to_json().to_string(),
        };
        match tools::ad_schedule::replace_ad_schedule(
            &config,
            &client,
            &cid,
            &params.campaign_id,
            &params.schedules,
        )
        .await
        {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    // ── Keyword Planner ─────────────────────────────────────────────────

    #[tool(description = "Discover keyword ideas from seed keywords using the Keyword Planner.")]
    async fn discover_keywords(
        &self,
        Parameters(params): Parameters<DiscoverKeywordsToolParams>,
    ) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        self.run_tool(|client| async move {
            tools::keyword_planner::discover_keywords(&client, &cid, params.seed_keywords).await
        })
        .await
    }

    #[tool(description = "Get historical keyword performance metrics for forecasting.")]
    async fn get_keyword_forecasts(
        &self,
        Parameters(params): Parameters<KeywordForecastsToolParams>,
    ) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        self.run_tool(|client| async move {
            tools::keyword_planner::get_keyword_forecasts(&client, &cid, params.keyword_texts).await
        })
        .await
    }

    // ── Policy ─────────────────────────────────────────────────────────

    #[tool(description = "Get policy issues for ads (disapproved, limited, under review).")]
    async fn get_policy_issues(&self, Parameters(params): Parameters<CustomerIdParams>) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        self.run_tool(|client| async move { tools::policy::get_policy_issues(&client, &cid).await })
            .await
    }

    // ── Conversions ────────────────────────────────────────────────────

    #[tool(description = "List all conversion actions configured in the account.")]
    async fn get_conversion_actions(
        &self,
        Parameters(params): Parameters<CustomerIdParams>,
    ) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        self.run_tool(|client| async move {
            tools::conversions::get_conversion_actions(&client, &cid).await
        })
        .await
    }

    #[tool(
        description = "Create a conversion action for server-side click uploads (type UPLOAD_CLICKS, gclid-based offline conversion import). Use this to create a 'Signup' or 'Activation' conversion. Returns a preview — call confirm_and_apply to execute. After apply, the numeric ID (for a *_CONVERSION_ACTION_ID env var) is the trailing segment of the returned conversionAction resourceName."
    )]
    async fn create_conversion_action(
        &self,
        Parameters(params): Parameters<CreateConversionActionToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();
        let category = params.category.unwrap_or_else(|| "SIGNUP".to_string());
        let counting_type = params
            .counting_type
            .unwrap_or_else(|| "ONE_PER_CLICK".to_string());
        let window = params.click_through_lookback_window_days.unwrap_or(30);

        match tools::conversions::create_conversion_action(
            &config,
            &cid,
            &params.name,
            &category,
            &counting_type,
            window,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Set a conversion action as primary (counts in the Conversions column and Smart Bidding) or secondary (observation only, excluded from the bidding signal). Use it to demote a value-0 signup event so it stops diluting a Maximize Conversions / Target CPA goal without losing its reporting. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn set_conversion_action_primary_status(
        &self,
        Parameters(params): Parameters<SetConversionActionPrimaryToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::conversions::set_conversion_action_primary_status(
            &config,
            &cid,
            &params.conversion_action_id,
            params.primary,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    // ── Phase 5: Recommendations ────────────────────────────────────────

    #[tool(description = "List active (non-dismissed) recommendations for the account.")]
    async fn list_recommendations(
        &self,
        Parameters(params): Parameters<CustomerIdParams>,
    ) -> String {
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        self.run_tool(|client| async move {
            tools::recommendations::list_recommendations(&client, &cid).await
        })
        .await
    }

    #[tool(
        description = "Apply a recommendation, optionally with type-specific apply_parameters. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn apply_recommendation(
        &self,
        Parameters(params): Parameters<ApplyRecommendationToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::recommendations::apply_recommendation(
            &config,
            &cid,
            &params.recommendation_id,
            params.apply_parameters,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    #[tool(
        description = "Dismiss a recommendation. Returns a preview — call confirm_and_apply to execute."
    )]
    async fn dismiss_recommendation(
        &self,
        Parameters(params): Parameters<RecommendationActionToolParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let cid = self.resolve_customer_id(params.customer_id.as_deref());
        let config = self.config.clone();

        match tools::recommendations::dismiss_recommendation(
            &config,
            &cid,
            &params.recommendation_id,
        ) {
            Ok(preview) => preview.to_string(),
            Err(e) => e.to_json().to_string(),
        }
    }

    // ── Confirm & Apply ─────────────────────────────────────────────────

    #[tool(
        description = "Execute a previously previewed change. IMPORTANT: defaults to dry_run=true. Set dry_run=false to make real changes. A plan whose preview says requires_double_confirm (every removal) also needs confirmed_twice=true. If config.safety.require_dry_run is true, dry_run=false will be rejected unless bypass_require_dry_run=true is also set. If the mutate is rejected by Google ad policy, the error lists the offending text and policy; when those violations are exemptible (common for medical/health keywords), retry the same plan_id with exempt_policy_violations=true."
    )]
    async fn confirm_and_apply(
        &self,
        Parameters(params): Parameters<ConfirmApplyParams>,
    ) -> String {
        if let Some(err) = self.check_write_allowed() {
            return err;
        }
        let config = self.config.clone();
        let dry_run = params.dry_run.unwrap_or(true);

        let input = tools::confirm::ConfirmApplyInput {
            plan_id: params.plan_id,
            dry_run,
            bypass_require_dry_run: params.bypass_require_dry_run.unwrap_or(false),
            confirmed_twice: params.confirmed_twice.unwrap_or(false),
            exempt_policy_violations: params.exempt_policy_violations.unwrap_or(false),
        };

        match tools::confirm::confirm_and_apply(&config, input).await {
            Ok(result) => result.to_string(),
            Err(e) => error_response(&e).to_string(),
        }
    }
}

/// Render an error for the MCP client.
///
/// Google returns a generic top-level message ("Request contains an invalid
/// argument") and puts the real cause in `details` as a `GoogleAdsFailure`.
/// Dropping that, as this server used to, makes rejections undiagnosable — a
/// policy block and a malformed field look identical. Surface a compact
/// summary of the underlying errors alongside the message.
fn error_response(e: &error::McpGoogleAdsError) -> serde_json::Value {
    // The top-level message is generic ("Request contains an invalid argument");
    // the specific error code lives in the GoogleAdsFailure details, so fall
    // back to matching hints against those.
    let hint = gaql::get_error_hint(&e.to_string())
        .or_else(|| match e {
            error::McpGoogleAdsError::GoogleAds { details, .. } => {
                details.iter().find_map(|d| gaql::get_error_hint(d))
            }
            _ => None,
        })
        .unwrap_or("No additional hints available.");

    // Start from the error's own JSON so `error_code` and `api_errors` — the
    // API's field-level reasons — are carried too, then layer the hint and the
    // structured failure summary on top.
    let mut out = e.to_json();
    out["hint"] = serde_json::json!(hint);

    match e {
        error::McpGoogleAdsError::GoogleAds { details, .. } if !details.is_empty() => {
            let summary = safety::policy_exemption::summarize_failure(details);
            if summary["errors"].as_array().is_some_and(|a| !a.is_empty()) {
                out["failure_details"] = summary;
            }
        }
        error::McpGoogleAdsError::PolicyExemption { violations, .. } => {
            out["policy_violations"] = violations.clone();
        }
        _ => {}
    }

    out
}

impl GoogleAdsMcp {
    pub fn new(config: Config) -> error::Result<Self> {
        Ok(Self {
            config,
            tool_router: Self::tool_router(),
        })
    }

    /// Resolve the customer ID: use the provided one or fall back to config.
    fn resolve_customer_id(&self, customer_id: Option<&str>) -> String {
        customer_id
            .map(|s| s.to_string())
            .unwrap_or_else(|| self.config.ads.customer_id.clone())
    }

    /// For MCC queries: use login_customer_id if configured, otherwise customer_id.
    fn resolve_mcc_or_customer_id(&self) -> String {
        self.config
            .ads
            .login_customer_id
            .clone()
            .unwrap_or_else(|| self.config.ads.customer_id.clone())
    }

    /// Check if write operations are allowed. Returns error JSON if read-only mode is active.
    fn check_write_allowed(&self) -> Option<String> {
        if self.config.read_only {
            Some(
                serde_json::json!({
                    "error": "Write operations are disabled (GOOGLE_ADS_READ_ONLY=true)"
                })
                .to_string(),
            )
        } else {
            None
        }
    }

    /// Resolve the composite ad resource id `{ad_group_id}~{ad_id}` from a
    /// bare `ad_id`. Returns the input unchanged if it already contains `~`.
    ///
    /// Google Ads API addresses ads through the `adGroupAd` resource whose
    /// id is the composite `{ad_group_id}~{ad_id}`. Calling `mutate` against
    /// `customers/{cid}/adGroupAds/{ad_id}` alone fails with BAD_RESOURCE_ID.
    /// This helper runs a single GAQL query to retrieve the owning ad_group
    /// for the given ad, then assembles the composite id.
    async fn resolve_ad_composite_id(&self, cid: &str, ad_id: &str) -> Result<String, String> {
        if ad_id.contains('~') {
            return Ok(ad_id.to_string());
        }
        let client = GoogleAdsClient::new(&self.config).map_err(|e| e.to_string())?;
        let query = format!(
            "SELECT ad_group.id FROM ad_group_ad WHERE ad_group_ad.ad.id = {}",
            ad_id
        );
        let result = tools::reporting::run_gaql(&client, cid, &query, "json")
            .await
            .map_err(|e| e.to_string())?;
        let parsed: serde_json::Value =
            serde_json::from_str(&result).map_err(|e| format!("invalid GAQL JSON: {e}"))?;
        let ag_id = parsed["results"][0]["adGroup"]["id"]
            .as_str()
            .ok_or_else(|| {
                format!("no ad_group found for ad_id={ad_id} (does the ad exist in this customer?)")
            })?;
        Ok(format!("{}~{}", ag_id, ad_id))
    }

    /// Resolve `entity_id` for status-change operations, expanding bare ad ids
    /// to the `{ad_group_id}~{ad_id}` composite required by the Google Ads API.
    async fn resolve_entity_id_for_status(
        &self,
        cid: &str,
        entity_type: &str,
        entity_id: &str,
    ) -> Result<String, String> {
        if entity_type == "ad" {
            self.resolve_ad_composite_id(cid, entity_id).await
        } else {
            Ok(entity_id.to_string())
        }
    }

    /// Run a tool helper, handling client creation and error serialization.
    async fn run_tool<F, Fut>(&self, f: F) -> String
    where
        F: FnOnce(GoogleAdsClient) -> Fut,
        Fut: std::future::Future<Output = error::Result<String>>,
    {
        let client = match GoogleAdsClient::new(&self.config) {
            Ok(c) => c,
            Err(e) => return format!("{{\"error\": \"{}\"}}", e),
        };

        match f(client).await {
            Ok(result) => result,
            Err(e) => error_response(&e).to_string(),
        }
    }
}

#[rmcp::tool_handler(router = self.tool_router)]
impl rmcp::ServerHandler for GoogleAdsMcp {
    fn get_info(&self) -> rmcp::model::ServerInfo {
        rmcp::model::ServerInfo::new(
            rmcp::model::ServerCapabilities::builder()
                .enable_tools()
                .build(),
        )
        .with_protocol_version(rmcp::model::ProtocolVersion::LATEST)
        .with_server_info(
            rmcp::model::Implementation::new("mcp-google-ads", env!("CARGO_PKG_VERSION"))
                .with_description("MCP server for Google Ads API with safety guardrails"),
        )
        .with_instructions(
            "MCP server for Google Ads API. Provides tools for campaign management, \
             reporting, and optimization with built-in safety guardrails.",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Claude rejects MCP tools whose name is >= 64 characters.
    /// This test ensures all tool names stay under the limit.
    #[test]
    fn test_all_tool_names_under_64_chars() {
        let config = Config::default();
        let server = GoogleAdsMcp::new(config).unwrap();
        let tools = server.tool_router.list_all();

        const MAX_TOOL_NAME_LENGTH: usize = 64;
        let mut violations = Vec::new();

        for tool in &tools {
            let name = &tool.name;
            if name.len() >= MAX_TOOL_NAME_LENGTH {
                violations.push(format!("'{}' ({} chars)", name, name.len()));
            }
        }

        assert!(
            violations.is_empty(),
            "Tool names must be < {} characters. Claude rejects longer names.\nViolations:\n  {}",
            MAX_TOOL_NAME_LENGTH,
            violations.join("\n  ")
        );
    }

    #[test]
    fn test_tool_count() {
        let config = Config::default();
        let server = GoogleAdsMcp::new(config).unwrap();
        let tools = server.tool_router.list_all();

        assert!(
            tools.len() >= 37,
            "Expected at least 37 tools, got {}. Some tools may be missing from the router.",
            tools.len()
        );
    }
}
