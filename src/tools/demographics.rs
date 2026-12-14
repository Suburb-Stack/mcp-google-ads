//! Demographic targeting: income band, age bracket and gender exclusions.
//!
//! Google exposes these as `AdGroupCriterion` rows, one per (ad group, tier):
//! on a Search campaign they are *ad group* scoped, so excluding a band across
//! a campaign means writing one criterion per ad group in it.
//!
//! A campaign with no ad groups (Performance Max) takes them as negative
//! `CampaignCriterion` rows instead, one per (campaign, tier): the
//! `*_campaign_*` functions below. There is no account-level demographic
//! criterion in Google Ads (`CustomerNegativeCriterion` has none), so the
//! widest a demographic exclusion can be written is one campaign at a time.
//!
//! Before this module the only way to apply them was a hand-rolled REST call,
//! which meant every MCP-built campaign silently shipped without the income
//! exclusion the clinic playbook treats as mandatory.

use serde_json::json;
use std::collections::HashSet;

use crate::client::GoogleAdsClient;
use crate::config::Config;
use crate::error::{McpGoogleAdsError, Result};
use crate::models::demographic::{AgeRange, Gender, IncomeRange, ParentalStatus};
use crate::safety::guards::check_blocked_operation;
use crate::safety::preview::{store_plan, ChangePlan};

/// Upper bound on criteria written in a single plan.
///
/// Google's own mutate ceiling is far higher; this is a guard against a caller
/// fanning out over every ad group in a large account by accident. Exceeding it
/// is a hard error rather than a truncation — a silently partial exclusion is
/// worse than none, because it reads as done.
const MAX_CRITERIA_PER_PLAN: usize = 500;

/// Validate an ID is a bare positive integer, as Google Ads IDs always are.
fn validate_numeric_id(label: &str, value: &str) -> Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(McpGoogleAdsError::Validation(format!(
            "{} must not be empty",
            label
        )));
    }
    if !trimmed.chars().all(|c| c.is_ascii_digit()) {
        return Err(McpGoogleAdsError::Validation(format!(
            "{} must be numeric, got '{}'",
            label, value
        )));
    }
    Ok(trimmed.to_string())
}

/// Deduplicate while preserving caller order, so the preview reads predictably.
fn dedupe_preserving_order<T: Clone + std::hash::Hash + Eq>(items: &[T]) -> Vec<T> {
    let mut seen = HashSet::new();
    items
        .iter()
        .filter(|item| seen.insert((*item).clone()))
        .cloned()
        .collect()
}

