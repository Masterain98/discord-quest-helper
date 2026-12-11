use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

#[derive(Serialize)]
pub struct QuestSeries {
    id: String,
    title: String,
    member_ids: Vec<String>,
    hero_asset: Option<String>,
    expires_at: Option<String>,
    rewards: Vec<SeriesReward>,
    reward_status: Option<SeriesRewardStatus>,
}

#[derive(Deserialize, Serialize)]
struct SeriesReward {
    #[serde(rename = "type")]
    kind: u64,
    sku_id: String,
    messages: SeriesRewardMessages,
    asset: Option<String>,
    orb_quantity: Option<u64>,
    premium_orb_quantity: Option<u64>,
    quantity: Option<u64>,
}

#[derive(Deserialize, Serialize)]
struct SeriesRewardMessages {
    name: String,
}

#[derive(Deserialize, Serialize)]
struct SeriesRewardStatus {
    completed_at: Option<String>,
    claimed_at: Option<String>,
}

pub fn from_decisions(body: &Value) -> anyhow::Result<Vec<QuestSeries>> {
    let decisions = body["decisions"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("Missing quest decisions array"))?;
    let mut seen = HashSet::new();
    Ok(decisions
        .iter()
        .filter_map(|decision| {
            let content = &decision["creative"]["creative_content"];
            let series = &content["quest_series"];
            let config = &series["reward_config_quest"];
            let id = snowflake(&config["id"])?;
            let title = content["label_title"]
                .as_str()
                .filter(|title| !title.trim().is_empty())
                .or_else(|| config["messages"]["quest_name"].as_str())?;
            let mut member_ids = Vec::new();
            let mut members = HashSet::new();
            for member in content["quest_ids"].as_array()? {
                // A malformed prerequisite must never reduce the completion denominator.
                let member = snowflake(member)?;
                if members.insert(member) {
                    member_ids.push(member.to_owned());
                }
            }
            let rewards = config["rewards_config"]["rewards"]
                .as_array()?
                .iter()
                .filter_map(|reward| SeriesReward::deserialize(reward).ok())
                .collect::<Vec<_>>();
            if member_ids.is_empty() || rewards.is_empty() || !seen.insert(id) {
                return None;
            }
            let status = &series["reward_config_user_status"];
            let reward_status = if status["quest_id"].is_null() || status["quest_id"] == id {
                SeriesRewardStatus::deserialize(status).ok()
            } else {
                None
            };
            Some(QuestSeries {
                id: id.to_owned(),
                title: title.to_owned(),
                member_ids,
                hero_asset: content["hero_image"]
                    .as_str()
                    .or_else(|| content["shelf_image"].as_str())
                    .or_else(|| config["assets"]["hero"].as_str())
                    .map(str::to_owned),
                expires_at: config["expires_at"].as_str().map(str::to_owned),
                rewards,
                reward_status,
            })
        })
        .collect())
}

fn snowflake(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| {
        (15..=22).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn projects_series_without_leaking_account_or_decision_metadata() {
        let content = json!({
            "label_title": "The Game Awards",
            "quest_ids": ["1578127589820731623", "1578449295651119105"],
            "quest_series": {
                "reward_config_quest": {
                    "id": "1577429216864112781",
                    "rewards_config": {"rewards": [{
                        "type": 3, "sku_id": "1578142121570074725",
                        "messages": {"name": "The Game Awards Statue"}
                    }]}
                },
                "reward_config_user_status": null
            }
        });
        let mut body = json!({"decisions": [
            {"creative": {"creative_content": {"quest_ids": ["1578127589820731623"]}}},
            {"creative": {"creative_content": content}, "metadata_sealed": "private"}
        ]});
        let before = serde_json::to_value(from_decisions(&body).unwrap()).unwrap();
        assert_eq!(before[0]["member_ids"], content["quest_ids"]);
        assert!(before[0]["reward_status"].is_null());
        assert_eq!(before.as_array().unwrap().len(), 1);

        body["decisions"][1]["creative"]["creative_content"]["quest_series"]
            ["reward_config_user_status"] = json!({
            "user_id": "private", "quest_id": "1577429216864112781",
            "completed_at": "2026-12-10T01:00:00Z", "claimed_at": "2026-12-10T01:01:00Z"
        });
        let after = serde_json::to_value(from_decisions(&body).unwrap()).unwrap();
        assert!(after[0]["reward_status"]["claimed_at"].is_string());
        assert!(!after.to_string().contains("private"));
        body["decisions"][1]["creative"]["creative_content"]["quest_ids"][0] = json!(0);
        assert!(from_decisions(&body).unwrap().is_empty());
        assert!(from_decisions(&json!({})).is_err());
    }
}
