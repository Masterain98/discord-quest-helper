use discord_sdk::activity::ActivityBuilder;

use crate::rpc::{self, Client};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct ActivityParams {
    pub app_id: String,
    pub details: Option<String>,
    pub state: Option<String>,
    #[serde(rename = "largeImageKey")]
    pub large_image_key: Option<String>,
    #[serde(rename = "largeImageText")]
    pub large_image_text: Option<String>,
    pub timestamp: Option<i64>,
    pub activity_kind: Option<i32>,
}

pub struct CreateActivityResult {
    pub activity: ActivityBuilder,
    pub app_id: u64,
}

fn to_app_id(app_id: &str) -> Result<u64, std::num::ParseIntError> {
    app_id.parse::<u64>().map_err(|e| {
        eprintln!("Failed to parse app_id: {}", e);
        e
    })
}

pub fn parse_activity_json(activity_json: &str) -> Result<ActivityParams, String> {
    serde_json::from_str(activity_json).map_err(|e| {
        eprintln!("Failed to parse activity JSON: {}", e);
        format!("Failed to parse activity JSON: {}", e)
    })
}

pub fn create_activity(activity_json: String) -> Result<CreateActivityResult, String> {
    let activity: ActivityParams = parse_activity_json(&activity_json)?;

    let app_id: u64 = to_app_id(&activity.app_id).map_err(|e| {
        eprintln!("Failed to parse app_id: {}", e);
        format!("Failed to parse app_id: {}", e)
    })?;

    let details = activity.details.unwrap_or_default();
    let state = activity.state.unwrap_or_default();
    let large_image_key = activity.large_image_key.unwrap_or_default();
    let large_image_text = activity.large_image_text;
    let timestamp = activity.timestamp;
    let activity_kind = activity.activity_kind.unwrap_or(0);

    let mut rp: discord_sdk::activity::ActivityBuilder =
        rpc::ds::activity::ActivityBuilder::default();

    rp = rp.kind(match activity_kind {
        2 => rpc::ds::activity::ActivityKind::Listening,
        3 => rpc::ds::activity::ActivityKind::Watching,
        5 => rpc::ds::activity::ActivityKind::Competing,
        _ => rpc::ds::activity::ActivityKind::Playing,
    });

    // details
    if !details.is_empty() {
        rp = rp.details(details);
    }

    // state
    if !state.is_empty() {
        rp = rp.state(state);
    }

    // timestamp
    if let Some(ts) = timestamp {
        rp = rp.start_timestamp(ts);
    }

    // large_image_key
    if !large_image_key.is_empty() {
        rp = rp
            .assets(rpc::ds::activity::Assets::default().large(&large_image_key, large_image_text));
    }

    Ok(CreateActivityResult {
        activity: rp,
        app_id,
    })
}

pub async fn set_activity(
    activity_json: String,
    cancellation: &mut tokio::sync::watch::Receiver<u64>,
) -> Result<Option<Client>, String> {
    let activity_result: CreateActivityResult = create_activity(activity_json)?;
    let app_id: i64 = activity_result.app_id as i64;
    let activity_builder = activity_result.activity;

    let Some(client) =
        rpc::make_client(app_id, rpc::ds::Subscriptions::ACTIVITY, cancellation).await?
    else {
        return Ok(None);
    };
    let result = tokio::select! {
        biased;
        _ = cancellation.changed() => Ok(false),
        result = tokio::time::timeout(std::time::Duration::from_secs(8), client.discord.update_activity(activity_builder)) => {
            match result {
                Ok(Ok(_)) => Ok(true),
                Ok(Err(error)) => Err(format!("Failed to update activity: {error}")),
                Err(_) => Err("Timed out updating Discord RPC activity".into()),
            }
        },
    };
    if matches!(result, Ok(true)) {
        return Ok(Some(client));
    }
    client.discord.disconnect().await;
    result.map(|_| None)
}