/// Exclude demographic tiers from one or more ad groups.
///
/// Writes a negative `adGroupCriterionOperation` per (ad group × tier). Users in
/// an excluded tier stop seeing the ads, and — unlike a −100% bid modifier —
/// the exclusion is absolute.
///
/// The criterion is created **by type**: Google resolves the fixed criterion ID
/// itself, so the caller never supplies one. The IDs in
/// [`crate::models::demographic`] are only needed to undo an exclusion.
///
/// # Collisions
///
/// A tier that already exists on the ad group as an explicit *positive* row
/// cannot also receive a negative row — both share the resource name
/// `adGroupCriteria/{ad_group}~{criterion_id}`, so Google rejects the create
/// with a duplicate-resource error. Remove the positive row first via
/// [`remove_demographic_criterion`]. A fresh ad group has no demographic rows at
/// all, so the common case needs no such dance.
///
/// Returns a [`ChangePlan`] preview to be confirmed via `confirm_and_apply`.
/// Reversible (remove the resulting criteria), so no double confirmation.
#[allow(clippy::too_many_arguments)]
pub fn exclude_demographics(
    config: &Config,
    customer_id: &str,
    ad_group_ids: &[String],
    income_ranges: &[IncomeRange],
    age_ranges: &[AgeRange],
    genders: &[Gender],
) -> Result<serde_json::Value> {
    check_blocked_operation("exclude_demographics", &config.safety)?;

    if ad_group_ids.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "ad_group_ids must not be empty — demographic criteria are ad-group scoped, \
             so name every ad group the exclusion should cover"
                .to_string(),
        ));
    }

    if income_ranges.is_empty() && age_ranges.is_empty() && genders.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "nothing to exclude — supply at least one of income_ranges, age_ranges or genders"
                .to_string(),
        ));
    }

    let ad_groups = dedupe_preserving_order(ad_group_ids);
    let incomes = dedupe_preserving_order(income_ranges);
    let ages = dedupe_preserving_order(age_ranges);
    let genders = dedupe_preserving_order(genders);

    // Excluding every tier of a dimension would stop the ad group serving
    // entirely. That is never the intent, and Google would accept it silently.
    if genders.len() == 3 {
        return Err(McpGoogleAdsError::Validation(
            "excluding MALE, FEMALE and UNDETERMINED together would stop the ad group serving \
             to anyone — exclude at most two"
                .to_string(),
        ));
    }
    if ages.len() == 7 {
        return Err(McpGoogleAdsError::Validation(
            "excluding all seven age brackets would stop the ad group serving to anyone"
                .to_string(),
        ));
    }
    if incomes.len() == 7 {
        return Err(McpGoogleAdsError::Validation(
            "excluding all seven income bands would stop the ad group serving to anyone"
                .to_string(),
        ));
    }

    let per_ad_group = incomes.len() + ages.len() + genders.len();
    let total = per_ad_group * ad_groups.len();
    if total > MAX_CRITERIA_PER_PLAN {
        return Err(McpGoogleAdsError::Validation(format!(
            "plan would write {} criteria ({} ad groups × {} tiers), over the {} limit — \
             split it into smaller batches",
            total,
            ad_groups.len(),
            per_ad_group,
            MAX_CRITERIA_PER_PLAN
        )));
    }

    let cid = GoogleAdsClient::normalize_customer_id(customer_id);

    let mut operations = Vec::with_capacity(total);
    for ad_group_id in &ad_groups {
        let id = validate_numeric_id("ad_group_id", ad_group_id)?;
        let ad_group_resource = format!("customers/{}/adGroups/{}", cid, id);

        for band in &incomes {
            operations.push(negative_criterion(
                &ad_group_resource,
                "incomeRange",
                band.as_api_str(),
            ));
        }
        for age in &ages {
            operations.push(negative_criterion(
                &ad_group_resource,
                "ageRange",
                age.as_api_str(),
            ));
        }
        for gender in &genders {
            operations.push(negative_criterion(
                &ad_group_resource,
                "gender",
                gender.as_api_str(),
            ));
        }
    }

    let changes = json!({
        "ad_group_ids": ad_groups,
        "ad_group_count": ad_groups.len(),
        "income_ranges": incomes.iter().map(|b| b.as_api_str()).collect::<Vec<_>>(),
        "age_ranges": ages.iter().map(|a| a.as_api_str()).collect::<Vec<_>>(),
        "genders": genders.iter().map(|g| g.as_api_str()).collect::<Vec<_>>(),
        "criteria_per_ad_group": per_ad_group,
        "total_criteria": total,
        "negative": true,
        "note": "Demographic criteria are ad-group scoped. Excluded users never see the ad — \
                 this is absolute, not a bid adjustment.",
    });

    let plan = ChangePlan::new(
        "exclude_demographics".to_string(),
        "ad_group_criterion".to_string(),
        ad_groups
            .first()
            .cloned()
            .unwrap_or_else(|| "new".to_string()),
        cid,
        changes,
        false,
        operations,
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

/// Build one negative `adGroupCriterionOperation.create`.
///
/// `field` is the criterion field name (`incomeRange` / `ageRange` / `gender`)
/// and `type_value` its API enum string. No criterion ID is sent: Google derives
/// it from the type.
fn negative_criterion(ad_group_resource: &str, field: &str, type_value: &str) -> serde_json::Value {
    json!({
        "adGroupCriterionOperation": {
            "create": {
                "adGroup": ad_group_resource,
                "negative": true,
                field: { "type": type_value }
            }
        }
    })
}

/// Remove a demographic criterion from an ad group.
///
/// Two uses: undoing an exclusion, and clearing a positive row that is blocking
/// a negative one (see [`exclude_demographics`]).
///
/// `criterion_id` is the fixed ID for the tier — read it from
/// `get_demographics`, or from the `criterion_id()` methods on the enums in
/// [`crate::models::demographic`] (e.g. income "Unknown" is always 510000).
///
/// Requires double confirmation: dropping a *negative* row silently re-opens the
/// ad group to a tier the advertiser deliberately excluded.
pub fn remove_demographic_criterion(
    config: &Config,
    customer_id: &str,
    ad_group_id: &str,
    criterion_id: &str,
) -> Result<serde_json::Value> {
    check_blocked_operation("remove_demographic_criterion", &config.safety)?;

    let ad_group = validate_numeric_id("ad_group_id", ad_group_id)?;
    let criterion = validate_numeric_id("criterion_id", criterion_id)?;

    let cid = GoogleAdsClient::normalize_customer_id(customer_id);
    let resource = format!(
        "customers/{}/adGroupCriteria/{}~{}",
        cid, ad_group, criterion
    );

    let operations = vec![json!({
        "adGroupCriterionOperation": { "remove": resource }
    })];

    let changes = json!({
        "ad_group_id": ad_group,
        "criterion_id": criterion,
        "removed_criterion": resource,
        "warning": "If this was a negative criterion, removing it re-opens the ad group to that \
                    demographic tier.",
    });

    let plan = ChangePlan::new(
        "remove_demographic_criterion".to_string(),
        "ad_group_criterion".to_string(),
        ad_group,
        cid,
        changes,
        true,
        operations,
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

/// Set the bid adjustment on a demographic tier of an ad group.
///
/// An update, never a create: it writes `bid_modifier` on the existing
/// `ad_group_criterion` for the tier and nothing else — the field mask names
/// that one field, so the tier, its status and whether it is negative cannot be
/// altered. A tier with no criterion row of its own (the API default for an
/// untouched ad group) has nothing to update and Google rejects the mutate;
/// read the rows with `get_demographics` first. A modifier on a *negative* row
/// is meaningless — the tier is excluded outright.
///
/// `criterion_id` is the fixed ID for the tier, as in
/// [`remove_demographic_criterion`]. `bid_modifier` is a multiplier: 1.0 is no
/// adjustment, 0.8 is −20%, 1.2 is +20%. Setting 1.0 is how a previous
/// adjustment is undone.
///
/// Returns a [`ChangePlan`] preview to be confirmed via `confirm_and_apply`.
/// Reversible (set the previous value), so no double confirmation.
pub fn set_demographic_bid_modifier(
    config: &Config,
    customer_id: &str,
    ad_group_id: &str,
    criterion_id: &str,
    bid_modifier: f64,
) -> Result<serde_json::Value> {
    check_blocked_operation("set_demographic_bid_modifier", &config.safety)?;

    let ad_group = validate_numeric_id("ad_group_id", ad_group_id)?;
    let criterion = validate_numeric_id("criterion_id", criterion_id)?;
    let modifier = crate::tools::geo::validate_bid_modifier(bid_modifier)?;

    let cid = GoogleAdsClient::normalize_customer_id(customer_id);
    let resource = format!(
        "customers/{}/adGroupCriteria/{}~{}",
        cid, ad_group, criterion
    );

    let operations = vec![json!({
        "adGroupCriterionOperation": {
            "update": {
                "resourceName": resource,
                "bidModifier": modifier
            },
            "updateMask": "bidModifier"
        }
    })];

    let changes = json!({
        "ad_group_id": ad_group,
        "criterion_id": criterion,
        "criterion": resource,
        "bid_modifier": modifier,
        "bid_adjustment": crate::tools::geo::bid_modifier_pct(modifier),
    });

    let plan = ChangePlan::new(
        "set_demographic_bid_modifier".to_string(),
        "ad_group_criterion".to_string(),
        format!("{}~{}", ad_group, criterion),
        cid,
        changes,
        false,
        operations,
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

/// Give a demographic tier of an ad group its own row with a bid adjustment.
///
/// An untouched ad group has no demographic rows at all — it serves to every
/// tier — so [`set_demographic_bid_modifier`], which updates a row, has
/// nothing to update there. This CREATES the positive `ad_group_criterion` for
/// one tier carrying `bid_modifier`. A tier that already has a row (positive
/// or negative) is rejected by Google as a duplicate: adjust a positive one
/// with [`set_demographic_bid_modifier`], and remove a negative one first.
///
/// Exactly one of `income_range`, `age_range` and `gender` names the tier.
/// The criterion is created by type, so Google assigns the tier's fixed ID.
///
/// `bid_modifier` is a multiplier: 1.0 is no adjustment, 0.8 is −20%, 1.2 is
/// +20%. Google documents Smart Bidding strategies as not using demographic
/// bid adjustments; the row is still created and the adjustment stored.
///
/// Returns a [`ChangePlan`] preview to be confirmed via `confirm_and_apply`.
/// Reversible (set the modifier back, or remove the row), so no double
/// confirmation.
pub fn add_demographic_bid_modifier(
    config: &Config,
    customer_id: &str,
    ad_group_id: &str,
    income_range: Option<IncomeRange>,
    age_range: Option<AgeRange>,
    gender: Option<Gender>,
    bid_modifier: f64,
) -> Result<serde_json::Value> {
    check_blocked_operation("add_demographic_bid_modifier", &config.safety)?;

    let ad_group = validate_numeric_id("ad_group_id", ad_group_id)?;
    let modifier = crate::tools::geo::validate_bid_modifier(bid_modifier)?;

    let (field, type_value, criterion_id) = match (income_range, age_range, gender) {
        (Some(band), None, None) => ("incomeRange", band.as_api_str(), band.criterion_id()),
        (None, Some(age), None) => ("ageRange", age.as_api_str(), age.criterion_id()),
        (None, None, Some(g)) => ("gender", g.as_api_str(), g.criterion_id()),
        _ => {
            return Err(McpGoogleAdsError::Validation(
                "name exactly one tier: one of income_range, age_range or gender".to_string(),
            ))
        }
    };

    let cid = GoogleAdsClient::normalize_customer_id(customer_id);
    let ad_group_resource = format!("customers/{}/adGroups/{}", cid, ad_group);
    let resource = format!(
        "customers/{}/adGroupCriteria/{}~{}",
        cid, ad_group, criterion_id
    );

    let mut create = serde_json::Map::new();
    create.insert("adGroup".to_string(), json!(ad_group_resource));
    create.insert("negative".to_string(), json!(false));
    create.insert(field.to_string(), json!({ "type": type_value }));
    create.insert("bidModifier".to_string(), json!(modifier));

    let operations = vec![json!({
        "adGroupCriterionOperation": { "create": serde_json::Value::Object(create) }
    })];

    let changes = json!({
        "ad_group_id": ad_group,
        "dimension": field,
        "tier": type_value,
        "criterion_id": criterion_id.to_string(),
        "criterion": resource,
        "adds_demographic_row": true,
        "bid_modifier": modifier,
        "bid_adjustment": crate::tools::geo::bid_modifier_pct(modifier),
    });

    let plan = ChangePlan::new(
        "add_demographic_bid_modifier".to_string(),
        "ad_group_criterion".to_string(),
        format!("{}~{}", ad_group, criterion_id),
        cid,
        changes,
        false,
        operations,
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

/// Read the demographic criteria currently on an account's ad groups.
///
/// Returns both positive and negative rows — the `negative` flag distinguishes
/// them — so this doubles as the verification step after `exclude_demographics`
/// and as the way to discover a blocking positive row. An ad group with no rows
/// simply does not appear: absence means "serves to everyone", which is the
/// default state, not an error.
pub async fn get_demographics(
    client: &GoogleAdsClient,
    customer_id: &str,
    campaign_id: Option<&str>,
) -> Result<String> {
    let mut query = String::from(
        "SELECT \
            campaign.id, \
            campaign.name, \
            ad_group.id, \
            ad_group.name, \
            ad_group_criterion.criterion_id, \
            ad_group_criterion.type, \
            ad_group_criterion.negative, \
            ad_group_criterion.status, \
            ad_group_criterion.bid_modifier, \
            ad_group_criterion.income_range.type, \
            ad_group_criterion.age_range.type, \
            ad_group_criterion.gender.type \
        FROM ad_group_criterion \
        WHERE ad_group_criterion.type IN ('INCOME_RANGE', 'AGE_RANGE', 'GENDER')",
    );

    if let Some(id) = campaign_id {
        let cid = validate_numeric_id("campaign_id", id)?;
        query.push_str(&format!(" AND campaign.id = {}", cid));
    }

    query.push_str(" ORDER BY campaign.name, ad_group.name");

    let rows = client.search(customer_id, &query).await?;

    let result = json!({
        "demographic_criteria": rows,
        "total_count": rows.len(),
        "note": "Ad groups absent from this list have no demographic criteria and serve to \
                 everyone — that is the API default, not a misconfiguration.",
    });

    serde_json::to_string_pretty(&result).map_err(Into::into)
}

/// Exclude demographic tiers from one or more campaigns, at campaign level.
///
/// Writes a negative `campaignCriterionOperation` per (campaign × tier). This
/// is how a campaign with no ad groups is narrowed: Performance Max takes age
/// bracket and gender exclusions here. Which dimensions a campaign type
/// accepts is Google's to decide and it is not checked here; a tier the
/// campaign type does not take is rejected by Google when the plan is applied,
/// and nothing in that plan is written.
///
/// There is no account-level demographic criterion in Google Ads, so an
/// account-wide exclusion is this call with every campaign's ID.
///
/// The criterion is created **by type**, as in [`exclude_demographics`]. The
/// preview lists the resource name each row will have, which is what
/// [`remove_campaign_demographic_criterion`] takes to undo it.
///
/// Returns a [`ChangePlan`] preview to be confirmed via `confirm_and_apply`.
/// Reversible (remove the resulting criteria), so no double confirmation.
pub fn exclude_campaign_demographics(
    config: &Config,
    customer_id: &str,
    campaign_ids: &[String],
    income_ranges: &[IncomeRange],
    age_ranges: &[AgeRange],
    genders: &[Gender],
    parental_statuses: &[ParentalStatus],
) -> Result<serde_json::Value> {
    check_blocked_operation("exclude_campaign_demographics", &config.safety)?;

    if campaign_ids.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "campaign_ids must not be empty — name every campaign the exclusion should cover"
                .to_string(),
        ));
    }
    if income_ranges.is_empty()
        && age_ranges.is_empty()
        && genders.is_empty()
        && parental_statuses.is_empty()
    {
        return Err(McpGoogleAdsError::Validation(
            "nothing to exclude — supply at least one of income_ranges, age_ranges, genders \
             or parental_statuses"
                .to_string(),
        ));
    }

    let campaigns = dedupe_preserving_order(
        &campaign_ids
            .iter()
            .map(|id| validate_numeric_id("campaign_id", id))
            .collect::<Result<Vec<_>>>()?,
    );
    let incomes = dedupe_preserving_order(income_ranges);
    let ages = dedupe_preserving_order(age_ranges);
    let genders = dedupe_preserving_order(genders);
    let parents = dedupe_preserving_order(parental_statuses);

    // Excluding every tier of a dimension would stop the campaign serving
    // entirely. That is never the intent, and Google would accept it silently.
    for (count, all, what) in [
        (genders.len(), 3, "all three genders"),
        (ages.len(), 7, "all seven age brackets"),
        (incomes.len(), 7, "all seven income bands"),
        (parents.len(), 3, "all three parental statuses"),
    ] {
        if count == all {
            return Err(McpGoogleAdsError::Validation(format!(
                "excluding {what} would stop the campaign serving to anyone"
            )));
        }
    }

    // (criterion field, API enum string, fixed criterion ID) per tier.
    let mut tiers: Vec<(&'static str, &'static str, u64)> = Vec::new();
    tiers.extend(
        incomes
            .iter()
            .map(|t| ("incomeRange", t.as_api_str(), t.criterion_id())),
    );
    tiers.extend(
        ages.iter()
            .map(|t| ("ageRange", t.as_api_str(), t.criterion_id())),
    );
    tiers.extend(
        genders
            .iter()
            .map(|t| ("gender", t.as_api_str(), t.criterion_id())),
    );
    tiers.extend(
        parents
            .iter()
            .map(|t| ("parentalStatus", t.as_api_str(), t.criterion_id())),
    );

    let total = tiers.len() * campaigns.len();
    if total > MAX_CRITERIA_PER_PLAN {
        return Err(McpGoogleAdsError::Validation(format!(
            "plan would write {} criteria ({} campaigns × {} tiers), over the {} limit — \
             split it into smaller batches",
            total,
            campaigns.len(),
            tiers.len(),
            MAX_CRITERIA_PER_PLAN
        )));
    }

    let cid = GoogleAdsClient::normalize_customer_id(customer_id);

    let mut operations = Vec::with_capacity(total);
    let mut criteria = Vec::with_capacity(total);
    for campaign in &campaigns {
        let campaign_resource = format!("customers/{}/campaigns/{}", cid, campaign);
        for &(field, type_value, criterion_id) in &tiers {
            operations.push(json!({
                "campaignCriterionOperation": {
                    "create": {
                        "campaign": campaign_resource,
                        "negative": true,
                        field: { "type": type_value }
                    }
                }
            }));
            criteria.push(json!({
                "campaign_id": campaign,
                "dimension": field,
                "tier": type_value,
                "criterion_id": criterion_id.to_string(),
                "criterion": format!(
                    "customers/{}/campaignCriteria/{}~{}",
                    cid, campaign, criterion_id
                ),
            }));
        }
    }

    let changes = json!({
        "campaign_ids": campaigns,
        "campaign_count": campaigns.len(),
        "income_ranges": incomes.iter().map(|b| b.as_api_str()).collect::<Vec<_>>(),
        "age_ranges": ages.iter().map(|a| a.as_api_str()).collect::<Vec<_>>(),
        "genders": genders.iter().map(|g| g.as_api_str()).collect::<Vec<_>>(),
        "parental_statuses": parents.iter().map(|p| p.as_api_str()).collect::<Vec<_>>(),
        "criteria_per_campaign": tiers.len(),
        "total_criteria": total,
        "criteria": criteria,
        "negative": true,
        "level": "CAMPAIGN",
        "note": "Campaign-level exclusion. Excluded users never see the ads — this is \
                 absolute, not a bid adjustment. Google rejects a tier the campaign type \
                 does not take, and then nothing in this plan is written.",
    });

    let plan = ChangePlan::new(
        "exclude_campaign_demographics".to_string(),
        "campaign_criterion".to_string(),
        campaigns
            .first()
            .cloned()
            .unwrap_or_else(|| "new".to_string()),
        cid,
        changes,
        false,
        operations,
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

/// Remove a campaign-level demographic criterion: the reverse of
/// [`exclude_campaign_demographics`].
///
/// `criterion_id` is the fixed ID for the tier, from the exclusion's preview,
/// `get_campaign_demographics`, or the `criterion_id()` methods on the enums
/// in [`crate::models::demographic`]. An ID that is not a demographic tier is
/// refused here: the same resource name shape holds a campaign's keywords,
/// locations and ad schedule, and this tool must not be a way to remove those.
///
/// Requires double confirmation: dropping a negative row re-opens the campaign
/// to a tier the advertiser deliberately excluded.
pub fn remove_campaign_demographic_criterion(
    config: &Config,
    customer_id: &str,
    campaign_id: &str,
    criterion_id: &str,
) -> Result<serde_json::Value> {
    check_blocked_operation("remove_campaign_demographic_criterion", &config.safety)?;

    let campaign = validate_numeric_id("campaign_id", campaign_id)?;
    let criterion = validate_numeric_id("criterion_id", criterion_id)?;
    let (dimension, tier) = demographic_tier_of(&criterion).ok_or_else(|| {
        McpGoogleAdsError::Validation(format!(
            "criterion_id {criterion} is not a demographic tier — income is 510000-510006, \
             age 503001-503006 and 503999, gender 10, 11 and 20, parental status 300-302"
        ))
    })?;

    let cid = GoogleAdsClient::normalize_customer_id(customer_id);
    let resource = format!(
        "customers/{}/campaignCriteria/{}~{}",
        cid, campaign, criterion
    );

    let operations = vec![json!({
        "campaignCriterionOperation": { "remove": resource }
    })];

    let changes = json!({
        "campaign_id": campaign,
        "criterion_id": criterion,
        "dimension": dimension,
        "tier": tier,
        "removed_criterion": resource,
        "level": "CAMPAIGN",
        "warning": "If this was a negative criterion, removing it re-opens the campaign to \
                    that demographic tier.",
    });

    let plan = ChangePlan::new(
        "remove_campaign_demographic_criterion".to_string(),
        "campaign_criterion".to_string(),
        format!("{}~{}", campaign, criterion),
        cid,
        changes,
        true,
        operations,
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

/// The (dimension, tier) a fixed demographic criterion ID names, or `None`
/// for an ID that is not a demographic tier.
fn demographic_tier_of(criterion_id: &str) -> Option<(&'static str, &'static str)> {
    let id: u64 = criterion_id.parse().ok()?;
    const INCOMES: [IncomeRange; 7] = [
        IncomeRange::IncomeRange0_50,
        IncomeRange::IncomeRange50_60,
        IncomeRange::IncomeRange60_70,
        IncomeRange::IncomeRange70_80,
        IncomeRange::IncomeRange80_90,
        IncomeRange::IncomeRange90Up,
        IncomeRange::IncomeRangeUndetermined,
    ];
    const AGES: [AgeRange; 7] = [
        AgeRange::AgeRange18_24,
        AgeRange::AgeRange25_34,
        AgeRange::AgeRange35_44,
        AgeRange::AgeRange45_54,
        AgeRange::AgeRange55_64,
        AgeRange::AgeRange65Up,
        AgeRange::AgeRangeUndetermined,
    ];
    const GENDERS: [Gender; 3] = [
        Gender::GenderMale,
        Gender::GenderFemale,
        Gender::GenderUndetermined,
    ];
    const PARENTS: [ParentalStatus; 3] = [
        ParentalStatus::Parent,
        ParentalStatus::NotAParent,
        ParentalStatus::Undetermined,
    ];
    INCOMES
        .iter()
        .find(|t| t.criterion_id() == id)
        .map(|t| ("incomeRange", t.as_api_str()))
        .or_else(|| {
            AGES.iter()
                .find(|t| t.criterion_id() == id)
                .map(|t| ("ageRange", t.as_api_str()))
        })
        .or_else(|| {
            GENDERS
                .iter()
                .find(|t| t.criterion_id() == id)
                .map(|t| ("gender", t.as_api_str()))
        })
        .or_else(|| {
            PARENTS
                .iter()
                .find(|t| t.criterion_id() == id)
                .map(|t| ("parentalStatus", t.as_api_str()))
        })
}

/// Read the demographic criteria set at campaign level.
///
/// The campaign-level counterpart of [`get_demographics`], which only reads
/// ad groups: a Performance Max campaign's exclusions appear here and never
/// there. Each row carries the campaign's channel type. A campaign with no
/// rows does not appear: it serves to every tier.
pub async fn get_campaign_demographics(
    client: &GoogleAdsClient,
    customer_id: &str,
    campaign_id: Option<&str>,
) -> Result<String> {
    let query = campaign_demographics_query(campaign_id)?;
    let rows = client.search(customer_id, &query).await?;

    let result = json!({
        "demographic_criteria": rows,
        "total_count": rows.len(),
        "level": "CAMPAIGN",
        "note": "Campaigns absent from this list have no campaign-level demographic criteria. \
                 Ad group rows are read with get_demographics.",
    });

    serde_json::to_string_pretty(&result).map_err(Into::into)
}

/// The GAQL behind [`get_campaign_demographics`].
pub fn campaign_demographics_query(campaign_id: Option<&str>) -> Result<String> {
    let mut query = String::from(
        "SELECT \
            campaign.id, \
            campaign.name, \
            campaign.advertising_channel_type, \
            campaign_criterion.criterion_id, \
            campaign_criterion.type, \
            campaign_criterion.negative, \
            campaign_criterion.status, \
            campaign_criterion.income_range.type, \
            campaign_criterion.age_range.type, \
            campaign_criterion.gender.type, \
            campaign_criterion.parental_status.type \
        FROM campaign_criterion \
        WHERE campaign_criterion.type IN \
            ('INCOME_RANGE', 'AGE_RANGE', 'GENDER', 'PARENTAL_STATUS') \
            AND campaign_criterion.status != 'REMOVED'",
    );
    if let Some(id) = campaign_id {
        let cid = validate_numeric_id("campaign_id", id)?;
        query.push_str(&format!(" AND campaign.id = {}", cid));
    }
    query.push_str(" ORDER BY campaign.name");
    Ok(query)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safety::preview::{get_plan, remove_plan};

    /// Pull the stored mutate operations out of a preview.
    fn operations_of(preview: &serde_json::Value) -> Vec<serde_json::Value> {
        let plan_id = preview["plan_id"].as_str().expect("plan_id present");
        let plan = get_plan(plan_id).expect("plan stored");
        let ops = plan.mutate_operations.clone();
        remove_plan(plan_id);
        ops
    }

    #[test]
    fn writes_one_negative_criterion_per_ad_group_and_band() {
        let config = Config::default();
        let preview = exclude_demographics(
            &config,
            "123-456-7890",
            &["111".to_string(), "222".to_string()],
            &IncomeRange::bottom_50_and_unknown(),
            &[],
            &[],
        )
        .expect("ok");

        assert_eq!(preview["operation"], "exclude_demographics");
        assert_eq!(preview["status"], "PENDING_CONFIRMATION");
        assert_eq!(preview["requires_double_confirm"], false);
        assert_eq!(preview["changes"]["total_criteria"], 4);

        let ops = operations_of(&preview);
        assert_eq!(ops.len(), 4, "2 ad groups × 2 bands");

        let first = &ops[0]["adGroupCriterionOperation"]["create"];
        assert_eq!(first["adGroup"], "customers/1234567890/adGroups/111");
        assert_eq!(first["negative"], true);
        assert_eq!(first["incomeRange"]["type"], "INCOME_RANGE_0_50");
        // The criterion ID is Google's to assign — we must not send one.
        assert!(first["criterionId"].is_null());
        assert!(first["resourceName"].is_null());

        assert_eq!(
            ops[1]["adGroupCriterionOperation"]["create"]["incomeRange"]["type"],
            "INCOME_RANGE_UNDETERMINED"
        );
        assert_eq!(
            ops[2]["adGroupCriterionOperation"]["create"]["adGroup"],
            "customers/1234567890/adGroups/222"
        );
    }

    #[test]
    fn mixes_all_three_dimensions() {
        let config = Config::default();
        let preview = exclude_demographics(
            &config,
            "1234567890",
            &["111".to_string()],
            &[IncomeRange::IncomeRange0_50],
            &[AgeRange::AgeRange18_24],
            &[Gender::GenderMale],
        )
        .expect("ok");

        let ops = operations_of(&preview);
        assert_eq!(ops.len(), 3);

        let fields: Vec<String> = ops
            .iter()
            .map(|o| {
                let c = &o["adGroupCriterionOperation"]["create"];
                for f in ["incomeRange", "ageRange", "gender"] {
                    if !c[f].is_null() {
                        return f.to_string();
                    }
                }
                panic!("no criterion field on operation");
            })
            .collect();
        assert_eq!(fields, vec!["incomeRange", "ageRange", "gender"]);

        // Gender goes on the wire unprefixed.
        assert_eq!(
            ops[2]["adGroupCriterionOperation"]["create"]["gender"]["type"],
            "MALE"
        );
    }

    #[test]
    fn deduplicates_ad_groups_and_tiers() {
        let config = Config::default();
        let preview = exclude_demographics(
            &config,
            "1234567890",
            &["111".to_string(), "111".to_string()],
            &[IncomeRange::IncomeRange0_50, IncomeRange::IncomeRange0_50],
            &[],
            &[],
        )
        .expect("ok");

        // Without dedupe this would emit 4 ops and Google would reject the
        // batch on duplicate resource names.
        assert_eq!(operations_of(&preview).len(), 1);
    }

    #[test]
    fn empty_ad_groups_rejected() {
        let config = Config::default();
        let err = exclude_demographics(
            &config,
            "1234567890",
            &[],
            &[IncomeRange::IncomeRange0_50],
            &[],
            &[],
        )
        .expect_err("rejected");
        assert!(err.to_string().contains("ad_group_ids must not be empty"));
    }

    #[test]
    fn no_tiers_selected_rejected() {
        let config = Config::default();
        let err = exclude_demographics(&config, "1234567890", &["111".to_string()], &[], &[], &[])
            .expect_err("rejected");
        assert!(err.to_string().contains("nothing to exclude"));
    }

    #[test]
    fn non_numeric_ad_group_rejected() {
        let config = Config::default();
        let err = exclude_demographics(
            &config,
            "1234567890",
            &["GA Marca".to_string()],
            &[IncomeRange::IncomeRange0_50],
            &[],
            &[],
        )
        .expect_err("rejected");
        assert!(err.to_string().contains("numeric"));
    }

    #[test]
    fn excluding_every_gender_rejected() {
        let config = Config::default();
        let err = exclude_demographics(
            &config,
            "1234567890",
            &["111".to_string()],
            &[],
            &[],
            &[
                Gender::GenderMale,
                Gender::GenderFemale,
                Gender::GenderUndetermined,
            ],
        )
        .expect_err("rejected");
        assert!(err.to_string().contains("stop the ad group serving"));
    }

    #[test]
    fn over_limit_batch_rejected_not_truncated() {
        let config = Config::default();
        let many: Vec<String> = (1..=300).map(|i| i.to_string()).collect();
        let err = exclude_demographics(
            &config,
            "1234567890",
            &many,
            &IncomeRange::bottom_50_and_unknown(),
            &[],
            &[],
        )
        .expect_err("rejected");
        let msg = err.to_string();
        assert!(msg.contains("600"), "reports the real count: {}", msg);
        assert!(msg.contains("500"));
    }

    #[test]
    fn at_limit_batch_allowed() {
        let config = Config::default();
        let many: Vec<String> = (1..=250).map(|i| i.to_string()).collect();
        let preview = exclude_demographics(
            &config,
            "1234567890",
            &many,
            &IncomeRange::bottom_50_and_unknown(),
            &[],
            &[],
        )
        .expect("exactly at the limit is fine");
        assert_eq!(operations_of(&preview).len(), MAX_CRITERIA_PER_PLAN);
    }

    #[test]
    fn blocked_operation_rejected() {
        let mut config = Config::default();
        config.safety.blocked_operations = vec!["exclude_demographics".to_string()];
        let err = exclude_demographics(
            &config,
            "1234567890",
            &["111".to_string()],
            &[IncomeRange::IncomeRange0_50],
            &[],
            &[],
        )
        .expect_err("blocked");
        assert!(err.to_string().contains("blocked"));
    }

    #[test]
    fn remove_builds_criterion_resource_and_double_confirms() {
        let config = Config::default();
        let preview =
            remove_demographic_criterion(&config, "123-456-7890", "111", "510000").expect("ok");

        assert_eq!(preview["operation"], "remove_demographic_criterion");
        assert_eq!(preview["requires_double_confirm"], true);

        let ops = operations_of(&preview);
        assert_eq!(
            ops[0]["adGroupCriterionOperation"]["remove"],
            "customers/1234567890/adGroupCriteria/111~510000"
        );
    }

    #[test]
    fn remove_rejects_non_numeric_criterion() {
        let config = Config::default();
        let err =
            remove_demographic_criterion(&config, "1234567890", "111", "INCOME_RANGE_UNDETERMINED")
                .expect_err("rejected");
        assert!(err.to_string().contains("numeric"));
    }

    #[test]
    fn test_set_demographic_bid_modifier_updates_only_bid_modifier() {
        let config = Config::default();
        let preview = set_demographic_bid_modifier(&config, "123-456-7890", "222", "503001", 1.2)
            .expect("ok");
        assert_eq!(preview["operation"], "set_demographic_bid_modifier");
        assert_eq!(preview["requires_double_confirm"], false);
        assert_eq!(preview["changes"]["bid_adjustment"], "+20%");

        let plan_id = preview["plan_id"].as_str().expect("plan_id");
        let plan = crate::safety::preview::get_plan(plan_id).expect("stored");
        crate::safety::preview::remove_plan(plan_id);
        let op = plan.mutate_operations[0]["adGroupCriterionOperation"].clone();
        assert_eq!(op["updateMask"], "bidModifier");
        assert_eq!(
            op["update"]["resourceName"],
            "customers/1234567890/adGroupCriteria/222~503001"
        );
        assert_eq!(op["update"]["bidModifier"], 1.2);
        assert!(op.get("create").is_none());
        assert_eq!(op["update"].as_object().map(|o| o.len()), Some(2));
    }

    #[test]
    fn test_set_demographic_bid_modifier_rejects_bad_input() {
        let config = Config::default();
        assert!(set_demographic_bid_modifier(&config, "1", "222", "503001", 0.0).is_err());
        assert!(set_demographic_bid_modifier(&config, "1", "222", "503001", 11.0).is_err());
        assert!(set_demographic_bid_modifier(&config, "1", "x", "503001", 1.1).is_err());
        assert!(set_demographic_bid_modifier(&config, "1", "222", "", 1.1).is_err());
    }

    #[test]
    fn test_set_demographic_bid_modifier_blocked() {
        let mut config = Config::default();
        config.safety.blocked_operations = vec!["set_demographic_bid_modifier".to_string()];
        assert!(set_demographic_bid_modifier(&config, "1", "222", "503001", 1.1).is_err());
    }

    #[test]
    fn test_add_demographic_bid_modifier_creates_a_positive_row() {
        let config = Config::default();
        let preview = add_demographic_bid_modifier(
            &config,
            "123-456-7890",
            "222",
            None,
            Some(AgeRange::AgeRange65Up),
            None,
            0.8,
        )
        .expect("ok");
        assert_eq!(preview["operation"], "add_demographic_bid_modifier");
        assert_eq!(preview["requires_double_confirm"], false);
        assert_eq!(preview["changes"]["bid_adjustment"], "-20%");
        assert_eq!(preview["changes"]["tier"], "AGE_RANGE_65_UP");
        assert_eq!(
            preview["changes"]["criterion"],
            format!(
                "customers/1234567890/adGroupCriteria/222~{}",
                AgeRange::AgeRange65Up.criterion_id()
            )
        );

        let plan_id = preview["plan_id"].as_str().expect("plan_id");
        let plan = crate::safety::preview::get_plan(plan_id).expect("stored");
        crate::safety::preview::remove_plan(plan_id);
        let op = plan.mutate_operations[0]["adGroupCriterionOperation"].clone();
        assert!(op.get("update").is_none());
        let create = &op["create"];
        assert_eq!(create["adGroup"], "customers/1234567890/adGroups/222");
        assert_eq!(create["negative"], false);
        assert_eq!(create["ageRange"]["type"], "AGE_RANGE_65_UP");
        assert_eq!(create["bidModifier"], 0.8);
        assert!(create.get("incomeRange").is_none() && create.get("gender").is_none());
    }

    #[test]
    fn test_add_demographic_bid_modifier_each_dimension() {
        let config = Config::default();
        let income = add_demographic_bid_modifier(
            &config,
            "1",
            "222",
            Some(IncomeRange::IncomeRange0_50),
            None,
            None,
            0.9,
        )
        .expect("ok");
        assert_eq!(income["changes"]["dimension"], "incomeRange");
        assert_eq!(income["changes"]["criterion_id"], "510001");
        let gender = add_demographic_bid_modifier(
            &config,
            "1",
            "222",
            None,
            None,
            Some(Gender::GenderFemale),
            1.1,
        )
        .expect("ok");
        assert_eq!(gender["changes"]["dimension"], "gender");
        assert_eq!(gender["changes"]["criterion_id"], "11");
        for preview in [income, gender] {
            crate::safety::preview::remove_plan(preview["plan_id"].as_str().expect("id"));
        }
    }

    #[test]
    fn test_add_demographic_bid_modifier_needs_exactly_one_tier() {
        let config = Config::default();
        assert!(add_demographic_bid_modifier(&config, "1", "222", None, None, None, 0.9).is_err());
        assert!(add_demographic_bid_modifier(
            &config,
            "1",
            "222",
            Some(IncomeRange::IncomeRange0_50),
            Some(AgeRange::AgeRange65Up),
            None,
            0.9,
        )
        .is_err());
    }

    #[test]
    fn test_add_demographic_bid_modifier_rejects_bad_input_and_blocking() {
        let config = Config::default();
        let age = Some(AgeRange::AgeRange65Up);
        assert!(add_demographic_bid_modifier(&config, "1", "x", None, age, None, 0.9).is_err());
        assert!(add_demographic_bid_modifier(&config, "1", "222", None, age, None, 0.0).is_err());
        assert!(add_demographic_bid_modifier(&config, "1", "222", None, age, None, 11.0).is_err());
        let mut blocked = Config::default();
        blocked.safety.blocked_operations = vec!["add_demographic_bid_modifier".to_string()];
        assert!(add_demographic_bid_modifier(&blocked, "1", "222", None, age, None, 0.9).is_err());
    }

    // ── Campaign level ───────────────────────────────────────────────────

    #[test]
    fn campaign_exclusion_writes_one_negative_campaign_criterion_per_tier() {
        let config = Config::default();
        let preview = exclude_campaign_demographics(
            &config,
            "123-456-7890",
            &["111".to_string(), "222".to_string(), "111".to_string()],
            &[IncomeRange::IncomeRange0_50],
            &[AgeRange::AgeRange18_24],
            &[Gender::GenderMale],
            &[ParentalStatus::NotAParent],
        )
        .expect("ok");

        assert_eq!(preview["operation"], "exclude_campaign_demographics");
        assert_eq!(preview["requires_double_confirm"], false);
        assert_eq!(preview["changes"]["campaign_count"], 2);
        assert_eq!(preview["changes"]["total_criteria"], 8);
        assert_eq!(
            preview["changes"]["criteria"][1]["criterion"],
            "customers/1234567890/campaignCriteria/111~503001"
        );

        let ops = operations_of(&preview);
        assert_eq!(ops.len(), 8, "2 campaigns × 4 tiers");
        let creates: Vec<_> = ops
            .iter()
            .map(|op| &op["campaignCriterionOperation"]["create"])
            .collect();
        assert!(creates.iter().all(|c| c["negative"] == true));
        assert_eq!(creates[0]["campaign"], "customers/1234567890/campaigns/111");
        assert_eq!(creates[0]["incomeRange"]["type"], "INCOME_RANGE_0_50");
        assert_eq!(creates[1]["ageRange"]["type"], "AGE_RANGE_18_24");
        assert_eq!(creates[2]["gender"]["type"], "MALE");
        assert_eq!(creates[3]["parentalStatus"]["type"], "NOT_A_PARENT");
        assert_eq!(creates[4]["campaign"], "customers/1234567890/campaigns/222");
        // Created by type: no criterion ID and no ad group is ever sent.
        assert!(creates
            .iter()
            .all(|c| c.get("criterionId").is_none() && c.get("adGroup").is_none()));
    }

    #[test]
    fn campaign_exclusion_refusals() {
        let config = Config::default();
        let one = ["111".to_string()];
        let call = |campaigns: &[String], ages: &[AgeRange], genders: &[Gender]| {
            exclude_campaign_demographics(&config, "1", campaigns, &[], ages, genders, &[])
        };
        assert!(call(&[], &[AgeRange::AgeRange18_24], &[]).is_err());
        assert!(call(&one, &[], &[]).is_err(), "nothing to exclude");
        assert!(call(&["11a".to_string()], &[AgeRange::AgeRange18_24], &[]).is_err());
        assert!(call(
            &one,
            &[],
            &[
                Gender::GenderMale,
                Gender::GenderFemale,
                Gender::GenderUndetermined
            ]
        )
        .is_err());
        let every_parent = [
            ParentalStatus::Parent,
            ParentalStatus::NotAParent,
            ParentalStatus::Undetermined,
        ];
        assert!(
            exclude_campaign_demographics(&config, "1", &one, &[], &[], &[], &every_parent)
                .is_err()
        );

        let mut blocked = Config::default();
        blocked.safety.blocked_operations = vec!["exclude_campaign_demographics".to_string()];
        assert!(exclude_campaign_demographics(
            &blocked,
            "1",
            &one,
            &[],
            &[AgeRange::AgeRange18_24],
            &[],
            &[]
        )
        .is_err());
    }

    #[test]
    fn campaign_removal_names_the_campaign_criterion_and_needs_double_confirm() {
        let config = Config::default();
        let preview =
            remove_campaign_demographic_criterion(&config, "123-456-7890", "111", "503006")
                .expect("ok");
        assert_eq!(preview["requires_double_confirm"], true);
        assert_eq!(preview["changes"]["dimension"], "ageRange");
        assert_eq!(preview["changes"]["tier"], "AGE_RANGE_65_UP");
        let ops = operations_of(&preview);
        assert_eq!(
            ops[0]["campaignCriterionOperation"]["remove"],
            "customers/1234567890/campaignCriteria/111~503006"
        );
    }

    #[test]
    fn campaign_removal_refuses_a_criterion_that_is_not_a_demographic_tier() {
        let config = Config::default();
        // A geo target constant (Australia) and an arbitrary keyword criterion.
        for id in ["2036", "123456789", "0", "x"] {
            assert!(
                remove_campaign_demographic_criterion(&config, "1", "111", id).is_err(),
                "{id} must be refused"
            );
        }
        for id in ["10", "11", "20", "300", "301", "302", "503999", "510000"] {
            let preview =
                remove_campaign_demographic_criterion(&config, "1", "111", id).expect("ok");
            operations_of(&preview);
        }
    }

    #[test]
    fn campaign_read_query_covers_every_dimension_and_scopes_to_a_campaign() {
        let all = campaign_demographics_query(None).unwrap();
        assert!(all.contains("FROM campaign_criterion"));
        for needle in [
            "'PARENTAL_STATUS'",
            "campaign_criterion.gender.type",
            "campaign.advertising_channel_type",
            "status != 'REMOVED'",
        ] {
            assert!(all.contains(needle), "{needle}");
        }
        assert!(!all.contains("campaign.id ="));
        assert!(campaign_demographics_query(Some("111"))
            .unwrap()
            .contains("AND campaign.id = 111"));
        assert!(campaign_demographics_query(Some("1 OR 1=1")).is_err());
    }
}
